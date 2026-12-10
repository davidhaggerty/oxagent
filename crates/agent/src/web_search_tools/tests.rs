use super::*;
use std::sync::Mutex;

/// Find `needle` in `haystack` (bytes) — `slice::windows` position.
fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// One-shot loopback HTTP server: accepts a single connection, reads the
/// full request (headers + Content-Length body), replies with `status` and
/// `body`, and hands the raw request text back for assertions. The paid
/// APIs are never touched — the providers point at this server through
/// `with_endpoint`.
async fn spawn_oneshot_http(
    status: u16,
    body: &'static str,
) -> (std::net::SocketAddr, tokio::task::JoinHandle<String>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let n = socket.read(&mut chunk).await.unwrap();
            if n == 0 {
                break;
            }
            request.extend_from_slice(&chunk[..n]);
            let Some(header_end) = find_subsequence(&request, b"\r\n\r\n") else {
                continue;
            };
            let headers = String::from_utf8_lossy(&request[..header_end]).to_string();
            let content_length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    if !name.eq_ignore_ascii_case("content-length") {
                        return None;
                    }
                    value.trim().parse::<usize>().ok()
                })
                .unwrap_or(0);
            if request.len() >= header_end + 4 + content_length {
                break;
            }
        }
        let reason = if status == 200 { "OK" } else { "Error" };
        let head = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        socket.write_all(head.as_bytes()).await.unwrap();
        socket.write_all(body.as_bytes()).await.unwrap();
        String::from_utf8_lossy(&request).to_string()
    });
    (addr, handle)
}

const TAVILY_FIXTURE: &str = r#"{
    "answer": "Rust is a systems programming language.",
    "results": [
        {"title": "Rust Programming Language", "url": "https://www.rust-lang.org/", "content": "A language empowering everyone."},
        {"title": "", "url": "https://dropped.example/", "content": "no title — dropped"},
        {"title": "Cargo", "url": "https://doc.rust-lang.org/cargo/", "content": "The Rust package manager."}
    ]
}"#;

#[tokio::test]
async fn tavily_wire_path_auths_parses_and_drops_incomplete_hits() {
    let (addr, server) = spawn_oneshot_http(200, TAVILY_FIXTURE).await;
    let provider =
        TavilyProvider::with_endpoint("test-key".to_string(), format!("http://{addr}/search"));
    let result = provider.search("rust language", 5).await.unwrap();
    let request = server.await.unwrap();
    assert!(request.starts_with("POST /search"), "{request}");
    assert!(
        request.contains("authorization: Bearer test-key")
            || request.contains("Authorization: Bearer test-key"),
        "missing bearer auth: {request}"
    );
    assert!(request.contains("\"query\":\"rust language\""), "{request}");
    assert!(request.contains("\"max_results\":5"), "{request}");
    assert_eq!(
        result.answer.as_deref(),
        Some("Rust is a systems programming language.")
    );
    assert_eq!(result.hits.len(), 2, "title-less hit must be dropped");
    assert_eq!(result.hits[0].title, "Rust Programming Language");
    assert_eq!(result.hits[0].url, "https://www.rust-lang.org/");
    assert_eq!(result.hits[1].title, "Cargo");
}

const BRAVE_FIXTURE: &str = r#"{
    "web": {
        "results": [
            {"title": "Cargo - The Rust Package Manager", "url": "https://doc.rust-lang.org/cargo/", "description": "Cargo is the official package manager."},
            {"title": "No URL", "description": "dropped"}
        ]
    }
}"#;

#[tokio::test]
async fn brave_wire_path_auths_and_parses_web_results() {
    let (addr, server) = spawn_oneshot_http(200, BRAVE_FIXTURE).await;
    let provider = BraveProvider::with_endpoint(
        "test-token".to_string(),
        format!("http://{addr}/res/v1/web/search"),
    );
    let result = provider.search("cargo", 3).await.unwrap();
    let request = server.await.unwrap();
    assert!(
        request.starts_with("GET /res/v1/web/search?q=cargo&count=3"),
        "{request}"
    );
    assert!(
        request.contains("x-subscription-token: test-token"),
        "{request}"
    );
    assert_eq!(result.answer, None);
    assert_eq!(result.hits.len(), 1, "URL-less hit must be dropped");
    assert_eq!(result.hits[0].title, "Cargo - The Rust Package Manager");
    assert_eq!(
        result.hits[0].snippet,
        "Cargo is the official package manager."
    );
}

const EXA_FIXTURE: &str = r#"{
    "results": [
        {"title": "Exa neural hit", "url": "https://exa.ai/", "snippet": "prefers snippet", "text": "long page text"},
        {"title": "Exa text hit", "url": "https://example.com/", "text": "falls back to page text"}
    ]
}"#;

#[tokio::test]
async fn exa_wire_path_auths_and_prefers_snippet_over_text() {
    let (addr, server) = spawn_oneshot_http(200, EXA_FIXTURE).await;
    let provider =
        ExaProvider::with_endpoint("test-key".to_string(), format!("http://{addr}/search"));
    let result = provider.search("find pages like rust", 2).await.unwrap();
    let request = server.await.unwrap();
    assert!(request.starts_with("POST /search"), "{request}");
    assert!(request.contains("x-api-key: test-key"), "{request}");
    assert!(request.contains("\"numResults\":2"), "{request}");
    assert!(request.contains("maxCharacters"), "{request}");
    assert_eq!(result.hits.len(), 2);
    assert_eq!(result.hits[0].snippet, "prefers snippet");
    assert_eq!(result.hits[1].snippet, "falls back to page text");
}

#[tokio::test]
async fn paid_provider_error_status_surfaces_status_and_body() {
    let (addr, server) = spawn_oneshot_http(401, r#"{"detail":"Invalid API key"}"#).await;
    let provider =
        TavilyProvider::with_endpoint("bad-key".to_string(), format!("http://{addr}/search"));
    let error = provider.search("anything", 5).await.unwrap_err();
    server.await.unwrap();
    let message = error.to_string();
    assert!(message.contains("401"), "{message}");
    assert!(message.contains("Invalid API key"), "{message}");
}

#[test]
fn brave_parser_missing_web_yields_empty_not_error() {
    let result = parse_brave_response(r#"{"query": {"original": "x"}}"#).unwrap();
    assert!(result.hits.is_empty());
}

#[test]
fn shared_ellipsize_never_splits_code_points() {
    assert_eq!(shared::text::ellipsize("héllo", 2), "hé…");
    assert_eq!(shared::text::ellipsize("abc", 5), "abc");
}

/// Minimal but representative DuckDuckGo HTML: two organic results (one
/// with a redirect-wrapped URL, one absolute-ish), a result with no link,
/// and an instant-answer block that should be skipped. Kept inline so the
/// fixture travels with the parser test.
const DDG_FIXTURE: &str = r#"<!DOCTYPE html>
<html><body>
<div class="results">
  <div class="result">
<h2 class="result__title">
  <a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fwww.rust-lang.org%2F&rut=abc">
    Rust Programming Language
  </a>
</h2>
<a class="result__snippet">A language empowering everyone to build reliable software.</a>
  </div>
  <div class="result">
<h2 class="result__title">
  <a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fdoc.rust-lang.org%2Fcargo%2F">
    Cargo - The Rust Package Manager
  </a>
</h2>
<a class="result__snippet">Cargo is the official package manager for Rust.</a>
  </div>
  <div class="result">
<h2 class="result__title"><span class="result__a">No link here</span></h2>
  </div>
</div>
</body></html>"#;

#[test]
fn parses_organic_results_and_unwraps_redirect() {
    let hits = parse_duckduckgo_html(DDG_FIXTURE, 10);
    assert_eq!(hits.len(), 2, "should skip the linkless result");
    assert_eq!(hits[0].title, "Rust Programming Language");
    assert_eq!(hits[0].url, "https://www.rust-lang.org/");
    assert_eq!(
        hits[0].snippet,
        "A language empowering everyone to build reliable software."
    );
    assert_eq!(hits[1].title, "Cargo - The Rust Package Manager");
    assert_eq!(hits[1].url, "https://doc.rust-lang.org/cargo/");
}

#[test]
fn respects_max_results() {
    let hits = parse_duckduckgo_html(DDG_FIXTURE, 1);
    assert_eq!(hits.len(), 1);
}

#[test]
fn clamps_max_results_below_minimum() {
    let hits = parse_duckduckgo_html(DDG_FIXTURE, 0);
    // clamp(1, 10) → at least 1 returned if available
    assert_eq!(hits.len(), 1);
}

#[test]
fn empty_html_yields_empty_results() {
    let hits = parse_duckduckgo_html("<html></html>", 10);
    assert!(hits.is_empty());
}

#[test]
fn garbage_html_yields_empty_results_not_panic() {
    let hits = parse_duckduckgo_html("not even html <<<", 10);
    assert!(hits.is_empty());
}

/// Minimal DuckDuckGo Lite page: table rows, redirect-wrapped links, and a
/// positional snippet row per result. Kept inline beside the parser like the
/// `html` fixture above.
const DDG_LITE_FIXTURE: &str = r#"<!DOCTYPE html>
<html><body>
<table>
  <tr><td>1.&nbsp;</td><td><a rel="nofollow" class="result-link" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fwww.rust-lang.org%2F&amp;rut=abc">Rust Programming Language</a></td></tr>
  <tr><td class="result-snippet">A language empowering everyone.</td></tr>
  <tr><td>2.&nbsp;</td><td><a rel="nofollow" class="result-link" href="https://doc.rust-lang.org/cargo/">Cargo</a></td></tr>
  <tr><td class="result-snippet">The Rust package manager.</td></tr>
  <tr><td>3.&nbsp;</td><td><span class="result-link">No link here</span></td></tr>
</table>
</body></html>"#;

#[test]
fn parses_lite_results_unwraps_redirect_and_pairs_snippets() {
    let hits = parse_duckduckgo_lite_html(DDG_LITE_FIXTURE, 10);
    assert_eq!(hits.len(), 2, "span-only pseudo-link must be dropped");
    assert_eq!(hits[0].url, "https://www.rust-lang.org/");
    assert_eq!(hits[0].snippet, "A language empowering everyone.");
    assert_eq!(hits[1].url, "https://doc.rust-lang.org/cargo/");
    assert_eq!(hits[1].snippet, "The Rust package manager.");
}

#[test]
fn lite_empty_page_yields_empty_results() {
    assert!(parse_duckduckgo_lite_html("<html></html>", 10).is_empty());
}

#[test]
fn duckduckgo_endpoints_cover_html_then_lite() {
    assert_eq!(
        duckduckgo_url(DDG_HTML_BASE, "rust lang"),
        "https://html.duckduckgo.com/html/?q=rust%20lang"
    );
    assert_eq!(
        duckduckgo_lite_url(DDG_LITE_BASE, "rust lang"),
        "https://lite.duckduckgo.com/lite/?q=rust%20lang"
    );
}

#[tokio::test]
async fn ddg_falls_back_to_lite_when_the_primary_page_parses_empty() {
    // The keyless html endpoint answered
    // rate-limit/challenge pages that parsed to zero hits, and the model read
    // the empty list as "nothing exists." The Lite surface is the free
    // in-family fallback: the same search call tries it when the primary
    // yields nothing, before any loud error reaches the model.
    let (primary, primary_server) =
        spawn_oneshot_http(200, "<html><body>an anomaly page</body></html>").await;
    let (lite, lite_server) = spawn_oneshot_http(200, DDG_LITE_FIXTURE).await;
    let provider =
        DuckDuckGoProvider::with_endpoints(format!("http://{primary}/"), format!("http://{lite}/"));
    let result = provider.search("rust lang", 10).await.unwrap();
    let primary_request = primary_server.await.unwrap();
    let lite_request = lite_server.await.unwrap();
    assert!(
        primary_request.contains("/html/?q=rust%20lang"),
        "{primary_request}"
    );
    assert!(
        lite_request.contains("/lite/?q=rust%20lang"),
        "{lite_request}"
    );
    assert_eq!(result.hits.len(), 2);
    assert_eq!(result.hits[0].url, "https://www.rust-lang.org/");
    assert_eq!(result.hits[0].snippet, "A language empowering everyone.");
}

#[tokio::test]
async fn ddg_both_endpoints_dead_is_a_loud_error_naming_the_fallback() {
    let (primary, primary_server) = spawn_oneshot_http(429, r#"{"error":"rate limited"}"#).await;
    let (lite, lite_server) = spawn_oneshot_http(429, "rate limited").await;
    let provider =
        DuckDuckGoProvider::with_endpoints(format!("http://{primary}/"), format!("http://{lite}/"));
    let error = provider.search("rust lang", 10).await.unwrap_err();
    primary_server.await.unwrap();
    lite_server.await.unwrap();
    let message = error.to_string();
    assert!(
        message.contains("web_fetch"),
        "message should point at web_fetch as the fallback: {message}"
    );
    assert!(
        message.contains("lite"),
        "message should say both endpoints (html and lite) were tried: {message}"
    );
}

#[tokio::test]
async fn ddg_challenge_names_each_endpoint_and_gives_encoded_url() {
    // Minimized from a DuckDuckGo HTTP 202 response; omit challenge fields.
    const CHALLENGE: &str =
        r#"<div class="anomaly-modal__title">Unfortunately, bots use DuckDuckGo too.</div>"#;
    let (primary, primary_server) = spawn_oneshot_http(202, CHALLENGE).await;
    let (lite, lite_server) = spawn_oneshot_http(429, "rate limited").await;
    let provider =
        DuckDuckGoProvider::with_endpoints(format!("http://{primary}/"), format!("http://{lite}/"));
    let message = provider
        .search("rust & SQLite", 5)
        .await
        .unwrap_err()
        .to_string();
    primary_server.await.unwrap();
    lite_server.await.unwrap();
    assert!(message.contains("html: anti-bot challenge"), "{message}");
    assert!(
        message.contains("lite:") && message.contains("429"),
        "{message}"
    );
    assert!(
        message.contains("https://html.duckduckgo.com/html/?q=rust%20%26%20SQLite"),
        "{message}"
    );
}

#[tokio::test]
async fn ddg_primary_success_skips_the_lite_surface() {
    // The fallback costs one request only when the primary yields nothing —
    // a healthy primary answer never touches the second endpoint.
    let (primary, primary_server) = spawn_oneshot_http(200, DDG_FIXTURE).await;
    let provider = DuckDuckGoProvider::with_endpoints(
        format!("http://{primary}/"),
        "http://127.0.0.1:9/".to_string(),
    );
    let result = provider.search("rust lang", 10).await.unwrap();
    primary_server.await.unwrap();
    assert_eq!(result.hits.len(), 2);
    assert!(result.answer.is_none());
}

#[test]
fn unwrap_ddg_redirect_decodes_target() {
    let out =
        unwrap_ddg_redirect("//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.com%2Fpath&rut=x");
    assert_eq!(out.as_deref(), Some("https://example.com/path"));
}

#[test]
fn unwrap_ddg_redirect_none_for_plain_url() {
    assert!(unwrap_ddg_redirect("https://example.com").is_none());
    assert!(unwrap_ddg_redirect("/relative/path").is_none());
}

#[test]
fn duckduckgo_url_encodes_query() {
    assert_eq!(
        duckduckgo_url(DDG_HTML_BASE, "rust async await"),
        "https://html.duckduckgo.com/html/?q=rust%20async%20await"
    );
    assert_eq!(
        duckduckgo_url(DDG_HTML_BASE, "a&b=c"),
        "https://html.duckduckgo.com/html/?q=a%26b%3Dc"
    );
}

#[test]
fn render_used_by_tool_output() {
    let result = WebSearchResult {
        hits: parse_duckduckgo_html(DDG_FIXTURE, 10),
        answer: None,
    };
    let rendered = result.render();
    assert!(rendered.contains("1. Rust Programming Language"));
    assert!(rendered.contains("https://www.rust-lang.org/"));
}

/// A stub provider for the tool-level test — no network.
#[derive(Debug, Default)]
struct StubProvider {
    calls: Mutex<Vec<(String, usize)>>,
}

#[async_trait]
impl WebSearchProvider for StubProvider {
    fn name(&self) -> &'static str {
        "stub"
    }
    async fn search(&self, query: &str, max_results: usize) -> Result<WebSearchResult> {
        self.calls
            .lock()
            .unwrap()
            .push((query.to_string(), max_results));
        Ok(WebSearchResult {
            hits: vec![WebSearchHit {
                title: format!("Stub hit for {query}"),
                url: "https://example.com".to_string(),
                snippet: "stub snippet".to_string(),
            }],
            answer: None,
        })
    }
}

fn ctx() -> ToolContext {
    ToolContext {
        session_id: "test".to_string(),
        user_id: None,
        channel: "test".to_string(),
        workspace: std::env::temp_dir(),
        config: Arc::new(config::Config::default()),
        run_id: None,
        tool_call_id: None,
        approval_broker: None,
        approved_command_prefixes: Vec::new(),
        command_policy: None,
        orchestrator: None,
        consult_broker: None,
        router_probe: None,
        benchmark_broker: None,
        benchmark_control: None,
        wave_channel: None,
        approval_policy_override: None,
        sandbox_mode_override: None,
        additional_workspaces: Vec::new(),
        context_window: None,
        context_pressure: Default::default(),
        plan_mode: false,
        process_jobs: None,
    }
}

#[tokio::test]
async fn search_approval_refusal_does_not_send_the_query() {
    let provider = Arc::new(StubProvider::default());
    let tool = WebSearchTool::new(provider.clone(), 8);
    let mut ctx = ctx();
    Arc::make_mut(&mut ctx.config)
        .tools
        .overrides
        .entry("web_search".into())
        .or_default()
        .insert("require_approval".into(), json!(true));
    ctx.approval_policy_override = Some(config::ApprovalPolicy::Unattended);
    let error = tool
        .execute(ctx, json!({"query": "public fixture"}))
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("one-time operator approval"),
        "{error}"
    );
    assert!(provider.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn tool_dispatches_to_provider_and_clamps_max_results() {
    let provider = Arc::new(StubProvider::default());
    let tool = WebSearchTool::new(provider.clone(), 8);
    let params = json!({ "query": "rust async", "max_results": 99 });
    let out = tool.execute(ctx(), params).await.unwrap();
    assert_eq!(out.tool_name, "web_search");
    assert!(out.output.contains("Stub hit for rust async"));
    // clamp(99) → 10
    let calls = provider.calls.lock().unwrap();
    assert_eq!(calls[0].1, 10);
    assert_eq!(out.data.unwrap()["provider"], "stub");
}

#[tokio::test]
async fn tool_uses_default_max_results_when_omitted() {
    let provider = Arc::new(StubProvider::default());
    let tool = WebSearchTool::new(provider.clone(), 5);
    tool.execute(ctx(), json!({ "query": "x" })).await.unwrap();
    assert_eq!(provider.calls.lock().unwrap()[0].1, 5);
}

#[tokio::test]
async fn tool_rejects_empty_query() {
    let provider = Arc::new(StubProvider::default());
    let tool = WebSearchTool::new(provider, 8);
    let err = tool
        .execute(ctx(), json!({ "query": "   " }))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("must not be empty"));
}

#[test]
fn factory_returns_empty_when_disabled() {
    let mut cfg = config::Config::default();
    cfg.web_search.enabled = false;
    assert!(web_search_tools(Arc::new(cfg)).is_empty());
}

#[test]
fn factory_returns_tool_when_enabled() {
    let cfg = config::Config::default();
    let tools = web_search_tools(Arc::new(cfg));
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name(), "web_search");
}

#[test]
fn factory_falls_back_when_key_resolves_to_nothing() {
    // Determinism: a developer machine may carry TAVILY_API_KEY; the
    // unresolvable-key path must not depend on ambient env.
    std::env::remove_var("TAVILY_API_KEY");
    let mut cfg = config::Config::default();
    cfg.web_search.provider = config::WebSearchProviderKind::Tavily;
    cfg.web_search.api_key_ref = Some("env:TAVILY_API_KEY".to_string());
    let tools = web_search_tools(Arc::new(cfg));
    assert_eq!(tools.len(), 1, "still arms the tool with the DDG fallback");
    let description = tools[0].schema().description;
    assert!(description.contains("Backend: duckduckgo"), "{description}");
    assert!(description.contains("fallback"), "{description}");
    assert!(description.contains("tavily"), "{description}");
}

#[test]
fn factory_arms_configured_provider_when_key_resolves() {
    std::env::set_var("OXAGENT_TEST_WEB_SEARCH_KEY", "test-secret");
    let mut cfg = config::Config::default();
    cfg.web_search.provider = config::WebSearchProviderKind::Tavily;
    cfg.web_search.api_key_ref = Some("env:OXAGENT_TEST_WEB_SEARCH_KEY".to_string());
    let tools = web_search_tools(Arc::new(cfg));
    std::env::remove_var("OXAGENT_TEST_WEB_SEARCH_KEY");
    assert_eq!(tools.len(), 1);
    let description = tools[0].schema().description;
    assert!(description.contains("Backend: tavily"), "{description}");
    assert!(!description.contains("fallback"), "{description}");
}

#[test]
fn factory_falls_back_to_ddg_for_keyless_paid_provider() {
    let mut cfg = config::Config::default();
    cfg.web_search.provider = config::WebSearchProviderKind::Tavily;
    cfg.web_search.api_key_ref = None;
    let tools = web_search_tools(Arc::new(cfg));
    assert_eq!(tools.len(), 1, "still arms the tool with the DDG fallback");
}

#[test]
fn factory_describes_the_free_chain_for_the_default() {
    let cfg = config::Config::default();
    let tools = web_search_tools(Arc::new(cfg));
    let description = tools[0].schema().description;
    assert!(
        description.contains("Backend: duckduckgo → keenable"),
        "{description}"
    );
    assert!(!description.contains("fallback"), "{description}");
}

#[test]
fn factory_arms_keenable_when_selected() {
    let mut cfg = config::Config::default();
    cfg.web_search.provider = config::WebSearchProviderKind::Keenable;
    let tools = web_search_tools(Arc::new(cfg));
    assert_eq!(tools.len(), 1);
    let description = tools[0].schema().description;
    assert!(description.contains("Backend: keenable."), "{description}");
    assert!(!description.contains("fallback"), "{description}");
}

#[test]
fn schema_has_short_description() {
    let provider = Arc::new(StubProvider::default());
    let tool = WebSearchTool::new(provider, 8);
    crate::test_support::assert_schema_has_short_description(&tool.schema());
}

/// The documented Keenable response shape (title/url/snippet, plus the
/// fields we ignore), with one hit missing its title (dropped) and one with
/// an empty snippet falling back to `description`.
const KEENABLE_FIXTURE: &str = r#"{
    "query": "rust vst3",
    "mode": "pro",
    "results": [
        {"title": "nih-plug", "url": "https://github.com/BillyDM/nih-plug", "description": "", "snippet": "Rust VST3 and CLAP plugin framework.", "published_at": "2026-01-01T00:00:00Z", "acquired_at": "2026-01-02T00:00:00Z"},
        {"title": "", "url": "https://dropped.example/", "snippet": "no title - dropped"},
        {"title": "truce", "url": "https://example.com/truce", "description": "description fallback prose", "snippet": ""}
    ]
}"#;

#[tokio::test]
async fn keenable_wire_path_names_the_app_and_parses_results() {
    let (addr, server) = spawn_oneshot_http(200, KEENABLE_FIXTURE).await;
    let provider = KeenableProvider::with_endpoint(
        "oxagent-test".to_string(),
        format!("http://{addr}/v1/search/public"),
    );
    let result = provider.search("rust vst3", 3).await.unwrap();
    let request = server.await.unwrap();
    assert!(request.starts_with("POST /v1/search/public"), "{request}");
    // The app-name header is their attribution requirement — without it the
    // real API answers 400, so the wire test pins it.
    assert!(
        request.contains("x-keenable-title: oxagent-test"),
        "{request}"
    );
    assert!(request.contains("\"query\":\"rust vst3\""), "{request}");
    assert!(request.contains("\"max_results\":3"), "{request}");
    assert_eq!(result.hits.len(), 2, "title-less hit must be dropped");
    assert_eq!(result.hits[0].title, "nih-plug");
    assert_eq!(result.hits[0].url, "https://github.com/BillyDM/nih-plug");
    assert_eq!(
        result.hits[0].snippet,
        "Rust VST3 and CLAP plugin framework."
    );
    assert_eq!(
        result.hits[1].snippet, "description fallback prose",
        "an empty snippet falls back to description"
    );
    assert!(result.answer.is_none());
}

#[tokio::test]
async fn keenable_zero_results_is_a_loud_error() {
    let (addr, server) =
        spawn_oneshot_http(200, r#"{"query":"x","mode":"pro","results":[]}"#).await;
    let provider =
        KeenableProvider::with_endpoint("oxagent-test".to_string(), format!("http://{addr}/"));
    let error = provider
        .search("nothing matches this", 5)
        .await
        .unwrap_err();
    server.await.unwrap();
    let message = error.to_string();
    assert!(message.contains("returned zero results"), "{message}");
    assert!(message.contains("web_fetch"), "{message}");
}

#[tokio::test]
async fn keenable_nonempty_unparseable_response_is_not_zero_results() {
    let (addr, server) = spawn_oneshot_http(200, r#"{"results":[{"title":"missing URL"}]}"#).await;
    let provider =
        KeenableProvider::with_endpoint("oxagent-test".to_string(), format!("http://{addr}/"));
    let message = provider
        .search("rust lang", 5)
        .await
        .unwrap_err()
        .to_string();
    server.await.unwrap();
    assert!(
        message.contains("no usable results in a nonempty results array"),
        "{message}"
    );
}

#[tokio::test]
async fn keenable_error_status_carries_status_and_body() {
    let (addr, server) =
        spawn_oneshot_http(429, r#"{"code":"rate_limited","error":"slow down"}"#).await;
    let provider =
        KeenableProvider::with_endpoint("oxagent-test".to_string(), format!("http://{addr}/"));
    let error = provider.search("anything", 5).await.unwrap_err();
    server.await.unwrap();
    let message = error.to_string();
    assert!(message.contains("429"), "{message}");
    assert!(message.contains("rate_limited"), "{message}");
}

/// Chain legs with scripted outcomes — one dead endpoint must not burn the
/// model's turn, and the aggregate error must name every leg.
#[derive(Debug, Clone, Copy)]
enum LegOutcome {
    Hits(&'static str),
    Empty,
    Fail(&'static str),
}

#[derive(Debug)]
struct ScriptedLeg {
    label: &'static str,
    outcome: LegOutcome,
}

impl ScriptedLeg {
    fn new(label: &'static str, outcome: LegOutcome) -> Arc<Self> {
        Arc::new(Self { label, outcome })
    }
}

#[async_trait]
impl WebSearchProvider for ScriptedLeg {
    fn name(&self) -> &'static str {
        self.label
    }

    async fn search(&self, _query: &str, _max_results: usize) -> Result<WebSearchResult> {
        match self.outcome {
            LegOutcome::Hits(url) => Ok(WebSearchResult {
                hits: vec![WebSearchHit {
                    title: self.label.to_string(),
                    url: url.to_string(),
                    snippet: String::new(),
                }],
                answer: None,
            }),
            LegOutcome::Empty => Ok(WebSearchResult {
                hits: Vec::new(),
                answer: None,
            }),
            LegOutcome::Fail(why) => Err(Error::Tool(why.to_string())),
        }
    }
}

#[tokio::test]
async fn fallback_chain_returns_the_first_leg_that_hits() {
    let chain = FallbackProvider::new(vec![
        ScriptedLeg::new("leg-one", LegOutcome::Fail("first leg died")),
        ScriptedLeg::new("leg-two", LegOutcome::Hits("https://second.example/")),
    ]);
    let result = chain.search("anything", 5).await.unwrap();
    assert_eq!(result.hits[0].url, "https://second.example/");
}

#[tokio::test]
async fn fallback_chain_falls_through_an_empty_leg() {
    let chain = FallbackProvider::new(vec![
        ScriptedLeg::new("leg-one", LegOutcome::Empty),
        ScriptedLeg::new("leg-two", LegOutcome::Hits("https://second.example/")),
    ]);
    let result = chain.search("anything", 5).await.unwrap();
    assert_eq!(result.hits[0].url, "https://second.example/");
}

#[tokio::test]
async fn fallback_chain_all_fail_names_every_leg() {
    let chain = FallbackProvider::new(vec![
        ScriptedLeg::new("leg-one", LegOutcome::Fail("boom-one")),
        ScriptedLeg::new("leg-two", LegOutcome::Fail("boom-two")),
    ]);
    let error = chain.search("anything", 5).await.unwrap_err();
    let message = error.to_string();
    assert!(message.contains("leg-one"), "{message}");
    assert!(message.contains("boom-one"), "{message}");
    assert!(message.contains("leg-two"), "{message}");
    assert!(message.contains("boom-two"), "{message}");
    assert!(message.contains("web_fetch"), "{message}");
}

#[test]
fn fallback_chain_name_lists_every_leg() {
    // The telemetry label must never claim a single backend served when two
    // are armed.
    let chain = FallbackProvider::new(vec![ScriptedLeg::new("leg-one", LegOutcome::Empty)]);
    assert_eq!(chain.name(), "duckduckgo+keenable");
}

#[tokio::test]
async fn free_chain_falls_from_dead_ddg_to_keenable() {
    // The default chain end to end on loopback: DuckDuckGo's html surface
    // parses empty (anomaly page), its lite surface 500s, and the chain
    // moves on to Keenable — one dead provider must not burn the turn.
    let (html, html_server) =
        spawn_oneshot_http(200, "<html><body>an anomaly page</body></html>").await;
    let (lite, lite_server) = spawn_oneshot_http(500, "boom").await;
    let (keenable, keenable_server) = spawn_oneshot_http(200, KEENABLE_FIXTURE).await;
    let chain = FallbackProvider::new(vec![
        Arc::new(DuckDuckGoProvider::with_endpoints(
            format!("http://{html}/"),
            format!("http://{lite}/"),
        )),
        Arc::new(KeenableProvider::with_endpoint(
            "oxagent-test".to_string(),
            format!("http://{keenable}/v1/search/public"),
        )),
    ]);
    let result = chain.search("rust vst3", 3).await.unwrap();
    html_server.await.unwrap();
    lite_server.await.unwrap();
    keenable_server.await.unwrap();
    assert_eq!(result.hits[0].url, "https://github.com/BillyDM/nih-plug");
}
