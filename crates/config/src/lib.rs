//! Configuration management for OxAgent.
//! Loads, validates, and provides access to system configuration.

pub mod gateway_token;
pub mod schema;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::{RwLock, RwLockReadGuard};
use tracing::{debug, info, warn};

mod platform_dirs;
pub mod preflight;
pub mod retired;
mod validate;
pub use platform_dirs::{
    full_access_config_read_grants, home_state_dir, live_config_file_path,
    masked_state_dir_candidates, migrate_platform_dirs, platform_config_dir,
};
pub use validate::plaintext_bind_warning;

pub use schema::*;
use shared::error::{Error, Result};
use shared::features::FeatureFlags;

/// Maximum declared additional workspace roots (`[agent]
/// additional_workspaces`, and its per-session override). A cap, not a
/// feature: each root widens the write jail and every sandbox mount list.
/// `[security] sandbox_read_roots` shares this number and the rule set
/// ([`normalize_declared_roots`]), so the two lists cannot drift apart.
pub const MAX_ADDITIONAL_WORKSPACES: usize = 8;

/// Validate and normalize additional-workspace entries — the shared rules
/// for `[agent] additional_workspaces` and the
/// `oxagent.additional_workspaces` session override, so the two surfaces
/// cannot drift. Each entry must be a non-empty absolute path with no `..`
/// component, must not be the filesystem root, and must never sit inside —
/// or contain — a masked state dir (a root grants write access, and the
/// masked set holds operator credentials: `secrets.json`, the gateway token,
/// the memory DB). Duplicates collapse after best-effort canonicalization; a
/// root need not exist yet.
pub fn normalize_additional_workspaces(
    entries: &[String],
    masked_dirs: &[PathBuf],
) -> Result<Vec<PathBuf>> {
    normalize_declared_roots(
        entries,
        masked_dirs,
        "agent.additional_workspaces",
        MAX_ADDITIONAL_WORKSPACES,
    )
}

/// Normalize an operator-declared sandbox read-root list
/// (`[security] sandbox_read_roots`): same rules as additional workspaces —
/// non-empty absolute paths, no `..`, never the filesystem root, never
/// overlapping masked operator state — because a read root the shell sandbox
/// trusts must be as trustworthy as a write root (an unreadable-for-the-
/// operator secret under a read root is the same leak).
pub fn normalize_sandbox_read_roots(
    entries: &[String],
    masked_dirs: &[PathBuf],
) -> Result<Vec<PathBuf>> {
    normalize_declared_roots(
        entries,
        masked_dirs,
        "security.sandbox_read_roots",
        MAX_ADDITIONAL_WORKSPACES,
    )
}

/// Canonicalize `path` as far as it exists, re-appending the non-existing
/// tail. A declared root's leaf may not exist yet; canonicalizing only the
/// raw path then leaves an unresolved prefix that a canonical mask can never
/// match, so a masked-state subpath slips the overlap check.
fn canonicalize_deepest_existing(path: &Path) -> PathBuf {
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut cursor = path.to_path_buf();
    while !cursor.as_os_str().is_empty() {
        if let Ok(resolved) = cursor.canonicalize() {
            let mut canonical = resolved;
            for component in tail.iter().rev() {
                canonical.push(component);
            }
            return canonical;
        }
        match cursor.file_name() {
            Some(name) => tail.push(name.to_os_string()),
            None => break,
        }
        cursor.pop();
    }
    path.to_path_buf()
}

/// The shared root normalizer behind the additional-workspace and
/// read-root lists: one rule set so the two surfaces cannot drift.
fn normalize_declared_roots(
    entries: &[String],
    masked_dirs: &[PathBuf],
    label: &str,
    cap: usize,
) -> Result<Vec<PathBuf>> {
    if entries.len() > cap {
        return Err(Error::Config(format!(
            "{label} allows at most {cap} entries (got {})",
            entries.len()
        )));
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            return Err(Error::Config(format!(
                "{label} entries must be non-empty absolute paths"
            )));
        }
        let path = PathBuf::from(trimmed);
        if !path.is_absolute() {
            return Err(Error::Config(format!(
                "{label} entry '{trimmed}' must be an absolute path"
            )));
        }
        if path.parent().is_none() {
            return Err(Error::Config(format!(
                "{label} entry '{trimmed}' cannot be a filesystem root"
            )));
        }
        if path
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
        {
            return Err(Error::Config(format!(
                "{label} entry '{trimmed}' cannot contain '..'"
            )));
        }
        let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
        // The overlap comparison uses the resolved form even when the root's
        // leaf does not exist yet (masked subpaths are typically created
        // after the config loads): an unresolved raw path never matches a
        // canonical mask, so a masked subpath would slip the check. The
        // returned root keeps the best-effort form the additional-workspaces
        // contract pins.
        let resolved = canonicalize_deepest_existing(&path);
        for mask in masked_dirs {
            let mask = canonicalize_deepest_existing(mask);
            if resolved.starts_with(&mask) || mask.starts_with(&resolved) {
                return Err(Error::Config(format!(
                    "{label} entry '{trimmed}' overlaps masked operator \
                     state '{}' — a declared root can never cover credentials",
                    mask.display()
                )));
            }
        }
        if !roots.contains(&canonical) {
            roots.push(canonical);
        }
    }
    Ok(roots)
}

/// Global configuration instance.
///
/// Construction and mutation only: a running gateway keeps its live
/// configuration in the runtime generation (`ConfigEdit::Replace`), and
/// `gateway::config_watch` re-reads the file through that same transaction.
pub struct ConfigManager {
    config: Arc<RwLock<Config>>,
    config_path: PathBuf,
}

impl ConfigManager {
    /// Load configuration from default or specified path
    pub async fn new<P: AsRef<Path>>(config_path: Option<P>) -> Result<Self> {
        let path = if let Some(p) = config_path {
            p.as_ref().to_path_buf()
        } else {
            Self::default_config_path()?
        };

        // Ensure config directory exists
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let mut config = Self::load_config(&path)?;
        apply_env_overrides(&mut config);
        let manager = Self {
            config: Arc::new(RwLock::new(config)),
            config_path: path.clone(),
        };

        info!(path = ?path, "Configuration loaded");
        Ok(manager)
    }

    /// Load the exact gateway boot document, falling back only if a present
    /// primary document is invalid. Ordinary config checks remain strict.
    pub fn load_gateway<P: AsRef<Path>>(config_path: Option<P>) -> Result<GatewayBootConfig> {
        let path = match config_path {
            Some(path) => path.as_ref().to_path_buf(),
            None => Self::default_config_path()?,
        };
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Config::default().save_to_path(&path)?;
                std::fs::read(&path)?
            }
            Err(error) => return Err(error.into()),
        };
        let (mut config, recovered) = match parse_config_bytes(&bytes, &path) {
            Ok(config) => (config, false),
            Err(_) => {
                let snapshot_path = recovery_snapshot_path(&path);
                let config = std::fs::read(&snapshot_path).ok()
                    .and_then(|snapshot| parse_config_bytes(&snapshot, &snapshot_path).ok())
                    .ok_or_else(|| Error::Config(format!(
                        "{} is invalid and no valid last-known-good config is available; see Settings diagnostics",
                        path.display()
                    )))?;
                (config, true)
            }
        };
        if recovered {
            // Never resurrect a stale remote listener or an operator-revoked
            // explicit token. The local shell handoff (or a new token) still applies.
            config.gateway.bind = "127.0.0.1".into();
            config.gateway.tls = None;
            config.gateway.auth.token = None;
            config.gateway.allowed_hosts.clear();
        }
        apply_env_overrides(&mut config);
        Ok(GatewayBootConfig {
            path,
            config,
            bytes,
            recovered,
        })
    }

    /// Load config from file, or create default if it does not exist.
    ///
    /// Loading never rewrites the file: registered retired keys are
    /// tolerated in memory with a warning (`crate::retired`), so a config
    /// that worked before a schema change boots unchanged after it.
    fn load_config(path: &Path) -> Result<Config> {
        if path.exists() {
            let content = std::fs::read_to_string(path)?;
            parse_config_content(&content, path)
        } else {
            debug!("Config file not found, creating default");
            let default = Config::default();
            default.validate()?;
            default.save(path)?;
            Ok(default)
        }
    }

    /// Get a read-only guard to the configuration
    pub async fn get(&self) -> RwLockReadGuard<'_, Config> {
        self.config.read().await
    }

    /// Path to the active config file on disk.
    pub fn path(&self) -> &Path {
        &self.config_path
    }

    /// Update configuration (and save to disk)
    pub async fn update<F>(&self, updater: F) -> Result<()>
    where
        F: FnOnce(&mut Config),
    {
        let mut config = self.config.write().await;
        updater(&mut config);
        config.validate_document()?;
        config.save(&self.config_path)?;

        // Broadcast config changed event
        debug!("Configuration updated and saved");
        Ok(())
    }

    /// Get the path to the default config location
    pub fn default_config_path() -> Result<PathBuf> {
        Ok(platform_config_dir()?.join("config.toml"))
    }
}

/// Startup configuration and the actual primary bytes read at boot.
pub struct GatewayBootConfig {
    pub path: PathBuf,
    pub config: Config,
    pub bytes: Vec<u8>,
    pub recovered: bool,
}

fn parse_config_bytes(bytes: &[u8], path: &Path) -> Result<Config> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::Config("Config is not valid UTF-8".into()))?;
    parse_config_content(text, path)
}

fn recovery_snapshot_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".last-good");
    path.with_file_name(name)
}

/// Save exact, already applied config bytes atomically with owner-only permissions.
pub fn save_recovery_snapshot(path: &Path, bytes: &[u8]) -> Result<()> {
    write_private_config(&recovery_snapshot_path(path), bytes)
}

/// Replace a config document atomically without widening file permissions.
pub fn write_private_config(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|error| error.error)?;
    Ok(())
}

/// Dev-instance overrides, applied after the config file loads and never
/// written back to disk: `OXAGENT_PORT` retargets the gateway bind so a
/// second instance (paired with `OXAGENT_CONFIG_DIR`, see `platform_dirs`)
/// can run beside the installed app without a port fight. Malformed values
/// are warned and ignored — the config file wins. Not reapplied on
/// `reload()`: the bind happens once at gateway start, so a hot reload
/// dropping the override is cosmetic.
fn apply_env_overrides(config: &mut Config) {
    apply_env_overrides_with(config, std::env::var("OXAGENT_PORT").ok().as_deref());
}

fn apply_env_overrides_with(config: &mut Config, port: Option<&str>) {
    let Some(port) = port else { return };
    match port.trim().parse::<u16>() {
        Ok(parsed) => config.gateway.port = parsed,
        Err(_) => warn!(
            port,
            "Ignoring malformed OXAGENT_PORT; using config file value"
        ),
    }
}

fn parse_config_content(content: &str, path: &Path) -> Result<Config> {
    // Both parse failures name the file — the toml error already carries the
    // line + caret, and the field error carries the key path; without the
    // file the user cannot tell WHICH config broke (verified live: corrupt
    // configs printed raw toml output with no file, cycle #381).
    let mut document: toml_edit::DocumentMut = content
        .parse()
        .map_err(|e| Error::Config(format!("Failed to parse config {}: {}", path.display(), e)))?;
    // Registered retired keys never break a boot: lift them in memory, warn
    // with the retirement note, and leave the file exactly as it was — the
    // operator tidies on their own schedule with `config migrate`. Unregister
    // unknown keys still fail below (typo protection).
    let relocated = retired::relocate(&mut document);
    let mut config: Config = toml::from_str(&document.to_string())
        .map_err(|e| Error::Config(format!("Failed to parse config {}: {}", path.display(), e)))?;
    // The pre-generated-token default is retired: a config still carrying it
    // is treated as token-less, so the gateway generates a per-boot token.
    if config
        .gateway
        .auth
        .token
        .as_deref()
        .is_some_and(gateway_token::is_sentinel)
    {
        config.gateway.auth.token = None;
    }
    config.validate_document()?;
    for entry in &relocated {
        warn!(
            config = %path.display(),
            key = %entry.dotted,
            "config key retired — tolerated this boot; `config migrate` parks it under [legacy]: {}",
            entry.note
        );
    }
    Ok(config)
}

impl Config {
    /// Load configuration from disk.
    pub fn load_from_path(path: &Path) -> Result<Self> {
        if path.exists() {
            let content = std::fs::read_to_string(path)?;
            parse_config_content(&content, path)
        } else {
            let default = Config::default();
            default.validate()?;
            Ok(default)
        }
    }

    /// Parse and validate configuration text as `path` would be loaded.
    ///
    /// The seam every surface that accepts config text uses — the gateway's
    /// `config-file` route and the tools that may write the live file — so a
    /// save and a boot can never disagree about what "valid config" means.
    pub fn parse_text(content: &str, path: &Path) -> Result<Self> {
        parse_config_content(content, path)
    }

    /// Save configuration to disk after validation.
    pub fn save_to_path(&self, path: &Path) -> Result<()> {
        self.save_to_path_with_bytes(path).map(|_| ())
    }

    /// Save and return the exact bytes for runtime recovery and watcher dedupe.
    pub fn save_to_path_with_bytes(&self, path: &Path) -> Result<Vec<u8>> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        self.validate()?;
        self.save(path)
    }

    /// Validate configuration
    pub fn validate(&self) -> Result<()> {
        self.validate_inner(true)
    }

    /// Check the persisted document. SQLite catalogs are validated after hydration.
    pub fn validate_document(&self) -> Result<()> {
        if let Some(version) = self.multi_agent.catalog_version {
            if version != 1
                || !self.multi_agent.agents.is_empty()
                || !self.multi_agent.connections.is_empty()
            {
                return Err(Error::Config("SQLite provider catalog version must be 1 and cannot contain inline provider definitions".into()));
            }
            self.validate_inner(false)
        } else {
            self.validate()
        }
    }

    fn validate_inner(&self, resolved_catalog: bool) -> Result<()> {
        // The order of these calls IS the operator-visible precedence: the
        // first failing check is the one the operator sees, so a check never
        // moves relative to another. Each call owns a slice of the ladder —
        // see `crate::validate` for the slices and why they are cut there.
        validate::gateway(&self.gateway)?;
        validate::declared_roots(&self.agent, &self.security)?;
        validate::agent_model(&self.agent)?;
        validate::agent_loop_bounds(&self.agent)?;
        validate::swarm_roster(&self.swarm)?;
        validate::canvas(&self.canvas)?;
        validate::goal(&self.goal)?;
        self.cost.validate()?;
        self.decision.validate()?;
        validate::agent_loop_context(&self.agent)?;
        validate::agent_runtime(&self.agent)?;
        if resolved_catalog {
            validate::multi_agent(self)?;
        }
        validate::security(&self.gateway, &self.security)?;
        self.grug_agents.validate()?;
        self.mcp.validate()?;
        self.benchmark.pier.validate()?;
        validate::gateway_exposure(&self.gateway)?;
        validate::swarm_bounds(&self.swarm)?;
        if resolved_catalog {
            validate::brain_router(&self.brain_router, &self.multi_agent.agents)?;
        }
        validate::consult(&self.consult)?;
        validate::web_search(&self.web_search)?;

        debug!("Configuration validated successfully");
        Ok(())
    }

    /// Resolve the persistent memory path.
    /// Relative paths are anchored to the workspace for predictable local storage.
    pub fn resolved_memory_path(&self) -> PathBuf {
        if self.agent.memory_path.is_absolute() {
            self.agent.memory_path.clone()
        } else {
            self.agent.workspace.join(&self.agent.memory_path)
        }
    }

    /// Save configuration to file
    fn save(&self, path: &Path) -> Result<Vec<u8>> {
        // Write to a temporary file before the atomic rename.
        let temp_path = path.with_extension("toml.new");
        let mut document = self.clone();
        if document.multi_agent.catalog_version.is_some() {
            document.multi_agent.agents.clear();
            document.multi_agent.connections.clear();
        }
        let content = toml::to_string_pretty(&document)
            .map_err(|e| Error::Config(format!("Failed to serialize config: {}", e)))?;

        std::fs::write(&temp_path, &content)?;

        // Backup old file if exists
        if path.exists() {
            let backup_path = path.with_extension("toml.bak");
            std::fs::copy(path, backup_path)?;
        }

        // Atomic rename
        std::fs::rename(temp_path, path)?;

        debug!(path = ?path, "Configuration saved");
        Ok(content.into_bytes())
    }
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            port: 18789,
            bind: "127.0.0.1".to_string(),
            auth: AuthConfig { token: None },
            runtime: GatewayRuntimeConfig::default(),
            bonjour: false,
            web_ui: None,
            tls: None,
            allowed_hosts: Vec::new(),
        }
    }
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            model: "auto".to_string(),
            workspace: default_workspace_path(),
            projects_root: default_projects_root(),
            additional_workspaces: Vec::new(),
            memory_path: dirs::home_dir().map_or_else(
                || std::env::temp_dir().join("oxagent").join("memory.db"),
                |h| h.join(".oxagent").join("memory.db"),
            ),
            system_prompt_ids: Vec::new(),
            resolved_system_prompt: None,
            max_iterations: llm_providers::DEFAULT_MAX_ITERATIONS,
            // Vendor reasoning models publish eval configs at temperature
            // 1.0 and degrade under greedy decoding; determinism is opted
            // into per profile, per session, or per conversation. The scored
            // benchmark path keeps its own greedy default.
            temperature: 1.0,
            max_history_window: 40,
            max_tool_output_chars: 4000,
            compact_mode: false,
            tool_use_policy: llm_providers::ToolUsePolicy::default(),
            inline_images: true,
            inline_audio: true,
            allow_tools_on_image_turns: true,
            send_reasoning_in_history: true,
            reasoning_replay_window: None,
            loop_config: AgentLoopConfig::default(),
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            gateway: GatewayConfig::default(),
            agent: AgentConfig::default(),
            multi_agent: default_multi_agent_config(),
            tools: ToolsConfig::default(),
            security: SecurityConfig::default(),
            swarm: SwarmConfig::default(),
            brain_router: BrainRouterConfig::default(),
            consult: ConsultConfig::default(),
            benchmark_query: BenchmarkQueryConfig::default(),
            benchmark_control: BenchmarkControlConfig::default(),
            benchmark: BenchmarkConfig::default(),
            grug_agents: GrugAgentsConfig::default(),
            features: FeatureFlags::default(),
            web_search: WebSearchConfig::default(),
            canvas: CanvasConfig::default(),
            goal: GoalConfig::default(),
            memory: MemoryConfig::default(),
            mcp: McpConfig::default(),
            cost: CostConfig::default(),
            command_center: CommandCenterConfig::default(),
            decision: shared::decisions::DecisionConfig::default(),
            legacy: toml::Table::new(),
        }
    }
}

impl Default for SecurityConfig {
    fn default() -> Self {
        Self {
            sandbox_mode: SandboxMode::NonMain,
            approval_policy: ApprovalPolicy::Prompt,
            approved_command_prefixes: Vec::new(),
            denied_command_prefixes: Vec::new(),
            command_policy: default_operator_command_policy(),
            extra_child_path_dirs: Vec::new(),
            extra_child_env: std::collections::BTreeMap::new(),
            network_policy: default_operator_network_policy(),
            sandbox_read_roots: Vec::new(),
            allow_full_access_land: false,
        }
    }
}

/// The G7 advisory text for an explicitly-pinned tool-output cap that is
/// small on a wide-window model, or `None` when the combination is sound.
/// Pure — `Config::validate` logs the text; never a rejection. A cap equal
/// to the built-in default is the "auto" sentinel (the agent crate scales it
/// up on wide windows), so only genuine pins trigger the advisory.
pub fn tool_output_pin_advisory(cap: usize, context_window_tokens: usize) -> Option<&'static str> {
    const PIN_ADVISORY_FLOOR: usize = 8_192;
    if cap == DEFAULT_MAX_TOOL_OUTPUT_CHARS
        || cap >= PIN_ADVISORY_FLOOR
        || context_window_tokens < WIDE_CONTEXT_TOKENS
    {
        return None;
    }
    Some(
        "agent.max_tool_output_chars is pinned below 8k on a wide-window model; the cap \
         will truncate long tool output and cost spool-read round-trips (remove the pin \
         to let the cap auto-scale, or raise it)",
    )
}

#[cfg(test)]
mod tests;
