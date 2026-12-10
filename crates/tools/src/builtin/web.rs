use super::*;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Rate-limit memory for `web_fetch`, keyed by host and shared by every
/// call in this process. Keyless public endpoints answer hammering with
/// 429/403, and the observed failure mode is the model re-issuing the same
/// fetch immediately and repeatedly — every re-send deepens the block and
/// burns a turn. Two defenses: the error text names the asked-for wait,
/// and a still-backoff-bound host fails fast locally without another
/// request. The map is process-global on purpose: a per-IP limit is
/// machine-wide reality, not per-session state. Entries expire at the
/// asked-for wait; writes prune expired entries and evict the
/// soonest-expiring hosts under the entry cap.
static RATE_LIMITED_HOSTS: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();

/// Upper bound on an honored `Retry-After`: a server asking for hours must
/// not pin an entry for the process lifetime (the error text still reports
/// what was asked).
const MAX_RATE_LIMIT_BACKOFF: Duration = Duration::from_secs(600);

/// Assumed wait when a rate-limit signal arrives with no `Retry-After`.
const DEFAULT_RATE_LIMIT_BACKOFF: Duration = Duration::from_secs(30);

/// Cap on remembered hosts so a long-lived process cannot grow the map
/// without bound.
const MAX_RATE_LIMITED_HOST_ENTRIES: usize = 512;
const MAX_FETCH_RESPONSE_BYTES: usize = 5_000_000;

#[derive(Debug, Clone)]
pub(crate) struct WebFetchTool;

#[derive(Debug, Deserialize)]
pub struct WebFetchParams {
    pub url: String,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub selector: Option<String>,
    #[serde(default)]
    pub max_chars: Option<usize>,
    #[serde(default)]
    pub headers: Option<std::collections::HashMap<String, String>>,
}

#[async_trait]
impl Tool for WebFetchTool {
    fn name(&self) -> &str {
        "web_fetch"
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            "web_fetch",
            include_str!("../../../../prompts/web-fetch-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "url": { "type": "string" },
                    "format": { "type": "string", "enum": ["text", "html", "json"], "default": "text" },
                    "selector": { "type": "string" },
                    "max_chars": { "type": "integer", "minimum": 1, "maximum": 100000, "default": 2000 },
                    "headers": { "type": "object", "additionalProperties": { "type": "string" } }
                },
                "required": ["url"]
            }),
        )
        .with_short_description("Fetch a web page and return its text.")
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let params: WebFetchParams =
            serde_json::from_value(params).map_err(|error| invalid_params("web_fetch", &error))?;
        let url = Url::parse(&params.url).map_err(|error| {
            Error::Tool(format!(
                "Invalid URL: {error} — include the scheme, e.g. https://example.com"
            ))
        })?;
        let allow_private = tool_allows_private_hosts(&ctx, self.name());
        validate_fetch_url(allow_private, self.name(), &url)?;
        let allowed_hosts = tool_config_map(&ctx, self.name())
            .and_then(|options| options.get("allowed_hosts"))
            .map(|value| serde_json::from_value::<Vec<String>>(value.clone()))
            .transpose()
            .map_err(|_| {
                Error::Tool("web_fetch allowed_hosts must be a list of exact host names".into())
            })?;
        if !fetch_host_allowed(&url, allowed_hosts.as_deref()) {
            return Err(Error::Tool(
                "web_fetch destination is not on the operator's host allowlist".into(),
            ));
        }

        // A host still inside a rate-limit wait is refused locally, before
        // any request: resending can only re-trigger the block.
        let host = host_key(&url);
        if let Some(remaining) = remaining_rate_limit_wait(&host) {
            return Err(Error::Tool(format!(
                "web_fetch: {host} is rate limiting us — its requested wait still has {}s \
                 left. Retrying now can only re-trigger the block; wait it out or fetch \
                 another host/source (`web_search`) in the meantime.",
                remaining.as_secs().max(1)
            )));
        }

        let has_headers = params
            .headers
            .as_ref()
            .is_some_and(|headers| !headers.is_empty());
        let needs_approval =
            has_headers || allow_private || web_approval_configured(&ctx, self.name());
        if needs_approval {
            require_operator_approval(
                &ctx,
                self.name(),
                &url.origin().ascii_serialization(),
                "sending a web request (including its URL and any supplied headers)",
                None,
            )
            .await?;
        }
        let client =
            http_client_allowing(self.name(), allow_private, needs_approval, allowed_hosts)?;
        let max_chars = params.max_chars.unwrap_or(2_000).clamp(1, 100_000);
        let format = params.format.as_deref().unwrap_or("text");
        let mut request = client.get(url.as_str());
        if let Some(headers) = &params.headers {
            for (key, value) in headers {
                request = request.header(key, value);
            }
        }
        let mut response = request.send().await.map_err(|error| {
            Error::Tool(format!(
                "HTTP request failed for {url}: {error} — a connection-level failure, not \
                 an HTTP status: the host may be unreachable or blocking us. Check the URL \
                 and retry at most once; if it fails again, move on to another source"
            ))
        })?;
        let status = response.status();
        if !status.is_success() {
            return Err(Error::Tool(fetch_failure_message(
                status,
                response.headers(),
                &host,
                &params.url,
            )));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| Error::Tool(format!("Failed to read response: {error}")))?
        {
            if chunk.len() > MAX_FETCH_RESPONSE_BYTES.saturating_sub(bytes.len()) {
                return Err(Error::Tool(
                    "web_fetch response exceeds the 5 MB body limit".into(),
                ));
            }
            bytes.extend_from_slice(&chunk);
        }
        let body = String::from_utf8_lossy(&bytes).into_owned();
        let output = match format {
            "json" => {
                let value: JsonValue = serde_json::from_str(&body).map_err(|_| {
                    Error::Tool(
                        "Response is not valid JSON — re-fetch with format `text` \
                         (or `html`) to inspect the raw body"
                            .to_string(),
                    )
                })?;
                serde_json::to_string_pretty(&value)
                    .map_err(|error| Error::Tool(format!("JSON formatting failed: {error}")))?
            }
            "html" => body,
            "text" => match &params.selector {
                Some(selector) => {
                    let document = Html::parse_document(&body);
                    let selector = Selector::parse(selector)
                        .map_err(|error| Error::Tool(format!("Invalid CSS selector: {error}")))?;
                    document
                        .select(&selector)
                        .map(|element| element.text().collect::<Vec<_>>().join(" "))
                        .map(|text| collapse_whitespace(&text))
                        .filter(|text| !text.is_empty())
                        .collect::<Vec<_>>()
                        .join("\n\n")
                }
                None => html_to_clean_text(&body),
            },
            other => {
                return Err(Error::Tool(format!(
                    "Unsupported web_fetch format '{other}' — supported formats: \
                     text, html, json"
                )))
            }
        };

        Ok(ToolResult {
            tool_name: self.name().to_string(),
            output: truncate_chars(output, max_chars),
            error: None,
            data: None,
        })
    }
}

/// The model-visible failure message for a non-2xx `web_fetch` answer, plus
/// the bookkeeping that makes the next call smarter. A rate-limit signal —
/// 429 outright, or a GitHub-style 403 with the `x-ratelimit-remaining`
/// budget at zero — records a per-host backoff, and so does any status that
/// carries an explicit `Retry-After`. The message states the asked-for wait
/// with a stop-after-one-retry steer. Everything else keeps the plain
/// 4xx/5xx split.
fn fetch_failure_message(
    status: reqwest::StatusCode,
    headers: &reqwest::header::HeaderMap,
    host: &str,
    url: &str,
) -> String {
    let retry_after = headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| retry_after_wait(value, chrono::Utc::now()));
    let rate_limited = status_reports_rate_limit(
        status,
        headers
            .get("x-ratelimit-remaining")
            .and_then(|value| value.to_str().ok()),
    );
    if rate_limited {
        let asked = retry_after.unwrap_or(DEFAULT_RATE_LIMIT_BACKOFF);
        record_rate_limit_backoff(host, asked);
        return match retry_after {
            Some(wait) => format!(
                "HTTP {status} for {url} — rate limited: the host asked for a {}s wait \
                 (Retry-After). Never retry before it elapses — earlier retries extend the \
                 block — and retry this URL at most once, then switch to `web_search` or a \
                 different source",
                wait.as_secs()
            ),
            None => format!(
                "HTTP {status} for {url} — rate limited. No Retry-After was given: wait at \
                 least {}s before a retry, retry this URL at most once, then switch to \
                 `web_search` or a different source. Retrying sooner extends the block",
                DEFAULT_RATE_LIMIT_BACKOFF.as_secs()
            ),
        };
    }
    if let Some(wait) = retry_after {
        record_rate_limit_backoff(host, wait);
        return format!(
            "HTTP {status} for {url} — server error; the host asked for a {}s wait \
             (Retry-After) before retrying",
            wait.as_secs()
        );
    }
    http_failure_message(status, url)
}

/// Whether the answer says "rate limited" rather than "the request is
/// wrong": 429 outright, or a 403 where `x-ratelimit-remaining` reports the
/// budget exhausted. A plain 403 stays a client error — that shape usually
/// means permission, and the fix is the request, not a wait.
fn status_reports_rate_limit(
    status: reqwest::StatusCode,
    ratelimit_remaining: Option<&str>,
) -> bool {
    status == reqwest::StatusCode::TOO_MANY_REQUESTS
        || (status == reqwest::StatusCode::FORBIDDEN
            && ratelimit_remaining.map(str::trim) == Some("0"))
}

/// The wait a `Retry-After` value asks for: delta-seconds or an HTTP-date,
/// clamped to [`MAX_RATE_LIMIT_BACKOFF`]. A date in the past asks for no
/// wait; an unparsable value is treated as absent.
fn retry_after_wait(value: &str, now: chrono::DateTime<chrono::Utc>) -> Option<Duration> {
    let value = value.trim();
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(Duration::from_secs(
            seconds.min(MAX_RATE_LIMIT_BACKOFF.as_secs()),
        ));
    }
    let asked_for = chrono::DateTime::parse_from_rfc2822(value).ok()?;
    let wait = asked_for.signed_duration_since(now);
    if wait <= chrono::Duration::zero() {
        return None;
    }
    Some(Duration::from_secs(
        wait.num_seconds()
            .clamp(1, MAX_RATE_LIMIT_BACKOFF.as_secs() as i64) as u64,
    ))
}

/// The model-visible `web_fetch` HTTP failure message for the residual
/// statuses (no rate-limit signal, no `Retry-After`). The 4xx/5xx split is
/// the steer: a client error means the request — usually the URL — is
/// wrong, so retrying it unchanged cannot succeed; a server error means a
/// later retry may.
fn http_failure_message(status: reqwest::StatusCode, url: &str) -> String {
    if status.is_client_error() {
        format!("HTTP {status} for {url} — client error: the request (usually the URL) is wrong; fix it before retrying")
    } else {
        format!("HTTP {status} for {url} — server error; retrying later may help")
    }
}

/// The map key for a fetch: the URL's host. HTTP(S) URLs always carry one,
/// so the empty default is unreachable in practice.
fn host_key(url: &Url) -> String {
    url.host_str().unwrap_or_default().to_string()
}

/// Remember `host` as backing off for `wait` from now.
fn record_rate_limit_backoff(host: &str, wait: Duration) {
    let mut entries = backoff_entries();
    record_host_backoff(&mut entries, host, Instant::now() + wait);
}

/// The wait still owed on `host`'s backoff, if any.
fn remaining_rate_limit_wait(host: &str) -> Option<Duration> {
    let entries = backoff_entries();
    host_backoff_remaining(&entries, host, Instant::now())
}

/// The shared process-global backoff map. A poisoned lock still yields its
/// map: losing backoff state to a panic in another thread must not lose the
/// guardrail.
fn backoff_entries() -> std::sync::MutexGuard<'static, HashMap<String, Instant>> {
    RATE_LIMITED_HOSTS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Insert-or-refresh one host's backoff, pruning expired entries first and
/// evicting the soonest-expiring hosts under the entry cap.
fn record_host_backoff(entries: &mut HashMap<String, Instant>, host: &str, until: Instant) {
    let now = Instant::now();
    entries.retain(|_, entry_until| *entry_until > now);
    if entries.len() >= MAX_RATE_LIMITED_HOST_ENTRIES {
        let mut by_expiry: Vec<(Instant, String)> = entries
            .iter()
            .map(|(entry_host, at)| (*at, entry_host.clone()))
            .collect();
        by_expiry.sort();
        let excess = entries.len() + 1 - MAX_RATE_LIMITED_HOST_ENTRIES;
        for (_, evicted_host) in by_expiry.into_iter().take(excess) {
            entries.remove(&evicted_host);
        }
    }
    entries.insert(host.to_string(), until);
}

/// The remaining wait on `host`'s backoff as of `now`, `None` once it has
/// expired.
fn host_backoff_remaining(
    entries: &HashMap<String, Instant>,
    host: &str,
    now: Instant,
) -> Option<Duration> {
    entries
        .get(host)
        .filter(|until| **until > now)
        .map(|until| *until - now)
}

#[cfg(test)]
mod tests {
    use super::super::tests::test_ctx_with_config;
    use super::*;

    #[test]
    fn client_error_steers_to_fixing_the_url() {
        let message = http_failure_message(
            reqwest::StatusCode::BAD_REQUEST,
            "https://cdn.jsdelivr.net/gh/three@0.186.1/build/three.js",
        );
        assert!(message.starts_with("HTTP 400 Bad Request for "));
        assert!(message.contains("client error"));
        assert!(message.contains("fix it before retrying"));
    }

    #[test]
    fn server_error_steers_to_retrying_later() {
        let message =
            http_failure_message(reqwest::StatusCode::BAD_GATEWAY, "https://example.com/x");
        assert!(message.starts_with("HTTP 502 Bad Gateway for "));
        assert!(message.contains("server error"));
        assert!(message.contains("retrying later may help"));
    }

    #[test]
    fn retry_after_delta_seconds_parses() {
        let now = chrono::Utc::now();
        assert_eq!(retry_after_wait("120", now), Some(Duration::from_secs(120)));
    }

    #[test]
    fn retry_after_oversized_ask_is_clamped() {
        let now = chrono::Utc::now();
        assert_eq!(
            retry_after_wait("999999", now),
            Some(MAX_RATE_LIMIT_BACKOFF)
        );
    }

    #[test]
    fn retry_after_http_date_parses_and_past_date_is_no_wait() {
        let now = chrono::Utc::now();
        let future = (now + chrono::Duration::seconds(45)).to_rfc2822();
        let wait = retry_after_wait(&future, now).expect("a future date is a wait");
        assert!(wait > Duration::from_secs(40) && wait <= Duration::from_secs(45));
        let past = (now - chrono::Duration::seconds(45)).to_rfc2822();
        assert_eq!(retry_after_wait(&past, now), None);
    }

    #[test]
    fn retry_after_garbage_is_absent() {
        assert_eq!(retry_after_wait("soon", chrono::Utc::now()), None);
    }

    #[test]
    fn too_many_requests_is_a_rate_limit_regardless_of_headers() {
        assert!(status_reports_rate_limit(
            reqwest::StatusCode::TOO_MANY_REQUESTS,
            None
        ));
    }

    #[test]
    fn forbidden_with_exhausted_ratelimit_budget_is_a_rate_limit() {
        assert!(status_reports_rate_limit(
            reqwest::StatusCode::FORBIDDEN,
            Some("0")
        ));
    }

    #[test]
    fn plain_forbidden_is_a_client_error_not_a_rate_limit() {
        assert!(!status_reports_rate_limit(
            reqwest::StatusCode::FORBIDDEN,
            None
        ));
        assert!(!status_reports_rate_limit(
            reqwest::StatusCode::FORBIDDEN,
            Some("42")
        ));
    }

    #[test]
    fn rate_limit_message_names_the_wait_and_the_fallback() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::RETRY_AFTER,
            reqwest::header::HeaderValue::from_static("45"),
        );
        let message = fetch_failure_message(
            reqwest::StatusCode::TOO_MANY_REQUESTS,
            &headers,
            "example.com",
            "https://example.com/page",
        );
        assert!(message.contains("HTTP 429 Too Many Requests"), "{message}");
        assert!(message.contains("rate limited"), "{message}");
        assert!(message.contains("45s"), "{message}");
        assert!(message.contains("Retry-After"), "{message}");
        assert!(message.contains("at most once"), "{message}");
        assert!(message.contains("web_search"), "{message}");
    }

    #[test]
    fn rate_limit_message_without_retry_after_names_a_default_wait() {
        let message = fetch_failure_message(
            reqwest::StatusCode::TOO_MANY_REQUESTS,
            &reqwest::header::HeaderMap::new(),
            "example.com",
            "https://example.com/page",
        );
        assert!(message.contains("at least 30s"), "{message}");
        assert!(message.contains("web_search"), "{message}");
    }

    #[test]
    fn server_error_with_retry_after_names_the_asked_wait() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::RETRY_AFTER,
            reqwest::header::HeaderValue::from_static("90"),
        );
        let message = fetch_failure_message(
            reqwest::StatusCode::SERVICE_UNAVAILABLE,
            &headers,
            "example.com",
            "https://example.com/page",
        );
        assert!(
            message.contains("HTTP 503 Service Unavailable"),
            "{message}"
        );
        assert!(message.contains("90s"), "{message}");
        assert!(message.contains("Retry-After"), "{message}");
    }

    #[test]
    fn server_error_without_retry_after_keeps_the_plain_split() {
        let message = fetch_failure_message(
            reqwest::StatusCode::BAD_GATEWAY,
            &reqwest::header::HeaderMap::new(),
            "example.com",
            "https://example.com/page",
        );
        assert!(message.contains("retrying later may help"), "{message}");
    }

    #[test]
    fn a_recorded_host_reports_remaining_wait_then_expires() {
        let mut entries = HashMap::new();
        let now = Instant::now();
        record_host_backoff(&mut entries, "a.test", now + Duration::from_secs(45));
        let remaining = host_backoff_remaining(&entries, "a.test", now).expect("live backoff");
        assert!(remaining > Duration::from_secs(40) && remaining <= Duration::from_secs(45));
        assert_eq!(
            host_backoff_remaining(&entries, "a.test", now + Duration::from_secs(46)),
            None
        );
    }

    #[test]
    fn backoff_writes_prune_expired_and_stay_bounded() {
        let mut entries = HashMap::new();
        let now = Instant::now();
        for index in 0..MAX_RATE_LIMITED_HOST_ENTRIES {
            record_host_backoff(
                &mut entries,
                &format!("host{index}.test"),
                now + Duration::from_secs(600),
            );
        }
        record_host_backoff(
            &mut entries,
            "one-more.test",
            now + Duration::from_secs(600),
        );
        assert_eq!(entries.len(), MAX_RATE_LIMITED_HOST_ENTRIES);
        assert!(entries.contains_key("one-more.test"));
        assert!(!entries.contains_key("host0.test"));
        for until in entries.values_mut() {
            *until = now;
        }
        record_host_backoff(&mut entries, "fresh.test", now + Duration::from_secs(1));
        assert_eq!(entries.len(), 1);
        assert!(entries.contains_key("fresh.test"));
    }

    #[tokio::test]
    async fn custom_headers_and_private_fetches_require_consent_in_full_access() {
        let mut config = config::Config::default();
        config
            .tools
            .overrides
            .entry("web_fetch".into())
            .or_default()
            .insert("allow_private_hosts".into(), serde_json::json!(true));
        let root = tempfile::tempdir().unwrap();
        let mut ctx = test_ctx_with_config(root.path().to_path_buf(), config);
        ctx.approval_policy_override = Some(config::ApprovalPolicy::Unattended);
        ctx.sandbox_mode_override = Some(config::SandboxMode::FullAccess);
        let mut public_ctx = ctx.clone();
        Arc::make_mut(&mut public_ctx.config)
            .tools
            .overrides
            .clear();
        for (ctx, args) in [
            (ctx, serde_json::json!({"url": "http://127.0.0.2:9/"})),
            (
                public_ctx,
                serde_json::json!({"url": "https://example.test/", "headers": {"x-fixture": "test"}}),
            ),
        ] {
            let error = WebFetchTool.execute(ctx, args).await.unwrap_err();
            assert!(
                error.to_string().contains("one-time operator approval"),
                "{error}"
            );
        }
    }

    #[tokio::test]
    async fn a_host_inside_its_rate_limit_wait_fails_fast_without_a_request() {
        let mut config = config::Config::default();
        let mut flags = std::collections::HashMap::new();
        flags.insert("allow_private_hosts".to_string(), serde_json::json!(true));
        config
            .tools
            .overrides
            .insert("web_fetch".to_string(), flags);
        let ctx = test_ctx_with_config(std::path::PathBuf::from("/tmp"), config);
        record_rate_limit_backoff("127.0.0.1", Duration::from_secs(60));
        let result = WebFetchTool
            .execute(
                ctx,
                serde_json::json!({ "url": "http://127.0.0.1:9/rate-limited" }),
            )
            .await;
        let error = result.expect_err("a backoff-bound host must fail fast");
        let message = error.to_string();
        assert!(
            message.contains("127.0.0.1 is rate limiting us"),
            "{message}"
        );
        assert!(message.contains("web_search"), "{message}");
        // Leave the process-global map as this test found it.
        backoff_entries().remove("127.0.0.1");
    }
}
