//! MCP (Model Context Protocol) client for OxAgent's agent loop.
//!
//! Spawns/connects to operator-configured MCP servers (`[mcp]` in
//! `config.toml`) and exposes their tools as OxAgent [`tools::Tool`]s in the
//! immutable runtime catalog alongside the built-ins.
//!
//! ## Crate topology
//!
//! Mirrors `crates/swarm`: defines its clients + tool wrapper here, exposes
//! [`spawn_best_effort`] + [`wrap_server_tools`], and leaves catalog assembly
//! to the runtime (which owns the agent pool). This crate depends on `tools` +
//! `shared` only; the `agent` crate does **not** depend on it — the runtime
//! hands the discovered tools in as `Arc<dyn Tool>` via the existing
//! `register_dyn` seam, so `agent` stays a leaf. The `[mcp]` config section
//! lives in `crates/config` (TOML shape + validation); this crate owns the
//! transport-neutral [`McpServerSpec`] and the runtime converts.
//!
//! ## Startup contract: best-effort, never strict
//!
//! A server that fails to start (spawn error, handshake timeout,
//! `tools/list` failure) is recorded in [`McpServerStatus`] with the error
//! and its tools are simply absent from the catalog. Unlike the removed v1
//! integration, a dead MCP server never rejects the runtime generation: a
//! flaky `npx` server must not take the gateway (or a settings reload) down
//! with it. The operator sees the failure in `GET /api/v1/mcp/servers`.
//!
//! ## Tool surface
//!
//! Tools register under the `mcp__<server>__<tool>` namespace, so they cannot
//! collide with built-ins or with other servers' tools. A server's advertised
//! `inputSchema` is already a JSON-Schema object — it flows into
//! [`tools::ToolSchema::parameters`] unchanged. The tool list is discovered
//! once per generation; mid-generation server changes (a crashed child, a
//! config edit) surface as failed calls or the next reload, never as a
//! mutated wire surface.

mod http;

pub mod client;
pub mod tool;

#[cfg(test)]
pub(crate) mod test_support;

pub use client::{
    McpClient, McpServerRuntime, McpServerSpec, McpServerState, McpServerStatus, McpTransportSpec,
    RemoteTool,
};
pub use tool::{mcp_tool_name, McpTool};

use std::sync::Arc;

use tools::Tool;

/// Startup warnings for `[mcp]` servers whose tools will run **ungated**.
///
/// `mutation` is the operator's declaration, never a detection: a server that
/// does not set `mutation = true` is treated as read-only, so its tools take no
/// approval pause under `prompt`/`workspace` policy and do not run serial-only.
/// One warning per enabled server that never declared it — startup would
/// otherwise carry an under-annotated server that writes as freely as `read`.
/// Emitting these is advisory: startup proceeds either way.
fn ungated_warnings(specs: &[McpServerSpec]) -> Vec<String> {
    specs
        .iter()
        .filter(|spec| spec.enabled && !spec.mutation)
        .map(|spec| {
            format!(
                "MCP server `{}` does not set `mutation = true`: its tools run without an \
                 approval pause under prompt/workspace policy. Set \
                 [mcp.servers.{}].mutation = true if it can write.",
                spec.name, spec.name
            )
        })
        .collect()
}

/// Spawn every configured server, best-effort. One [`McpServerRuntime`] per
/// input spec, in input order: a `Connected` runtime carries the live client
/// and its advertised tools; a `Failed`/`Disabled` runtime carries the status
/// and no client. Never returns `Err` — per-server failures are the value,
/// not an error.
pub async fn spawn_best_effort(specs: Vec<McpServerSpec>) -> Vec<McpServerRuntime> {
    // The `mutation` annotation is a declaration, not a detection: an
    // under-annotated server's tools are treated as read-only, so its writes
    // take no approval pause under `prompt`/`workspace` policy. Nothing else
    // in the surface says so at the moment the server comes up.
    for warning in ungated_warnings(&specs) {
        tracing::warn!("{warning}");
    }
    let mut runtimes = Vec::with_capacity(specs.len());
    for spec in specs {
        if !spec.enabled {
            tracing::info!(server = %spec.name, "MCP server disabled; skipping");
            runtimes.push(McpServerRuntime::disabled(spec));
            continue;
        }
        let startup_budget = spec.startup_timeout;
        let outcome = tokio::time::timeout(startup_budget, spawn_connected(&spec)).await;
        match outcome {
            Ok(Ok((client, remote_tools))) => {
                tracing::info!(server = %spec.name, tools = remote_tools.len(), "MCP server connected");
                runtimes.push(McpServerRuntime::connected(spec, client, remote_tools));
            }
            Ok(Err(error)) => {
                tracing::warn!(server = %spec.name, %error, "MCP server failed to start");
                runtimes.push(McpServerRuntime::failed(spec, error.to_string()));
            }
            Err(_) => {
                let error = format!(
                    "MCP server `{}` did not complete startup within {}s",
                    spec.name,
                    startup_budget.as_secs()
                );
                tracing::warn!(server = %spec.name, %error, "MCP server startup timed out");
                runtimes.push(McpServerRuntime::failed(spec, error));
            }
        }
    }
    runtimes
}

/// Spawn one server and discover its tools (spawn + `initialize` +
/// `tools/list`). The startup timeout is the caller's ([`spawn_best_effort`]);
/// each request carries the spec's request timeout.
async fn spawn_connected(
    spec: &McpServerSpec,
) -> Result<(Arc<McpClient>, Vec<RemoteTool>), shared::error::Error> {
    let client = McpClient::spawn(spec).await?;
    let remote_tools = client.list_tools().await?;
    Ok((client, remote_tools))
}

/// Wrap every tool a connected server advertises as an OxAgent [`Tool`].
/// Empty for a `Failed`/`Disabled` runtime. Sync — the discovery already
/// happened in [`spawn_best_effort`]; this only builds the wrappers.
pub fn wrap_server_tools(runtime: &McpServerRuntime) -> Vec<Arc<dyn Tool>> {
    let Some(client) = runtime.client.as_ref() else {
        return Vec::new();
    };
    runtime
        .remote_tools
        .iter()
        .map(|remote| {
            Arc::new(McpTool::new(
                &runtime.status.name,
                remote.clone(),
                Arc::clone(client),
            )) as Arc<dyn Tool>
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_tool_name_namespaces_correctly() {
        assert_eq!(
            mcp_tool_name("repo_index", "repo_context"),
            "mcp__repo_index__repo_context"
        );
    }

    #[test]
    fn disabled_spec_produces_disabled_runtime_without_client() {
        let spec = McpServerSpec {
            name: "off".to_string(),
            enabled: false,
            mutation: false,
            request_timeout: std::time::Duration::from_secs(60),
            startup_timeout: std::time::Duration::from_secs(10),
            transport: McpTransportSpec::Stdio {
                command: "definitely-not-a-real-binary".to_string(),
                args: Vec::new(),
                cwd: None,
                env: Vec::new(),
            },
        };
        let runtime = McpServerRuntime::disabled(spec);
        assert_eq!(runtime.status.state, McpServerState::Disabled);
        assert!(runtime.client.is_none());
        assert!(wrap_server_tools(&runtime).is_empty());
    }

    fn spec(name: &str, enabled: bool, mutation: bool) -> McpServerSpec {
        McpServerSpec {
            name: name.to_string(),
            enabled,
            mutation,
            request_timeout: std::time::Duration::from_secs(60),
            startup_timeout: std::time::Duration::from_secs(10),
            transport: McpTransportSpec::Stdio {
                command: "definitely-not-a-real-binary".to_string(),
                args: Vec::new(),
                cwd: None,
                env: Vec::new(),
            },
        }
    }

    /// F5: the annotation is the only thing that makes a server's tools
    /// approval-gated, so an enabled server that never declared it is exactly
    /// the case startup must name — and a declared or disabled one must not.
    #[test]
    fn ungated_warnings_cover_only_enabled_unannotated_servers() {
        let warnings = ungated_warnings(&[
            spec("annotated", true, true),
            spec("unannotated", true, false),
            spec("disabled", false, false),
        ]);
        assert_eq!(
            warnings.len(),
            1,
            "exactly the enabled, unannotated server warns: {warnings:?}"
        );
        assert!(
            warnings[0].contains("`unannotated`"),
            "the warning names the server: {}",
            warnings[0]
        );
        assert!(
            warnings[0].contains("[mcp.servers.unannotated].mutation = true"),
            "the warning names the lever: {}",
            warnings[0]
        );
    }

    /// The warning is advisory: an ungated server that fails to start still
    /// yields its ordinary `Failed` runtime, never a rejected startup.
    #[tokio::test]
    async fn an_ungated_server_still_starts_best_effort() {
        let runtimes = spawn_best_effort(vec![spec("unannotated", true, false)]).await;
        assert_eq!(runtimes.len(), 1);
        assert_eq!(runtimes[0].status.state, McpServerState::Failed);
        assert_eq!(runtimes[0].status.name, "unannotated");
    }
}
