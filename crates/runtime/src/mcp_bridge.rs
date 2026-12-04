//! The `[mcp]` config → mcp-crate bridge. The runtime is the only crate that
//! sees both sides: `config::McpConfig` (the operator's TOML) and
//! `mcp::McpServerSpec` (the client's spawn configuration). Gateway and CLI
//! surfaces read the merged catalog ([`server_catalog`]) through the runtime
//! service — they never depend on the `mcp` crate directly (the architecture
//! gate enforces that).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use config::schema::{McpApprovalMode, McpConfig, McpTransportKind};
use mcp::{McpServerRuntime, McpServerSpec, McpServerState, McpTransportSpec};
use serde::Serialize;

/// Per-server timeouts applied when the config omits them. The defaults live
/// here (not `mcp::McpServerSpec`) so the config crate's docs and this
/// resolution stay one story.
pub const DEFAULT_REQUEST_TIMEOUT_SECS: u64 = 60;
pub const DEFAULT_STARTUP_TIMEOUT_SECS: u64 = 10;

/// Convert the configured servers into spawn specs, in name order
/// (deterministic catalog + status ordering). `{workspace}` expands to the
/// configured `agent.workspace` in `command`/`args`/`cwd`; a relative
/// `cwd` resolves against the workspace. `require_approval = "all"` folds
/// into every spec's `mutation` flag, so the wrapper's gate needs no
/// config access at call time.
pub(crate) fn server_specs(mcp: &McpConfig, workspace: &Path) -> Vec<McpServerSpec> {
    let workspace_text = workspace.to_string_lossy().into_owned();
    mcp.servers
        .iter()
        .map(|(name, server)| {
            let mutation = server.mutation || mcp.require_approval == McpApprovalMode::All;
            let transport = match server.kind {
                McpTransportKind::Stdio => McpTransportSpec::Stdio {
                    command: resolve_placeholders(
                        server.command.as_deref().unwrap_or_default(),
                        &workspace_text,
                    ),
                    args: server
                        .args
                        .iter()
                        .map(|arg| resolve_placeholders(arg, &workspace_text))
                        .collect(),
                    cwd: Some(match &server.cwd {
                        Some(cwd) => {
                            let cwd = resolve_placeholders(cwd, &workspace_text);
                            let cwd = PathBuf::from(&cwd);
                            if cwd.is_absolute() {
                                cwd
                            } else {
                                workspace.join(cwd)
                            }
                        }
                        None => workspace.to_path_buf(),
                    }),
                    env: server
                        .env
                        .iter()
                        .map(|(key, value)| {
                            (key.clone(), resolve_placeholders(value, &workspace_text))
                        })
                        .collect(),
                },
                McpTransportKind::Http => McpTransportSpec::Http {
                    url: server.url.clone().unwrap_or_default(),
                    headers: server
                        .headers
                        .iter()
                        .map(|(name, value)| (name.clone(), value.clone()))
                        .collect(),
                },
            };
            McpServerSpec {
                name: name.clone(),
                enabled: server.enabled,
                mutation,
                request_timeout: std::time::Duration::from_secs(
                    server
                        .timeout_seconds
                        .unwrap_or(DEFAULT_REQUEST_TIMEOUT_SECS),
                ),
                startup_timeout: std::time::Duration::from_secs(
                    server
                        .startup_timeout_seconds
                        .unwrap_or(DEFAULT_STARTUP_TIMEOUT_SECS),
                ),
                transport,
            }
        })
        .collect()
}

/// Expand `{workspace}` to the configured workspace root.
fn resolve_placeholders(value: &str, workspace: &str) -> String {
    value.replace("{workspace}", workspace)
}

/// The operator-facing server catalog: every configured server merged with
/// its live build-time state. Shown even when the master gate is off (the
/// operator can see what is configured and what arming it would do). Also
/// serialized by the gateway's `GET /api/v1/mcp/servers`.
#[derive(Debug, Clone, Serialize)]
pub struct McpServerCatalogEntry {
    pub name: String,
    pub transport: &'static str,
    /// Whether the master feature gate is on.
    pub feature_enabled: bool,
    /// The server's own enabled flag.
    pub enabled: bool,
    pub mutation: bool,
    pub state: McpServerState,
    pub error: Option<String>,
    pub tools: Vec<String>,
    pub stderr_tail: Option<String>,
}

/// Merge the config's server list with the generation's live runtimes. A
/// configured-but-unspawned server (master off) reads `Disabled`; every
/// spawned server maps to its build-time status.
pub fn server_catalog(
    mcp: &McpConfig,
    runtimes: &[McpServerRuntime],
) -> Vec<McpServerCatalogEntry> {
    let by_name: BTreeMap<&str, &McpServerRuntime> = runtimes
        .iter()
        .map(|runtime| (runtime.status.name.as_str(), runtime))
        .collect();
    mcp.servers
        .iter()
        .map(|(name, server)| {
            let feature_enabled = mcp.enabled;
            match (feature_enabled, server.enabled, by_name.get(name.as_str())) {
                (true, true, Some(runtime)) => McpServerCatalogEntry {
                    name: name.clone(),
                    transport: runtime.status.transport,
                    feature_enabled,
                    enabled: true,
                    mutation: runtime.status.mutation,
                    state: runtime.status.state,
                    error: runtime.status.error.clone(),
                    tools: runtime.status.tools.clone(),
                    stderr_tail: runtime.status.stderr_tail.clone(),
                },
                _ => {
                    // Master off, server-level off, or missing from the
                    // generation (a reload raced a config edit): nothing is
                    // running, and the catalog says so honestly.
                    McpServerCatalogEntry {
                        name: name.clone(),
                        transport: match server.kind {
                            McpTransportKind::Stdio => "stdio",
                            McpTransportKind::Http => "http",
                        },
                        feature_enabled,
                        enabled: server.enabled,
                        mutation: server.mutation,
                        state: McpServerState::Disabled,
                        error: None,
                        tools: Vec::new(),
                        stderr_tail: None,
                    }
                }
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stdio_entry(
        command: &str,
        args: Vec<String>,
        cwd: Option<String>,
    ) -> config::schema::McpServerConfig {
        config::schema::McpServerConfig {
            command: Some(command.to_string()),
            args,
            cwd,
            ..Default::default()
        }
    }

    fn mcp_config(
        enabled: bool,
        require_approval: McpApprovalMode,
        servers: &[(&str, config::schema::McpServerConfig)],
    ) -> McpConfig {
        McpConfig {
            enabled,
            require_approval,
            servers: servers
                .iter()
                .map(|(name, server)| ((*name).to_string(), server.clone()))
                .collect(),
        }
    }

    #[test]
    fn specs_resolve_workspace_placeholders_and_defaults() {
        let mcp = mcp_config(
            true,
            McpApprovalMode::Mutations,
            &[(
                "repo_index",
                stdio_entry(
                    "uv",
                    vec!["run".to_string(), "{workspace}/tool.py".to_string()],
                    Some("sub".to_string()),
                ),
            )],
        );
        let specs = server_specs(&mcp, Path::new("/repo"));
        let [spec]: [McpServerSpec; 1] = specs.try_into().expect("one spec");
        assert_eq!(spec.name, "repo_index");
        assert!(!spec.mutation);
        assert_eq!(spec.request_timeout, std::time::Duration::from_secs(60));
        assert_eq!(spec.startup_timeout, std::time::Duration::from_secs(10));
        let McpTransportSpec::Stdio {
            command,
            args,
            cwd,
            env,
        } = spec.transport
        else {
            panic!("stdio spec expected");
        };
        assert_eq!(command, "uv");
        assert_eq!(args, vec!["run".to_string(), "/repo/tool.py".to_string()]);
        assert_eq!(cwd, Some(PathBuf::from("/repo/sub")));
        assert!(env.is_empty());
    }

    #[test]
    fn require_approval_all_flags_every_spec_mutation() {
        let mcp = mcp_config(
            true,
            McpApprovalMode::All,
            &[("reader", stdio_entry("run", Vec::new(), None))],
        );
        let [spec]: [McpServerSpec; 1] = server_specs(&mcp, Path::new("/repo"))
            .try_into()
            .expect("one spec");
        assert!(
            spec.mutation,
            "require_approval = all must gate every server's tools"
        );
    }

    #[test]
    fn catalog_reports_disabled_when_the_master_gate_is_off() {
        let mcp = mcp_config(
            false,
            McpApprovalMode::Mutations,
            &[("srv", stdio_entry("run", Vec::new(), None))],
        );

        let entries = server_catalog(&mcp, &[]);
        let [entry]: [McpServerCatalogEntry; 1] = entries.try_into().expect("one entry");
        assert!(!entry.feature_enabled);
        assert!(entry.enabled, "the server's own flag is untouched");
        assert_eq!(entry.state, McpServerState::Disabled);
        assert!(entry.tools.is_empty());
    }
}
