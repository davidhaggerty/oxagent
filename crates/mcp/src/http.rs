//! Streamable-HTTP transport for the MCP client ([`super::McpClient`]).
//!
//! One JSON-RPC message per POST to the server URL; the response body is
//! either a single JSON object or a `text/event-stream` whose `data:` lines
//! carry the response. The `Mcp-Session-Id` response header (sent at
//! `initialize`) is captured and echoed on every later request, alongside the
//! `MCP-Protocol-Version` header. Nothing long-lived is held: per-request
//! failures surface directly, and a dropped transport needs no cleanup.
//!
//! Server→client requests and notifications arriving on the response stream
//! are ignored — this client is tools-only (no sampling, no roots), so it
//! never answers them.

use std::time::Duration;

use futures::StreamExt;
use serde_json::Value;
use shared::error::{Error, Result};

use crate::client::{RpcError, RpcOutcome, PROTOCOL_VERSION};

/// One HTTP session with one MCP server. `Clone` is not derived — the client
/// owns it behind the transport enum.
#[derive(Debug)]
pub(super) struct HttpTransport {
    url: String,
    /// Operator-declared static headers (e.g. an Authorization bearer).
    headers: Vec<(String, String)>,
    http: reqwest::Client,
    /// Captured from the `initialize` response's `Mcp-Session-Id` header;
    /// echoed on every later request once set.
    session_id: tokio::sync::Mutex<Option<String>>,
}

impl HttpTransport {
    pub(super) fn new(url: String, headers: Vec<(String, String)>) -> Self {
        let http = reqwest::Client::builder()
            .user_agent("oxagent-mcp")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            url,
            headers,
            http,
            session_id: tokio::sync::Mutex::new(None),
        }
    }

    /// POST one JSON-RPC request and resolve its response (single JSON or
    /// SSE-framed) under `timeout`.
    pub(super) async fn request(
        &self,
        id: u64,
        method: &str,
        params: &Value,
        timeout: Duration,
    ) -> Result<RpcOutcome> {
        let message = serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let body = self.post(message, timeout).await?;
        match body {
            Some(text) => parse_response(id, &text),
            None => Err(Error::Tool(format!(
                "MCP HTTP request `{method}` got 202 Accepted where a response was required"
            ))),
        }
    }

    /// POST one JSON-RPC notification (no id). The standard answer is
    /// `202 Accepted`; any 2xx passes.
    pub(super) async fn notify(&self, method: &str, timeout: Duration) -> Result<()> {
        let message = serde_json::json!({
            "jsonrpc": "2.0",
            "method": method,
        });
        self.post(message, timeout).await?;
        Ok(())
    }

    /// POST one JSON-RPC message and return the response body text, if any.
    /// Side effect: a `Mcp-Session-Id` response header updates the stored
    /// session.
    async fn post(&self, message: Value, timeout: Duration) -> Result<Option<String>> {
        let mut request = self
            .http
            .post(&self.url)
            .header("Accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", PROTOCOL_VERSION)
            .json(&message);
        {
            let session = self.session_id.lock().await;
            if let Some(session) = session.as_deref() {
                request = request.header("Mcp-Session-Id", session);
            }
        }
        // Operator headers last so an explicit declaration wins over defaults
        // (but never over the session/protocol headers above — those are the
        // protocol's, not ours to trade away).
        for (name, value) in &self.headers {
            request = request.header(name, value);
        }

        let response = tokio::time::timeout(timeout, request.send())
            .await
            .map_err(|_| {
                Error::Tool(format!(
                    "MCP HTTP request timed out after {}s",
                    timeout.as_secs()
                ))
            })?
            .map_err(|error| Error::Tool(format!("MCP HTTP transport error: {error}")))?;

        // Session capture: the server hands out the session at `initialize`
        // and may rotate it on any response.
        if let Some(session) = response
            .headers()
            .get("mcp-session-id")
            .and_then(|value| value.to_str().ok())
        {
            *self.session_id.lock().await = Some(session.to_string());
        }

        let status = response.status();
        if status == reqwest::StatusCode::ACCEPTED {
            return Ok(None);
        }
        if !status.is_success() {
            return Err(Error::Tool(format!(
                "MCP HTTP endpoint answered {} {} — check the url and headers",
                status.as_u16(),
                status.canonical_reason().unwrap_or("Unknown")
            )));
        }

        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();

        if content_type.contains("text/event-stream") {
            let stream = response.bytes_stream();
            let text = read_sse_response(stream).await?;
            Ok(Some(text))
        } else {
            let text = tokio::time::timeout(timeout, response.text())
                .await
                .map_err(|_| {
                    Error::Tool(format!(
                        "MCP HTTP response body timed out after {}s",
                        timeout.as_secs()
                    ))
                })?
                .map_err(|error| Error::Tool(format!("MCP HTTP body read failed: {error}")))?;
            Ok(Some(text))
        }
    }
}

/// Read a `text/event-stream` body until a `data:` payload matching `id`
/// arrives, then return it. Server→client messages (a `method` field) are
/// ignored — this client is tools-only and never answers them.
async fn read_sse_response(
    mut stream: impl futures::Stream<Item = reqwest::Result<bytes::Bytes>> + Unpin,
) -> Result<String> {
    let mut buffer = String::new();
    let mut data_lines: Vec<String> = Vec::new();
    loop {
        // Pull the next complete line out of the byte stream.
        let Some(line) = next_line(&mut stream, &mut buffer).await else {
            // Stream over: flush any trailing event before giving up.
            if !data_lines.is_empty() {
                return Ok(data_lines.join("\n"));
            }
            return Err(Error::Tool(
                "MCP HTTP event stream ended before a response arrived".to_string(),
            ));
        };
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            // Event boundary: try the accumulated data lines.
            if !data_lines.is_empty() {
                let payload = data_lines.join("\n");
                data_lines.clear();
                if let Ok(parsed) = serde_json::from_str::<Value>(&payload) {
                    if parsed.get("method").is_none() {
                        return Ok(payload);
                    }
                }
            }
            continue;
        }
        if let Some(data) = line.strip_prefix("data:") {
            let data = data.strip_prefix(' ').unwrap_or(data);
            data_lines.push(data.to_string());
        }
        // `event:`/`id:`/retry fields carry nothing we need.
    }
}

/// Next newline-delimited line from the byte stream, buffering partial lines
/// across chunks. Returns `None` at end-of-stream.
async fn next_line(
    stream: &mut (impl futures::Stream<Item = reqwest::Result<bytes::Bytes>> + Unpin),
    buffer: &mut String,
) -> Option<String> {
    loop {
        if let Some(newline) = buffer.find('\n') {
            let line = buffer[..newline].to_string();
            buffer.drain(..newline + 1);
            return Some(line);
        }
        let chunk = stream.next().await?.ok()?;
        buffer.push_str(&String::from_utf8_lossy(&chunk));
    }
}

/// Parse one response body into its outcome. Accepts both a bare `result`/
/// `error` JSON-RPC envelope and one wrapped in an SSE data payload.
fn parse_response(id: u64, text: &str) -> Result<RpcOutcome> {
    let parsed: Value = serde_json::from_str(text)
        .map_err(|error| Error::Tool(format!("MCP HTTP response was not JSON: {error}")))?;
    let response_id = parsed.get("id").and_then(Value::as_u64);
    if let Some(response_id) = response_id {
        if response_id != id {
            return Err(Error::Tool(format!(
                "MCP HTTP response id {response_id} does not match request id {id}"
            )));
        }
    }
    if let Some(error) = parsed.get("error") {
        let error: RpcError = serde_json::from_value(error.clone()).unwrap_or(RpcError {
            code: -32603,
            message: "malformed MCP error object".to_string(),
        });
        return Ok(RpcOutcome::Error(error));
    }
    match parsed.get("result") {
        Some(result) => Ok(RpcOutcome::Result(result.clone())),
        None => Err(Error::Tool(
            "MCP HTTP response had neither result nor error".to_string(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{McpClient, McpServerSpec, McpTransportSpec};
    use axum::extract::Query;
    use axum::http::HeaderMap;
    use axum::response::IntoResponse;
    use std::collections::HashMap;

    /// A minimal streamable-HTTP MCP stub: session enforcement (everything
    /// after `initialize` must echo `Mcp-Session-Id`), a
    /// `MCP-Protocol-Version` echo flag in the tools/list result, an SSE
    /// response variant (`?sse=1`), a slow tool, and an auth-required variant
    /// (`?require_auth=1`). Returns the server URL.
    async fn spawn_stub() -> String {
        let app = axum::Router::new().route("/mcp", axum::routing::post(handler));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("stub server");
        });
        format!("http://{addr}/mcp")
    }

    async fn handler(
        Query(query): Query<HashMap<String, String>>,
        headers: HeaderMap,
        axum::Json(body): axum::Json<Value>,
    ) -> axum::response::Response {
        let method = body.get("method").and_then(Value::as_str).unwrap_or("");
        let id = body.get("id").and_then(Value::as_u64);

        if method != "initialize" && method != "notifications/initialized" {
            let has_session = headers.get("mcp-session-id").is_some();
            if !has_session {
                return (axum::http::StatusCode::BAD_REQUEST, "missing session").into_response();
            }
        }

        match method {
            "initialize" => {
                if query.get("require_auth").map(String::as_str) == Some("1")
                    && !headers.contains_key("authorization")
                {
                    return (axum::http::StatusCode::UNAUTHORIZED, "no auth").into_response();
                }
                let payload = serde_json::json!({
                    "jsonrpc": "2.0", "id": id,
                    "result": {
                        "protocolVersion": "2025-06-18", "capabilities": {},
                        "serverInfo": {"name": "stub", "version": "0"}
                    }
                });
                let mut response =
                    (axum::http::StatusCode::OK, axum::Json(payload)).into_response();
                response.headers_mut().insert(
                    "mcp-session-id",
                    axum::http::HeaderValue::from_static("sess-42"),
                );
                response
            }
            "notifications/initialized" => axum::http::StatusCode::ACCEPTED.into_response(),
            "tools/list" => {
                let protocol_seen = headers.contains_key("mcp-protocol-version");
                let payload = serde_json::json!({
                    "jsonrpc": "2.0", "id": id,
                    "result": {
                        "tools": [
                            {"name": "ping", "description": "Reply with pong.",
                             "inputSchema": {"type": "object", "properties": {}}}
                        ],
                        "protocol_header_seen": protocol_seen
                    }
                });
                if query.get("sse").map(String::as_str) == Some("1") {
                    axum::response::Response::builder()
                        .status(axum::http::StatusCode::OK)
                        .header("content-type", "text/event-stream")
                        .body(axum::body::Body::from(format!(
                            "event: message\ndata: {payload}\n\n"
                        )))
                        .expect("static response")
                } else {
                    (axum::http::StatusCode::OK, axum::Json(payload)).into_response()
                }
            }
            "tools/call" => {
                let name = body["params"]["name"].as_str().unwrap_or("");
                if name == "slow" {
                    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                }
                let payload = serde_json::json!({
                    "jsonrpc": "2.0", "id": id,
                    "result": {"content": [{"type": "text", "text": format!("called {name}")}]}
                });
                (axum::http::StatusCode::OK, axum::Json(payload)).into_response()
            }
            _ => (
                axum::http::StatusCode::OK,
                axum::Json(serde_json::json!({
                    "jsonrpc": "2.0", "id": id,
                    "error": {"code": -32601, "message": "method not found"}
                })),
            )
                .into_response(),
        }
    }

    fn http_spec(url: String, headers: Vec<(String, String)>, timeout: u64) -> McpServerSpec {
        McpServerSpec {
            name: "remote".to_string(),
            enabled: true,
            mutation: false,
            request_timeout: Duration::from_secs(timeout),
            startup_timeout: Duration::from_secs(10),
            transport: McpTransportSpec::Http { url, headers },
        }
    }

    #[tokio::test]
    async fn http_client_round_trips_with_session_and_protocol_headers() {
        let url = spawn_stub().await;
        let client = McpClient::spawn(&http_spec(url, Vec::new(), 5))
            .await
            .expect("http handshake works");
        let tools = client.list_tools().await.expect("tools/list works");
        assert_eq!(tools.len(), 1, "the stub advertises one tool");
        assert_eq!(tools[0].name, "ping");
        let result = client
            .call_tool("ping", serde_json::json!({}))
            .await
            .expect("tools/call works");
        assert_eq!(result.output, "called ping");
        assert_eq!(result.tool_name, "mcp__remote__ping");
    }

    #[tokio::test]
    async fn sse_framed_responses_parse() {
        let url = spawn_stub().await;
        let http = HttpTransport::new(format!("{url}?sse=1"), Vec::new());
        // The handshake captures the session the later request must echo.
        http.request(
            1,
            "initialize",
            &serde_json::json!({}),
            Duration::from_secs(5),
        )
        .await
        .expect("initialize works");
        let outcome = http
            .request(
                7,
                "tools/list",
                &serde_json::json!({}),
                Duration::from_secs(5),
            )
            .await
            .expect("sse response parses");
        let RpcOutcome::Result(result) = outcome else {
            panic!("expected result, got {outcome:?}");
        };
        // The transport above initialize only works when the session header
        // was captured and echoed; reaching this point proves it.
        assert_eq!(
            result["protocol_header_seen"], true,
            "the MCP-Protocol-Version header must ride every request"
        );
        assert_eq!(result["tools"][0]["name"], "ping");
    }

    #[tokio::test]
    async fn http_request_timeout_fires_on_a_slow_server() {
        let url = spawn_stub().await;
        let client = McpClient::spawn(&http_spec(url, Vec::new(), 1))
            .await
            .expect("handshake works");
        let error = client
            .call_tool("slow", serde_json::json!({}))
            .await
            .unwrap_err();
        assert!(error.contains("timed out after 1s"), "{error}");
    }

    #[tokio::test]
    async fn http_auth_failure_surfaces_the_status_code() {
        let url = spawn_stub().await;
        let error = McpClient::spawn(&http_spec(format!("{url}?require_auth=1"), Vec::new(), 5))
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("401"),
            "the operator-facing error must name the status: {error}"
        );
    }
}
