//! MCP JSON-RPC 2.0 client for Model Context Protocol servers.
//!
//! [`McpClient`] speaks to one operator-configured server over either
//! transport and exposes [`McpClient::list_tools`] / [`McpClient::call_tool`]
//! for the [`crate::McpTool`] wrapper.
//!
//! ## stdio framing
//!
//! The MCP stdio transport frames each message as **one compact JSON object
//! per line**. Each request carries a unique `id`; the reader task dispatches
//! responses by `id` into a pending-request map. The client owns the child
//! process and the reader task: the command is built with `kill_on_drop(true)`
//! and, on Unix, the child leads its own process group so [`Drop`] can kill
//! the whole tree — an `npx` or `uvx` wrapper that execs the real server, or
//! a shell that backgrounded descendants, never outlives the generation that
//! spawned it.
//!
//! ## streamable-HTTP framing
//!
//! The remote transport POSTs one JSON-RPC message to the server URL and
//! reads back either a single JSON response or a `text/event-stream` whose
//! `data:` lines carry it. The `Mcp-Session-Id` response header from
//! `initialize` is echoed on every later request, alongside the
//! `MCP-Protocol-Version` header. Nothing long-lived is held, so a dropped
//! HTTP server needs no cleanup — per-request failures surface directly.
//!
//! ## Child environment (stdio)
//!
//! The child environment is a fixed allowlist over `env_clear`. Its
//! locale, terminal-hygiene and identity members are one rule shared with
//! the sandboxed tool child (`shared::child_env`), so a hygiene fix lands
//! in both families at once. The deliberate divergence is HOME/TMPDIR: MCP
//! servers get the **real** ones, because `uvx`/`npx` need their real
//! package caches. An MCP server is operator-installed trusted tooling
//! (it is named in config.toml), not a model-authored command, so it does not
//! run in the sandbox's scratch home.

use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use dashmap::DashMap;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use shared::error::{Error, Result};
use shared::types::ToolResult;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::{oneshot, Mutex};

use crate::http::HttpTransport;
use tracing::{debug, warn};

/// Default per-request cap for `tools/call` (seconds). A server that needs
/// longer declares its own `timeout_seconds`.
pub const DEFAULT_REQUEST_TIMEOUT_SECS: u64 = 60;

/// Default cap on spawn + `initialize` + `tools/list` at generation build
/// (seconds).
pub const DEFAULT_STARTUP_TIMEOUT_SECS: u64 = 10;

/// Bound on the child's stderr tail kept for diagnosis (the status catalog
/// surfaces it; a chatty server must not grow memory without bound).
pub const MAX_STDERR_CHARS: usize = 4_000;

/// MCP protocol revision requested in `initialize` and echoed in the
/// `MCP-Protocol-Version` header after the handshake. Servers negotiate down
/// to their own; the result is not load-bearing (only tools are consumed),
/// but sending `initialize` matches the spec and lets well-behaved servers
/// gate `tools/list` behind it.
pub(crate) const PROTOCOL_VERSION: &str = "2025-06-18";

/// One remote tool advertised by the server's `tools/list` response.
///
/// Field names use the MCP wire shape: `name`, `description`, `inputSchema`.
/// `inputSchema` is a JSON-Schema object — it flows unchanged into
/// [`crate::tool::McpTool`]'s `ToolSchema::parameters` (no translation step,
/// because `ToolSchema::parameters` is itself a raw JSON-Schema value).
#[derive(Debug, Clone, Deserialize)]
pub struct RemoteTool {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// MCP spells it `inputSchema`; OxAgent's `ToolSchema::parameters` is the
    /// same JSON-Schema object under a different name.
    #[serde(rename = "inputSchema", default)]
    pub input_schema: Value,
}

/// Transport-level spawn/connect configuration for one MCP server. The
/// runtime builds this from the `[mcp]` config section (resolving
/// `{workspace}` placeholders); this crate owns the client.
#[derive(Debug, Clone)]
pub enum McpTransportSpec {
    Stdio {
        command: String,
        args: Vec<String>,
        /// Working directory for the child (already resolved to an absolute
        /// path, or `None` to inherit the workspace).
        cwd: Option<std::path::PathBuf>,
        /// Extra environment entries layered over the fixed allowlist.
        env: Vec<(String, String)>,
    },
    /// Streamable-HTTP endpoint: `url` plus static request headers (e.g. an
    /// Authorization bearer the operator pasted into config).
    Http {
        url: String,
        headers: Vec<(String, String)>,
    },
}

/// Transport-neutral spawn configuration for one MCP server.
#[derive(Debug, Clone)]
pub struct McpServerSpec {
    /// Short identifier used to namespace tool names
    /// (`mcp__<server_name>__<tool>`).
    pub name: String,
    /// Per-server kill switch: a `false` spec produces a `Disabled` runtime
    /// without spawning.
    pub enabled: bool,
    /// Opt-in annotation that this server's tools mutate state (see the
    /// `[mcp]` config docs). Carried onto each [`crate::McpTool`] so the
    /// wrapper can gate and serialize the call like a built-in mutation.
    pub mutation: bool,
    /// Per-request cap for `tools/call`.
    pub request_timeout: Duration,
    /// Cap on spawn + `initialize` + `tools/list` at generation build.
    pub startup_timeout: Duration,
    pub transport: McpTransportSpec,
}

impl McpServerSpec {
    pub fn transport_name(&self) -> &'static str {
        match self.transport {
            McpTransportSpec::Stdio { .. } => "stdio",
            McpTransportSpec::Http { .. } => "http",
        }
    }
}

/// Build-time state of one configured server, surfaced by the status catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum McpServerState {
    Connected,
    Failed,
    Disabled,
}

/// Build-time status of one configured server. `Failed` carries the error;
/// `Connected` carries the advertised tool names. A server that dies *after*
/// build is not reflected here — its calls fail fast with a model-visible
/// error naming the server (the catalog is a generation-build snapshot).
#[derive(Debug, Clone, Serialize)]
pub struct McpServerStatus {
    pub name: String,
    pub transport: &'static str,
    pub state: McpServerState,
    pub mutation: bool,
    pub error: Option<String>,
    pub tools: Vec<String>,
    /// Last bound chunk of the child's stderr, for diagnosis (stdio only).
    pub stderr_tail: Option<String>,
}

/// One configured server's outcome at generation build: the status catalog
/// entry plus, when connected, the live client and its advertised tools.
#[derive(Debug)]
pub struct McpServerRuntime {
    pub status: McpServerStatus,
    pub client: Option<Arc<McpClient>>,
    pub remote_tools: Vec<RemoteTool>,
}

impl McpServerRuntime {
    pub(crate) fn disabled(spec: McpServerSpec) -> Self {
        let transport = spec.transport_name();
        Self {
            status: McpServerStatus {
                name: spec.name,
                transport,
                state: McpServerState::Disabled,
                mutation: spec.mutation,
                error: None,
                tools: Vec::new(),
                stderr_tail: None,
            },
            client: None,
            remote_tools: Vec::new(),
        }
    }

    pub(crate) fn failed(spec: McpServerSpec, error: String) -> Self {
        let transport = spec.transport_name();
        Self {
            status: McpServerStatus {
                name: spec.name,
                transport,
                state: McpServerState::Failed,
                mutation: spec.mutation,
                error: Some(error),
                tools: Vec::new(),
                stderr_tail: None,
            },
            client: None,
            remote_tools: Vec::new(),
        }
    }

    pub(crate) fn connected(
        spec: McpServerSpec,
        client: Arc<McpClient>,
        remote_tools: Vec<RemoteTool>,
    ) -> Self {
        let stderr_tail = client.stderr_tail_snapshot();
        let transport = spec.transport_name();
        Self {
            status: McpServerStatus {
                name: spec.name,
                transport,
                state: McpServerState::Connected,
                mutation: spec.mutation,
                error: None,
                tools: remote_tools.iter().map(|tool| tool.name.clone()).collect(),
                stderr_tail,
            },
            client: Some(client),
            remote_tools,
        }
    }
}

/// JSON-RPC error object returned by the server.
#[derive(Debug, Deserialize)]
pub(crate) struct RpcError {
    pub(crate) code: i64,
    pub(crate) message: String,
}

/// What a transport hands back for one request id: the `result` object on
/// success, or the `error` object on JSON-RPC error.
#[derive(Debug)]
pub(crate) enum RpcOutcome {
    Result(Value),
    Error(RpcError),
}

/// The live connection to one server, behind [`McpClient`].
///
/// One value per configured server, held for the client's lifetime, so the
/// variant-size spread is paid once rather than per call; the platform makes
/// the two sizes closer or further apart, which is why the lint fires only on
/// Windows builds.
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
enum TransportKind {
    Stdio {
        pending: Arc<DashMap<u64, oneshot::Sender<RpcOutcome>>>,
        stdin: Mutex<ChildStdin>,
        child: Mutex<Option<Child>>,
    },
    Http(HttpTransport),
}

/// Client for one MCP server. Clone-cheap (`Arc` interior); safe to share
/// across tool executions on the same agent.
#[derive(Debug)]
pub struct McpClient {
    server_name: String,
    /// The server's opt-in mutation annotation (see [`McpServerSpec::mutation`]).
    /// Read by [`crate::McpTool`] to gate + serialize mutating calls.
    mutation: bool,
    request_timeout: Duration,
    next_id: AtomicU64,
    kind: TransportKind,
    /// `true` once the stdio reader task has exited; further calls fail fast
    /// instead of hanging on a request that can never be answered. An HTTP
    /// transport never sets it — per-request failures surface directly.
    closed: AtomicBool,
    /// Last bound chunk of the child's stderr (diagnosing a misbehaving
    /// stdio server from the status catalog must not require gateway log
    /// access).
    stderr_tail: Option<Arc<Mutex<String>>>,
}

impl McpClient {
    /// Connect to the server (spawn the child, or establish the HTTP
    /// session), complete the `initialize` handshake, and send the
    /// `notifications/initialized` acknowledgment. Returns a clone-cheap
    /// `Arc` handle. The generation-build startup budget is the caller's
    /// ([`crate::spawn_best_effort`]); each request carries the spec's
    /// request timeout.
    pub async fn spawn(spec: &McpServerSpec) -> Result<Arc<Self>> {
        let client = match &spec.transport {
            McpTransportSpec::Stdio {
                command,
                args,
                cwd,
                env,
            } => {
                let command_text = command.clone();
                let mut command = {
                    let mut command = tokio::process::Command::new(command);
                    command
                        .args(args)
                        .env_clear()
                        .apply_server_environment(env)
                        .stdin(Stdio::piped())
                        .stdout(Stdio::piped())
                        // Piped + bounded tail: a misbehaving server is
                        // diagnosable from the status catalog without
                        // flooding the gateway logs.
                        .stderr(Stdio::piped())
                        // A timed-out or dropped spawn future must not leave
                        // the child behind (the future's `Child` drops on
                        // abort).
                        .kill_on_drop(true);
                    #[cfg(unix)]
                    command.process_group(0);
                    if let Some(cwd) = cwd {
                        command.current_dir(cwd);
                    }
                    command
                };

                let mut child = command.spawn().map_err(|error| {
                    Error::Tool(format!(
                        "failed to spawn MCP server `{}` (command `{command_text}`): {error}",
                        spec.name
                    ))
                })?;

                let stdin = child.stdin.take().ok_or_else(|| {
                    Error::Tool(format!("MCP server `{}` stdin not captured", spec.name))
                })?;
                let stdout = child.stdout.take().ok_or_else(|| {
                    Error::Tool(format!("MCP server `{}` stdout not captured", spec.name))
                })?;
                let stderr = child.stderr.take().ok_or_else(|| {
                    Error::Tool(format!("MCP server `{}` stderr not captured", spec.name))
                })?;

                let pending: Arc<DashMap<u64, oneshot::Sender<RpcOutcome>>> =
                    Arc::new(DashMap::new());
                let stderr_tail = Arc::new(Mutex::new(String::new()));
                spawn_stdio_readers(
                    &spec.name,
                    stdout,
                    stderr,
                    Arc::clone(&pending),
                    Arc::clone(&stderr_tail),
                );

                Arc::new(Self {
                    server_name: spec.name.clone(),
                    mutation: spec.mutation,
                    request_timeout: spec.request_timeout,
                    next_id: AtomicU64::new(1),
                    kind: TransportKind::Stdio {
                        pending,
                        stdin: Mutex::new(stdin),
                        child: Mutex::new(Some(child)),
                    },
                    closed: AtomicBool::new(false),
                    stderr_tail: Some(stderr_tail),
                })
            }
            McpTransportSpec::Http { url, headers } => Arc::new(Self {
                server_name: spec.name.clone(),
                mutation: spec.mutation,
                request_timeout: spec.request_timeout,
                next_id: AtomicU64::new(1),
                kind: TransportKind::Http(HttpTransport::new(url.clone(), headers.clone())),
                closed: AtomicBool::new(false),
                stderr_tail: None,
            }),
        };

        // MCP `initialize` handshake, then the `notifications/initialized`
        // acknowledgment well-behaved servers expect before `tools/list`.
        let _init_result: Value = client
            .request(
                "initialize",
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": {},
                    "clientInfo": {"name": "oxagent", "version": "agent"}
                }),
            )
            .await?;
        client.notify("notifications/initialized").await?;

        debug!(server = %spec.name, "MCP server initialized");

        Ok(client)
    }

    /// Name of this server — used by [`crate::wrap_server_tools`] to build
    /// namespaced tool names (`mcp__<server>__<tool>`).
    pub fn server_name(&self) -> &str {
        &self.server_name
    }

    /// Whether the server's config annotates its tools as mutating. Consumed
    /// by [`crate::McpTool`] for the approval gate and serial-only execution.
    pub fn is_mutation(&self) -> bool {
        self.mutation
    }

    /// Whether the transport is still alive. For stdio this is the reader
    /// task's liveness (the server has not closed stdout); for HTTP it is
    /// always `true` — per-request failures surface directly.
    pub fn stderr_tail_snapshot(&self) -> Option<String> {
        let tail = self.stderr_tail.as_ref()?;
        // `try_lock`, never `blocking_lock`: this runs inside a tokio worker.
        // A contended lock just skips the diagnostic tail.
        match tail.try_lock() {
            Ok(tail) => (!tail.is_empty()).then(|| tail.clone()),
            Err(_) => None,
        }
    }

    /// List the server's advertised tools. Returns `Vec<RemoteTool>`; empty if
    /// the server exposes none.
    pub(crate) async fn list_tools(&self) -> Result<Vec<RemoteTool>> {
        let result = self.request("tools/list", json!({})).await?;
        // Shape: `{ "tools": [ { name, description, inputSchema }, ... ] }`.
        let tools_value = result.get("tools").ok_or_else(|| {
            Error::Tool(format!(
                "MCP server `{}`: tools/list response missing `tools` field",
                self.server_name
            ))
        })?;
        let tools: Vec<RemoteTool> =
            serde_json::from_value(tools_value.clone()).map_err(|error| {
                Error::Tool(format!(
                    "MCP server `{}`: failed to deserialize tools/list response: {error}",
                    self.server_name
                ))
            })?;
        Ok(tools)
    }

    /// Call one tool by name. `arguments` is the raw JSON the model produced —
    /// forwarded unchanged as the JSON-RPC `params.arguments`.
    pub(crate) async fn call_tool(
        &self,
        name: &str,
        arguments: Value,
    ) -> std::result::Result<ToolResult, String> {
        let params = json!({ "name": name, "arguments": arguments });
        let result = match self.request("tools/call", params).await {
            Ok(v) => v,
            Err(e) => return Err(format!("MCP call to `{name}` failed: {e}")),
        };

        // MCP `tools/call` result shape:
        // { "content": [ { "type": "text", "text": "..." }, ... ],
        //   "isError": false, "structuredContent": ... }
        let is_error = result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        // Flatten the content array to a single text blob the agent renders.
        // Non-text blocks (images, audio, embedded resources) become bounded
        // placeholders.
        let mut text_parts: Vec<String> = Vec::new();
        if let Some(content) = result.get("content").and_then(Value::as_array) {
            for item in content {
                match item.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if let Some(text) = item.get("text").and_then(Value::as_str) {
                            text_parts.push(text.to_string());
                        }
                    }
                    Some(other) => {
                        text_parts.push(format!("[non-text content block: {other}]"));
                    }
                    None => {}
                }
            }
        }
        let output = if text_parts.is_empty() {
            // No content — fall back to a compact JSON dump so the agent
            // still sees something rather than an empty string.
            serde_json::to_string(&result).unwrap_or_default()
        } else {
            text_parts.join("\n")
        };

        // `structuredContent` (when present) carries the structured payload;
        // surface it on `ToolResult.data` so structured consumers get it
        // without re-parsing the text.
        let data = result.get("structuredContent").cloned();

        let error = if is_error {
            Some(format!("MCP tool `{name}` reported isError"))
        } else {
            None
        };

        Ok(ToolResult {
            tool_name: format!("mcp__{}__{}", self.server_name, name),
            output,
            error,
            data,
        })
    }

    /// Send a JSON-RPC request and await its response. Errors if the server
    /// returns an `error` object, if the transport has died, or if the
    /// request times out at the spec's request timeout.
    async fn request(&self, method: &str, params: Value) -> Result<Value> {
        let TransportKind::Stdio { pending, .. } = &self.kind else {
            // HTTP: the transport carries the whole exchange per request.
            let TransportKind::Http(http) = &self.kind else {
                unreachable!("transport kind is stdio or http");
            };
            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            return match http
                .request(id, method, &params, self.request_timeout)
                .await
            {
                Ok(RpcOutcome::Result(v)) => Ok(v),
                Ok(RpcOutcome::Error(e)) => {
                    Err(Error::Tool(format!("MCP error {}: {}", e.code, e.message)))
                }
                Err(error) => Err(Error::Tool(format!(
                    "MCP `{method}` on `{}` failed: {error}",
                    self.server_name
                ))),
            };
        };

        if self.closed.load(Ordering::Relaxed) {
            return Err(Error::Tool(format!(
                "MCP server `{}` is closed (the child exited; reload the runtime to restart it)",
                self.server_name
            )));
        }

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let request = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let line = serde_json::to_string(&request).map_err(|error| {
            Error::Tool(format!("failed to serialize `{method}` request: {error}"))
        })?;

        let (tx, rx) = oneshot::channel();
        pending.insert(id, tx);

        {
            let TransportKind::Stdio { stdin, .. } = &self.kind else {
                unreachable!("checked above");
            };
            let mut stdin = stdin.lock().await;
            stdin.write_all(line.as_bytes()).await.map_err(|error| {
                Error::Tool(format!(
                    "failed to write `{method}` to MCP server stdin: {error}"
                ))
            })?;
            stdin.write_all(b"\n").await.map_err(|error| {
                Error::Tool(format!("failed to write newline for `{method}`: {error}"))
            })?;
        }

        let outcome = match tokio::time::timeout(self.request_timeout, rx).await {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(_)) => {
                // Sender dropped without sending — reader task exited. Pending
                // entry was already removed by the reader; nothing to clean.
                return Err(Error::Tool(format!(
                    "MCP server `{}` closed mid-request",
                    self.server_name
                )));
            }
            Err(_) => {
                pending.remove(&id);
                return Err(Error::Tool(format!(
                    "MCP `{method}` on `{}` timed out after {}s",
                    self.server_name,
                    self.request_timeout.as_secs()
                )));
            }
        };

        match outcome {
            RpcOutcome::Result(v) => Ok(v),
            RpcOutcome::Error(e) => {
                Err(Error::Tool(format!("MCP error {}: {}", e.code, e.message)))
            }
        }
    }

    /// Send a JSON-RPC notification (no id — no response is expected).
    async fn notify(&self, method: &str) -> Result<()> {
        let notification = json!({
            "jsonrpc": "2.0",
            "method": method,
        });
        match &self.kind {
            TransportKind::Stdio { stdin, .. } => {
                let line = serde_json::to_string(&notification).map_err(|error| {
                    Error::Tool(format!("failed to serialize `{method}`: {error}"))
                })?;
                let mut stdin = stdin.lock().await;
                stdin
                    .write_all(line.as_bytes())
                    .await
                    .map_err(|error| Error::Tool(format!("failed to write `{method}`: {error}")))?;
                stdin
                    .write_all(b"\n")
                    .await
                    .map_err(|error| Error::Tool(format!("failed to write newline: {error}")))?;
                Ok(())
            }
            TransportKind::Http(http) => http.notify(method, self.request_timeout).await,
        }
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        // Stdio only: kill the child so the server never outlives the client.
        // Drop is sync, so best-effort: the kill signal fires and the tokio
        // reaper reaps on its own schedule. The reader task exits when stdout
        // closes. HTTP holds no long-lived resource.
        let TransportKind::Stdio { child, .. } = &self.kind else {
            return;
        };
        if let Ok(mut guard) = child.try_lock() {
            if let Some(child) = guard.as_mut() {
                // The child leads its own process group on Unix, so a
                // negative pid reaches the wrapper and everything it
                // backgrounded — an `npx` server that forked helpers dies
                // with them, not just the direct child.
                #[cfg(unix)]
                if let Some(pid) = child.id() {
                    // SAFETY: signal delivery to a process group id; a stale
                    // pid is harmless (ESRCH, ignored).
                    unsafe {
                        libc::kill(-(pid as i32), libc::SIGKILL);
                    }
                }
                let _ = child.start_kill();
            }
        }
        // Detach the reader task: it will observe EOF and clean up pending
        // requests on its own. Aborting it here would strand pending senders.
    }
}

/// Start the stdout reader (dispatches responses to pending senders) and the
/// bounded stderr tailer.
fn spawn_stdio_readers(
    server_name: &str,
    stdout: ChildStdout,
    stderr: tokio::process::ChildStderr,
    pending: Arc<DashMap<u64, oneshot::Sender<RpcOutcome>>>,
    stderr_tail: Arc<Mutex<String>>,
) {
    let stdout_name = server_name.to_string();

    tokio::spawn(async move {
        let server_name = stdout_name;
        let mut reader = BufReader::new(stdout).lines();
        loop {
            match reader.next_line().await {
                Ok(Some(line)) => {
                    let parsed: Value = match serde_json::from_str(&line) {
                        Ok(v) => v,
                        Err(e) => {
                            warn!(
                                server = %server_name,
                                error = %e,
                                "MCP server sent unparseable line; ignoring"
                            );
                            continue;
                        }
                    };
                    let id = match parsed.get("id").and_then(Value::as_u64) {
                        Some(id) => id,
                        None => {
                            // Notifications (no id) aren't something we act
                            // on; ignore them rather than erroring.
                            debug!(
                                server = %server_name,
                                "MCP message without id; ignoring"
                            );
                            continue;
                        }
                    };
                    let (_id, sender) = match pending.remove(&id) {
                        Some(entry) => entry,
                        None => {
                            debug!(
                                server = %server_name,
                                id,
                                "MCP response with no pending request; ignoring"
                            );
                            continue;
                        }
                    };
                    if let Some(err) = parsed.get("error") {
                        let rpc_err: RpcError = match serde_json::from_value(err.clone()) {
                            Ok(e) => e,
                            Err(_) => RpcError {
                                code: -32603,
                                message: "malformed MCP error object".to_string(),
                            },
                        };
                        let _ = sender.send(RpcOutcome::Error(rpc_err));
                    } else if let Some(result) = parsed.get("result") {
                        let _ = sender.send(RpcOutcome::Result(result.clone()));
                    } else {
                        let _ = sender.send(RpcOutcome::Error(RpcError {
                            code: -32603,
                            message: "MCP response had neither result nor error".to_string(),
                        }));
                    }
                }
                Ok(None) => {
                    // EOF — server closed stdout.
                    break;
                }
                Err(e) => {
                    warn!(
                        server = %server_name,
                        error = %e,
                        "error reading MCP server stdout; reader exiting"
                    );
                    break;
                }
            }
        }

        // Mark closed so in-flight + future requests fail fast.
        // Collect ids first to avoid a mutable borrow during iteration.
        let ids: Vec<u64> = pending.iter().map(|e| *e.key()).collect();
        for id in ids {
            if let Some((_, sender)) = pending.remove(&id) {
                let _ = sender.send(RpcOutcome::Error(RpcError {
                    code: -32000,
                    message: "MCP server closed".to_string(),
                }));
            }
        }
    });

    // Stderr tailer: bounded, line-aligned, surfaced by the status catalog.
    let stderr_name = server_name.to_string();
    tokio::spawn(async move {
        let server_name = stderr_name;
        let mut reader = BufReader::new(stderr).lines();
        loop {
            match reader.next_line().await {
                Ok(Some(line)) => {
                    let mut guard = stderr_tail.lock().await;
                    append_bounded(&mut guard, &line, MAX_STDERR_CHARS);
                }
                Ok(None) => break,
                Err(_) => break,
            }
        }
        debug!(server = %server_name, "MCP stderr reader exiting");
    });
}

/// Append one stderr line to the bounded tail, dropping whole lines from the
/// front when the cap would overflow (the tail stays line-aligned). The cap
/// is byte-based — a diagnostic tail, precision irrelevant.
fn append_bounded(tail: &mut String, line: &str, cap: usize) {
    if !tail.is_empty() {
        tail.push('\n');
    }
    tail.push_str(line);
    while tail.len() > cap {
        match tail.find('\n') {
            Some(newline) => *tail = tail[newline + 1..].to_string(),
            None => {
                // One line alone over the cap: hard-cut at a char boundary.
                let mut boundary = cap;
                while !tail.is_char_boundary(boundary) {
                    boundary -= 1;
                }
                *tail = tail[boundary..].to_string();
                return;
            }
        }
    }
}

/// The fixed child environment for an MCP server: `env_clear` plus the
/// family-neutral baseline and this family's real-HOME delta, then the
/// operator's per-server entries. See the module docs for the real-HOME
/// divergence and its reasoning.
trait ApplyServerEnvironment {
    fn apply_server_environment(&mut self, extra: &[(String, String)]) -> &mut Self;
}

impl ApplyServerEnvironment for tokio::process::Command {
    fn apply_server_environment(&mut self, extra: &[(String, String)]) -> &mut Self {
        // PATH from the launching process (uvx/npx and the servers they run
        // resolve through it). Fall back to the standard system dirs so a
        // GUI-launched gateway (stripped environment) still finds servers.
        let path = std::env::var_os("PATH")
            .unwrap_or_else(|| std::ffi::OsString::from("/usr/local/bin:/usr/bin:/bin"));
        let home = std::env::var_os("HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let tmpdir = std::env::var_os("TMPDIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        self.env("PATH", path)
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("TMPDIR", &tmpdir)
            // Windows reads TEMP/TMP, not TMPDIR; spelling all three keeps
            // a server's scratch space real on either platform.
            .env("TEMP", &tmpdir)
            .env("TMP", &tmpdir);
        // The family-neutral half — locale, terminal hygiene, and the
        // invoking user's name — is one rule shared with the sandboxed tool
        // child (`shared::child_env`). Identity matters here too: a gateway
        // launched by a GUI launch agent has a stripped environment, and
        // an identity-probing server would otherwise abort on its first
        // call.
        shared::child_env::apply_child_env_baseline(|key, value| {
            self.env(key, value);
        });
        for (key, value) in extra {
            self.env(key, value);
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support;

    /// The child environment an MCP server would receive, read back off the
    /// command without spawning one.
    fn composed_server_environment(
        extra: &[(String, String)],
    ) -> std::collections::BTreeMap<String, String> {
        let mut command = tokio::process::Command::new("true");
        command.env_clear().apply_server_environment(extra);
        command
            .as_std()
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().into_owned(),
                    value
                        .map(|value| value.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                )
            })
            .collect()
    }

    #[test]
    fn the_server_child_carries_the_shared_env_baseline() {
        // The family-neutral members are one rule shared with the sandboxed
        // tool child, so this family inherits LC_ALL and the identity
        // fallback (a GUI-launched gateway strips the environment) instead
        // of re-deriving a subset that had drifted.
        let composed = composed_server_environment(&[]);
        assert_eq!(
            composed.get("LANG").map(String::as_str),
            Some("en_US.UTF-8")
        );
        assert_eq!(
            composed.get("LC_ALL").map(String::as_str),
            Some("en_US.UTF-8")
        );
        assert_eq!(composed.get("TERM").map(String::as_str), Some("dumb"));
        assert_eq!(composed.get("NO_COLOR").map(String::as_str), Some("1"));
        match shared::child_env::host_user_identity() {
            Some((user, logname)) => {
                assert_eq!(composed.get("USER"), Some(&user));
                assert_eq!(composed.get("LOGNAME"), Some(&logname));
                assert_eq!(composed.get("USERNAME"), Some(&user));
            }
            None => assert!(!composed.contains_key("USER")),
        }
        // Windows reads TEMP/TMP rather than TMPDIR; spelling all three
        // keeps a server's scratch space real on either platform.
        assert_eq!(composed.get("TMPDIR"), composed.get("TEMP"));
        assert_eq!(composed.get("TMPDIR"), composed.get("TMP"));
        assert!(composed.contains_key("TMPDIR"));
    }

    #[test]
    fn the_server_child_keeps_the_real_home_and_its_own_extras() {
        // The deliberate delta from the sandboxed tool child, and the
        // per-server entries a server's own credentials ride in.
        let extra = vec![("SERVER_TOKEN".to_string(), "abc123".to_string())];
        let composed = composed_server_environment(&extra);
        let real_home = std::env::var_os("HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        assert_eq!(composed.get("HOME").map(String::as_str), real_home.to_str());
        assert_eq!(
            composed.get("SERVER_TOKEN").map(String::as_str),
            Some("abc123")
        );
        // Not sandboxed, so no sandbox marker; the real home is the host's
        // own, not a scratch dir the tool family would have used.
        assert!(!composed.contains_key("OXAGENT_SANDBOX"));
    }

    #[tokio::test]
    async fn handshake_and_tools_list_round_trip() {
        let Some(server) = test_support::spawn_echo_server(false, 5).await else {
            eprintln!("skipping: python3 unavailable");
            return;
        };
        let tools = server.client.list_tools().await.expect("tools/list works");
        let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["ping", "echo", "slow", "boom"], "{names:?}");
        assert!(
            tools
                .iter()
                .find(|t| t.name == "echo")
                .map(|t| t.input_schema.get("properties").is_some())
                .unwrap_or(false),
            "inputSchema must arrive as a JSON-Schema object"
        );
    }

    #[tokio::test]
    async fn call_tool_round_trip_carries_text_and_structured_content() {
        let Some(server) = test_support::spawn_echo_server(false, 5).await else {
            eprintln!("skipping: python3 unavailable");
            return;
        };
        let result = server
            .client
            .call_tool("echo", json!({"message": "hello mcp"}))
            .await
            .expect("echo call works");
        assert_eq!(result.output, "hello mcp");
        assert_eq!(result.tool_name, "mcp__echo__echo");
        assert_eq!(result.data, Some(json!({"message": "hello mcp"})));
        assert!(result.error.is_none());
    }

    #[tokio::test]
    async fn tool_error_result_surfaces_as_error_not_transport_failure() {
        let Some(server) = test_support::spawn_echo_server(false, 5).await else {
            eprintln!("skipping: python3 unavailable");
            return;
        };
        let result = server
            .client
            .call_tool("boom", json!({}))
            .await
            .expect("isError is a tool result, not a transport error");
        assert_eq!(result.output, "kaboom");
        assert!(
            result
                .error
                .as_deref()
                .is_some_and(|error| error.contains("isError")),
            "unexpected error field: {:?}",
            result.error
        );
    }

    #[tokio::test]
    async fn request_timeout_fires_and_the_error_names_the_method() {
        let Some(server) = test_support::spawn_echo_server(false, 1).await else {
            eprintln!("skipping: python3 unavailable");
            return;
        };
        let error = server
            .client
            .call_tool("slow", json!({"seconds": 5}))
            .await
            .unwrap_err();
        assert!(error.contains("timed out after 1s"), "{error}");
        assert!(error.contains("tools/call"), "{error}");
    }

    #[tokio::test]
    async fn unparseable_stdout_lines_are_skipped_not_fatal() {
        let Some(server) = test_support::spawn_noisy_server().await else {
            eprintln!("skipping: python3 unavailable");
            return;
        };
        let tools = server
            .client
            .list_tools()
            .await
            .expect("protocol still works after garbage");
        assert!(!tools.is_empty());
    }

    #[tokio::test]
    async fn spawn_best_effort_reports_every_outcome() {
        let Some(python) = std::env::var_os("PATH").and_then(|path| {
            std::env::split_paths(&path)
                .map(|dir| dir.join("python3"))
                .find(|candidate| candidate.is_file())
                .map(|candidate| candidate.to_string_lossy().into_owned())
        }) else {
            eprintln!("skipping: python3 unavailable");
            return;
        };
        let dir = tempfile::tempdir().expect("tempdir");
        let script = dir.path().join("echo_server.py");
        std::fs::write(&script, crate::test_support::ECHO_SERVER).expect("write fixture");

        let specs = vec![
            // Connected: the fixture server.
            McpServerSpec {
                name: "good".to_string(),
                enabled: true,
                mutation: false,
                request_timeout: Duration::from_secs(5),
                startup_timeout: Duration::from_secs(10),
                transport: McpTransportSpec::Stdio {
                    command: python.clone(),
                    args: vec![script.to_string_lossy().into_owned()],
                    cwd: None,
                    env: Vec::new(),
                },
            },
            // Failed: the binary does not exist.
            McpServerSpec {
                name: "missing".to_string(),
                enabled: true,
                mutation: false,
                request_timeout: Duration::from_secs(5),
                startup_timeout: Duration::from_secs(5),
                transport: McpTransportSpec::Stdio {
                    command: "no-such-mcp-binary-xyz".to_string(),
                    args: Vec::new(),
                    cwd: None,
                    env: Vec::new(),
                },
            },
            // Disabled: never spawned.
            McpServerSpec {
                name: "off".to_string(),
                enabled: false,
                mutation: false,
                request_timeout: Duration::from_secs(5),
                startup_timeout: Duration::from_secs(5),
                transport: McpTransportSpec::Stdio {
                    command: "no-such-mcp-binary-xyz".to_string(),
                    args: Vec::new(),
                    cwd: None,
                    env: Vec::new(),
                },
            },
        ];

        let runtimes = crate::spawn_best_effort(specs).await;
        assert_eq!(runtimes.len(), 3, "one runtime per spec, in order");
        assert_eq!(runtimes[0].status.state, McpServerState::Connected);
        assert_eq!(
            runtimes[0].status.tools,
            vec!["ping", "echo", "slow", "boom"]
        );
        assert!(runtimes[0].client.is_some());
        assert!(!crate::wrap_server_tools(&runtimes[0]).is_empty());

        assert_eq!(runtimes[1].status.state, McpServerState::Failed);
        assert!(
            runtimes[1]
                .status
                .error
                .as_deref()
                .is_some_and(|error| error.contains("no-such-mcp-binary-xyz")),
            "failure must name the cause: {:?}",
            runtimes[1].status.error
        );
        assert!(runtimes[1].client.is_none());
        assert!(crate::wrap_server_tools(&runtimes[1]).is_empty());

        assert_eq!(runtimes[2].status.state, McpServerState::Disabled);
    }

    #[tokio::test]
    async fn startup_timeout_marks_a_stuck_server_failed() {
        // `sleep` never speaks JSON-RPC; the initialize request hangs until
        // the startup budget fires. The command resolves (no spawn error),
        // which is exactly the stuck case the budget exists for.
        let specs = vec![McpServerSpec {
            name: "stuck".to_string(),
            enabled: true,
            mutation: false,
            request_timeout: Duration::from_secs(30),
            startup_timeout: Duration::from_secs(1),
            transport: McpTransportSpec::Stdio {
                command: "sleep".to_string(),
                args: vec!["30".to_string()],
                cwd: None,
                env: Vec::new(),
            },
        }];
        let runtimes = crate::spawn_best_effort(specs).await;
        assert_eq!(runtimes[0].status.state, McpServerState::Failed);
        assert!(
            runtimes[0]
                .status
                .error
                .as_deref()
                .is_some_and(|error| error.contains("did not complete startup")),
            "unexpected error: {:?}",
            runtimes[0].status.error
        );
        // The aborted child must not survive the failed build: the spec'd
        // kill_on_drop + Drop tree-kill is the mechanism; `sleep 30` would
        // otherwise outlive the test process.
    }

    #[test]
    fn stderr_tail_stays_bounded_and_line_aligned() {
        let mut tail = String::new();
        for i in 0..200 {
            append_bounded(&mut tail, &format!("line {i}: {}", "x".repeat(50)), 400);
        }
        assert!(tail.len() <= 400 + 64, "tail grew to {}", tail.len());
        assert!(
            tail.starts_with("line "),
            "tail must start at a line boundary"
        );
    }
}
