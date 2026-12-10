//! `web_search` — query the web and get ranked results back as text.
//!
//! `web_fetch` covers single-URL retrieval only; this adds the missing
//! query→results surface behind a provider trait
//! ([`crate::web_search::WebSearchProvider`]) so backends drop in without
//! changing the model-facing tool schema.
//!
//! **Backends:** the keyless default is a free **chain** — keyless
//! **DuckDuckGo** (scrapes `https://html.duckduckgo.com/html/`, falls back in
//! the same call to the deliberately-plain `https://lite.duckduckgo.com/lite/`
//! surface; both HTML parsers are tested against vendored fixtures so CI
//! never touches the network) and, when both of those yield nothing, the
//! keyless **Keenable** index (`api.keenable.ai/v1/search/public` — an
//! independent crawler, not a scrape; 1,000 req/hour per IP, named by an
//! `X-Keenable-Title` app header). A leg that fails or parses empty falls
//! through to the next; only when EVERY leg fails does the model see a loud
//! error naming each one and the `web_fetch` fallback — never a silent empty
//! list. `keenable` is also selectable as the primary provider. The
//! key-bearing **Tavily**, **Brave**, and **Exa** APIs sit behind the same
//! trait, armed when `[web_search] api_key_ref` resolves through the standard
//! `file:`/`env:`/`keyring:` secret machinery (and falling back to the free
//! chain when it does not). Every backend keeps its endpoint injectable so
//! the wire path (headers, request body, response parsing) is tested against
//! loopback mock servers — the real APIs are never touched from CI.
//!
//! Pure read: no approval gate, no workspace mutation, no Store handle. Lives
//! in `crates/agent` (not `crates/tools`) because (a) it needs
//! `llm_providers::resolve_secret_ref` for the key-bearing providers, which
//! would force a new `tools → llm-providers` edge, and (b) it holds a
//! provider chosen at runtime-construction time from `[web_search]` config —
//! the same construction-time config injection pattern as `summarize_tools`.

use crate::web_search::{WebSearchHit, WebSearchProvider, WebSearchResult};
use async_trait::async_trait;
use scraper::{Html, Selector};
use serde::Deserialize;
use serde_json::json;
use shared::error::{Error, Result};
use shared::types::ToolResult;
use std::sync::Arc;
use std::time::Duration;
use tools::{invalid_params, Tool, ToolContext, ToolSchema};
use tracing::warn;

/// Per-query clamp on result count. The model can ask for fewer; it cannot
/// exceed this. Matches the field bound on `WebSearchConfig.max_results`.
const MAX_RESULTS_CAP: usize = 10;
const MIN_RESULTS: usize = 1;

/// The production DuckDuckGo keyless hosts. Tests inject loopback bases via
/// `DuckDuckGoProvider::with_endpoints` — the wire path never touches the
/// network from CI, matching the paid providers' `with_endpoint` pattern.
const DDG_HTML_BASE: &str = "https://html.duckduckgo.com/";
const DDG_LITE_BASE: &str = "https://lite.duckduckgo.com/";

/// Build the DuckDuckGo HTML endpoint URL from a base host. Separate so tests
/// can confirm the encoding without touching the network.
fn duckduckgo_url(base: &str, query: &str) -> String {
    format!("{base}html/?q={}", urlencoding::encode(query))
}

/// Build the DuckDuckGo Lite endpoint URL from a base host. Lite is the
/// second, deliberately-plain HTML surface (table markup, no JS): it usually
/// answers when the `html` endpoint rate-limits or its markup drifts, so the
/// keyless provider tries it in the same call before reporting failure.
fn duckduckgo_lite_url(base: &str, query: &str) -> String {
    format!("{base}lite/?q={}", urlencoding::encode(query))
}

/// A reqwest client mirroring `tools::builtin::http_client` — 30s timeout, no
/// proxy, a desktop Chrome UA (DuckDuckGo rate-limits obvious bots). Built once
/// per provider and reused across calls (connection pooling).
fn http_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .no_proxy()
        .referer(false)
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() <= 5
                && attempt.previous().first().is_some_and(|first| first.origin() == attempt.url().origin())
            {
                attempt.follow()
            } else {
                attempt.error("web_search refuses redirects outside the provider origin or redirect limit")
            }
        }))
        .user_agent("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
        .cookie_store(true)
        .build()
        .map_err(|e| Error::Tool(format!("Failed to build HTTP client: {e}")))
}

/// DuckDuckGo keyless backend. Scrapes the HTML endpoint and, in the same
/// call, the Lite surface when the primary yields nothing; no API key
/// required. Lower fidelity than the paid providers (no synthesized answer,
/// rate-limited) but it works the moment the tool is enabled, which is the
/// parity goal.
#[derive(Debug)]
pub struct DuckDuckGoProvider {
    html_base: String,
    lite_base: String,
}

impl Default for DuckDuckGoProvider {
    fn default() -> Self {
        Self {
            html_base: DDG_HTML_BASE.to_string(),
            lite_base: DDG_LITE_BASE.to_string(),
        }
    }
}

impl DuckDuckGoProvider {
    pub fn new() -> Self {
        Self::default()
    }

    /// Point both keyless surfaces at test bases (the paid providers'
    /// `with_endpoint` pattern) — the fallback chain is exercised against
    /// loopback servers, never the network.
    pub fn with_endpoints(html_base: String, lite_base: String) -> Self {
        Self {
            html_base,
            lite_base,
        }
    }

    /// GET one keyless endpoint and return its body; any non-2xx or transport
    /// failure is an error so the caller can fall through to the next
    /// endpoint.
    async fn fetch_body(client: &reqwest::Client, url: &str) -> Result<String> {
        let response = client
            .get(url)
            .header("Accept", "text/html,application/xhtml+xml")
            .send()
            .await
            .map_err(|e| Error::Tool(format!("web_search request failed: {e}")))?;
        let status = response.status();
        if !status.is_success() {
            return Err(Error::Tool(format!(
                "web_search: DuckDuckGo returned HTTP {status}"
            )));
        }
        response
            .text()
            .await
            .map_err(|e| Error::Tool(format!("web_search: failed reading body: {e}")))
    }
}

#[async_trait]
impl WebSearchProvider for DuckDuckGoProvider {
    fn name(&self) -> &'static str {
        "duckduckgo"
    }

    async fn search(&self, query: &str, max_results: usize) -> Result<WebSearchResult> {
        let client = http_client()?;
        let mut failures = Vec::with_capacity(2);
        for (endpoint, url, parse) in [
            (
                "html",
                duckduckgo_url(&self.html_base, query),
                parse_duckduckgo_html as fn(&str, usize) -> Vec<WebSearchHit>,
            ),
            (
                "lite",
                duckduckgo_lite_url(&self.lite_base, query),
                parse_duckduckgo_lite_html,
            ),
        ] {
            let body = match Self::fetch_body(&client, &url).await {
                Ok(body) => body,
                Err(error) => {
                    failures.push(format!("{endpoint}: {error}"));
                    continue;
                }
            };
            let hits = parse(&body, max_results);
            if !hits.is_empty() {
                return Ok(WebSearchResult { hits, answer: None });
            }
            let detail = if body.contains("anomaly-modal__title") {
                "anti-bot challenge"
            } else {
                "response contained no parsable results"
            };
            failures.push(format!("{endpoint}: {detail}"));
        }
        let url = duckduckgo_url(DDG_HTML_BASE, query);
        Err(Error::Tool(format!(
            "web_search: DuckDuckGo returned no parsable results on both the html and lite \
             endpoints ({}). If retrying once does not help, try `web_fetch` on {url} or a \
             known source URL if the challenge persists.",
            failures.join("; ")
        )))
    }
}

/// Keenable — independent search index with a free keyless tier (own crawler,
/// not a scrape). POST `/v1/search/public` names the caller in the required
/// `X-Keenable-Title` header (their attribution requirement — a missing app
/// name is a 400) and takes `{query, max_results}`; the response carries
/// `results: [{title, url, snippet, ...}]`. Free: 1,000 req/hour and 10/sec
/// per IP, with `X-RateLimit-*` headers and `Retry-After` on a 429.
#[derive(Debug)]
pub struct KeenableProvider {
    endpoint: String,
    app_title: String,
}

impl KeenableProvider {
    pub fn new() -> Self {
        Self {
            endpoint: "https://api.keenable.ai/v1/search/public".to_string(),
            app_title: "oxagent".to_string(),
        }
    }

    /// Test constructor: point at a loopback mock server (the paid providers'
    /// `with_endpoint` pattern) so the wire path — headers, body, response
    /// parsing — runs against CI, never the network.
    #[cfg(test)]
    fn with_endpoint(app_title: String, endpoint: String) -> Self {
        Self {
            endpoint,
            app_title,
        }
    }
}

impl Default for KeenableProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl WebSearchProvider for KeenableProvider {
    fn name(&self) -> &'static str {
        "keenable"
    }

    async fn search(&self, query: &str, max_results: usize) -> Result<WebSearchResult> {
        let max = max_results.clamp(MIN_RESULTS, MAX_RESULTS_CAP);
        let response = http_client()?
            .post(&self.endpoint)
            .header("X-Keenable-Title", &self.app_title)
            .json(&json!({ "query": query, "max_results": max }))
            .send()
            .await
            .map_err(|e| Error::Tool(format!("web_search: Keenable request failed: {e}")))?;
        let status = response.status();
        if !status.is_success() {
            // Carry their honest throttling through so the caller can wait
            // instead of hammering; the body rides as diagnostics.
            let retry_after = response
                .headers()
                .get("retry-after")
                .and_then(|value| value.to_str().ok())
                .map(|value| format!(" Retry-After: {value}."))
                .unwrap_or_default();
            let body = response.text().await.unwrap_or_default();
            return Err(Error::Tool(format!(
                "web_search: Keenable returned HTTP {status}.{retry_after} {body}"
            )));
        }
        let body: serde_json::Value = response
            .json()
            .await
            .map_err(|e| Error::Tool(format!("web_search: Keenable bad response body: {e}")))?;
        let hits = parse_keenable_response(&body, max);
        if hits.is_empty() {
            let detail = match body.get("results").and_then(|rows| rows.as_array()) {
                Some(rows) if rows.is_empty() => "returned zero results",
                Some(_) => "returned no usable results in a nonempty results array",
                None => "response did not contain a results array",
            };
            return Err(Error::Tool(format!(
                "web_search: Keenable {detail}. Retry once, then fall back to `web_fetch` \
                 on a known source URL."
            )));
        }
        Ok(WebSearchResult { hits, answer: None })
    }
}

/// Turn a Keenable search response into hits. The documented shape is
/// `{query, mode, results: [{title, url, description, snippet, ...}]}` —
/// `snippet` is the prose the model reads, `description` is usually empty.
/// A hit missing its URL or title is dropped (mirrors the other JSON
/// backends) rather than rendered as a broken line.
fn parse_keenable_response(body: &serde_json::Value, max_results: usize) -> Vec<WebSearchHit> {
    let Some(results) = body.get("results").and_then(|r| r.as_array()) else {
        return Vec::new();
    };
    let limit = max_results.clamp(MIN_RESULTS, MAX_RESULTS_CAP);
    results
        .iter()
        .filter_map(|row| {
            let title = collapse_ws(row.get("title")?.as_str()?);
            if title.is_empty() {
                return None;
            }
            let url = row.get("url")?.as_str()?.to_string();
            if url.is_empty() {
                return None;
            }
            let snippet = row
                .get("snippet")
                .and_then(|s| s.as_str())
                .filter(|s| !s.is_empty())
                .or_else(|| row.get("description").and_then(|d| d.as_str()))
                .map(collapse_ws)
                .unwrap_or_default();
            Some(WebSearchHit {
                title,
                url,
                snippet,
            })
        })
        .take(limit)
        .collect()
}

/// Try each backend in order and return the first that yields hits — the free
/// fallback chain behind the default provider. A leg that errors or parses
/// empty falls through to the next (one dead endpoint must not burn the
/// model's turn); only when EVERY leg fails does the error name each one, so
/// the model sees the full story and pivots to `web_fetch`.
#[derive(Debug)]
pub struct FallbackProvider {
    legs: Vec<Arc<dyn WebSearchProvider>>,
}

impl FallbackProvider {
    pub fn new(legs: Vec<Arc<dyn WebSearchProvider>>) -> Self {
        Self { legs }
    }
}

#[async_trait]
impl WebSearchProvider for FallbackProvider {
    fn name(&self) -> &'static str {
        // The chain's telemetry label names every leg — `provider` in the
        // tool's data payload must never claim a single backend served when
        // two are armed.
        "duckduckgo+keenable"
    }

    async fn search(&self, query: &str, max_results: usize) -> Result<WebSearchResult> {
        let mut failures: Vec<String> = Vec::with_capacity(self.legs.len());
        for leg in &self.legs {
            match leg.search(query, max_results).await {
                Ok(result) if !result.hits.is_empty() => return Ok(result),
                Ok(_) => failures.push(format!("{}: no results", leg.name())),
                Err(error) => failures.push(format!("{}: {error}", leg.name())),
            }
        }
        Err(Error::Tool(format!(
            "web_search: every backend failed ({}) — wait a moment and retry once, then \
             fall back to `web_fetch` on a known URL for the same information.",
            failures.join("; ")
        )))
    }
}

/// The free default chain: DuckDuckGo's html+lite surfaces, then Keenable's
/// keyless index — three free legs, no key, no signup. Used as the default
/// provider and as the fallback whenever a configured paid key won't resolve.
fn free_search_chain() -> FallbackProvider {
    FallbackProvider::new(vec![
        Arc::new(DuckDuckGoProvider::new()),
        Arc::new(KeenableProvider::new()),
    ])
}

/// Tavily — purpose-built search API for LLM agents. POST `/search` with a
/// Bearer key; returns ranked results plus an optional synthesized `answer`
/// (rendered above the hit list by `WebSearchResult::render`).
#[derive(Debug)]
pub struct TavilyProvider {
    api_key: String,
    endpoint: String,
}

impl TavilyProvider {
    pub fn new(api_key: String) -> Self {
        Self {
            api_key,
            endpoint: "https://api.tavily.com/search".to_string(),
        }
    }

    /// Test constructor: point at a loopback mock server instead of the real
    /// API so the wire path is exercised without network or credentials.
    #[cfg(test)]
    fn with_endpoint(api_key: String, endpoint: String) -> Self {
        Self { api_key, endpoint }
    }
}

#[async_trait]
impl WebSearchProvider for TavilyProvider {
    fn name(&self) -> &'static str {
        "tavily"
    }

    async fn search(&self, query: &str, max_results: usize) -> Result<WebSearchResult> {
        let max = max_results.clamp(MIN_RESULTS, MAX_RESULTS_CAP);
        let response = http_client()?
            .post(&self.endpoint)
            .bearer_auth(&self.api_key)
            .json(&json!({
                "query": query,
                "max_results": max,
                "search_depth": "basic",
                "include_answer": true,
            }))
            .send()
            .await
            .map_err(|e| Error::Tool(format!("web_search request failed: {e}")))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|e| Error::Tool(format!("web_search: failed reading body: {e}")))?;
        if !status.is_success() {
            return Err(Error::Tool(format!(
                "web_search: Tavily returned HTTP {status}: {}",
                shared::text::ellipsize(&body, 300)
            )));
        }
        parse_tavily_response(&body)
    }
}

#[derive(Debug, Deserialize)]
struct TavilyResponse {
    #[serde(default)]
    answer: Option<String>,
    #[serde(default)]
    results: Vec<TavilyHit>,
}

#[derive(Debug, Deserialize)]
struct TavilyHit {
    #[serde(default)]
    title: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    content: String,
}

/// Parse a Tavily `/search` response body. Tolerant of shape drift: unknown
/// fields are ignored (serde default), title-less or URL-less entries are
/// dropped rather than rendered as junk.
fn parse_tavily_response(body: &str) -> Result<WebSearchResult> {
    let parsed: TavilyResponse = serde_json::from_str(body)
        .map_err(|e| Error::Tool(format!("web_search: Tavily response not valid JSON: {e}")))?;
    let hits = parsed
        .results
        .into_iter()
        .filter(|hit| !hit.title.trim().is_empty() && !hit.url.trim().is_empty())
        .map(|hit| WebSearchHit {
            title: collapse_ws(&hit.title),
            url: hit.url.trim().to_string(),
            snippet: collapse_ws(&hit.content),
        })
        .collect();
    Ok(WebSearchResult {
        hits,
        answer: parsed.answer.filter(|answer| !answer.trim().is_empty()),
    })
}

/// Brave Search API — GET `/res/v1/web/search` with an `X-Subscription-Token`
/// header. Strong privacy story, generous free tier; no synthesized answer.
#[derive(Debug)]
pub struct BraveProvider {
    api_key: String,
    endpoint: String,
}

impl BraveProvider {
    pub fn new(api_key: String) -> Self {
        Self {
            api_key,
            endpoint: "https://api.search.brave.com/res/v1/web/search".to_string(),
        }
    }

    #[cfg(test)]
    fn with_endpoint(api_key: String, endpoint: String) -> Self {
        Self { api_key, endpoint }
    }
}

#[async_trait]
impl WebSearchProvider for BraveProvider {
    fn name(&self) -> &'static str {
        "brave"
    }

    async fn search(&self, query: &str, max_results: usize) -> Result<WebSearchResult> {
        let max = max_results.clamp(MIN_RESULTS, MAX_RESULTS_CAP);
        let response = http_client()?
            .get(&self.endpoint)
            .query(&[("q", query), ("count", &max.to_string())])
            .header("X-Subscription-Token", &self.api_key)
            .header("Accept", "application/json")
            .send()
            .await
            .map_err(|e| Error::Tool(format!("web_search request failed: {e}")))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|e| Error::Tool(format!("web_search: failed reading body: {e}")))?;
        if !status.is_success() {
            return Err(Error::Tool(format!(
                "web_search: Brave returned HTTP {status}: {}",
                shared::text::ellipsize(&body, 300)
            )));
        }
        parse_brave_response(&body)
    }
}

#[derive(Debug, Deserialize)]
struct BraveResponse {
    #[serde(default)]
    web: Option<BraveWeb>,
}

#[derive(Debug, Default, Deserialize)]
struct BraveWeb {
    #[serde(default)]
    results: Vec<BraveHit>,
}

#[derive(Debug, Deserialize)]
struct BraveHit {
    #[serde(default)]
    title: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    description: String,
}

/// Parse a Brave `/res/v1/web/search` response body. The whole payload is
/// optional-shaped (an empty or error page may omit `web` entirely) — missing
/// yields an empty result, never an error.
fn parse_brave_response(body: &str) -> Result<WebSearchResult> {
    let parsed: BraveResponse = serde_json::from_str(body)
        .map_err(|e| Error::Tool(format!("web_search: Brave response not valid JSON: {e}")))?;
    let hits = parsed
        .web
        .unwrap_or_default()
        .results
        .into_iter()
        .filter(|hit| !hit.title.trim().is_empty() && !hit.url.trim().is_empty())
        .map(|hit| WebSearchHit {
            title: collapse_ws(&hit.title),
            url: hit.url.trim().to_string(),
            snippet: collapse_ws(&hit.description),
        })
        .collect();
    Ok(WebSearchResult { hits, answer: None })
}

/// Exa — neural/semantic search ("find pages like X"). POST `/search` with an
/// `x-api-key` header; page text is requested per-hit (capped) and used as the
/// snippet, falling back to the `snippet` field when present.
#[derive(Debug)]
pub struct ExaProvider {
    api_key: String,
    endpoint: String,
}

impl ExaProvider {
    pub fn new(api_key: String) -> Self {
        Self {
            api_key,
            endpoint: "https://api.exa.ai/search".to_string(),
        }
    }

    #[cfg(test)]
    fn with_endpoint(api_key: String, endpoint: String) -> Self {
        Self { api_key, endpoint }
    }
}

#[async_trait]
impl WebSearchProvider for ExaProvider {
    fn name(&self) -> &'static str {
        "exa"
    }

    async fn search(&self, query: &str, max_results: usize) -> Result<WebSearchResult> {
        let max = max_results.clamp(MIN_RESULTS, MAX_RESULTS_CAP);
        let response = http_client()?
            .post(&self.endpoint)
            .header("x-api-key", &self.api_key)
            .json(&json!({
                "query": query,
                "numResults": max,
                "contents": { "text": { "maxCharacters": 400 } },
            }))
            .send()
            .await
            .map_err(|e| Error::Tool(format!("web_search request failed: {e}")))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|e| Error::Tool(format!("web_search: failed reading body: {e}")))?;
        if !status.is_success() {
            return Err(Error::Tool(format!(
                "web_search: Exa returned HTTP {status}: {}",
                shared::text::ellipsize(&body, 300)
            )));
        }
        parse_exa_response(&body)
    }
}

#[derive(Debug, Deserialize)]
struct ExaResponse {
    #[serde(default)]
    results: Vec<ExaHit>,
}

#[derive(Debug, Deserialize)]
struct ExaHit {
    #[serde(default)]
    title: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    snippet: String,
    #[serde(default)]
    text: String,
}

/// Parse an Exa `/search` response body. The snippet prefers the `snippet`
/// field, falling back to the requested page `text` (already server-capped at
/// 400 chars by the request).
fn parse_exa_response(body: &str) -> Result<WebSearchResult> {
    let parsed: ExaResponse = serde_json::from_str(body)
        .map_err(|e| Error::Tool(format!("web_search: Exa response not valid JSON: {e}")))?;
    let hits = parsed
        .results
        .into_iter()
        .filter(|hit| !hit.title.trim().is_empty() && !hit.url.trim().is_empty())
        .map(|hit| {
            let snippet = if hit.snippet.trim().is_empty() {
                hit.text
            } else {
                hit.snippet
            };
            WebSearchHit {
                title: collapse_ws(&hit.title),
                url: hit.url.trim().to_string(),
                snippet: collapse_ws(&snippet),
            }
        })
        .collect();
    Ok(WebSearchResult { hits, answer: None })
}

/// Parse DuckDuckGo's HTML results page into ranked hits. Resilient to markup
/// drift: a missing selector yields an empty list, never a panic. Extracted
/// into a free function so it can be tested against a vendored fixture without
/// any network.
///
/// DuckDuckGo wraps result URLs in a redirect stem
/// (`//duckduckgo.com/l/?uddg=<encoded>`); we pull the real target out of the
/// `uddg` query param and percent-decode it. Title text and snippets are
/// whitespace-collapsed.
pub(crate) fn parse_duckduckgo_html(html: &str, max_results: usize) -> Vec<WebSearchHit> {
    let document = Html::parse_document(html);
    let result_sel = match Selector::parse(".result") {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };
    let link_sel = match Selector::parse(".result__a") {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };
    let snippet_sel = match Selector::parse(".result__snippet") {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };

    let limit = max_results.clamp(MIN_RESULTS, MAX_RESULTS_CAP);
    document
        .select(&result_sel)
        .filter_map(|result| {
            let link = result.select(&link_sel).next()?;
            let title = link.text().collect::<String>();
            let title = collapse_ws(&title);
            if title.is_empty() {
                return None;
            }
            let raw_href = link.value().attr("href")?;
            // DuckDuckGo wraps result URLs in a redirect stem. Try to extract
            // the real target from the `uddg` query parameter; if it's missing
            // (e.g. an ad or an instant answer), fall back to the raw href
            // only if it already looks like an absolute URL.
            let href = unwrap_ddg_redirect(raw_href).unwrap_or_else(|| {
                if raw_href.starts_with("http://") || raw_href.starts_with("https://") {
                    raw_href.to_string()
                } else {
                    String::new()
                }
            });
            if href.is_empty() {
                return None;
            }
            let snippet = result
                .select(&snippet_sel)
                .next()
                .map(|s| collapse_ws(&s.text().collect::<String>()))
                .unwrap_or_default();
            Some(WebSearchHit {
                title,
                url: href,
                snippet,
            })
        })
        .take(limit)
        .collect()
}

/// If `href` is a DuckDuckGo redirect stem, extract and percent-decode the
/// `uddg` (unredirected destination) parameter. Returns `None` for any other
/// shape so the caller can decide on a fallback.
fn unwrap_ddg_redirect(href: &str) -> Option<String> {
    let path = href.strip_prefix("//").unwrap_or(href);
    let path = path.strip_prefix("https://").unwrap_or(path);
    let path = path.strip_prefix("duckduckgo.com/l/?").unwrap_or(path);
    if !path.contains("uddg=") {
        return None;
    }
    for pair in path.split('&') {
        if let Some(rest) = pair.strip_prefix("uddg=") {
            let decoded = urlencoding::decode(rest).ok()?.into_owned();
            return Some(decoded);
        }
    }
    None
}

/// Parse a DuckDuckGo Lite page (the `lite.duckduckgo.com/lite/` surface) into
/// hits. Lite renders one `<a class="result-link">` per result with its
/// snippet in the following `<td class="result-snippet">` row, so hits pair
/// with snippets positionally — an ad or a missing snippet shifts nothing as
/// long as both lists stay in page order, which is how the surface renders.
/// Hrefs carry the same `uddg` redirect wrapper as the `html` endpoint, so
/// [`unwrap_ddg_redirect`] applies unchanged.
pub(crate) fn parse_duckduckgo_lite_html(html: &str, max_results: usize) -> Vec<WebSearchHit> {
    let document = Html::parse_document(html);
    let link_sel = match Selector::parse("a.result-link") {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };
    let snippet_sel = match Selector::parse("td.result-snippet") {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };

    let limit = max_results.clamp(MIN_RESULTS, MAX_RESULTS_CAP);
    let snippets: Vec<String> = document
        .select(&snippet_sel)
        .map(|snippet| collapse_ws(&snippet.text().collect::<String>()))
        .collect();
    document
        .select(&link_sel)
        .enumerate()
        .filter_map(|(index, link)| {
            let title = collapse_ws(&link.text().collect::<String>());
            if title.is_empty() {
                return None;
            }
            let raw_href = link.value().attr("href")?;
            let href = unwrap_ddg_redirect(raw_href).unwrap_or_else(|| {
                if raw_href.starts_with("http://") || raw_href.starts_with("https://") {
                    raw_href.to_string()
                } else {
                    String::new()
                }
            });
            if href.is_empty() {
                return None;
            }
            Some(WebSearchHit {
                title,
                url: href,
                snippet: snippets.get(index).cloned().unwrap_or_default(),
            })
        })
        .take(limit)
        .collect()
}

/// Collapse runs of whitespace into single spaces and trim. DuckDuckGo titles
/// and snippets arrive with embedded newlines/indentation from the HTML.
fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `web_search` — read-only. Query the web; get ranked results back as text.
#[derive(Debug)]
pub struct WebSearchTool {
    provider: Arc<dyn WebSearchProvider>,
    default_max_results: usize,
    /// Telemetry label surfaced in the tool description so the model (and
    /// operators reading traces) know which backend is active.
    provider_name: &'static str,
    /// What actually serves searches, per `[web_search]` config — derived at
    /// factory time from the *resolved* provider (secret resolution included),
    /// so the description never claims a backend the runtime fell back from.
    backend_note: String,
}

impl WebSearchTool {
    /// Production constructor: the provider is chosen once from `[web_search]`
    /// config (`web_search_tools` factory) and held for the lifetime of the
    /// runtime generation. No per-call dispatch or secret re-resolution.
    pub fn new(provider: Arc<dyn WebSearchProvider>, default_max_results: usize) -> Self {
        let provider_name = provider.name();
        Self {
            provider,
            default_max_results,
            provider_name,
            backend_note: provider_name.to_string(),
        }
    }

    /// Constructor for the config factory: carries the effective-backend note
    /// (with its fallback warning) into the tool description.
    pub fn with_backend_note(
        provider: Arc<dyn WebSearchProvider>,
        backend_note: String,
        default_max_results: usize,
    ) -> Self {
        let provider_name = provider.name();
        Self {
            provider,
            default_max_results,
            provider_name,
            backend_note,
        }
    }
}

/// Typed params — lenient (optional fields default), mirroring `web_fetch`.
#[derive(Debug, Deserialize)]
struct WebSearchParams {
    query: String,
    #[serde(default)]
    max_results: Option<usize>,
}

#[async_trait]
impl Tool for WebSearchTool {
    fn name(&self) -> &str {
        "web_search"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            &format!(
                "Search public sources and return ranked titles, URLs, and snippets. Use web_fetch for the full page. Backend: {}.",
                self.backend_note
            ),
            json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Public search terms only; do not include private files, credentials, or other sensitive data."
                    },
                    "max_results": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_RESULTS_CAP,
                        "description": "Max results to return (1-10). Defaults to the config value."
                    }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        )
        .with_short_description("Search the web and return ranked results.")
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let params: WebSearchParams =
            serde_json::from_value(params).map_err(|e| invalid_params("web_search", &e))?;
        let query = params.query.trim();
        if query.is_empty() {
            return Err(Error::Tool(
                "web_search: `query` must not be empty".to_string(),
            ));
        }
        let max = params
            .max_results
            .unwrap_or(self.default_max_results)
            .clamp(MIN_RESULTS, MAX_RESULTS_CAP);

        if tools::web_approval_configured(&ctx, self.name()) {
            tools::require_operator_approval(
                &ctx,
                self.name(),
                self.provider_name,
                "sending a search query to the configured provider",
                None,
            )
            .await?;
        }
        let result = self.provider.search(query, max).await?;
        Ok(ToolResult {
            tool_name: self.name().to_string(),
            output: result.render(),
            error: None,
            data: Some(json!({ "provider": self.provider_name, "query": query })),
        })
    }
}

/// Runtime-generation factory: choose the provider once from `[web_search]`
/// config. The keyless free chain (DuckDuckGo + Keenable) is always
/// available; the key-bearing providers are armed when their `api_key_ref`
/// resolves (validated as a warning at config load when unset) and fall back
/// to the free chain when it does not, so the tool never hard-fails at
/// startup.
pub fn web_search_tools(config: Arc<config::Config>) -> Vec<Arc<dyn Tool>> {
    if !config.web_search.enabled {
        return Vec::new();
    }
    let (provider, backend_note) = resolve_provider(&config.web_search);
    let tool = WebSearchTool::with_backend_note(
        provider,
        backend_note,
        config.web_search.max_results as usize,
    );
    vec![Arc::new(tool)]
}

/// Map `[web_search]` config to a provider plus the backend note the tool
/// description carries. The keyless default is the free chain (DuckDuckGo's
/// html+lite surfaces, then Keenable's keyless index); `keenable` selects the
/// Keenable leg alone; key-bearing providers resolve their `api_key_ref`
/// through the standard secret machinery (`file:`/`env:`/`keyring:`) once at
/// runtime-construction time:
/// - key resolves → the real backend serves searches;
/// - `api_key_ref` unset, empty, or failing to resolve → warn loudly and fall
///   back to the free chain, with the fallback named in the note so the
///   model and operator both see what is actually running.
fn resolve_provider(cfg: &config::WebSearchConfig) -> (Arc<dyn WebSearchProvider>, String) {
    use config::WebSearchProviderKind as K;
    match cfg.provider {
        K::DuckDuckGo => (
            Arc::new(free_search_chain()),
            "duckduckgo → keenable (free keyless chain)".to_string(),
        ),
        K::Keenable => (Arc::new(KeenableProvider::new()), "keenable".to_string()),
        K::Tavily | K::Brave | K::Exa => {
            let kind_name = match cfg.provider {
                K::Tavily => "tavily",
                K::Brave => "brave",
                K::Exa => "exa",
                K::DuckDuckGo | K::Keenable => unreachable!("guarded by the outer match"),
            };
            match llm_providers::resolve_secret_ref(cfg.api_key_ref.as_deref()) {
                Ok(Some(key)) => {
                    let provider: Arc<dyn WebSearchProvider> = match cfg.provider {
                        K::Tavily => Arc::new(TavilyProvider::new(key)),
                        K::Brave => Arc::new(BraveProvider::new(key)),
                        K::Exa => Arc::new(ExaProvider::new(key)),
                        K::DuckDuckGo | K::Keenable => unreachable!("guarded by the outer match"),
                    };
                    let note = provider.name().to_string();
                    (provider, note)
                }
                outcome => {
                    let why = match outcome {
                        Ok(None) if cfg.api_key_ref.is_none() => {
                            "api_key_ref is not set".to_string()
                        }
                        Ok(None) => {
                            "api_key_ref resolves to nothing (unset env var, missing file entry, or absent keychain item)".to_string()
                        }
                        Err(error) => format!("api_key_ref failed to resolve: {error}"),
                        Ok(Some(_)) => unreachable!("the Some arm matched first"),
                    };
                    warn!(
                        provider = kind_name,
                        effective = "duckduckgo → keenable",
                        "web_search: {why} — falling back to the free search chain"
                    );
                    (
                        Arc::new(free_search_chain()),
                        format!("duckduckgo → keenable (fallback; {kind_name}: {why})"),
                    )
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
