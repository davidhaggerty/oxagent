//! Built-in tools implementation.

use base64::Engine;
use reqwest::Client;
use scraper::{Html, Selector};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tempfile::Builder as TempDirBuilder;
use tokio::task::spawn_blocking;
use url::Url;
use uuid::Uuid;

use super::*;
use shared::command_policy::CommandWorkspaceAccess;
use shared::error::{Error, Result};
use shared::types::prefix_matches_command;
use shared::workspace::{
    canonical_nearest_ancestor,
    masked_state_denial_with_grants as masked_state_violation_with_grants,
};

// ──────────────────────────── helpers ────────────────────────────

/// The refusal for a call whose arguments did not deserialize.
///
/// `serde`'s own message is written for a developer reading a backtrace: it
/// names no tool, and for `from_value` it cannot name the field a wrong type
/// landed on either. A model pays a whole turn per refusal, so the copy says
/// which tool refused, what is wrong, and that the answer is in the schema.
/// The `Invalid params for <tool>:` prefix is load-bearing —
/// `benchmarks::tool_failure` classifies on it, so the taxonomy keeps counting
/// these as params failures rather than as new kinds of error.
pub fn invalid_params(tool: &str, error: &serde_json::Error) -> Error {
    Error::Tool(invalid_params_message(tool, error))
}

/// [`invalid_params`] as text, for a refusal that appends its own help after
/// the shared clause (`workspace_patch`).
pub fn invalid_params_message(tool: &str, error: &serde_json::Error) -> String {
    format!(
        "Invalid params for {tool}: {} — check the tool schema and call again.",
        params_detail(error)
    )
}

/// The one clause [`invalid_params`] puts after the tool name: `serde`'s
/// missing-field wording, promoted to the vocabulary the schema uses, and the
/// JSON-validity cases stated as such instead of as a column number.
fn params_detail(error: &serde_json::Error) -> String {
    let raw = error.to_string();
    // Position information is noise for a model that sent a whole JSON object.
    let raw = raw.split(" at line ").next().unwrap_or(raw.as_str());
    if let Some(field) = raw
        .strip_prefix("missing field `")
        .and_then(|rest| rest.split_once('`'))
        .map(|(field, _)| field)
    {
        return format!("missing required field `{field}`");
    }
    match error.classify() {
        serde_json::error::Category::Syntax | serde_json::error::Category::Eof => {
            "the arguments are not valid JSON".to_string()
        }
        _ => format!("the arguments do not match the schema ({raw})"),
    }
}

/// Join `path` onto the workspace and apply the checks both resolvers share:
/// reject any parent-directory component (prevents traversal before
/// canonicalize) and canonicalize the workspace (must exist for a valid
/// sandbox root). Returns the joined path and the canonical workspace.
fn prepare_sandbox_path(workspace: &Path, path: &Path) -> Result<(PathBuf, PathBuf)> {
    let full_path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        workspace.join(path)
    };

    for component in full_path.components() {
        if matches!(component, std::path::Component::ParentDir) {
            return Err(Error::Tool(
                "Path cannot contain '..' — potential directory traversal".to_string(),
            ));
        }
    }

    let canon_workspace = workspace.canonicalize().map_err(|e| {
        Error::Tool(format!(
            "Cannot resolve workspace '{}': {}",
            workspace.display(),
            e
        ))
    })?;
    Ok((full_path, canon_workspace))
}

/// The miss message for a path that classifies inside the workspace: named
/// siblings turn a garbled name into one corrected retry (the live case: a
/// model retyping a long `.oxagent/uploads/<uuid>` attachment path from
/// memory). The model could have listed the directory itself, so this grants
/// no new read access.
fn missing_in_root_error(workspace: &Path, full_path: &Path, path: &Path) -> Error {
    let mut message = format!("Path '{}' does not exist in workspace", path.display());
    if let Some(parent) = full_path.parent().filter(|dir| dir.is_dir()) {
        let mut siblings: Vec<String> = std::fs::read_dir(parent)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| !name.starts_with('.'))
            .collect();
        siblings.sort();
        if !siblings.is_empty() {
            let truncated = siblings.len() > 8;
            siblings.truncate(8);
            // The directory is shown workspace-relative so the model can
            // retype the full path verbatim; the canonical-vs-joined mismatch
            // (macOS /tmp) falls back to the joined form, which still
            // resolves.
            let dir_display = parent.strip_prefix(workspace).unwrap_or(parent).display();
            message.push_str(&format!(
                ". Nearby files in '{}': {}{}",
                dir_display,
                siblings
                    .iter()
                    .map(|name| format!("'{name}'"))
                    .collect::<Vec<_>>()
                    .join(", "),
                if truncated { ", …" } else { "" },
            ));
        }
    }
    Error::Tool(message)
}

/// Deny a path that lands on the masked state set (config dir,
/// `~/.oxagent`, `~/.oxmark` — the same candidates the shell sandbox masks).
/// This set is the boundary that survives every sandbox rung — even full
/// access keeps operator credentials closed: `secrets.json`, the gateway
/// token, the memory DB. The rule (and its dialect) lives in
/// [`shared::workspace::masked_state_denial`] so the gateway's read routes
/// cannot drift from the file tools; this wrapper adapts it to a tool error.
fn masked_state_denial(
    masks: &[PathBuf],
    full_path: &Path,
    path: &Path,
    disposition: &str,
) -> Result<()> {
    masked_state_grants_denial(masks, &[], full_path, path, disposition)
}

/// [`masked_state_denial`] with operator grants: a masked path is allowed
/// when it resolves inside one of `grants` — the full-access read list
/// ([`sandbox_read_path_in`]) or the live `config.toml` on a write.
fn masked_state_grants_denial(
    masks: &[PathBuf],
    grants: &[PathBuf],
    full_path: &Path,
    path: &Path,
    disposition: &str,
) -> Result<()> {
    match masked_state_violation_with_grants(masks, grants, full_path, path, disposition) {
        Some(message) => Err(Error::Tool(message)),
        None => Ok(()),
    }
}

/// Sandbox a path for a READ (`read`/`grep`/`glob`/`view_image`). Reads are
/// free: no workspace containment, any on-disk path resolves. The traversal
/// guard still applies, and the masked state set (see
/// [`masked_state_denial`]) is the explicit boundary that stays closed.
/// Missing paths carry the hinted miss dialect only when they classify inside
/// the workspace — an outside miss is an ordinary miss, not a boundary event.
fn sandbox_read_path(workspace: &Path, path: &Path, must_exist: bool) -> Result<PathBuf> {
    sandbox_read_path_with_policy(
        workspace,
        path,
        must_exist,
        &sandbox_mask_paths(workspace),
        &[],
    )
}

/// The read resolver a tool call uses: [`sandbox_read_path`] plus the grants
/// this call's posture carries.
///
/// Full access reads the config dir's own files — `config.toml`, its backups,
/// the gateway and telemetry logs, the hang dumps those logs point at
/// ([`config::full_access_config_read_grants`]). A run that cannot read its own
/// config cannot diagnose its own routing; that read reaches no credential,
/// because the grant list is an allowlist and `secrets.json`, the
/// `gateway-token`, and `certs/` are not on it. Every other rung — and the
/// home state dir under full access too — keeps the plain mask.
fn sandbox_read_path_in(ctx: &ToolContext, path: &Path, must_exist: bool) -> Result<PathBuf> {
    let workspace = ctx.workspace.as_path();
    if !write_jail_lifted(ctx) {
        return sandbox_read_path(workspace, path, must_exist);
    }
    let grants = config::full_access_config_read_grants();
    sandbox_read_path_with_policy(
        workspace,
        path,
        must_exist,
        &sandbox_mask_paths(workspace),
        &grants,
    )
}

/// [`sandbox_read_path`] with the mask set supplied by the caller — the seam
/// tests use to pin the masked-read boundary without depending on the host's
/// real config/home state.
#[cfg(test)]
fn sandbox_read_path_with_masks(
    workspace: &Path,
    path: &Path,
    must_exist: bool,
    masks: &[PathBuf],
) -> Result<PathBuf> {
    sandbox_read_path_with_policy(workspace, path, must_exist, masks, &[])
}

/// The resolution core behind every read resolver: `masks` deny, and `grants`
/// narrow that denial for a path that resolves inside one of them.
fn sandbox_read_path_with_policy(
    workspace: &Path,
    path: &Path,
    must_exist: bool,
    masks: &[PathBuf],
    grants: &[PathBuf],
) -> Result<PathBuf> {
    let (full_path, canon_workspace) = prepare_sandbox_path(workspace, path)?;
    masked_state_grants_denial(masks, grants, &full_path, path, "readable")?;

    if must_exist || full_path.exists() {
        let canon_path = match full_path.canonicalize() {
            Ok(canon_path) => canon_path,
            Err(_) => {
                let inside_workspace = canonical_nearest_ancestor(&full_path)
                    .is_some_and(|canonical| canonical.starts_with(&canon_workspace));
                return Err(if inside_workspace {
                    missing_in_root_error(workspace, &full_path, path)
                } else {
                    Error::Tool(format!("Path '{}' does not exist", path.display()))
                });
            }
        };
        return Ok(canon_path);
    }

    Ok(full_path)
}

/// Sandbox a path for a WRITE (`edit`/`write`/patch paths): containment vs
/// the workspace ∪ declared additional roots. Canonicalizes both workspace
/// and target to prevent:
/// - Path traversal via `../`
/// - Symlink escapes
/// - Absolute paths outside the accepted set
///
/// When containment fails, the denial must read as the workspace boundary —
/// not as a missing-file error indistinguishable from any ENOENT: the
/// `benches_` thread saw `read` on an outside path return "Cannot resolve
/// path … (os error 2)", concluded the file tools might accept outside paths,
/// and kept probing. One uniform "resolves outside workspace" dialect across
/// the write surface closes that loop. The outside-vs-missing verdict comes
/// from the nearest EXISTING ancestor (canonicalized), so symlinked workspace
/// roots (macOS /tmp → /private/tmp) classify correctly.
///
/// `allow_outside` lifts the containment (full access outside plan mode —
/// see [`write_jail_lifted`]) but never the traversal guard and never the
/// masked-state denial: full access opens the machine, not the operator's
/// credentials.
///
/// The one entry full access may write inside a mask is the live
/// `config.toml` ([`config::live_config_file_path`]): a settings file, not a
/// credential (API keys live behind `api_key_ref`), and the file a run needs
/// to edit when a knob has no Settings control. `secrets.json`, the
/// `gateway-token`, and `certs/` stay closed — the grant names one path.
fn sandbox_write_path(
    workspace: &Path,
    additional_roots: &[PathBuf],
    path: &Path,
    must_exist: bool,
    allow_outside: bool,
) -> Result<PathBuf> {
    let grants: Vec<PathBuf> = if allow_outside {
        config::live_config_file_path().into_iter().collect()
    } else {
        Vec::new()
    };
    sandbox_write_path_with_grants(
        workspace,
        additional_roots,
        path,
        must_exist,
        allow_outside,
        &grants,
    )
}

/// [`sandbox_write_path`] with the grant set supplied by the caller — the seam
/// tests use to pin the write boundary without depending on the host's real
/// config dir.
fn sandbox_write_path_with_grants(
    workspace: &Path,
    additional_roots: &[PathBuf],
    path: &Path,
    must_exist: bool,
    allow_outside: bool,
    grants: &[PathBuf],
) -> Result<PathBuf> {
    let (full_path, canon_workspace) = prepare_sandbox_path(workspace, path)?;

    if allow_outside {
        return sandbox_write_path_uncontained(
            &sandbox_mask_paths(workspace),
            grants,
            &full_path,
            path,
            must_exist,
        );
    }

    sandbox_write_path_contained(
        workspace,
        &canon_workspace,
        additional_roots,
        &full_path,
        path,
        must_exist,
        grants,
    )
}

fn sandbox_write_path_uncontained(
    masks: &[PathBuf],
    grants: &[PathBuf],
    full_path: &Path,
    path: &Path,
    must_exist: bool,
) -> Result<PathBuf> {
    masked_state_grants_denial(masks, grants, full_path, path, "writable")?;
    if must_exist || full_path.exists() {
        return full_path
            .canonicalize()
            .map_err(|_| Error::Tool(format!("Path '{}' does not exist", path.display())));
    }
    Ok(full_path.to_path_buf())
}

/// The contained write resolution (default sandbox rungs): containment vs
/// the workspace ∪ declared additional roots, uniform boundary dialect.
fn sandbox_write_path_contained(
    workspace: &Path,
    canon_workspace: &Path,
    additional_roots: &[PathBuf],
    full_path: &Path,
    path: &Path,
    must_exist: bool,
    grants: &[PathBuf],
) -> Result<PathBuf> {
    let roots = canonical_write_roots(additional_roots);
    // Containment is not enough on its own: the mask set can hold a directory
    // *inside* the workspace (a dev instance keeping its config dir in the
    // tree), and those files — gateway-token, secrets.json — sit within the
    // accepted root while being exactly what the boundary exists to refuse.
    masked_state_grants_denial(
        &sandbox_mask_paths(workspace),
        grants,
        full_path,
        path,
        "writable",
    )?;
    let is_accepted = |canonical: &Path| {
        canonical.starts_with(canon_workspace)
            || roots.iter().any(|root| canonical.starts_with(root))
    };

    if must_exist || full_path.exists() {
        let canon_path = match full_path.canonicalize() {
            Ok(canon_path) => canon_path,
            Err(_) => {
                let outside = canonical_nearest_ancestor(full_path)
                    .is_some_and(|canonical| !is_accepted(&canonical));
                return Err(if outside {
                    Error::Tool(format!(
                        "Path '{}' resolves outside workspace",
                        path.display()
                    ))
                } else {
                    missing_in_root_error(workspace, full_path, path)
                });
            }
        };
        if !is_accepted(&canon_path) {
            return Err(Error::Tool(format!(
                "Path '{}' resolves outside workspace",
                path.display()
            )));
        }
        return Ok(canon_path);
    }

    let mut nearest_existing = full_path
        .parent()
        .ok_or_else(|| Error::Tool(format!("Path '{}' has no parent", path.display())))?;
    while !nearest_existing.exists() {
        nearest_existing = nearest_existing.parent().ok_or_else(|| {
            Error::Tool(format!(
                "Path '{}' cannot be resolved within workspace",
                path.display()
            ))
        })?;
    }

    let canon_parent = nearest_existing
        .canonicalize()
        .map_err(|e| Error::Tool(format!("Cannot resolve parent directory: {}", e)))?;
    if !is_accepted(&canon_parent) {
        return Err(Error::Tool(format!(
            "Path '{}' resolves outside workspace",
            path.display()
        )));
    }

    Ok(full_path.to_path_buf())
}

/// Additional roots canonicalized for containment comparison (macOS
/// `/tmp` → `/private/tmp`: the joined path canonicalizes, the root must
/// match its spelling) and deduped.
fn canonical_write_roots(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut canonical: Vec<PathBuf> = roots
        .iter()
        .map(|root| root.canonicalize().unwrap_or_else(|_| root.clone()))
        .collect();
    canonical.sort();
    canonical.dedup();
    canonical
}

fn truncate_chars(value: String, max_chars: usize) -> String {
    value.chars().take(max_chars).collect()
}

fn tool_config_map<'a>(
    ctx: &'a ToolContext,
    tool_name: &str,
) -> Option<&'a std::collections::HashMap<String, JsonValue>> {
    ctx.config.tools.overrides.get(tool_name)
}

fn tool_config_u64(ctx: &ToolContext, tool_name: &str, key: &str) -> Option<u64> {
    tool_config_map(ctx, tool_name)?.get(key)?.as_u64()
}

fn tool_config_bool(ctx: &ToolContext, tool_name: &str, key: &str) -> Option<bool> {
    tool_config_map(ctx, tool_name)?.get(key)?.as_bool()
}

fn tool_config_string_list(ctx: &ToolContext, tool_name: &str, key: &str) -> Option<Vec<String>> {
    tool_config_map(ctx, tool_name)?
        .get(key)?
        .as_array()
        .map(|values| {
            values
                .iter()
                .filter_map(|value| value.as_str().map(str::to_owned))
                .collect()
        })
}

fn tool_allows_private_hosts(ctx: &ToolContext, tool_name: &str) -> bool {
    tool_config_bool(ctx, tool_name, "allow_private_hosts").unwrap_or(false)
}

fn normalize_host(host: &str) -> String {
    host.trim().trim_matches('.').to_ascii_lowercase()
}

fn is_blocked_host_name(host: &str) -> bool {
    let host = normalize_host(host);
    host == "localhost"
        || host == "localhost.localdomain"
        || host == "host.docker.internal"
        || host == "gateway.docker.internal"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
}

fn is_blocked_ip(ip: IpAddr) -> bool {
    let ip = ip.to_canonical();
    match ip {
        IpAddr::V4(ip) => {
            let octets = ip.octets();
            ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_broadcast()
                || ip.is_documentation()
                || ip.is_unspecified()
                || ip.is_multicast()
                || octets[0] >= 240
                || octets[0] == 0
                || (octets[0] == 100 && (64..=127).contains(&octets[1]))
                || (octets[0] == 198 && (18..=19).contains(&octets[1]))
        }
        IpAddr::V6(ip) => {
            let segments = ip.segments();
            ip.is_loopback()
                || ip.is_unspecified()
                || (segments[0] & 0xe000) != 0x2000
                || segments[0] == 0x2002
                || (segments[0] == 0x2001 && (segments[1] < 0x0200 || segments[1] == 0x0db8))
        }
    }
}

fn validate_fetch_url(allow_private: bool, tool_name: &str, url: &Url) -> Result<()> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(Error::Tool(format!(
            "{tool_name} requires an http or https URL"
        )));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(Error::Tool(format!(
            "{tool_name} does not accept credentials in URLs"
        )));
    }
    let host = url
        .host()
        .ok_or_else(|| Error::Tool(format!("{tool_name} requires a host name")))?;
    if !allow_private {
        let blocked = match host {
            url::Host::Domain(host) => is_blocked_host_name(host),
            url::Host::Ipv4(ip) => is_blocked_ip(ip.into()),
            url::Host::Ipv6(ip) => is_blocked_ip(ip.into()),
        };
        if blocked {
            return Err(Error::Tool(format!(
                "{tool_name} refuses private or local destinations"
            )));
        }
    }
    Ok(())
}

#[derive(Debug)]
struct PublicFetchDns;

impl reqwest::dns::Resolve for PublicFetchDns {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async move {
            let addresses = tokio::net::lookup_host((name.as_str(), 0))
                .await?
                .collect::<Vec<_>>();
            Ok(
                Box::new(validate_public_fetch_addresses(addresses)?.into_iter())
                    as reqwest::dns::Addrs,
            )
        })
    }
}

fn validate_public_fetch_addresses(
    addresses: Vec<std::net::SocketAddr>,
) -> std::io::Result<Vec<std::net::SocketAddr>> {
    if addresses.is_empty() || addresses.iter().any(|address| is_blocked_ip(address.ip())) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "web_fetch DNS returned no addresses or a non-public address",
        ));
    }
    Ok(addresses)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkspaceAccess {
    None,
    ReadOnly,
    ReadWrite,
}

#[derive(Debug, Clone)]
pub(crate) struct GuardedExecOptions {
    workspace_access: WorkspaceAccess,
    allow_network: bool,
    extra_read_paths: Vec<PathBuf>,
    extra_write_paths: Vec<PathBuf>,
    extra_env: Vec<(String, String)>,
    /// Extra directories prepended to the sandboxed child's PATH (e2e audit
    /// F2: per-user toolchain managers like swiftly `~/.swiftly/bin`, rustup
    /// `~/.cargo/bin`, mise/volta live outside [`SAFE_CHILD_PATH`] and were
    /// invisible to the child). Populated from
    /// `security.extra_child_path_dirs` plus auto-detected toolchain roots;
    /// also added to the sandbox's read allow-list so the interpreter tree is
    /// traversable.
    extra_path_dirs: Vec<PathBuf>,
}

impl Default for GuardedExecOptions {
    fn default() -> Self {
        Self {
            workspace_access: WorkspaceAccess::None,
            allow_network: false,
            extra_read_paths: Vec::new(),
            extra_write_paths: Vec::new(),
            extra_env: Vec::new(),
            extra_path_dirs: Vec::new(),
        }
    }
}

/// Resolve the extra child-PATH directories for a run: the operator's
/// `security.extra_child_path_dirs` plus auto-detected per-user toolchain
/// roots (swiftly). Only directories that actually exist are included — a
/// stale config entry must not shadow real entries in the joined PATH.
pub(crate) fn configured_extra_path_dirs(ctx: &ToolContext) -> Vec<PathBuf> {
    configured_extra_path_dirs_for(&ctx.config)
}

/// The config-only half of [`configured_extra_path_dirs`], for probes that
/// run outside a tool call (`available_interpreters`).
pub(crate) fn configured_extra_path_dirs_for(config: &config::Config) -> Vec<PathBuf> {
    let mut dirs = config.security.resolved_extra_child_path_dirs();
    if let Some(swiftly) = host_swiftly_bin() {
        dirs.push(swiftly);
    }
    dirs.retain(|path| path.is_dir());
    dirs
}

/// The fixed PATH directories every `process_exec` child sees beyond the
/// resolved executable's directory and the operator's
/// `security.extra_child_path_dirs`. Per-user toolchain locations (Windows
/// `%LOCALAPPDATA%` shims, macOS swiftly) cannot live in a static constant —
/// they are joined at runtime or configured by the operator.
#[cfg(not(target_os = "windows"))]
const SAFE_CHILD_PATH: &str =
    "/usr/bin:/bin:/usr/sbin:/sbin:/usr/local/bin:/opt/homebrew/bin:/opt/homebrew/sbin";

#[cfg(target_os = "windows")]
const SAFE_CHILD_PATH: &str = "C:\\Windows\\System32;C:\\Windows;C:\\Windows\\System32\\Wbem;C:\\Windows\\System32\\WindowsPowerShell\\v1.0";

/// Candidate paths for `command` inside `dir`. Windows resolves executables
/// through extension probing — `python.exe`, `npm.cmd`, `go.exe` — so a bare
/// `dir.join(command)` `is_file` check never matches and every command would
/// fail resolution before the policy layer even runs. Probe the executable
/// extensions CreateProcess would try, keeping the bare name last.
fn command_candidates(dir: &Path, command: &str) -> Vec<PathBuf> {
    if cfg!(target_os = "windows") {
        let mut candidates: Vec<PathBuf> = ["exe", "cmd", "bat", "com"]
            .iter()
            .map(|ext| dir.join(format!("{command}.{ext}")))
            .collect();
        candidates.push(dir.join(command));
        candidates
    } else {
        vec![dir.join(command)]
    }
}

// macOS occasionally rejects concurrent nested `sandbox-exec` profile
// applications with `sandbox_apply: Operation not permitted`, even when the
// profiles and scratch directories are independent. Keep the profile-apply +
// child lifetime serialized; agent tool dispatch is already ordered, and this
// makes test and runtime command execution deterministic instead of turning a
// transient kernel race into a model-visible tool failure.
static SANDBOX_EXECUTION_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn escape_sandbox_value(path: &Path) -> String {
    path.display()
        .to_string()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

/// Strip Windows' `\\?\` verbatim device prefix (and the `\\?\UNC\` form) from
/// a path spelling. Pure string rule so tests cover Windows paths on any host.
fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

/// Model-facing path spelling: no `\\?\` device prefix and no Debug string
/// escaping of backslashes or quotes.
fn clean_display_path(path: &Path) -> String {
    strip_verbatim_prefix(path).to_string_lossy().into_owned()
}

/// The negative twin of [`allow_sandbox_path`]: a positive `deny` for one
/// subtree, in both path spellings. Deliberately emits no ancestor rules —
/// denying an ancestor would break the `realpath` walk that
/// [`allow_sandbox_path`] exists to protect.
fn deny_sandbox_path(lines: &mut Vec<String>, capability: &str, path: &Path) {
    let mut paths = vec![path.to_path_buf()];
    if let Ok(canonical) = path.canonicalize() {
        if canonical != path {
            paths.push(canonical);
        }
    }
    for path in paths {
        let escaped = escape_sandbox_value(&path);
        lines.push(format!("(deny {} (literal \"{}\"))", capability, escaped));
        lines.push(format!("(deny {} (subpath \"{}\"))", capability, escaped));
    }
}

fn allow_sandbox_path(lines: &mut Vec<String>, capability: &str, path: &Path) {
    // macOS `realpath` walks a path component-by-component from root, reading
    // each ancestor directory's metadata to descend. A `(subpath "/opt/homebrew")`
    // rule grants everything *under* /opt/homebrew but NOT /opt/homebrew itself
    // or its parent /opt — so the walk dies at `/opt` with "Operation not
    // permitted" and the interpreter can't even resolve its own binary path.
    // This bit every Homebrew interpreter (python3, node, npm, go, …): the
    // command was policy-allowed and on PATH, yet `realpath` failed before it
    // could exec. Allow each ancestor directory literally so the walk succeeds.
    // `/var` is a symlink to `/private/var` on macOS, so temporary scratch
    // paths need both spellings. Otherwise child tools fail while creating
    // `$HOME/.rustup` even though `$HOME` appears to be allowlisted.
    let mut paths = vec![path.to_path_buf()];
    if let Ok(canonical) = path.canonicalize() {
        if canonical != path {
            paths.push(canonical);
        }
    }
    for path in paths {
        let escaped = escape_sandbox_value(&path);
        allow_sandbox_ancestors(lines, capability, &path);
        lines.push(format!("(allow {} (literal \"{}\"))", capability, escaped));
        lines.push(format!("(allow {} (subpath \"{}\"))", capability, escaped));
    }
}

/// Emit a literal `allow` for every ancestor directory of `path` (not including
/// `path` itself or the filesystem root). Required so `realpath`/path
/// resolution can walk into an allowlisted subtree — see `allow_sandbox_path`.
fn allow_sandbox_ancestors(lines: &mut Vec<String>, capability: &str, path: &Path) {
    let mut current = path;
    while let Some(parent) = current.parent() {
        // Stop at the root — it's always reachable. An empty or "/" parent
        // would emit a no-op rule.
        if parent.as_os_str().is_empty() || parent == Path::new("/") {
            break;
        }
        let escaped = escape_sandbox_value(parent);
        lines.push(format!("(allow {} (literal \"{}\"))", capability, escaped));
        current = parent;
    }
}

/// Sandbox reach for the git repository a **linked-worktree** workspace
/// belongs to.
///
/// The workspace grant covers a checkout, but not the repository behind it: a
/// linked worktree's admin dir (`<primary>/.git/worktrees/<name>`) and the
/// common dir it points at (objects, refs, config) sit outside the checkout, so
/// every `git` command inside the sandbox answered
/// `fatal: not a git repository: (null)` — repo detection could not reach the
/// pointer target — and a swarm child could not inspect, stage, or land its
/// own work. `shared::workspace_state::linked_repository_dirs` resolves the two
/// directories and refuses any pointer whose shape does not name a real
/// worktree admin dir, so a model-written `.git` file cannot widen the grant.
///
/// Reads always follow; writes only for a `ReadWrite` command, whose git needs
/// them for the index and the object store it writes into. A read-only command
/// keeps read reach so `git status`/`log`/`show` work at all.
#[derive(Debug, Default)]
struct RepositoryGrants {
    read: Vec<PathBuf>,
    write: Vec<PathBuf>,
}

impl RepositoryGrants {
    fn resolve(workspace: &Path, workspace_access: WorkspaceAccess) -> Self {
        let Some(dirs) = shared::workspace_state::linked_repository_dirs(workspace) else {
            return Self::default();
        };
        let mut roots = vec![dirs.gitdir, dirs.common_dir];
        roots.sort();
        roots.dedup();
        let write = if workspace_access == WorkspaceAccess::ReadWrite {
            roots.clone()
        } else {
            Vec::new()
        };
        Self { read: roots, write }
    }
}

/// Render [`RepositoryGrants`] into a Seatbelt profile: the paths themselves
/// and everything beneath them, with ancestors read-only.
///
/// `allow_sandbox_path` walks ancestors with the *same* capability, which for
/// a write grant would hand the child the directories above the repository —
/// the primary checkout, the volume root. Ancestor traversal only needs read,
/// so these grants stay exact.
fn allow_sandbox_repository_paths(lines: &mut Vec<String>, grants: &RepositoryGrants) {
    for path in &grants.read {
        allow_sandbox_path(lines, "file-read*", path);
    }
    for path in &grants.write {
        let mut spellings = vec![path.clone()];
        if let Ok(canonical) = path.canonicalize() {
            if canonical != *path {
                spellings.push(canonical);
            }
        }
        for spelling in spellings {
            let escaped = escape_sandbox_value(&spelling);
            lines.push(format!("(allow file-write* (literal \"{}\"))", escaped));
            lines.push(format!("(allow file-write* (subpath \"{}\"))", escaped));
        }
    }
}

/// Linux bubblewrap (bwrap) confinement — the Linux rung of the sandbox
/// ladder (: bwrap argv-wrap, allow-list
/// semantics, fail-closed when the runner is absent). The system root is a
/// read-only bind, the workspace is bound per access mode (unbound / read-
/// only / writable — mirroring the Seatbelt profile's semantics), the
/// scratch dir and explicit write roots are writable binds, extra read paths
/// are read-only binds (missing paths skipped), mask paths are tmpfs-shadowed
/// with empty mounts (the product-owned state dirs a command has no business
/// reading — `--tmpfs` takes one path), and network, PID, IPC, UTS,
/// and cgroup namespaces are unshared unless network is explicitly allowed.
/// A pure argv builder so the Linux wiring is testable on any platform.
#[allow(clippy::too_many_arguments)]
fn build_bwrap_argv(
    workspace: &Path,
    workspace_access: WorkspaceAccess,
    scratch_dir: &Path,
    extra_read_paths: &[PathBuf],
    extra_write_paths: &[PathBuf],
    allow_network: bool,
    mask_paths: &[PathBuf],
    command_path: &Path,
) -> Vec<std::ffi::OsString> {
    use std::ffi::OsString;
    let mut argv: Vec<OsString> = vec![
        "bwrap".into(),
        "--die-with-parent".into(),
        "--new-session".into(),
        "--unshare-pid".into(),
        "--unshare-ipc".into(),
        "--unshare-uts".into(),
        "--unshare-cgroup".into(),
        "--ro-bind".into(),
        "/".into(),
        "/".into(),
        "--dev".into(),
        "/dev".into(),
        "--proc".into(),
        "/proc".into(),
        "--tmpfs".into(),
        "/tmp".into(),
    ];
    // Shadow the product state dirs before any workspace/scratch bind so a
    // later bind that overlaps one of them wins — the masks must never punch
    // a hole in the agent's own workspace. A mask *inside* the workspace is
    // the case that ordering cannot serve (the workspace bind would restore
    // the subtree it just shadowed), so those are mounted last, below. A mask
    // that contains the workspace never reaches here — the mask set drops it
    // upstream — so a late mask can never hide the workspace root itself.
    let (nested_masks, outer_masks): (Vec<&PathBuf>, Vec<&PathBuf>) = mask_paths
        .iter()
        .partition(|path| path.starts_with(workspace));
    for path in &outer_masks {
        argv.extend(["--tmpfs".into(), (*path).clone().into()]);
    }
    if !allow_network {
        argv.extend(["--unshare-net".into()]);
    }
    match workspace_access {
        WorkspaceAccess::None => {}
        WorkspaceAccess::ReadOnly => {
            argv.extend(["--ro-bind".into(), workspace.into(), workspace.into()]);
        }
        WorkspaceAccess::ReadWrite => {
            argv.extend(["--bind".into(), workspace.into(), workspace.into()]);
        }
    }
    argv.extend(["--bind".into(), scratch_dir.into(), scratch_dir.into()]);
    for path in extra_write_paths {
        argv.extend(["--bind".into(), path.into(), path.into()]);
    }
    // A linked worktree's repository lives outside the checkout: the read-only
    // root bind above already keeps it readable, and the write half — index,
    // object store, refs — needs its own rw bind or git cannot touch it.
    for path in &RepositoryGrants::resolve(workspace, workspace_access).write {
        argv.extend(["--bind".into(), path.into(), path.into()]);
    }
    for path in extra_read_paths {
        // bwrap refuses to mount onto a symlink destination — and distros
        // resolve interpreters through symlinks (`/usr/bin/python3` →
        // `python3.13` on Debian/Ubuntu), so every such command died at bwrap
        // startup. Skip the symlink; its canonical target is also in this
        // list (the caller pushes both spellings), and anything skipped is
        // still readable through the read-only `/` bind above.
        if !path.is_symlink() && path.exists() {
            argv.extend(["--ro-bind".into(), path.into(), path.into()]);
        }
    }
    for path in &nested_masks {
        argv.extend(["--tmpfs".into(), (*path).clone().into()]);
    }
    argv.extend(["--".into(), command_path.into()]);
    argv
}

/// The product-owned state directories a sandboxed command has no legitimate
/// reason to read, resolved against the host environment: the config dir
/// (`config.toml`, `gateway-token`, `secrets.json`), the home-level state dir
/// (`memory.db`), and its pre-rename legacy spelling (a cross-volume migration
/// copies and never deletes, so the old dir can still exist). The candidate
/// set is [`config::masked_state_dir_candidates`] — the same list config
/// validation and the gateway's read routes refuse, so the masks cannot
/// drift. Only existing directories are kept — bwrap needs the mount point —
/// and never a directory that contains the workspace: the workspace bind
/// needs its mount point, and a dev instance would lose its own files. A
/// directory *inside* the workspace stays in the set and masks that subtree,
/// which is why the argv builder mounts it after the workspace bind.
fn sandbox_mask_paths(workspace: &Path) -> Vec<PathBuf> {
    mask_paths_from(config::masked_state_dir_candidates(), workspace)
}

/// [`sandbox_mask_paths`] with the candidate set supplied by the caller — the
/// seam tests use to pin the filtering rules without depending on the host's
/// real config/home state. The rules themselves live in
/// [`shared::workspace::workspace_state_masks`], which the gateway's raw-bytes
/// route resolves through too, so a workspace inside the operator state dir
/// reads the same on both.
fn mask_paths_from(candidates: Vec<PathBuf>, workspace: &Path) -> Vec<PathBuf> {
    shared::workspace::workspace_state_masks(candidates, workspace)
}

/// Fail-closed runner probe: bwrap must resolve and run a minimal sandbox on
/// this system. `--version` alone is not enough — Ubuntu 24.04 blocks
/// unprivileged user namespaces via AppArmor, so bwrap can answer `--version`
/// while every sandbox setup fails. When this probe fails, the Linux sandbox
/// falls through to the Landlock rung instead of selecting a broken bwrap.
fn bwrap_available() -> bool {
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        let version_ok = std::process::Command::new("bwrap")
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false);
        version_ok
            && std::process::Command::new("bwrap")
                .args([
                    "--ro-bind",
                    "/",
                    "/",
                    "--unshare-user",
                    "--",
                    "/bin/sh",
                    "-c",
                    "true",
                ])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .map(|status| status.success())
                .unwrap_or(false)
    })
}

/// The Darwin per-user temp/cache dirs, resolved once via `getconf`
/// (`DARWIN_USER_TEMP_DIR` / `DARWIN_USER_CACHE_DIR`). Apple toolchain shims
/// (`xcrun` and everything it fronts) locate these through the kernel, not
/// `$TMPDIR` — the child's scratch TMPDIR is ignored, and under the
/// deny-default profile every shim invocation died with
/// `xcrun: couldn't create cache file '/var/folders/.../T/xcrun_db-*'
/// (errno=Operation not permitted)`. Both dirs get read+write grants so the
/// shims work; skipped silently when getconf is missing, fails, or returns a
/// non-absolute path (non-macOS hosts), and a failure is cached like a
/// success so the probe runs at most once per process.
fn darwin_user_temp_cache_dirs() -> &'static [PathBuf] {
    static DIRS: OnceLock<Vec<PathBuf>> = OnceLock::new();
    DIRS.get_or_init(|| {
        let mut dirs: Vec<PathBuf> = Vec::new();
        for key in ["DARWIN_USER_TEMP_DIR", "DARWIN_USER_CACHE_DIR"] {
            let Ok(output) = Command::new("getconf").arg(key).output() else {
                continue;
            };
            if !output.status.success() {
                continue;
            }
            let path = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
            if path.is_absolute() && !dirs.contains(&path) {
                dirs.push(path);
            }
        }
        dirs
    })
}

/// The macOS rung's profile with the mask set resolved from the host
/// environment — the shape production uses, and the one every existing test
/// exercises.
fn build_macos_sandbox_profile(
    workspace: &Path,
    workspace_access: WorkspaceAccess,
    scratch_dir: &Path,
    extra_read_paths: &[PathBuf],
    extra_write_paths: &[PathBuf],
    allow_network: bool,
) -> String {
    build_macos_sandbox_profile_with_masks(
        workspace,
        workspace_access,
        scratch_dir,
        extra_read_paths,
        extra_write_paths,
        allow_network,
        &sandbox_mask_paths(workspace),
    )
}

/// [`build_macos_sandbox_profile`] with the mask set supplied by the caller —
/// the seam tests use to pin the mask deny without depending on the host's
/// real config/home state.
fn build_macos_sandbox_profile_with_masks(
    workspace: &Path,
    workspace_access: WorkspaceAccess,
    scratch_dir: &Path,
    extra_read_paths: &[PathBuf],
    extra_write_paths: &[PathBuf],
    allow_network: bool,
    mask_paths: &[PathBuf],
) -> String {
    let mut lines = vec![
        "(version 1)".to_string(),
        "(deny default)".to_string(),
        "(import \"system.sb\")".to_string(),
        "(allow process*)".to_string(),
        "(allow sysctl-read)".to_string(),
    ];

    allow_sandbox_path(&mut lines, "file-read*", scratch_dir);
    allow_sandbox_path(&mut lines, "file-write*", scratch_dir);

    // Darwin user temp/cache: read+write, both spellings — getconf returns
    // the /var spelling, seatbelt enforces the canonical /private/var kernel
    // path, and `allow_sandbox_path` adds the canonicalized twin (the
    // xcode-select two-spellings precedent). ~/Library/Developer is
    // deliberately NOT granted: too broad as a default write root — heavy
    // Xcode work declares it via `additional_workspaces` or redirects
    // DerivedData with `-derivedDataPath <workspace>/...`.
    //
    // Emitted BEFORE the workspace rules. Seatbelt resolves an overlapping
    // grant by the later rule, so this blanket write grant would otherwise win
    // for any workspace nested inside the temp dir — and the workspace's own
    // access level, plan mode's read-only clamp included, would silently not
    // apply to it. Commands still get temp space everywhere else.
    for dir in darwin_user_temp_cache_dirs() {
        allow_sandbox_path(&mut lines, "file-read*", dir);
        allow_sandbox_path(&mut lines, "file-write*", dir);
    }

    // The workspace's own rules come last, so they are the final word for
    // their subtree however deeply it is nested.
    if workspace_access != WorkspaceAccess::None {
        allow_sandbox_path(&mut lines, "file-read*", workspace);
    }
    match workspace_access {
        WorkspaceAccess::ReadWrite => {
            allow_sandbox_path(&mut lines, "file-write*", workspace);
        }
        // A read-only workspace needs a POSITIVE deny, not merely the absence
        // of a write grant. `(deny default)` stops protecting a subtree the
        // moment an ANCESTOR carries a write grant, and the Darwin temp/cache
        // rule above is exactly that: a `file-write* (subpath …/T)` reaching
        // any workspace that happens to live under it — which is every
        // `tempfile::tempdir()` on macOS. With only a read grant there, plan
        // mode's mount is not enforced at all and the write lands.
        WorkspaceAccess::ReadOnly | WorkspaceAccess::None => {
            deny_sandbox_path(&mut lines, "file-write*", workspace);
        }
    }

    for root in [
        "/bin",
        "/usr/bin",
        "/usr/lib",
        "/usr/libexec",
        "/usr/share",
        "/System",
        "/usr/local",
        "/opt/homebrew",
        "/opt/local",
    ] {
        allow_sandbox_path(&mut lines, "file-read*", Path::new(root));
    }

    // macOS toolchains locate the active developer directory — the SDK and
    // the linker it shells out to — through the xcode-select symlink.
    // `xcrun`/`clang`/`ld` read `/var/db/xcode_select_link`, then the SDK
    // under the developer dir it points at. Without these, `cargo check`
    // passes but `cargo test` dies at the link step with "unable to read
    // data link at '/var/db/xcode_select_link'" — the agent can compile its
    // work but never verify it (e2e soak F8). `allow_sandbox_path` also
    // allows the canonicalized target, so the link's resolution covers the
    // machine's actual developer dir; the CLT and Xcode.app literals keep
    // both installation shapes readable regardless of where the link points.
    // The link needs BOTH spellings: seatbelt enforces the canonical kernel
    // path (/private/var/...) and the /var spelling alone is not matched.
    // `/var/select/developer_dir` is the *other* xcode-select link, and the
    // one the shims actually read: `/usr/bin/python3`, `xcrun`, `clang` and
    // any `git` hook that shells out to a compiler resolve the developer dir
    // through it. Without it a sandboxed child gets "unable to read data
    // link at '/var/select/developer_dir' … Operation not permitted" and
    // every one of those tools answers "No developer tools were found" —
    // the failure `lints_python_files_when_python_is_available` was filed
    // as *environmental* for weeks.
    for root in [
        "/var/db/xcode_select_link",
        "/private/var/db/xcode_select_link",
        "/var/select/developer_dir",
        "/private/var/select/developer_dir",
        "/var/select/sh",
        "/private/var/select/sh",
        "/Library/Developer/CommandLineTools",
        "/Applications/Xcode.app",
    ] {
        allow_sandbox_path(&mut lines, "file-read*", Path::new(root));
    }

    // Xcode's own licence gate, and the one denial that reads as a lie. Any
    // toolchain shim resolved through the *full* developer dir checks the
    // licence before it runs — the acceptance record lives in this one plist
    // — and a child that cannot read it is told "You have not agreed to the
    // Xcode license agreements", exit 69, on a machine whose licence IS
    // accepted and whose full-access children build fine. Only the sandbox
    // cannot see the receipt, so the message names a licence problem on a host
    // that has none, and the natural response (`xcodebuild -license`) can
    // never fix it.
    //
    // It stays invisible until a child is pointed at full Xcode: `xcode-select
    // -p` on most hosts reports the Command Line Tools, which runs no such
    // gate, so a child that inherits no DEVELOPER_DIR never walks this path.
    // It appears the moment an operator declares `[security
    // extra_child_env] DEVELOPER_DIR` at Xcode.app — the one supported way to
    // get the full toolchain in the sandbox — and it is invisible to the
    // existing developer-dir test for the same reason.
    //
    // A bare literal, not `allow_sandbox_path`: that helper grants every
    // ancestor, which here would buy read on the whole `/Library/Preferences`
    // directory — every third-party app's stored settings — to satisfy a
    // lookup of one known file. The literal alone is what the open() needs;
    // `/Library` itself is already readable as an ancestor of the
    // CommandLineTools grant above, so the component walk still completes.
    lines.push(format!(
        "(allow file-read* (literal \"{}\"))",
        escape_sandbox_value(Path::new("/Library/Preferences/com.apple.dt.Xcode.plist"))
    ));

    // Toolchains such as Cargo and Git may load the system OpenSSL
    // configuration even when network access is disabled. Keep that narrow
    // read-only system input available without granting access to all of
    // `/etc` or enabling networking.
    for root in ["/etc/ssl", "/private/etc/ssl"] {
        allow_sandbox_path(&mut lines, "file-read*", Path::new(root));
    }

    if allow_network {
        for root in ["/etc", "/private/etc"] {
            allow_sandbox_path(&mut lines, "file-read*", Path::new(root));
        }
    }

    for path in extra_read_paths {
        allow_sandbox_path(&mut lines, "file-read*", path);
    }

    for path in extra_write_paths {
        allow_sandbox_path(&mut lines, "file-read*", path);
        allow_sandbox_path(&mut lines, "file-write*", path);
    }

    if allow_network {
        lines.push("(allow network*)".to_string());
    }

    // A linked worktree's repository lives outside its checkout; without this
    // grant every sandboxed `git` in a swarm child is dead on arrival. Emitted
    // after the workspace rules (so it never narrows them) and before the mask
    // denies (so masked state still wins).
    allow_sandbox_repository_paths(
        &mut lines,
        &RepositoryGrants::resolve(workspace, workspace_access),
    );

    // The mask set is a deny, not another allow. `(deny default)` already keeps
    // an out-of-tree state dir unreadable (the config dir, `~/.oxagent`,
    // `~/.oxmark`), but it says nothing about one that lives *inside* the
    // workspace: `OXAGENT_CONFIG_DIR=<workspace>/.cfg` is granted by the
    // workspace rule above, and it holds the gateway token, `secrets.json`, and
    // the MCP server headers. Rules resolve last-match-wins, so these come last.
    for path in mask_paths {
        deny_sandbox_path(&mut lines, "file-read*", path);
        deny_sandbox_path(&mut lines, "file-write*", path);
    }

    lines.join("\n")
}

fn resolve_command_path(extra_path_dirs: &[PathBuf], command: &str) -> Result<PathBuf> {
    resolve_command_in(std::env::var_os("PATH"), extra_path_dirs, command)
}

/// [`resolve_command_path`] for a call that carries a working directory: a
/// path-shaped `command` (`scripts/check-worktree.sh`, `./target/debug/probe`,
/// `/opt/tool/bin/x`) names a file, so it resolves against `cwd` — the working
/// directory the sandbox already jails — while a plain name keeps PATH
/// resolution. `execvp` would search PATH for a name no directory holds, so
/// without this a path-shaped command either resolves nowhere or reaches the
/// parent's own cwd; the admission that decides whether the file may run lives
/// in `process::validate_path_command`.
fn resolve_command_path_from(
    extra_path_dirs: &[PathBuf],
    command: &str,
    cwd: &Path,
) -> Result<PathBuf> {
    if command.contains('/') || command.contains('\\') {
        return resolve_path_command(command, cwd);
    }
    resolve_command_path(extra_path_dirs, command)
}

/// Resolve a path-shaped command to the file it names: absolute paths stand as
/// written, relative ones join `cwd`. Existence and the executable bit are the
/// whole test, because the caller already admitted the file; the errors name
/// the file and the two fixes (the write tools cannot set a mode, so an
/// unexecutable script is run through its interpreter).
fn resolve_path_command(command: &str, cwd: &Path) -> Result<PathBuf> {
    let raw = Path::new(command);
    let candidate = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        cwd.join(raw)
    };
    let resolved = candidate
        .canonicalize()
        .unwrap_or_else(|_| candidate.clone());
    if !resolved.is_file() {
        return Err(Error::Tool(format!(
            "Command '{command}' names no file: '{}' does not exist. Path-shaped commands resolve \
             against the working directory ({}); check the spelling, or name the executable and \
             let PATH resolve it.",
            resolved.display(),
            cwd.display()
        )));
    }
    if !is_runnable_candidate(&resolved) {
        return Err(Error::Tool(format!(
            "Command '{command}' resolves to '{}', which is not executable. Make it executable, \
             or run it through its interpreter: command `bash`, args [\"{command}\"].",
            resolved.display()
        )));
    }
    Ok(resolved)
}

/// Resolution against an explicit host PATH — the [`resolve_command_path`]
/// seam tests use to simulate the GUI-launched-gateway environment (an empty
/// host PATH).
/// A PATH candidate the child can actually run. Existence is not enough:
/// `execvp` — which both the sandboxed child and the host child use — keeps
/// searching past a file it cannot execute, so stopping at the first existing
/// candidate invents a failure the host does not have. Windows has no execute
/// bit, so existence is the whole test there.
fn is_runnable_candidate(candidate: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        candidate.is_file()
            && std::fs::metadata(candidate)
                .map(|metadata| metadata.permissions().mode() & 0o111 != 0)
                .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        candidate.is_file()
    }
}

/// The unexecutable file that most recently stood in the way of a failed
/// resolution, so the error can name it instead of sending the model to
/// install a tool that is already on disk.
fn shadow_note(shadowed: &Option<PathBuf>) -> String {
    match shadowed {
        Some(path) => format!(
            " Note: {} exists but is not executable, so it shadows the command; \
             make it executable or move it aside for resolution to find the \
             real binary.",
            path.display()
        ),
        None => String::new(),
    }
}

fn resolve_command_in(
    path_var: Option<std::ffi::OsString>,
    extra_path_dirs: &[PathBuf],
    command: &str,
) -> Result<PathBuf> {
    let mut shadowed: Option<PathBuf> = None;
    // The operator's declared `[security] extra_child_path_dirs` resolve ahead
    // of every ambient scope: the declaration is the one lever the not-found
    // error names, so a bare `command="python3"` must honor it even when the
    // host PATH (launchd's `/usr/bin:/bin:…` on a GUI-launched gateway) or the
    // fixed child PATH carries an older binary of the same name. The
    // sandboxed child's PATH already places these dirs ahead of the fixed
    // set, so resolution and the child agree on which binary runs.
    for dir in extra_path_dirs {
        for candidate in command_candidates(dir, command) {
            if is_runnable_candidate(&candidate) {
                return Ok(candidate);
            }
            if candidate.is_file() {
                shadowed = Some(candidate);
            }
        }
    }
    if let Some(path_var) = path_var.as_ref() {
        for dir in std::env::split_paths(path_var) {
            for candidate in command_candidates(&dir, command) {
                if is_runnable_candidate(&candidate) {
                    // Preserve the symlink path for rustup-managed tools. Executing
                    // the canonical target would change argv[0] from `cargo` to
                    // `rustup`, causing `cargo test -p ...` to be parsed as a rustup
                    // invocation. The sandbox adds the canonical target separately.
                    return Ok(candidate);
                }
                if candidate.is_file() {
                    shadowed = Some(candidate);
                }
            }
        }
    }

    // The gateway's own PATH is not the child's PATH: a desktop-launched
    // gateway inherits the GUI environment and commonly lacks the shell's
    // toolchain dirs (`/opt/homebrew/bin`, `~/.cargo/bin`), so a `node` that
    // is installed reads as "not found". The sandboxed child always receives
    // [`SAFE_CHILD_PATH`] plus the executable's directory, so a hit there is
    // genuinely runnable — resolve it instead of failing. The rustup shim dir
    // is a third scope: the child's PATH already carries the rustup *toolchain*
    // dirs, so the product could run cargo without admitting that it can.
    if let Some(cargo_bin) = host_cargo_bin() {
        for candidate in command_candidates(&cargo_bin, command) {
            if is_runnable_candidate(&candidate) {
                return Ok(candidate);
            }
            if candidate.is_file() {
                shadowed = Some(candidate);
            }
        }
    }

    for dir in std::env::split_paths(SAFE_CHILD_PATH) {
        for candidate in command_candidates(&dir, command) {
            if is_runnable_candidate(&candidate) {
                return Ok(candidate);
            }
            if candidate.is_file() {
                shadowed = Some(candidate);
            }
        }
    }

    Err(Error::Tool(format!(
        "Command '{command}' was not found on this machine's PATH (the host PATH or the sandbox child's fixed PATH). Retrying the same command cannot succeed. Either it is not installed, or it lives outside the sandbox child's PATH — install it, or add its directory to `[security] extra_child_path_dirs` in the config and restart the gateway so the toolchain resolves for every later run.{}",
        shadow_note(&shadowed)
    )))
}

/// The canonical interpreter / test-runner names OxAgent lets a coding agent
/// invoke (the defaults in `config::default_operator_command_policy`, plus the
/// static read-only inspection set). Probed against the sandboxed child's PATH
/// — NOT the agent process's `PATH` — so the hint reflects what the agent's
/// `process_exec` child can actually run. A model that guesses a wrong name
/// (e.g. `python` when only `python3` exists, or `python3.14`) wastes turns on
/// "command not allowed / not found"; telling it the exact available names up
/// front removes that failure mode.
fn host_rustup_home() -> Option<PathBuf> {
    let configured = std::env::var_os("RUSTUP_HOME").map(PathBuf::from);
    // Windows rustup installs under `%USERPROFILE%\.rustup` (`HOME` is usually
    // unset there); unix defaults to `$HOME/.rustup`.
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    configured
        .or_else(|| home.map(|path| path.join(".rustup")))
        .filter(|path| path.is_dir())
}

/// The Rust toolchain's shim directory (`${CARGO_HOME:-$HOME/.cargo}/bin`),
/// when installed. `cargo`, `rustc`, `rustup` and every cargo subcommand are
/// rustup-managed shims there, so this directory is a resolution scope in its
/// own right: a gateway launched from a restricted environment (the desktop
/// app's PATH is `/usr/bin:/bin:/usr/sbin:/sbin`) cannot find them, even though
/// the sandboxed child's PATH already carries the rustup toolchain dirs.
fn host_cargo_bin() -> Option<PathBuf> {
    let configured = std::env::var_os("CARGO_HOME").map(PathBuf::from);
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    let dir = configured
        .map(|cargo_home| cargo_home.join("bin"))
        .or_else(|| home.map(|path| path.join(".cargo").join("bin")))?;
    dir.is_dir().then_some(dir)
}

fn host_rustup_toolchain_paths() -> Vec<PathBuf> {
    let Some(rustup_home) = host_rustup_home() else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(rustup_home.join("toolchains")) else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path().join("bin")))
        .filter(|path| path.is_dir())
        .collect()
}

/// swiftly's per-user bin directory (`~/.swiftly/bin`), when installed. On a
/// CLT-only Mac (no full Xcode) the ONLY working Swift toolchain is
/// swiftly's — `/usr/bin/swift` errors without Xcode — so without this the
/// sandboxed child cannot compile Swift at all (e2e audit F2).
fn host_swiftly_bin() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    let bin = home.join(".swiftly").join("bin");
    bin.is_dir().then_some(bin)
}

/// The brief's available-runners probe, scoped to the run's config: the
/// candidate names must resolve through the same scopes `process_exec`
/// resolution uses — the run's declared `[security] extra_child_path_dirs`
/// (plus auto-detected swiftly) first, then the host PATH, the cargo shim
/// dir, and the fixed child PATH — so the hint never names a binary the
/// child cannot run and never withholds one it can.
pub fn available_interpreters(config: &config::Config) -> Vec<&'static str> {
    // Keep this in sync with the defaults in
    // `config::default_operator_command_policy` and the read-only allowlist in
    // `process::command_access`. These are the names worth advertising; the
    // read-only inspection tools (ls/cat/grep/…) are not interpreters.
    const CANDIDATES: &[&str] = &[
        "cargo", "python3", "pytest", "uv", "node", "npm", "npx", "go", "rustc", "deno", "bun",
    ];
    let extra_path_dirs = configured_extra_path_dirs_for(config);
    let mut names: Vec<&'static str> = CANDIDATES
        .iter()
        .filter(|name| resolve_on_safe_path(&extra_path_dirs, name).is_some())
        .copied()
        .collect();
    // Advertise `swift` ONLY when swiftly's per-user toolchain exists: the
    // PATH-visible `/usr/bin/swift` on a CLT-only Mac is an Xcode shim that
    // errors without full Xcode — advertising it would send the model into a
    // known-broken interpreter (e2e audit F2).
    if let Some(swiftly) = host_swiftly_bin() {
        if swiftly.join("swift").is_file() {
            names.push("swift");
        }
    }
    names
}

/// Resolve `command` against the directories that a `process_exec` child can
/// use. The child always gets [`SAFE_CHILD_PATH`], plus the directory
/// containing the already-resolved executable, plus the rustup toolchain dirs.
/// That second directory is important for user-installed toolchains: Cargo may
/// be a symlink in `~/.cargo/bin`, while the canonical executable and its
/// sibling `rustc` live in a rustup toolchain directory. The rustup shim dir
/// joins them so the available-runners list in the brief names what the child
/// can actually run. The run's declared extra child-PATH dirs resolve first,
/// with the same precedence [`resolve_command_in`] uses.
fn resolve_on_safe_path(extra_path_dirs: &[PathBuf], command: &str) -> Option<PathBuf> {
    // Prefer the host-resolved toolchain before the fixed system PATH. On
    // macOS `/usr/bin/cargo` is often a rustup shim; choosing it first makes
    // a child see `cargo test -p ...` as arguments to rustup rather than to
    // Cargo. The selected executable and its parent are explicitly allowlisted
    // in the child sandbox, so this still does not widen filesystem access.
    for dir in extra_path_dirs {
        for candidate in command_candidates(dir, command) {
            if is_runnable_candidate(&candidate) {
                return Some(candidate);
            }
        }
    }

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for candidate in command_candidates(&dir, command) {
                if is_runnable_candidate(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }

    if let Some(cargo_bin) = host_cargo_bin() {
        for candidate in command_candidates(&cargo_bin, command) {
            if is_runnable_candidate(&candidate) {
                return Some(candidate);
            }
        }
    }

    for dir in std::env::split_paths(&SAFE_CHILD_PATH) {
        for candidate in command_candidates(&dir, command) {
            if is_runnable_candidate(&candidate) {
                return Some(candidate);
            }
        }
    }

    None
}

fn child_path_for(executable: &Path, extra_path_dirs: &[PathBuf]) -> String {
    let mut paths = Vec::new();
    if let Some(parent) = executable.parent() {
        paths.push(parent.to_path_buf());
    }
    if let Ok(canonical) = executable.canonicalize() {
        if let Some(parent) = canonical.parent() {
            if !paths.iter().any(|path| path == parent) {
                paths.push(parent.to_path_buf());
            }
        }
    }
    paths.extend(extra_path_dirs.iter().cloned());
    paths.extend(host_rustup_toolchain_paths());
    paths.extend(std::env::split_paths(&SAFE_CHILD_PATH));
    std::env::join_paths(paths)
        .expect("the fixed sandbox PATH and executable parent must be valid")
        .to_string_lossy()
        .into_owned()
}

fn prepare_child_environment(
    command: &mut Command,
    executable: &Path,
    scratch_dir: &Path,
    extra_env: &[(String, String)],
    extra_path_dirs: &[PathBuf],
    configured_env: &[(String, String)],
) -> Result<()> {
    let home_dir = scratch_dir.join("home");
    let tmp_dir = scratch_dir.join("tmp");
    fs::create_dir_all(&home_dir)?;
    fs::create_dir_all(&tmp_dir)?;

    command
        .env_clear()
        .env("PATH", child_path_for(executable, extra_path_dirs))
        .env("HOME", &home_dir)
        .env("USERPROFILE", &home_dir)
        .env("TMPDIR", &tmp_dir)
        .env("TEMP", &tmp_dir)
        .env("TMP", &tmp_dir)
        .env("OXAGENT_SANDBOX", "1");

    // The family-neutral half — locale, terminal hygiene, and the invoking
    // user's name — is one rule shared with every other child family
    // (`shared::child_env`), so a hygiene fix cannot land here and miss the
    // MCP server's. Identity is a name only: HOME stays the disposable
    // scratch dir, so nothing user-owned is exposed.
    shared::child_env::apply_child_env_baseline(|key, value| {
        command.env(key, value);
    });

    // HOME is intentionally disposable, but Rustup stores the selected
    // toolchain and default channel outside the project. Preserve that
    // read-only input explicitly so Cargo remains usable inside the child
    // sandbox without exposing the host HOME or allowing writes to it.
    if let Some(rustup_home) = host_rustup_home() {
        command.env("RUSTUP_HOME", rustup_home);
    }

    // Git identity: HOME is a scratch dir, so the child cannot see the
    // operator's gitconfig — without a fallback identity every `git commit`
    // the agent runs dies with "Please tell me who you are". Seed the same
    // synthetic identity the product's own repo-init commits use
    // (`git::initialize_empty_repository`); commits made by the agent are
    // attributed to OxAgent, which is the honest authorship.
    command.env("GIT_AUTHOR_NAME", GIT_FALLBACK_NAME);
    command.env("GIT_AUTHOR_EMAIL", "agent@localhost");
    command.env("GIT_COMMITTER_NAME", GIT_FALLBACK_NAME);
    command.env("GIT_COMMITTER_EMAIL", "agent@localhost");

    // Operator-declared machine facts (`[security] extra_child_env`): a
    // DEVELOPER_DIR, an ANDROID_HOME, whatever the machine's toolchains
    // require. Config-owned values land before the per-call env, so a
    // model-supplied variable still wins. `Config::validate` rejects
    // overrides of the sandbox-owned names above.
    for (key, value) in configured_env {
        command.env(key, value);
    }

    for (key, value) in extra_env {
        command.env(key, value);
    }

    Ok(())
}

/// The email a full-access child commits under when the host declares none.
/// Git's own lowest-precedence identity source: an explicitly configured
/// `user.email` still wins, so this can never misattribute a commit the
/// operator could already make — which is why the full-access child gets this
/// rather than the `GIT_AUTHOR_*` seeding the sandboxed child needs.
const GIT_FALLBACK_EMAIL: &str = "agent@localhost";

/// The full-access child name when the host configures no `user.name`. Git has
/// `EMAIL` for the lowest-precedence email but no equivalent name variable:
/// with no `user.name` and no `GIT_AUTHOR_NAME` it falls back to the passwd
/// gecos field, which is empty on GitHub Linux runners (`empty ident name`).
/// Seeded only when `git config --get user.name` finds nothing, so a host
/// identity is never overridden.
const GIT_FALLBACK_NAME: &str = "OxAgent";

fn fallback_git_name(host_name: Option<&str>) -> Option<&'static str> {
    match host_name.map(str::trim) {
        None | Some("") => Some(GIT_FALLBACK_NAME),
        Some(_) => None,
    }
}

fn host_git_user_name() -> Option<String> {
    let output = Command::new("git")
        .args(["config", "--get", "user.name"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let name = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!name.is_empty()).then_some(name)
}

/// Prepare a full-access child with the host's normal Git/SSH/GitHub lookup
/// paths, without forwarding arbitrary secret-bearing environment variables.
/// Credentials remain in the host auth stores; they are never placed in the
/// model context or command arguments.
///
/// The curated host list is the whole environment, which leaves machine facts
/// like `DEVELOPER_DIR` or `ANDROID_HOME` invisible — they are neither secrets
/// nor part of the list, so a full-access child that claims to be the host
/// still cannot run the host's toolchain without the model hand-wrapping every
/// command in `env VAR=… cmd`. `[security] extra_child_env` is exactly the
/// operator's declaration for that gap, so it is applied here too, after the
/// inherited values (an explicit declaration outranks an ambient one, and
/// `Config::validate` already refuses sandbox-owned names).
///
/// Git identity is the one thing the host list cannot be trusted to supply.
/// The full-access child sees the host's real `HOME`, so it sees the host's
/// gitconfig — but a machine without one gets "Author identity unknown" from
/// every `git commit` the agent runs, because git rejects its own auto-detected
/// address when the host name carries no domain. [`GIT_FALLBACK_EMAIL`] is
/// seeded ahead of the passthrough list for exactly that host. Email has git's
/// `EMAIL` lowest-precedence fallback, but name has none: a host with no
/// `user.name` gets [`GIT_FALLBACK_NAME`] through `GIT_AUTHOR_NAME` and
/// `GIT_COMMITTER_NAME` so CI machines with an empty passwd gecos can commit.
/// The gateway's own PATH plus the toolchain directories the product already
/// knows about — [`SAFE_CHILD_PATH`], the rustup toolchain dirs, the cargo shim
/// dir — with the host's entries kept in order, and no duplicates.
/// Operator-declared `[security] extra_child_path_dirs` sit ahead of the host
/// entries: a declaration is an explicit statement about where this machine's
/// toolchains live, so it outranks the ambient launchd environment the same
/// way it does in the sandboxed child's PATH ([`child_path_for`]).
///
/// The sandboxed child has always received that set (`child_path_for`); the
/// full-access child inherited the gateway's PATH *verbatim*, which made the top
/// rung the only one that could not run a tool the product itself names.
/// `node`, `npm` and `npx` are the sharp case: they are `/opt/homebrew/bin`
/// entries that resolve their interpreter *through PATH*, so on a gateway
/// launched with `/usr/bin:/bin:/usr/sbin:/sbin` they resolve and then die with
/// "command not found" (16 such rows in 30 days of retained sessions, and the
/// standing reason every model hand-wraps `env PATH=…`).
///
/// Appending is the point for the product's own dirs: a host PATH that already
/// lists a directory keeps it, and nothing the product appends can shadow a
/// host binary. The operator's declared extras are the exception — they are
/// prepended, because a declared toolchain dir that could not shadow an
/// ambient same-name binary would not be a lever at all.
fn host_path_with_toolchains(
    host_path: Option<std::ffi::OsString>,
    extra_path_dirs: &[PathBuf],
) -> std::ffi::OsString {
    let mut dirs: Vec<PathBuf> = extra_path_dirs.to_vec();
    for dir in host_path
        .as_ref()
        .map(|path| std::env::split_paths(path).collect::<Vec<_>>())
        .unwrap_or_default()
    {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    let mut append = |dir: Option<PathBuf>| {
        if let Some(dir) = dir {
            if !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
    };
    append(host_cargo_bin());
    for toolchain in host_rustup_toolchain_paths() {
        append(Some(toolchain));
    }
    for dir in std::env::split_paths(SAFE_CHILD_PATH) {
        append(Some(dir));
    }
    std::env::join_paths(dirs)
        .unwrap_or_else(|_| host_path.unwrap_or_else(|| std::ffi::OsString::from(SAFE_CHILD_PATH)))
}

fn prepare_host_environment(
    command: &mut Command,
    extra_path_dirs: &[PathBuf],
    configured_env: &[(String, String)],
) -> Result<()> {
    const HOST_ENVIRONMENT: &[&str] = &[
        "HOME",
        "USERPROFILE",
        "USER",
        "LOGNAME",
        "USERNAME",
        "SSH_AUTH_SOCK",
        "XDG_CONFIG_HOME",
        "GH_CONFIG_DIR",
        "GIT_CONFIG_GLOBAL",
        "GIT_CONFIG_SYSTEM",
        "EMAIL",
        "GPG_TTY",
        "LANG",
        "LC_ALL",
        "TERM",
    ];

    command.env_clear();
    let path = host_path_with_toolchains(std::env::var_os("PATH"), extra_path_dirs);
    command
        .env("PATH", path)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GH_PROMPT_DISABLED", "1")
        .env("OXAGENT_SANDBOX", "0")
        // Seeded before the passthrough list, so a host that declares its own
        // identity keeps it (it lands next) and an operator's declared value
        // outranks both (it lands last).
        .env("EMAIL", GIT_FALLBACK_EMAIL);

    if let Some(name) = fallback_git_name(host_git_user_name().as_deref()) {
        command
            .env("GIT_AUTHOR_NAME", name)
            .env("GIT_COMMITTER_NAME", name);
    }

    for name in HOST_ENVIRONMENT {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }

    for (key, value) in configured_env {
        command.env(key, value);
    }

    Ok(())
}

/// The result of a child run with a hard deadline: either the child completed
/// (killed, reaped, output captured) or the deadline fired first — in which
/// case the process group was killed and reaped before this value exists, so
/// a timed-out command never outlives the call.
#[derive(Debug)]
pub(crate) enum TimedCommandResult {
    Completed { success: bool, output: String },
    TimedOut,
}

/// The kill granularity for the deadline: the direct child plus, on unix, the
/// whole process group it leads. Commands routinely background long-lived
/// descendants (dev servers, watch modes); fd exhaustion
/// leaks exactly such detached trees, each holding pipe fds in
/// the parent until the gateway died of EMFILE.
fn kill_child_tree(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        // The child leads its own process group (`process_group(0)` at
        // spawn), so a negative pid reaches the sandbox wrapper, the shell,
        // and everything the command backgrounded. Best-effort: when the
        // group is already gone the direct-child kill below still lands.
        let pid = child.id() as i32;
        if pid > 0 {
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
    let _ = child.kill();
}

/// How long an EMFILE-denied spawn waits before its single retry: a burst of
/// parallel children usually reaps inside this window, freeing the descriptors
/// the retry needs. Persistent starvation fails the retry too and surfaces the
/// EMFILE hint — one bounded settle, never a spin.
const EMFILE_SETTLE: Duration = Duration::from_millis(250);

/// How long a forced-EOF drain waits after the process-group kill before
/// taking the bytes read so far: SIGKILL closes the inherited write ends in
/// milliseconds, so the grace only has to cover scheduling — and it keeps the
/// whole call bounded a little past the deadline even when a descendant
/// escaped the group and still holds the pipe.
#[cfg(unix)]
const DRAIN_FORCE_EOF_GRACE: Duration = Duration::from_secs(5);

/// [`std::process::Command::spawn`] with the EMFILE settle: one
/// descriptor-pressure denial gets a bounded wait and a single retry before
/// the error surfaces (the #1055 hardening freed the leak class that held
/// descriptors forever; this covers the remaining burst case, where a wave of
/// parallel children momentarily exhausts the budget). The failure on the
/// retry carries the original errno for the caller's EMFILE hint.
fn spawn_with_emfile_retry(mut command: Command) -> std::io::Result<std::process::Child> {
    match command.spawn() {
        Ok(child) => Ok(child),
        Err(error) if error.raw_os_error() == Some(libc::EMFILE) => {
            std::thread::sleep(EMFILE_SETTLE);
            command.spawn()
        }
        Err(error) => Err(error),
    }
}

/// One pipe's drain reader, shared with the waiter: bytes are appended to the
/// shared buffer as they arrive, so a forced-EOF [`PipeCapture::finish_by`]
/// keeps everything already read even when it must give up on the thread.
/// Only the reader writes; only the waiter reads.
struct PipeCapture {
    buffer: Arc<Mutex<Vec<u8>>>,
    eof: Receiver<()>,
}

impl PipeCapture {
    fn snapshot(&self) -> Vec<u8> {
        self.buffer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Take the captured bytes, waiting for EOF only until `deadline`. A
    /// reader still open past the deadline means a descendant of the (likely
    /// already exited) child holds the pipe write end — the drain forces EOF
    /// with the same process-group kill the deadline itself uses. A daemon
    /// that escaped the group (double-fork + setsid) still cannot wedge the
    /// call: the bytes read so far are returned with the reader thread left
    /// parked on the pipe — one bounded thread, never the caller's lock.
    fn finish_by(self, deadline: std::time::Instant, group_leader_pid: Option<i32>) -> Vec<u8> {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if self.eof.recv_timeout(remaining).is_ok() {
            return self.snapshot();
        }
        self.force_eof(group_leader_pid);
        self.snapshot()
    }

    #[cfg(unix)]
    fn force_eof(&self, group_leader_pid: Option<i32>) {
        if let Some(pid) = group_leader_pid.filter(|pid| *pid > 0) {
            // The group leader may already be reaped; the group survives
            // while its members do, and an empty group just errors ESRCH.
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
        // SIGKILL lands near-instantly; the grace only covers scheduling on
        // the way to EOF.
        let _ = self.eof.recv_timeout(DRAIN_FORCE_EOF_GRACE);
    }

    #[cfg(not(unix))]
    fn force_eof(&self, _group_leader_pid: Option<i32>) {}
}

/// Spawn the drain reader for one child pipe: signals EOF once the write end
/// closes, whether that happens at child exit or at the forced kill.
fn spawn_pipe_reader<R: std::io::Read + Send + 'static>(pipe: Option<R>) -> PipeCapture {
    let buffer = Arc::new(Mutex::new(Vec::new()));
    let (eof_tx, eof) = std::sync::mpsc::channel();
    let shared = Arc::clone(&buffer);
    std::thread::spawn(move || {
        if let Some(mut pipe) = pipe {
            let mut chunk = [0u8; 8192];
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => shared
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .extend_from_slice(&chunk[..n]),
                }
            }
        }
        let _ = eof_tx.send(());
    });
    PipeCapture { buffer, eof }
}

/// Spawn a child and wait with a hard deadline, capturing its output.
///
/// The deadline is enforced by the polling loop itself — no watcher thread
/// and no detached `spawn_blocking` closure: a `tokio::time::timeout` around
/// `spawn_blocking` detaches the blocking task instead of cancelling it, so
/// the old guard never ran on timeout and the child (its pipes, its blocking
/// thread, and any lock held across the wait — the sandbox-execution lock)
/// leaked until the child exited naturally. Here the polling loop kills the
/// process group at the deadline and always reaps before returning, so the
/// caller's locks and threads are released when this returns.
///
/// The bound covers the pipe drain too, not just the child's wait: a
/// cleanly-exiting command that left a descendant holding a pipe write end
/// (`nohup server … &` forks a subshell whose own stdout is still the pipe)
/// would hold `read_to_end` open forever — past the deadline, past the
/// deadline kill (which only runs on the timed-out path), and past every lock
/// the caller holds. See [`PipeCapture::finish_by`].
///
/// The `mut` binding exists for the unix process-group call below; Windows
/// hands the command to `spawn` unchanged.
#[cfg_attr(windows, allow(unused_mut))]
fn spawn_and_wait_timed(mut command: Command, timeout: Duration) -> std::io::Result<TimedOutput> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = spawn_with_emfile_retry(command)?;
    let group_leader_pid = child.id() as i32;

    // Drain the pipes on reader threads: a chatty child must never fill a
    // pipe buffer, or `try_wait` would poll a process that is blocked on
    // write and the deadline would never be observed.
    let stdout_capture = spawn_pipe_reader(child.stdout.take());
    let stderr_capture = spawn_pipe_reader(child.stderr.take());

    let mut timed_out = false;
    let started = std::time::Instant::now();
    let deadline = started + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if started.elapsed() >= timeout {
                    timed_out = true;
                    kill_child_tree(&mut child);
                    // A SIGKILLed child reaps near-instantly; a wait error
                    // leaves the TimedOut classification untouched.
                    break child.wait().ok();
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => break None,
        }
    };
    let stdout = stdout_capture.finish_by(deadline, Some(group_leader_pid));
    let stderr = stderr_capture.finish_by(deadline, Some(group_leader_pid));

    if timed_out {
        return Ok(TimedOutput::TimedOut);
    }
    let Some(status) = status else {
        return Err(std::io::Error::other("child status unavailable"));
    };
    Ok(TimedOutput::Completed(std::process::Output {
        status,
        stdout,
        stderr,
    }))
}

/// A successfully spawned background job: the child plus the scratch dir
/// that must stay alive for the child's whole life (it is the child's
/// TMPDIR). The caller hands both to the job registry, whose watcher owns
/// them until the job terminates.
pub(crate) struct DetachedSpawn {
    pub child: std::process::Child,
    pub scratch: tempfile::TempDir,
}

/// Spawn a background job's child: stdout+stderr stream append to the job's
/// spool file, and on Unix the child leads its own process group so the kill
/// path (deadline, `process_control` kill, teardown) reaches everything it
/// spawned. No wait — unlike [`spawn_and_wait_timed`], the caller's watcher
/// owns the child from here.
fn spawn_command_detached(
    mut command: Command,
    display_name: &str,
    spool_file: &std::fs::File,
) -> Result<std::process::Child> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let stream = || {
        spool_file
            .try_clone()
            .map(std::process::Stdio::from)
            .map_err(|error| {
                Error::Tool(format!(
                    "Failed to attach background job output stream: {error}"
                ))
            })
    };
    command.stdout(stream()?).stderr(stream()?);
    spawn_with_emfile_retry(command).map_err(|error| {
        let hint = if error.raw_os_error() == Some(libc::EMFILE) {
            " — the process is out of file descriptors (EMFILE): too many concurrent \
             children or a descriptor leak; run fewer commands in parallel"
        } else {
            ""
        };
        Error::Tool(format!(
            "Failed to start background job '{}': {}{}",
            display_name, error, hint
        ))
    })
}

/// Spawn a background job under the same sandbox shape the guarded
/// foreground path builds — same profile, same mounts, same child
/// environment. The sandbox execution lock serializes only profile
/// construction and the spawn itself; it is released before this returns,
/// so a minutes-long job never blocks a foreground command (the foreground
/// path holds the lock through its whole wait). The foreground path's
/// transient-profile retry inspects the child's captured stderr, which a
/// background job has already redirected into its spool — a job killed by a
/// failed profile apply surfaces as a fast `exited` notice with the
/// sandbox-exec message in the spool instead.
pub(crate) fn spawn_guarded_command_detached(
    ctx: &ToolContext,
    command_path: &Path,
    args: &[String],
    working_dir: &Path,
    options: GuardedExecOptions,
    spool_file: &std::fs::File,
) -> Result<DetachedSpawn> {
    let _sandbox_guard = SANDBOX_EXECUTION_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .map_err(|_| Error::Tool("Sandbox execution lock was poisoned".to_string()))?;
    let scratch = TempDirBuilder::new().prefix("oxagent-sandbox-").tempdir()?;
    let command = build_guarded_command(
        ctx,
        command_path,
        args,
        working_dir,
        &options,
        scratch.path(),
    )?;
    let child = spawn_command_detached(command, &command_path.display().to_string(), spool_file)?;
    Ok(DetachedSpawn { child, scratch })
}

/// Spawn a background job on the host path (full access, or a pure
/// inspection command): same environment discipline as the foreground host
/// path, detached. `inherit_host_environment` mirrors
/// [`execute_host_command_timed`] — the full-access rung applies the
/// operator's declared `[security] extra_child_env` on top of the host
/// environment; the pure path gets the fixed child allowlist only.
#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_host_command_detached(
    command_path: &Path,
    args: &[String],
    working_dir: &Path,
    scratch_prefix: &str,
    inherit_host_environment: bool,
    extra_path_dirs: &[PathBuf],
    configured_env: &[(String, String)],
    spool_file: &std::fs::File,
) -> Result<DetachedSpawn> {
    let scratch = TempDirBuilder::new().prefix(scratch_prefix).tempdir()?;
    let spawn_path = strip_verbatim_prefix(command_path);
    let mut command = Command::new(&spawn_path);
    command.args(args).current_dir(working_dir);
    if inherit_host_environment {
        prepare_host_environment(&mut command, extra_path_dirs, configured_env)?;
    } else {
        prepare_child_environment(
            &mut command,
            &spawn_path,
            scratch.path(),
            &[],
            &[],
            configured_env,
        )?;
    }
    let child = spawn_command_detached(command, &clean_display_path(&spawn_path), spool_file)?;
    Ok(DetachedSpawn { child, scratch })
}

/// The deadline outcome of [`spawn_and_wait_timed`]: `Completed` carries the
/// child's captured output, `TimedOut` means the deadline fired and the
/// process group was killed and reaped.
#[derive(Debug)]
pub(crate) enum TimedOutput {
    Completed(std::process::Output),
    TimedOut,
}

/// [`spawn_and_wait_timed`] with spawn failures mapped to the tool error
/// dialect, including the EMFILE hint — a spawn denied for descriptors is a
/// process-level emergency the model should not retry blindly.
fn run_command_timed(
    command: Command,
    display_name: &str,
    timeout: Duration,
) -> Result<TimedOutput> {
    spawn_and_wait_timed(command, timeout).map_err(|error| {
        let hint = if error.raw_os_error() == Some(libc::EMFILE) {
            " — the process is out of file descriptors (EMFILE): too many concurrent \
             children or a descriptor leak; run fewer commands in parallel"
        } else {
            ""
        };
        Error::Tool(format!(
            "Failed to execute '{}': {}{}",
            display_name, error, hint
        ))
    })
}

/// Run a command to completion (or its deadline) and render the formatted
/// output. `TimedOut` keeps its own variant so each caller renders the
/// timeout line in its own dialect.
fn timed_command_result(
    command: Command,
    display_name: &str,
    timeout: Duration,
) -> Result<TimedCommandResult> {
    match run_command_timed(command, display_name, timeout)? {
        TimedOutput::Completed(output) => {
            let (success, output) = format_command_output(output, display_name)?;
            Ok(TimedCommandResult::Completed { success, output })
        }
        TimedOutput::TimedOut => Ok(TimedCommandResult::TimedOut),
    }
}

fn format_command_output(
    output: std::process::Output,
    display_name: &str,
) -> Result<(bool, String)> {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let success = output.status.success();
    let mut result = String::with_capacity(stdout.len() + stderr.len() + 32);

    if !stdout.is_empty() {
        result.push_str(&stdout);
    }
    if !stderr.is_empty() {
        if !stdout.is_empty() {
            result.push_str("\n--- STDERR ---\n");
        }
        result.push_str(&stderr);
    }
    if !output.status.success() {
        let exit_code = output.status.code().unwrap_or(-1);
        if !result.is_empty() && !result.ends_with('\n') {
            result.push('\n');
        }
        result.push_str(&format!("Exit code: {}", exit_code));
    }
    if result.len() > MAX_OUTPUT_BYTES {
        // `String::truncate` panics when the byte offset is not a char
        // boundary — a successful multibyte-heavy command (CJK/emoji output
        // crossing 500 KB) would surface as a task-join error and the model
        // would retry blindly. Cut to the last boundary ≤ the cap instead;
        // sibling truncators (`lint.rs::cap_output`, `turn_source.rs`) do the
        // same. The caller's `from_utf8_lossy` guarantees a valid prefix.
        let end = result.floor_char_boundary(MAX_OUTPUT_BYTES);
        result.truncate(end);
        result.push_str("\n... (output truncated)");
    }

    let _ = display_name;
    Ok((success, result))
}

#[allow(clippy::too_many_arguments)]
fn execute_host_command_timed(
    command_path: &Path,
    args: &[String],
    working_dir: &Path,
    scratch_dir: &Path,
    extra_env: &[(String, String)],
    inherit_host_environment: bool,
    extra_path_dirs: &[PathBuf],
    configured_env: &[(String, String)],
    timeout: Duration,
) -> Result<TimedCommandResult> {
    let spawn_path = strip_verbatim_prefix(command_path);
    let mut command = Command::new(&spawn_path);
    command
        .args(args)
        .current_dir(working_dir)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    if inherit_host_environment {
        prepare_host_environment(&mut command, extra_path_dirs, configured_env)?;
    } else {
        prepare_child_environment(
            &mut command,
            &spawn_path,
            scratch_dir,
            extra_env,
            &[],
            configured_env,
        )?;
    }
    timed_command_result(command, &clean_display_path(&spawn_path), timeout)
}

/// [`execute_guarded_command_timed`] with the deadline discarded — a thin
/// convenience for callers that classify the result elsewhere.
/// Spawn failures from a momentarily exhausted process/memory table (ENOMEM,
/// EAGAIN) are transient: another process releases memory within milliseconds.
fn is_transient_spawn_error(err: &Error) -> bool {
    let Error::Tool(message) = err else {
        return false;
    };
    if !message.starts_with("Failed to execute '") {
        return false;
    }
    [
        "Cannot allocate memory",
        "os error 12",
        "Resource temporarily unavailable",
        "os error 11",
    ]
    .iter()
    .any(|needle| message.contains(needle))
}

pub(crate) fn execute_guarded_command_timed(
    ctx: &ToolContext,
    command_path: &Path,
    args: &[String],
    working_dir: &Path,
    options: GuardedExecOptions,
    timeout: Duration,
) -> Result<TimedCommandResult> {
    // Serialize the complete sandboxed child lifecycle, including profile
    // construction. macOS can reject concurrent nested `sandbox-exec` profile
    // application with `sandbox_apply: Operation not permitted`; locking only
    // the final wait still permits overlapping profile setup. The deadline
    // kill always reaps the child before returning, and the pipe drain is
    // bounded by the same deadline (a descendant holding the write end forces
    // the group kill), so this lock cannot be held past the call.
    let _sandbox_guard = SANDBOX_EXECUTION_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .map_err(|_| Error::Tool("Sandbox execution lock was poisoned".to_string()))?;
    let scratch = TempDirBuilder::new().prefix("oxagent-sandbox-").tempdir()?;

    // A full parallel suite on a busy host can keep fork()/exec under transient
    // ENOMEM/EAGAIN for seconds, so the spawn retry carries a bounded ~4.5s
    // budget; a rejected macOS profile still settles fast at 25ms a step.
    const GUARDED_EXEC_ATTEMPTS: u32 = 12;
    for attempt in 0..GUARDED_EXEC_ATTEMPTS {
        let command = build_guarded_command(
            ctx,
            command_path,
            args,
            working_dir,
            &options,
            scratch.path(),
        )?;
        let outcome = timed_command_result(command, &command_path.display().to_string(), timeout);
        let transient_profile_error = matches!(&outcome, Ok(TimedCommandResult::Completed {
            success: false,
            output,
        }) if output.contains("sandbox-exec: sandbox_apply: Operation not permitted"));
        let transient_spawn_error = matches!(&outcome, Err(err) if is_transient_spawn_error(err));
        if attempt + 1 < GUARDED_EXEC_ATTEMPTS && (transient_profile_error || transient_spawn_error)
        {
            // macOS occasionally rejects a fresh profile; busy CI hosts also
            // drop fork() under transient ENOMEM/EAGAIN. Bounded backoff
            // changes neither the command nor its sandbox permissions.
            let step_ms = if transient_spawn_error {
                (100 * (attempt as u64 + 1)).min(500)
            } else {
                25
            };
            std::thread::sleep(Duration::from_millis(step_ms));
            continue;
        }
        return outcome;
    }

    unreachable!("the bounded sandbox execution retry loop always returns")
}

/// The Linux "no confinement available" refusal. It names only levers that
/// actually restore the sandbox — installing bwrap or moving to a Landlock
/// kernel — because `security.sandbox_mode = "off"` is rejected outright
/// (see the guard in [`build_guarded_command`]): advising a bypass the
/// platform refuses to honour reads as an escape hatch that does not exist.
const LINUX_SANDBOX_UNAVAILABLE: &str = "Sandboxed execution on Linux requires \
     bubblewrap (bwrap) or a Landlock-capable kernel (5.13+). Install bwrap \
     (e.g. `apt install bubblewrap` or `dnf install bubblewrap`) or run on a \
     Landlock-capable kernel. There is no unconfined pass-through: \
     security.sandbox_mode = 'off' is rejected, so the command cannot run until \
     one of those two rungs is available.";

/// Per-OS rung of the sandbox ladder with the root-aware extra paths already
/// computed: macOS Seatbelt profile, Linux bwrap argv (with the Landlock
/// fallback), Windows direct-exec. Extracted from [`build_guarded_command`]
/// so the root feeding stays platform-neutral.
#[allow(clippy::too_many_arguments)]
fn build_sandbox_platform_command(
    ctx: &ToolContext,
    command_path: &Path,
    workspace_access: &WorkspaceAccess,
    scratch_dir: &Path,
    extra_read_paths: &[PathBuf],
    extra_write_paths: &[PathBuf],
    extra_path_dirs: &[PathBuf],
    allow_network: bool,
) -> Result<Command> {
    if cfg!(target_os = "macos") {
        // macOS occasionally rejects concurrent nested `sandbox-exec` profile
        // applications; that serialization and the two-spellings rules live
        // in the profile builder — here the command is just wrapped.
        let mut platform_read_paths = extra_read_paths.to_vec();
        platform_read_paths.push(command_path.to_path_buf());
        if let Ok(canonical) = command_path.canonicalize() {
            platform_read_paths.push(canonical);
        }
        if let Some(rustup_home) = host_rustup_home() {
            platform_read_paths.push(rustup_home);
        }
        // The extra child-PATH dirs must also be readable, or the interpreter
        // resolves on PATH but dies at the seatbelt boundary (F2).
        platform_read_paths.extend(extra_path_dirs.iter().cloned());
        let profile = build_macos_sandbox_profile(
            &ctx.workspace,
            *workspace_access,
            scratch_dir,
            &platform_read_paths,
            extra_write_paths,
            allow_network,
        );
        let mut sandboxed = Command::new("/usr/bin/sandbox-exec");
        sandboxed.arg("-p").arg(profile).arg(command_path);
        Ok(sandboxed)
    } else if cfg!(target_os = "linux") {
        // Linux rung of the sandbox ladder: bubblewrap with an allow-list of
        // binds mirroring the Seatbelt profile's semantics; when bwrap is
        // absent, fall back to a Landlock ruleset installed in the child
        // between fork and exec (same allow-list semantics, no network
        // restriction possible). Fail-closed either way — never pass the
        // command through unconfined.
        let mut platform_read_paths = extra_read_paths.to_vec();
        platform_read_paths.push(command_path.to_path_buf());
        if let Ok(canonical) = command_path.canonicalize() {
            platform_read_paths.push(canonical);
        }
        // Same read-allowance as the macOS rung (F2).
        platform_read_paths.extend(extra_path_dirs.iter().cloned());
        if bwrap_available() {
            let mask_paths = sandbox_mask_paths(&ctx.workspace);
            let argv = build_bwrap_argv(
                &ctx.workspace,
                *workspace_access,
                scratch_dir,
                &platform_read_paths,
                extra_write_paths,
                allow_network,
                &mask_paths,
                command_path,
            );
            let mut sandboxed = Command::new(&argv[0]);
            sandboxed.args(&argv[1..]);
            Ok(sandboxed)
        } else if landlock::landlock_available() {
            // Landlock fallback rung: an allow-list ruleset installed in the
            // child between fork and exec — same bind semantics as the bwrap
            // argv, minus network restriction. The unix-only wiring lives in
            // a compile-time gated helper so this module still compiles (and
            // unit-tests the bwrap builder) on every target.
            Ok(build_landlock_command(
                ctx,
                &platform_read_paths,
                extra_write_paths,
                workspace_access,
                scratch_dir,
                command_path,
            ))
        } else {
            Err(Error::Tool(LINUX_SANDBOX_UNAVAILABLE.to_string()))
        }
    } else if cfg!(target_os = "windows") {
        // Windows rung of the sandbox ladder: Windows ships no equivalent of
        // Seatbelt, bubblewrap, or Landlock, so the command runs directly on
        // the host under the sandbox child's environment discipline (scratch
        // HOME, scoped PATH, synthetic git identity — applied by the shared
        // tail below). Everything above the kernel line still applies:
        // command policy matching, the plan-mode read-only clamp, and the
        // approval broker all run upstream in `process_exec`. Kernel-level
        // confinement is the one absent layer — a documented platform
        // limitation, not a silent `full-access`.
        Ok(Command::new(command_path))
    } else {
        Err(Error::Tool(
            "Sandboxed execution is not supported on this platform (OxAgent sandboxes agent commands on macOS, Linux, and Windows)."
                .to_string(),
        ))
    }
}

/// Split declared additional roots into the sandbox's read/write extras for a
/// command's workspace access. Readable whenever the command may read the
/// workspace (Seatbelt is deny-default and needs the explicit grant; the
/// Linux rungs' read-only `/` bind makes the read entry redundant but
/// harmless), writable only when the command may write the workspace — the
/// plan-mode read-only clamp narrows `workspace_access` upstream, so it holds
/// here too. Pure so the split is testable on every platform.
fn additional_root_paths(
    access: WorkspaceAccess,
    roots: &[PathBuf],
) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let reads = if access != WorkspaceAccess::None {
        roots.to_vec()
    } else {
        Vec::new()
    };
    let writes = if access == WorkspaceAccess::ReadWrite {
        roots.to_vec()
    } else {
        Vec::new()
    };
    (reads, writes)
}

fn build_guarded_command(
    ctx: &ToolContext,
    command_path: &Path,
    args: &[String],
    working_dir: &Path,
    options: &GuardedExecOptions,
    scratch_dir: &Path,
) -> Result<Command> {
    let mut command = if effective_sandbox_mode(ctx) == config::SandboxMode::Off {
        return Err(Error::Tool(
            "Agent command execution requires sandbox_mode = 'non-main' or 'all' so filesystem access stays scoped to the workspace."
                .to_string(),
        ));
    } else {
        // Declared additional roots ride the extra-path plumbing the profile
        // builders already render — see [`additional_root_paths`] for the
        // read/write split. Read roots ride the read half: Seatbelt
        // grants `file-read*`, bwrap/Landlock bind them read-only (both
        // already read-grant `/`, so this is about being explicit and
        // surviving profile changes), and the arg check
        // (`validate_path_operand`) accepts operands beneath them for
        // read-only commands.
        let additional_roots = canonical_write_roots(&ctx.additional_workspaces);
        let (root_reads, root_writes) =
            additional_root_paths(options.workspace_access, &additional_roots);
        let mut extra_read_paths = options.extra_read_paths.clone();
        extra_read_paths.extend(root_reads);
        extra_read_paths.extend(ctx.config.security.resolved_sandbox_read_roots());
        let mut extra_write_paths = options.extra_write_paths.clone();
        extra_write_paths.extend(root_writes);
        build_sandbox_platform_command(
            ctx,
            command_path,
            &options.workspace_access,
            scratch_dir,
            &extra_read_paths,
            &extra_write_paths,
            &options.extra_path_dirs,
            options.allow_network,
        )?
    };

    command
        .args(args)
        .current_dir(working_dir)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());

    prepare_child_environment(
        &mut command,
        command_path,
        scratch_dir,
        &options.extra_env,
        &options.extra_path_dirs,
        &configured_extra_child_env(ctx),
    )?;
    Ok(command)
}

/// The operator's `[security] extra_child_env` map as a stable-ordered slice
/// for the child-env builder. BTreeMap iteration is sorted, so the derived
/// env is deterministic run-to-run (part of the prefix-stability contract).
pub(crate) fn configured_extra_child_env(ctx: &ToolContext) -> Vec<(String, String)> {
    ctx.config
        .security
        .extra_child_env
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}
/// Landlock fallback rung of the Linux ladder. Compile-time gated — the
/// `pre_exec` confinement closure and the `OsStrExt` byte conversions only
/// exist on Linux, and gating them here (instead of leaving them under the
/// runtime `cfg!()` branch, which compiles on every target) is what keeps
/// this module building on non-unix platforms. The whole tree is readable
/// (traversal + execution), the workspace (write mode), scratch, and
/// explicit write roots add write rights. CStrings are pre-collected: the
/// confinement itself runs between fork and exec and must not allocate.
#[cfg(target_os = "linux")]
fn build_landlock_command(
    ctx: &ToolContext,
    extra_read_paths: &[PathBuf],
    extra_write_paths: &[PathBuf],
    workspace_access: &WorkspaceAccess,
    scratch_dir: &Path,
    command_path: &Path,
) -> Command {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::process::CommandExt;

    let mut read_roots: Vec<CString> = vec![CString::new("/").expect("literal root")];
    read_roots.extend(
        extra_read_paths
            .iter()
            .filter_map(|path| CString::new(path.as_os_str().as_bytes()).ok()),
    );
    if *workspace_access != WorkspaceAccess::ReadWrite {
        read_roots.push(
            CString::new(ctx.workspace.as_os_str().as_bytes())
                .unwrap_or_else(|_| CString::new("/").expect("literal root")),
        );
    }
    let mut write_roots: Vec<CString> = Vec::new();
    if *workspace_access == WorkspaceAccess::ReadWrite {
        if let Ok(root) = CString::new(ctx.workspace.as_os_str().as_bytes()) {
            write_roots.push(root);
        }
    }
    if let Ok(root) = CString::new(scratch_dir.as_os_str().as_bytes()) {
        write_roots.push(root);
    }
    write_roots.extend(
        extra_write_paths
            .iter()
            .filter_map(|path| CString::new(path.as_os_str().as_bytes()).ok()),
    );
    // Read reach is the whole tree here, so only the write half of a linked
    // worktree's repository needs adding — without it git cannot write its
    // index or object store and the child cannot land its work.
    write_roots.extend(
        RepositoryGrants::resolve(&ctx.workspace, *workspace_access)
            .write
            .iter()
            .filter_map(|path| CString::new(path.as_os_str().as_bytes()).ok()),
    );
    let mut sandboxed = Command::new(command_path);
    // SAFETY: the closure only performs async-signal-safe syscalls on
    // pre-collected CStrings (no allocation after the fork).
    unsafe {
        sandboxed.pre_exec(move || landlock::landlock_confine(&read_roots, &write_roots));
    }
    sandboxed
}

/// Non-Linux twin of [`build_landlock_command`], mirroring the stub pattern
/// in `landlock.rs`: `landlock_available()` is a `false` stub on every
/// non-Linux target, so the ladder arm that calls this is unreachable there.
/// It exists purely so the runtime-gated ladder compiles unchanged everywhere.
#[cfg(not(target_os = "linux"))]
fn build_landlock_command(
    _ctx: &ToolContext,
    _extra_read_paths: &[PathBuf],
    _extra_write_paths: &[PathBuf],
    _workspace_access: &WorkspaceAccess,
    _scratch_dir: &Path,
    _command_path: &Path,
) -> Command {
    unreachable!("Landlock is only available on Linux; the availability probe is a non-Linux stub")
}

/// Ceiling on redirect hops for a fetch. reqwest's default is ten; the cap is
/// explicit here because every hop is re-validated (origin, scheme, host rule),
/// and a redirect chain is the cheapest way to walk a caller somewhere it never
/// named.
const MAX_FETCH_REDIRECTS: usize = 5;

fn http_client_allowing(
    tool_name: &str,
    allow_private: bool,
    same_origin_only: bool,
    allowed_hosts: Option<Vec<String>>,
) -> Result<Client> {
    let policy_tool = tool_name.to_string();
    let policy = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().last().is_some_and(|previous| {
            previous.scheme() == "https" && attempt.url().scheme() != "https"
        }) {
            return attempt.error(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "web_fetch refused HTTPS downgrade",
            ));
        }
        if attempt.previous().len() > MAX_FETCH_REDIRECTS {
            return attempt.error(std::io::Error::other(format!(
                "{policy_tool} followed {MAX_FETCH_REDIRECTS} redirects"
            )));
        }
        if let Err(error) = validate_fetch_url(allow_private, &policy_tool, attempt.url()) {
            return attempt.error(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                error.to_string(),
            ));
        }
        if (same_origin_only
            && attempt
                .previous()
                .first()
                .is_some_and(|first| first.origin() != attempt.url().origin()))
            || !fetch_host_allowed(attempt.url(), allowed_hosts.as_deref())
        {
            return attempt.error(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "web_fetch refused redirect outside the authorized destination",
            ));
        }
        attempt.follow()
    });
    let mut builder = Client::builder()
        .timeout(Duration::from_secs(30))
        .no_proxy()
        .referer(false)
        .user_agent("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
        .cookie_store(true)
        .redirect(policy);
    if !allow_private {
        // The connector uses these exact validated DNS answers for the socket.
        builder = builder.dns_resolver(Arc::new(PublicFetchDns));
    }
    builder
        .build()
        .map_err(|error| Error::Tool(format!("Failed to build HTTP client: {error}")))
}

fn fetch_host_allowed(url: &Url, hosts: Option<&[String]>) -> bool {
    hosts.is_none_or(|hosts| {
        url.host_str().is_some_and(|host| {
            hosts
                .iter()
                .any(|allowed| normalize_host(host) == normalize_host(allowed))
        })
    })
}

#[cfg(test)]
mod fetch_redirect_policy_tests {
    use super::{fetch_host_allowed, validate_fetch_url, validate_public_fetch_addresses};
    use url::Url;

    fn url(raw: &str) -> Url {
        Url::parse(raw).expect("test URL parses")
    }

    /// The hop rule is the finding: a public page that answers `302` toward a
    /// private address must be refused exactly like a first-URL request to it.
    #[test]
    fn public_dns_filters_the_addresses_used_by_the_connector() {
        let public = "93.184.216.34:0".parse().unwrap();
        let private = "127.0.0.1:0".parse().unwrap();
        assert_eq!(
            validate_public_fetch_addresses(vec![public]).unwrap(),
            vec![public]
        );
        assert!(validate_public_fetch_addresses(vec![public, private]).is_err());
        assert!(validate_public_fetch_addresses(vec![]).is_err());
    }

    #[test]
    fn fetch_destinations_have_exact_host_rules_and_no_embedded_credentials() {
        let hosts = ["Docs.Example.test.".to_string()];
        assert!(fetch_host_allowed(
            &url("https://docs.example.test/reference"),
            Some(&hosts)
        ));
        assert!(!fetch_host_allowed(
            &url("https://other.docs.example.test/reference"),
            Some(&hosts)
        ));
        assert!(validate_fetch_url(true, "web_fetch", &url("https://user@example.test/")).is_err());
    }

    #[test]
    fn a_private_redirect_target_is_refused() {
        for target in [
            "http://127.0.0.1:18789/api/v1/info",
            "http://169.254.169.254/latest/meta-data/iam/",
            "http://10.0.0.5/",
            "http://[::1]:4173/",
        ] {
            assert!(
                validate_fetch_url(false, "web_fetch", &url(target)).is_err(),
                "{target} must be refused as a redirect target"
            );
        }
    }

    #[test]
    fn a_public_redirect_target_is_followed() {
        assert!(validate_fetch_url(false, "web_fetch", &url("https://93.184.216.34/x")).is_ok());
    }

    #[test]
    fn the_private_hosts_switch_covers_hops() {
        // `allow_private_hosts` is the operator's blanket opt-in for a tool, so
        // it governs every hop, not only the first URL.
        assert!(validate_fetch_url(true, "web_fetch", &url("http://127.0.0.1:4173/")).is_ok());
    }

    #[test]
    fn a_non_http_redirect_target_is_refused() {
        assert!(validate_fetch_url(false, "web_fetch", &url("ftp://93.184.216.34/")).is_err());
    }
}

/// Extract clean text from HTML, converting to a readable format for LLMs
fn html_to_clean_text(html: &str) -> String {
    let doc = Html::parse_document(html);

    // Try to find main content first
    let content_selectors = [
        "main",
        "article",
        "[role='main']",
        ".content",
        "#content",
        ".post",
        ".article",
    ];
    let mut best_text = String::new();

    for sel_str in &content_selectors {
        if let Ok(selector) = Selector::parse(sel_str) {
            for element in doc.select(&selector) {
                let text = extract_text_from_element(&element);
                if text.len() > best_text.len() {
                    best_text = text;
                }
            }
        }
    }

    if best_text.len() > 200 {
        return best_text;
    }

    // Use body text when no targeted content section was found.
    if let Ok(body_selector) = Selector::parse("body") {
        if let Some(body) = doc.select(&body_selector).next() {
            return extract_text_from_element(&body);
        }
    }

    // Last resort: all text
    doc.root_element().text().collect::<Vec<_>>().join(" ")
}

fn extract_text_from_element(element: &scraper::ElementRef) -> String {
    // Simply collect all text from the element, preserving structure
    let all_text: String = element.text().collect::<Vec<_>>().join(" ");

    // If we got enough content, use it directly
    if all_text.trim().len() > 50 {
        return collapse_whitespace(&all_text);
    }

    // Re-parse inner HTML when direct text extraction is too sparse.
    let html = element.html();
    let inner_doc = Html::parse_document(&html);

    // Collect text from all text nodes
    let mut result = String::new();
    for node in inner_doc.tree.nodes() {
        if let Some(text) = node.value().as_text() {
            let trimmed = text.text.trim();
            if !trimmed.is_empty() {
                result.push_str(trimmed);
                result.push(' ');
            }
        }
    }

    collapse_whitespace(&result)
}

fn collapse_whitespace(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut last_was_newline = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if !last_was_newline {
                result.push('\n');
                last_was_newline = true;
            }
        } else {
            result.push_str(trimmed);
            result.push('\n');
            last_was_newline = false;
        }
    }
    result.trim().to_string()
}

const MAX_OUTPUT_BYTES: usize = 500_000;

fn shell_quote_arg(arg: &str) -> String {
    if arg
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '/' | ':' | '='))
    {
        arg.to_string()
    } else {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}

fn command_preview(command: &str, args: &[String]) -> String {
    std::iter::once(command.to_string())
        .chain(args.iter().map(|arg| shell_quote_arg(arg)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The land gate's trigger: a command that lands work on a branch the
/// operator owns — `git commit`, `git push`, `git tag`. Deliberately narrow
/// (no intent sniffing): local branch shuffling (`git branch`, `git
/// checkout`, `git stash`) stays ungated.
fn is_land_command(preview: &str) -> bool {
    let mut tokens = preview.split_whitespace();
    tokens.next() == Some("git") && matches!(tokens.next(), Some("commit" | "push" | "tag"))
}

fn command_is_denied(ctx: &ToolContext, original: &str, effective: &str) -> bool {
    ctx.config
        .security
        .denied_command_prefixes
        .iter()
        .any(|prefix| {
            prefix_matches_command(prefix, original) || prefix_matches_command(prefix, effective)
        })
}

fn command_is_approved(ctx: &ToolContext, preview: &str) -> bool {
    ctx.config
        .security
        .approved_command_prefixes
        .iter()
        .chain(ctx.approved_command_prefixes.iter())
        .any(|prefix| prefix_matches_command(prefix, preview))
}

/// Resolve the effective approval policy for a tool call: the per-session
/// override ([`ToolContext::approval_policy_override`], populated from
/// `oxagent.approval_policy` session metadata) wins over the global
/// `config.security.approval_policy`. The override is the dogfooding dial — a
/// session pinned to the OxAgent repo can run `Unattended` on a worktree
/// without loosening the configured default for every other session. `None`
/// here means "no override set", which falls back to the configured policy.
fn effective_approval_policy(ctx: &ToolContext) -> config::ApprovalPolicy {
    ctx.approval_policy_override
        .unwrap_or(ctx.config.security.approval_policy)
}

/// Resolve the effective sandbox mode for a tool call: the per-session override
/// if set, else the configured `config.security.sandbox_mode`. Mirrors
/// [`effective_approval_policy`]. The `full-access` override still has to clear
/// the network-policy requirement (see the gateway handler), which is enforced
/// at resolve time in the runner rather than here — this fn is a pure
/// override-or-config pick so the sandbox builder can branch on it.
pub(crate) fn effective_sandbox_mode(ctx: &ToolContext) -> config::SandboxMode {
    ctx.sandbox_mode_override
        .unwrap_or(ctx.config.security.sandbox_mode)
}

/// Whether the write jail lifts for this call: full access (per-session
/// override or configured) outside plan mode. Full access opens the machine —
/// the tool write containment and the `process_exec` cwd jail lift with it —
/// but plan mode always wins: its contract is read-only effect until the plan
/// is approved, and no rung negotiates that away. The lifted write resolver
/// still denies the masked state set, so credentials stay closed at every
/// rung.
pub(crate) fn write_jail_lifted(ctx: &ToolContext) -> bool {
    effective_sandbox_mode(ctx) == config::SandboxMode::FullAccess && !ctx.plan_mode
}

/// Whether the session's composed grant permits network egress for the
/// sandboxed helper exec paths (auto-lint, the post-run hook): full access
/// implies network, plan mode never does. One shared predicate so the "the
/// session had network but the helper exec'd dry" bug class (e2e audit
/// F-E2E-3, and its post-run-hook sibling) stays fixed in exactly one place.
pub(crate) fn session_grants_network(ctx: &ToolContext) -> bool {
    !ctx.plan_mode && effective_sandbox_mode(ctx) == config::SandboxMode::FullAccess
}

/// Whether a failed command's output carries a filesystem-sandbox denial
/// signature. Each enforcement rung stamps its own dialect on a refused write:
/// EROFS text under a bwrap read-only bind, EACCES ("Permission denied") under
/// Landlock, EPERM ("Operation not permitted") under Seatbelt. Conservative by
/// design: only meaningful for commands that *failed* — a matching
/// application error is misclassified as a denial, and a denial scrolled out of
/// the retained tail is missed. Callers treat the result as advisory context,
/// never as the command's error.
pub(crate) fn is_sandbox_denial(output: &str) -> bool {
    const SIGNATURES: &[&str] = &[
        "Read-only file system",
        "read-only file system",
        "read-only filesystem",
        "EROFS",
        "Operation not permitted",
        "Permission denied",
        "EACCES",
        "EPERM",
    ];
    SIGNATURES
        .iter()
        .any(|signature| output.contains(signature))
}

async fn enforce_execution_approval(
    ctx: &ToolContext,
    tool_name: &str,
    preview: &str,
    audit_warning: Option<&str>,
    policy_read_only: bool,
    arguments_json: Option<String>,
) -> Result<()> {
    match effective_approval_policy(ctx) {
        // Land gate (the documented "Part 2"): under the
        // Full Access composition, `git commit`/`push`/`tag` pause on the
        // floater even though every other shell command auto-runs, because
        // the operator decides when work lands. Two of the three commits in
        // the ledger's long session were unrequested (one of them on the
        // wrong task entirely), and prose conventions lose to recency in a
        // long transcript — the gate is the layer that holds. Opt-outs: a
        // session "Always allow" grant on the command (per-session) or
        // `security.allow_full_access_land` (config-wide). Plan mode is
        // exempt: its read-only hold already denies the write at the mount.
        config::ApprovalPolicy::Unattended
            if !ctx.plan_mode
                && effective_sandbox_mode(ctx) == config::SandboxMode::FullAccess
                && is_land_command(preview)
                && !ctx.config.security.allow_full_access_land
                && !ctx
                    .approved_command_prefixes
                    .iter()
                    .any(|prefix| prefix_matches_command(prefix, preview)) =>
        {
            request_broker_approval(
                ctx,
                tool_name,
                preview,
                "landing commits on your branch (land gate)",
                None,
                None,
            )
            .await
        }
        // Shell runs automatically under Unattended.
        config::ApprovalPolicy::Unattended => Ok(()),
        // Prompt and Workspace have identical shell gating: allowlist hit → Ok,
        // else broker approval. They differ only on file writes, not shell.
        // A read-only command-policy rule is treated like any other read: the
        // sandbox already mounts the workspace read-only for it, so there is
        // nothing left to approve — the operator authorized the command shape
        // when writing the rule (e2e audit F5: `git status --short --branch`
        // prompted on every turn despite an explicit read-only rule, because
        // only `approved_command_prefixes` fed this gate). Read-write rules
        // still prompt under Prompt — they can mutate the workspace, which is
        // exactly what the floater exists to gate. A named audit warning
        // (destructive full-access command, network escalation) always
        // overrides a prefix grant: grants cover the command's file effects,
        // never its externally visible ones — connectivity and destruction
        // are priced on the floater every time.
        config::ApprovalPolicy::Prompt | config::ApprovalPolicy::Workspace
            if audit_warning.is_none()
                && (policy_read_only || command_is_approved(ctx, preview)) =>
        {
            Ok(())
        }
        config::ApprovalPolicy::Prompt | config::ApprovalPolicy::Workspace => {
            request_broker_approval(
                ctx,
                tool_name,
                preview,
                "command execution",
                audit_warning,
                arguments_json,
            )
            .await
        }
    }
}

/// Approval gate for an opaque external mutation — an MCP server annotated
/// `mutation = true`. The wrapper cannot validate what an arbitrary child
/// process writes, so the gate is deliberately stricter than the
/// workspace-write column: automatic only under `Unattended`, a broker pause
/// under `Prompt` **and** `Workspace`. Mirrors
/// [`enforce_execution_approval`] with the action label "external mutation".
pub async fn enforce_external_mutation_approval(
    ctx: &ToolContext,
    tool_name: &str,
    preview: &str,
) -> Result<()> {
    match effective_approval_policy(ctx) {
        config::ApprovalPolicy::Unattended => Ok(()),
        config::ApprovalPolicy::Prompt | config::ApprovalPolicy::Workspace => {
            request_broker_approval(ctx, tool_name, preview, "external mutation", None, None).await
        }
    }
}

/// Resolve the project memory file inside its own workspace, without Full Access grants.
pub fn checked_project_memory_path(ctx: &ToolContext, path: &Path) -> Result<PathBuf> {
    sandbox_write_path(&ctx.workspace, &[], path, false, false)
}

/// Whether the operator configured per-call approval for this web tool.
pub fn web_approval_configured(ctx: &ToolContext, tool_name: &str) -> bool {
    // If the key is present but malformed, do not silently disable the gate.
    tool_config_map(ctx, tool_name)
        .and_then(|options| options.get("require_approval"))
        .is_some_and(|value| value.as_bool() != Some(false))
}

/// Gate actions that can affect later runs or cross a trust boundary.
/// Saved command prefixes, unattended policy, and Full Access do not grant consent.
pub async fn require_operator_approval(
    ctx: &ToolContext,
    tool_name: &str,
    preview: &str,
    action: &str,
    arguments_json: Option<String>,
) -> Result<()> {
    let broker = ctx.approval_broker.as_ref().ok_or_else(|| {
        Error::Tool(format!(
            "{tool_name} requires one-time operator approval before {action}"
        ))
    })?;
    let mut approval = shared::types::AgentCommandApproval::pending(
        ctx.session_id.clone(),
        ctx.run_id.clone().unwrap_or_else(|| "unknown".to_string()),
        ctx.tool_call_id
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().to_string()),
        tool_name.to_string(),
        preview.to_string(),
        format!("{tool_name} requires one-time operator approval for {action}"),
    );
    if let Some(arguments) = arguments_json {
        approval = approval.with_arguments_json(arguments);
    }
    let resolved = broker.request_operator_approval(approval).await?;
    if resolved.status == shared::types::AgentCommandApprovalStatus::Approved {
        Ok(())
    } else {
        Err(Error::Tool(format!(
            "{tool_name}: operator approval for {action} was not granted"
        )))
    }
}

/// Approval gate for file-write tools (`workspace_patch`). Called before the
/// write is applied (skipped for dry runs). Mirrors `enforce_execution_approval`
/// but switches on the policy's *write* column rather than its shell column:
///
/// - `Prompt` → every write requires approval.
/// - `Workspace` → writes inside the workspace are automatic.
/// - `Unattended` → writes automatic (the apply-to-user-branch gate is a
///   Part 2 concern; no apply action exists in Steps 1–3).
///
/// `arguments_json` is the raw tool-call payload — it rides along on the
/// pending approval so the operator can see the actual content a write will
/// produce, not just the one-line `preview` summary.
pub(super) async fn enforce_patch_approval(
    ctx: &ToolContext,
    tool_name: &str,
    preview: &str,
    arguments_json: Option<String>,
) -> Result<()> {
    match effective_approval_policy(ctx) {
        config::ApprovalPolicy::Workspace | config::ApprovalPolicy::Unattended => Ok(()),
        config::ApprovalPolicy::Prompt => {
            request_broker_approval(ctx, tool_name, preview, "file write", None, arguments_json)
                .await
        }
    }
}

/// Approval gate for entering plan mode via the `enter_plan_mode` tool. The
/// agent self-initiates planning; the operator consents to entering the
/// read-only-until-approved phase. This is the "permission passing" path:
/// under `Unattended` the entry is auto-granted (no click — CI / auto-mode
/// sessions skip the stop), mirroring how shell commands auto-run under
/// `Unattended`. Under `Prompt` / `Workspace` the approval floater shows (same
/// `tool_name = "plan"` surface as the exit gate, so the desktop renders one
/// consistent plan surface). No allowlist consultation — the shell-style
/// prefix matcher is a poor fit for a free-text "why I want to plan" preview;
/// `Unattended` is the sole auto-grant path.
pub(super) async fn enforce_plan_mode_entry_approval(
    ctx: &ToolContext,
    preview: &str,
) -> Result<()> {
    match effective_approval_policy(ctx) {
        config::ApprovalPolicy::Unattended => Ok(()),
        config::ApprovalPolicy::Prompt | config::ApprovalPolicy::Workspace => {
            request_broker_approval(ctx, "plan", preview, "entering plan mode", None, None).await
        }
    }
}

/// Build a pending approval row, hand it to the broker, and map the resolved
/// status to `Ok`/`Err`. Shared by the shell, patch, and plan gates. Errors if
/// no broker is wired into the context (the run has no approval surface).
/// `arguments_json` is the raw tool-call payload for approvals that carry one
/// (file writes — the operator should see the actual content, not just the
/// one-line summary); shell and plan approvals pass `None` (their `preview`
/// already is the full payload).
async fn request_broker_approval(
    ctx: &ToolContext,
    tool_name: &str,
    preview: &str,
    action: &str,
    audit_warning: Option<&str>,
    arguments_json: Option<String>,
) -> Result<()> {
    let Some(broker) = ctx.approval_broker.as_ref() else {
        let warning = audit_warning
            .map(|warning| format!(" Audit warning: {warning}."))
            .unwrap_or_default();
        let hint = if audit_warning.is_some() {
            " This requires a one-time approval; a saved prefix cannot authorize it."
        } else {
            " Open the approval in an interactive session, or review saved prefixes in Command approvals."
        };
        return Err(Error::Tool(format!(
            "{} requires approval before {}. Preview: `{}`.{}{}",
            tool_name, action, preview, warning, hint
        )));
    };
    let reason = audit_warning
        .map(|warning| {
            format!(
                "{} requested {}. Audit warning: {}",
                tool_name, action, warning
            )
        })
        .unwrap_or_else(|| format!("{} requested {}", tool_name, action));
    let approval = shared::types::AgentCommandApproval::pending(
        ctx.session_id.clone(),
        ctx.run_id.clone().unwrap_or_else(|| "unknown".to_string()),
        ctx.tool_call_id
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().to_string()),
        tool_name.to_string(),
        preview.to_string(),
        reason,
    );
    let approval = match arguments_json {
        Some(json) => approval.with_arguments_json(json),
        None => approval,
    };
    let resolved = broker.request_command_approval(approval).await?;
    match resolved.status {
        shared::types::AgentCommandApprovalStatus::Approved => Ok(()),
        shared::types::AgentCommandApprovalStatus::Denied => Err(Error::Tool(format!(
            "{} {} denied by user: `{}`",
            tool_name, action, preview
        ))),
        shared::types::AgentCommandApprovalStatus::TimedOut => Err(Error::Tool(format!(
            "{} {} approval timed out: `{}`",
            tool_name, action, preview
        ))),
        shared::types::AgentCommandApprovalStatus::Pending => Err(Error::Tool(format!(
            "{} {} approval did not resolve: `{}`",
            tool_name, action, preview
        ))),
    }
}

fn relative_path_from_workspace(workspace: &Path, path: &Path) -> PathBuf {
    if let (Ok(canonical_workspace), Ok(canonical_path)) =
        (workspace.canonicalize(), path.canonicalize())
    {
        if let Ok(relative) = canonical_path.strip_prefix(&canonical_workspace) {
            return relative.to_path_buf();
        }
    }
    path.strip_prefix(workspace).unwrap_or(path).to_path_buf()
}

mod apply_patch;
mod commit_attribution;
mod edit_write;
mod enter_plan_mode;
mod landlock;
mod lint;
mod listen_audio;
mod plan_shape;
mod post_run;
mod process;
mod process_control;
pub(crate) use process_control::ProcessControlTool;
// The router-probe tool lives here for the model-facing schema + drift-guard
// discipline, but is registered by the runtime facade (not `register_builtins`)
// because it needs the live `RouterProbeBroker` wired onto `ToolContext`.
mod router_probe;
// The native repo-index family (`repo_context`/`repo_symbols`/`repo_map`).
// Registered by the runtime facade, not `register_builtins`: the family is
// gated by `[agent.loop] repo_index` and rides only a git-repo session's wire.
mod render_check;
mod repo_index;
mod rg_search;
// PTY tools live here for the model-facing schema + drift-guard discipline, but
// are registered by the runtime facade (not `register_builtins`) because they
// need the live `PtyBroker` wired onto `ToolContext`.
mod skill;
mod todo;
mod unified_diff;
mod update_plan;
mod view_image;
mod web;
mod workspace;

/// Fixtures shared by this crate's test modules.
#[cfg(test)]
pub(crate) mod test_support {
    use std::sync::Arc;

    use super::ToolContext;

    /// A bare `ToolContext` for a tool that needs nothing wired. This literal
    /// was spelled out in each tool's own test module; one copy means a new
    /// `ToolContext` field is added once instead of once per tool.
    pub(crate) fn ctx() -> ToolContext {
        ToolContext {
            session_id: "s".to_string(),
            user_id: None,
            channel: "test".to_string(),
            workspace: std::path::PathBuf::from("/tmp"),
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
}

pub(crate) use apply_patch::*;
pub use edit_write::*;
pub(crate) use enter_plan_mode::*;
pub use listen_audio::*;
pub(crate) use plan_shape::*;
pub use post_run::*;
pub use process::*;
pub(crate) use render_check::*;
pub use repo_index::*;
pub use router_probe::*;
pub use skill::*;
pub(crate) use todo::*;
pub(crate) use update_plan::*;
pub use view_image::*;
pub use web::*;
pub use workspace::*;
// ──────────────────────────── Tests ────────────────────────────

#[cfg(test)]
mod path_and_git_fallback_unit_tests {
    use super::*;

    #[test]
    fn strip_verbatim_prefix_handles_drive_unc_and_plain_paths() {
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\C:\Users\op\repo")),
            PathBuf::from(r"C:\Users\op\repo")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\UNC\server\share\dir")),
            PathBuf::from(r"\\server\share\dir")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"C:\Users\op\repo")),
            PathBuf::from(r"C:\Users\op\repo")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new("/tmp/repo")),
            PathBuf::from("/tmp/repo")
        );
    }

    #[test]
    fn clean_display_path_never_emits_verbatim_prefix_or_quotes() {
        let cleaned = clean_display_path(Path::new(r"\\?\C:\Users\op\repo"));
        assert_eq!(cleaned, r"C:\Users\op\repo");
        assert!(!cleaned.contains("\\\\?\\"));
        assert!(!cleaned.contains('"'));
    }

    #[test]
    fn fallback_git_name_only_seeds_when_host_name_absent() {
        assert_eq!(fallback_git_name(None), Some("OxAgent"));
        assert_eq!(fallback_git_name(Some("")), Some("OxAgent"));
        assert_eq!(fallback_git_name(Some("   \n")), Some("OxAgent"));
        assert_eq!(fallback_git_name(Some("Dana Reviewer")), None);
        assert_eq!(fallback_git_name(Some("  Dana  ")), None);
    }
}

#[cfg(test)]
mod tests;
