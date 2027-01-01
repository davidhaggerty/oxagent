//! The SQLite ↔ in-memory `Config` bridge for provider connections + profiles.
//!
//! Providers and model profiles persist in SQLite (`provider_connections`,
//! `provider_profiles`, schema v29) rather than the TOML config file. The
//! `config` crate stays pure-TOML (it has no SQLite dependency); this module is
//! the only place the two stores meet. [`hydrate_providers`] loads connections +
//! profiles from the store into a `Config`'s `multi_agent` map, and
//! [`import_providers_from_config`] performs the one-time migration of any
//! existing TOML `[multi_agent.agents]`/`[.connections]` blocks into SQLite on
//! first run.
//!
//! Called from `RuntimeBuilder::build` and `OxAgentRuntime::reload`, immediately
//! before `Config::validate()`. The merged `Config` remains the single
//! validated in-memory source of truth; the rest of the runtime (fleet build,
//! projections, gateway handlers) reads it unchanged.

use std::collections::{BTreeMap, HashMap};

use llm_providers::{
    AgentBehaviorConfig, AgentConfig, AgentRole, ApiMode, AuthMode, ConnectionConfig,
    ProviderConfig, ProviderType, ThinkingStyle, ToolUsePolicy,
};
use memory::sqlite::{ProviderConnectionRow, ProviderProfileRow};
use memory::Store;
use shared::error::{Error, Result};

/// Hydrate `config.multi_agent.agents`/`.connections` from SQLite.
///
/// On first run (the SQLite tables are empty but the TOML still carries inline
/// provider blocks), the TOML providers are imported into SQLite once, and from
/// then on SQLite is authoritative. On every subsequent call, the in-memory
/// provider maps are **replaced** by the SQLite contents — so this is the
/// single source of truth for providers at runtime.
///
/// `default_agent`/`default_project_agent` are config-level policy and are
/// left untouched when they still resolve against the hydrated profiles. A
/// `default_agent` that dangles after the swap — e.g. a regenerated
/// `onboard --auto` config naming `local` while the profile DB holds other
/// profiles — is repaired to the first profile (ordinal order) with a warning
/// rather than failing the boot in `Config::validate`. `default_project_agent`
/// keeps its designed silent fallback at its consumer.
pub async fn hydrate_providers(config: &mut config::Config, store: &Store) -> Result<()> {
    // First-run import: if SQLite has no profiles but the TOML does, move them
    // in. This runs once per fresh DB. After import (or if SQLite is already
    // populated), SQLite is authoritative.
    let profile_count = store.count_provider_profiles().await?;
    if profile_count == 0
        && config.multi_agent.catalog_version.is_none()
        && !config.multi_agent.agents.is_empty()
    {
        import_providers_from_config(config, store).await?;
    }

    // Load authoritative state from SQLite into the in-memory maps.
    let connections = store.list_provider_connections().await?;
    let profiles = store.list_provider_profiles().await?;
    let system_prompts = store.list_system_prompts().await?;
    apply_provider_catalog(config, connections, profiles, system_prompts)
}

/// Hydrate and validate without creating or migrating a database or resolving secrets.
pub fn read_provider_catalog(config: &mut config::Config) -> Result<()> {
    let rows =
        memory::sqlite::SqliteMemoryStore::read_provider_catalog(&config.resolved_memory_path())?;
    apply_provider_catalog(config, rows.connections, rows.profiles, rows.prompts)?;
    config.validate()
}

fn apply_provider_catalog(
    config: &mut config::Config,
    connections: Vec<ProviderConnectionRow>,
    profiles: Vec<ProviderProfileRow>,
    system_prompts: Vec<memory::sqlite::PromptAssetRow>,
) -> Result<()> {
    let first_profile_id = profiles.first().map(|row| row.id.clone());
    let system_prompt_bodies = system_prompts
        .into_iter()
        .filter(|prompt| prompt.kind == "system")
        .map(|prompt| (prompt.id, prompt.body))
        .collect::<HashMap<_, _>>();

    config.multi_agent.connections = connections
        .into_iter()
        .map(|row| row_to_connection(&row).map(|c| (row.id.clone(), c)))
        .collect::<Result<HashMap<_, _>>>()?;

    config.multi_agent.agents = profiles
        .into_iter()
        .map(|row| {
            let mut agent = row_to_profile(&row)?;
            agent.behavior.resolved_system_prompt = resolve_system_prompt(
                &agent.behavior.system_prompt_ids,
                &system_prompt_bodies,
                &row.id,
            )?;
            Ok((row.id, agent))
        })
        .collect::<Result<HashMap<_, _>>>()?;

    // The profile maps were just replaced wholesale from SQLite, so a
    // config-level default pointing at a profile that exists only in the TOML
    // dangles. Repair it instead of failing the boot; an empty profile set is
    // left for `Config::validate`'s clearer empty-agents error.
    if config.multi_agent.catalog_version.is_none() {
        if let Some(default) = config.multi_agent.default_agent.clone() {
            if !config.multi_agent.agents.contains_key(&default) {
                if let Some(repaired) = first_profile_id {
                    tracing::warn!(
                        stale = %default,
                        repaired = %repaired,
                        "multi_agent.default_agent names no profile in the SQLite store; repaired to the first profile (the store is authoritative for profiles)"
                    );
                    config.multi_agent.default_agent = Some(repaired);
                }
            }
        }
    }
    Ok(())
}

/// One-time migration: copy the TOML `[multi_agent.agents]` + `[.connections]`
/// into SQLite. Called only when the SQLite profile table is empty. Existing
/// TOML blocks are left in place (non-destructive); the hydrator simply prefers
/// SQLite once populated. Idempotent because the guard is "empty tables".
pub async fn import_providers_from_config(config: &config::Config, store: &Store) -> Result<()> {
    // Connections first (profiles reference them).
    for (id, conn) in &config.multi_agent.connections {
        save_connection(id, conn, store).await?;
    }

    // Profiles, preserving map order as `ordinal` for stable list output.
    // The import is the profile's birth: a TOML profile authored with
    // `archived = true` keeps its latch — the general upsert deliberately
    // leaves the latch alone, so it is set explicitly here.
    for (ordinal, (id, agent)) in config.multi_agent.agents.iter().enumerate() {
        save_profile(id, agent, ordinal as i64, store).await?;
        if agent.archived {
            store.set_provider_profile_archived(id, true).await?;
        }
    }

    Ok(())
}

/// Persist a single connection to SQLite. Thin convenience over the store,
/// keeping the gateway write path in terms of the typed struct.
pub async fn save_connection(id: &str, conn: &ConnectionConfig, store: &Store) -> Result<()> {
    let request_options_json =
        serde_json::to_string(&conn.request_options).unwrap_or_else(|_| "{}".to_string());
    let headers_json = serde_json::to_string(&conn.headers).unwrap_or_else(|_| "{}".to_string());
    store
        .upsert_provider_connection(
            id,
            conn.name.as_deref(),
            &conn.base_url,
            conn.api_key_ref.as_deref(),
            conn.provider_type.map(provider_type_str),
            conn.api_mode.as_str(),
            auth_mode_str(conn.auth_mode),
            conn.timeout_seconds as i64,
            conn.max_retries as i64,
            &request_options_json,
            &headers_json,
            conn.reasoning_effort.map(shared::ReasoningEffort::as_str),
            conn.thinking_style.map(thinking_style_str),
            conn.secret_configured,
        )
        .await
}

/// Persist a single profile to SQLite. The `ordinal` preserves list order; pass
/// the profile's existing position (or a new max) so re-saves don't reorder.
pub async fn save_profile(
    id: &str,
    agent: &AgentConfig,
    ordinal: i64,
    store: &Store,
) -> Result<()> {
    write_profile(id, agent, ordinal, store, false).await
}

pub(crate) async fn insert_profile(
    id: &str,
    agent: &AgentConfig,
    ordinal: i64,
    store: &Store,
) -> Result<()> {
    write_profile(id, agent, ordinal, store, true).await
}

async fn write_profile(
    id: &str,
    agent: &AgentConfig,
    ordinal: i64,
    store: &Store,
    insert_only: bool,
) -> Result<()> {
    let fallback_json = serde_json::to_string(&agent.provider.fallback_providers)
        .unwrap_or_else(|_| "[]".to_string());
    let request_options_json =
        serde_json::to_string(&agent.provider.request_options).unwrap_or_else(|_| "{}".to_string());
    let headers_json =
        serde_json::to_string(&agent.provider.headers).unwrap_or_else(|_| "{}".to_string());
    let system_prompt_ids_json = serde_json::to_string(&agent.behavior.system_prompt_ids)
        .unwrap_or_else(|_| "[]".to_string());
    store
        .upsert_provider_profile(
            insert_only,
            id,
            &agent.name,
            agent.name_is_custom,
            agent.connection.as_deref(),
            &agent.provider.base_url,
            agent.provider.api_key_ref.as_deref(),
            &agent.provider.model,
            agent.provider.temperature as f64,
            agent.provider.timeout_seconds as i64,
            agent.provider.max_retries as i64,
            agent.provider.provider_type.map(provider_type_str),
            agent.provider.api_mode.as_str(),
            auth_mode_str(agent.provider.auth_mode),
            agent.provider.experimental_text_tool_protocol,
            agent.provider.recover_leaked_tool_calls,
            agent.provider.vision,
            &fallback_json,
            &request_options_json,
            &headers_json,
            agent
                .provider
                .reasoning_effort
                .map(shared::ReasoningEffort::as_str),
            agent.provider.thinking_style.map(thinking_style_str),
            agent.provider.secret_configured,
            agent.behavior.max_iterations as i64,
            agent.behavior.max_history_window as i64,
            agent.behavior.max_tool_output_chars as i64,
            agent.behavior.compact_mode,
            tool_use_policy_str(agent.behavior.tool_use_policy),
            agent.behavior.inline_images,
            &system_prompt_ids_json,
            role_str(agent.role),
            ordinal,
            agent.behavior.context_window_tokens.map(|v| v as i64),
            agent.provider.stream_output_char_cap.map(|v| v as i64),
            agent.provider.stream_stall_seconds.map(|v| v as i64),
            agent.behavior.turn_text_char_cap.map(|v| v as i64),
        )
        .await
}

/// Map a `ProviderConnectionRow` to a typed `ConnectionConfig`.
fn row_to_connection(row: &ProviderConnectionRow) -> Result<ConnectionConfig> {
    Ok(ConnectionConfig {
        name: row.display_name.clone(),
        base_url: row.base_url.clone(),
        api_key_ref: row.api_key_ref.clone(),
        provider_type: row
            .provider_type
            .as_deref()
            .map(parse_provider_type)
            .transpose()?,
        api_mode: parse_api_mode(&row.api_mode)?,
        auth_mode: parse_auth_mode(&row.auth_mode),
        timeout_seconds: row.timeout_seconds.max(0) as u64,
        max_retries: row.max_retries.max(0) as u32,
        request_options: parse_json_map(&row.request_options_json),
        headers: parse_headers_map(&row.headers_json),
        reasoning_effort: row
            .reasoning_effort
            .as_deref()
            .map(parse_reasoning_effort)
            .transpose()?,
        thinking_style: row
            .thinking_style
            .as_deref()
            .map(parse_thinking_style)
            .transpose()?,
        secret_configured: row.secret_configured != 0,
    })
}

/// Map a `ProviderProfileRow` to a typed `AgentConfig`.
fn row_to_profile(row: &ProviderProfileRow) -> Result<AgentConfig> {
    let role = parse_role(&row.role);
    // The stored name is the label only when the operator wrote one; otherwise
    // the profile is labeled from what it runs, so a re-pointed profile renames
    // itself (the stored name survives in the row). A profile with no model yet
    // falls back to its id — the one thing that identifies it meanwhile.
    let name_is_custom = row.display_name_custom != 0 && !row.display_name.trim().is_empty();
    let derived = llm_providers::derived_agent_name(&row.model);
    Ok(AgentConfig {
        name: if name_is_custom {
            row.display_name.clone()
        } else if derived.is_empty() {
            row.id.clone()
        } else {
            derived
        },
        name_is_custom,
        // The latch is the row's, and the row is authoritative: a profile
        // archived on one machine reads archived everywhere it hydrates.
        archived: row.archived != 0,
        connection: row.connection_id.clone(),
        provider: ProviderConfig {
            base_url: row.base_url.clone(),
            api_key_ref: row.api_key_ref.clone(),
            model: row.model.clone(),
            temperature: row.temperature as f32,
            timeout_seconds: row.timeout_seconds.max(0) as u64,
            max_retries: row.max_retries.max(0) as u32,
            provider_type: row
                .provider_type
                .as_deref()
                .map(parse_provider_type)
                .transpose()?,
            api_mode: parse_api_mode(&row.api_mode)?,
            auth_mode: parse_auth_mode(&row.auth_mode),
            experimental_text_tool_protocol: row.experimental_text_tool_protocol != 0,
            recover_leaked_tool_calls: row.recover_leaked_tool_calls != 0,
            vision: row.vision != 0,
            fallback_providers: parse_json_array(&row.fallback_providers_json),
            request_options: parse_json_map(&row.request_options_json),
            headers: parse_headers_map(&row.headers_json),
            stream_output_char_cap: row
                .stream_output_char_cap
                .filter(|value| *value > 0)
                .map(|value| value as usize),
            stream_stall_seconds: row
                .stream_stall_seconds
                .filter(|value| *value > 0)
                .map(|value| value as u64),
            reasoning_effort: row
                .reasoning_effort
                .as_deref()
                .map(parse_reasoning_effort)
                .transpose()?,
            thinking_style: row
                .thinking_style
                .as_deref()
                .map(parse_thinking_style)
                .transpose()?,
            secret_configured: row.secret_configured != 0,
        },
        behavior: AgentBehaviorConfig {
            max_iterations: row.max_iterations.max(0) as usize,
            max_history_window: row.max_history_window.max(0) as usize,
            max_tool_output_chars: row.max_tool_output_chars.max(0) as usize,
            compact_mode: row.compact_mode != 0,
            tool_use_policy: parse_tool_use_policy(&row.tool_use_policy),
            inline_images: row.inline_images != 0,
            system_prompt_ids: parse_json_array(&row.system_prompt_ids_json),
            resolved_system_prompt: None,
            turn_text_char_cap: row
                .turn_text_char_cap
                .and_then(|cap| usize::try_from(cap).ok()),
            context_window_tokens: row
                .context_window_tokens
                .filter(|v| *v > 0)
                .map(|v| v as usize),
        },
        role,
    })
}

fn resolve_system_prompt(
    ids: &[String],
    bodies: &HashMap<String, String>,
    profile_id: &str,
) -> Result<Option<String>> {
    if ids.is_empty() {
        return Ok(None);
    }
    let mut sections = Vec::with_capacity(ids.len());
    for id in ids {
        let body = bodies.get(id).ok_or_else(|| {
            Error::Config(format!(
                "provider profile '{profile_id}' references unknown system prompt '{id}'"
            ))
        })?;
        sections.push(body.trim());
    }
    Ok(Some(sections.join("\n\n---\n\n")))
}

// ─── enum ↔ string helpers ────────────────────────────────────────────────

fn provider_type_str(t: ProviderType) -> &'static str {
    match t {
        ProviderType::Local => "local",
        ProviderType::Cloud => "cloud",
        ProviderType::Hybrid => "hybrid",
    }
}

fn auth_mode_str(m: AuthMode) -> &'static str {
    match m {
        AuthMode::ApiKey => "api_key",
        AuthMode::ChatGptSubscription => "chatgpt_subscription",
    }
}

fn thinking_style_str(t: ThinkingStyle) -> &'static str {
    t.as_str()
}

fn parse_reasoning_effort(s: &str) -> Result<shared::ReasoningEffort> {
    shared::ReasoningEffort::parse(s).ok_or_else(|| {
        Error::Config(format!(
            "unknown reasoning_effort '{s}' in provider tables (expected off|minimal|low|medium|high)"
        ))
    })
}

fn parse_thinking_style(s: &str) -> Result<ThinkingStyle> {
    ThinkingStyle::parse(s)
        .ok_or_else(|| Error::Config(format!("unknown thinking_style '{s}' in provider tables")))
}

fn role_str(r: AgentRole) -> &'static str {
    match r {
        AgentRole::Big => "big",
        AgentRole::Small => "small",
    }
}

fn tool_use_policy_str(p: ToolUsePolicy) -> &'static str {
    match p {
        ToolUsePolicy::Auto => "auto",
        ToolUsePolicy::RequiredForWorkspaceTasks => "required_for_workspace_tasks",
    }
}

fn parse_provider_type(s: &str) -> Result<ProviderType> {
    match s {
        "local" => Ok(ProviderType::Local),
        "cloud" => Ok(ProviderType::Cloud),
        "hybrid" => Ok(ProviderType::Hybrid),
        other => Err(Error::Config(format!(
            "unknown provider_type '{other}' in provider tables (expected local|cloud|hybrid)"
        ))),
    }
}

/// Parse the stored `api_mode` column. `messages` is the retired transport's
/// legacy spelling: it resolves to `Disabled`, which refuses use, so no row
/// left behind by that retirement can act as a supported wire.
fn parse_api_mode(s: &str) -> Result<ApiMode> {
    match s {
        "chat_completions" => Ok(ApiMode::ChatCompletions),
        "responses" => Ok(ApiMode::Responses),
        "disabled" | "messages" => Ok(ApiMode::Disabled),
        _ => Err(Error::Config("unknown api_mode in provider tables".into())),
    }
}

fn parse_auth_mode(s: &str) -> AuthMode {
    match s {
        "chatgpt_subscription" => AuthMode::ChatGptSubscription,
        _ => AuthMode::ApiKey,
    }
}

fn parse_role(s: &str) -> AgentRole {
    match s {
        "small" => AgentRole::Small,
        _ => AgentRole::Big,
    }
}

/// Decode a stored profile's policy. The column CHECK admits exactly the two
/// serde names, so the fallback is the platform default (`auto`) — an
/// unrecognized cell must never arm the forcing policy.
fn parse_tool_use_policy(s: &str) -> ToolUsePolicy {
    match s {
        "required_for_workspace_tasks" => ToolUsePolicy::RequiredForWorkspaceTasks,
        _ => ToolUsePolicy::Auto,
    }
}

fn parse_json_map(s: &str) -> BTreeMap<String, serde_json::Value> {
    serde_json::from_str(s).unwrap_or_default()
}

/// Parse a `headers_json` cell. Values were serialized from a
/// `BTreeMap<String, String>`; a value that isn't a string (corrupt or
/// hand-edited cell) is skipped rather than failing the whole boot — a
/// missing header degrades to the default UA, never to a dead provider.
fn parse_headers_map(s: &str) -> BTreeMap<String, String> {
    serde_json::from_str::<BTreeMap<String, serde_json::Value>>(s)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(key, value)| match value.as_str().map(str::to_string) {
            Some(string_value) => Some((key, string_value)),
            None => {
                tracing::warn!(%key, "provider headers_json holds a non-string value; skipped");
                None
            }
        })
        .collect()
}

fn parse_json_array(s: &str) -> Vec<String> {
    serde_json::from_str(s).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use config::schema::default_multi_agent_config;

    /// Build a Config whose TOML-style inline providers exercise both a
    /// connection and two profiles that reference it (deepseek-pro + flash).
    fn config_with_connection_and_profiles() -> config::Config {
        let mut config = config::Config {
            multi_agent: default_multi_agent_config(),
            ..config::Config::default()
        };
        // Add a connection + two connection-backed profiles.
        config.multi_agent.connections.insert(
            "deepseek".to_string(),
            ConnectionConfig {
                reasoning_effort: None,
                thinking_style: None,
                name: Some("DeepSeek".to_string()),
                base_url: "https://api.deepseek.com/v1".to_string(),
                api_key_ref: Some("file:connection/deepseek/api_key".to_string()),
                provider_type: Some(ProviderType::Cloud),
                api_mode: ApiMode::ChatCompletions,
                auth_mode: AuthMode::ApiKey,
                timeout_seconds: 120,
                max_retries: 5,
                request_options: BTreeMap::new(),
                headers: BTreeMap::new(),
                secret_configured: true,
            },
        );
        for (id, model, role) in [
            ("deepseek_pro", "deepseek-pro", AgentRole::Big),
            ("deepseek_flash", "deepseek-flash", AgentRole::Small),
        ] {
            config.multi_agent.agents.insert(
                id.to_string(),
                AgentConfig {
                    name: id.to_string(),
                    name_is_custom: true,
                    archived: false,
                    connection: Some("deepseek".to_string()),
                    provider: ProviderConfig {
                        stream_output_char_cap: None,
                        stream_stall_seconds: None,
                        reasoning_effort: None,
                        thinking_style: None,
                        base_url: String::new(),
                        api_key_ref: None,
                        model: model.to_string(),
                        temperature: 0.2,
                        timeout_seconds: 60,
                        max_retries: 3,
                        provider_type: None,
                        api_mode: ApiMode::ChatCompletions,
                        auth_mode: AuthMode::ApiKey,
                        experimental_text_tool_protocol: false,
                        vision: false,
                        recover_leaked_tool_calls: false,

                        fallback_providers: Vec::new(),
                        request_options: BTreeMap::new(),
                        headers: BTreeMap::new(),
                        secret_configured: false,
                    },
                    behavior: AgentBehaviorConfig::default(),
                    role,
                },
            );
        }
        config.multi_agent.default_agent = Some("local".to_string());
        config
    }

    #[test]
    fn stored_tool_use_policy_decodes_both_names_and_defaults_to_auto() {
        // The column CHECK admits exactly the two serde names; anything else
        // a cell might carry must read as the platform default, never as the
        // forcing policy.
        assert_eq!(parse_tool_use_policy("auto"), ToolUsePolicy::Auto);
        assert_eq!(
            parse_tool_use_policy("required_for_workspace_tasks"),
            ToolUsePolicy::RequiredForWorkspaceTasks
        );
        assert_eq!(parse_tool_use_policy(""), ToolUsePolicy::Auto);
        assert_eq!(parse_tool_use_policy("REQUIRED"), ToolUsePolicy::Auto);
    }

    #[tokio::test]
    async fn subscription_connection_round_trips_and_pins_profiles_onto_the_plan() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_sqlite(dir.path().join("memory.db"))
            .await
            .unwrap();
        let mut config = config_with_connection_and_profiles();
        // Flip the shared connection onto the plan sign-in and give a profile
        // an inline key to prove the inheritance clears it.
        let connection = config.multi_agent.connections.get_mut("deepseek").unwrap();
        connection.auth_mode = AuthMode::ChatGptSubscription;
        connection.api_key_ref = None;
        config
            .multi_agent
            .agents
            .get_mut("deepseek_pro")
            .unwrap()
            .provider
            .api_key_ref = Some("file:profiles/deepseek_pro/api_key".to_string());

        hydrate_providers(&mut config, &store).await.unwrap();

        // The connection's auth mode round-trips through SQLite.
        assert_eq!(
            config.multi_agent.connections["deepseek"].auth_mode,
            AuthMode::ChatGptSubscription
        );
        let resolved = config.multi_agent.agents["deepseek_pro"]
            .resolve_provider(&config.multi_agent.connections)
            .unwrap();
        // The connection IS the credential: plan route, the Responses wire
        // its token is accepted by, the pinned public API root, and no key
        // from anywhere.
        assert_eq!(resolved.auth_mode, AuthMode::ChatGptSubscription);
        assert_eq!(resolved.api_mode, ApiMode::Responses);
        assert_eq!(resolved.base_url, "https://api.openai.com/v1");
        assert_eq!(resolved.api_key_ref, None);
    }

    #[tokio::test]
    async fn hydrate_imports_toml_providers_on_first_run_then_is_authoritative() {
        // The keystone end-to-end: a fresh store + a Config with TOML providers.
        // First hydrate imports them into SQLite; a second hydrate reflects
        // SQLite (now authoritative), proving no feedback loop and that SQLite
        // wins over the TOML copy.
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_sqlite(dir.path().join("memory.db"))
            .await
            .unwrap();
        let mut config = config_with_connection_and_profiles();

        // First hydrate: SQLite is empty → import TOML providers, then load back.
        hydrate_providers(&mut config, &store).await.unwrap();

        // The connection round-tripped.
        assert_eq!(config.multi_agent.connections.len(), 1);
        let conn = &config.multi_agent.connections["deepseek"];
        assert_eq!(conn.base_url, "https://api.deepseek.com/v1");
        assert_eq!(conn.timeout_seconds, 120);
        assert!(conn.secret_configured);
        // Both profiles round-tripped and still reference the connection.
        assert_eq!(config.multi_agent.agents.len(), 3); // local + pro + flash
        let pro = &config.multi_agent.agents["deepseek_pro"];
        assert_eq!(pro.connection.as_deref(), Some("deepseek"));
        assert_eq!(pro.provider.model, "deepseek-pro");
        assert_eq!(pro.role, AgentRole::Big);
        // resolve_provider still works post-hydrate.
        let resolved = pro
            .resolve_provider(&config.multi_agent.connections)
            .unwrap();
        assert_eq!(resolved.base_url, "https://api.deepseek.com/v1");
        assert_eq!(
            resolved.api_key_ref.as_deref(),
            Some("file:connection/deepseek/api_key")
        );

        // Second hydrate: SQLite is now authoritative. Mutate the in-memory
        // config's TOML copy (simulate stale file) and confirm SQLite wins.
        config
            .multi_agent
            .agents
            .get_mut("deepseek_pro")
            .unwrap()
            .provider
            .model = "STALE-FROM-TOML".to_string();
        hydrate_providers(&mut config, &store).await.unwrap();
        // SQLite value restored, not the stale TOML edit.
        assert_eq!(
            config.multi_agent.agents["deepseek_pro"].provider.model, "deepseek-pro",
            "SQLite must be authoritative over the TOML copy on re-hydrate"
        );
    }

    #[tokio::test]
    async fn context_window_tokens_round_trip_through_sqlite() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_sqlite(dir.path().join("memory.db"))
            .await
            .unwrap();
        let mut config = config_with_connection_and_profiles();

        // An explicit per-profile window imports and hydrates back verbatim;
        // the unset profile stays None (catalog-or-global resolution).
        config
            .multi_agent
            .agents
            .get_mut("deepseek_flash")
            .unwrap()
            .behavior
            .context_window_tokens = Some(1_000_000);

        hydrate_providers(&mut config, &store).await.unwrap();
        assert_eq!(
            config.multi_agent.agents["deepseek_flash"]
                .behavior
                .context_window_tokens,
            Some(1_000_000)
        );
        assert_eq!(
            config.multi_agent.agents["deepseek_pro"]
                .behavior
                .context_window_tokens,
            None
        );
    }

    #[tokio::test]
    async fn profile_names_track_the_model_unless_the_operator_named_one() {
        // A name typed into a form that pre-filled it is a label, not a choice:
        // those profiles are named by what they run, so a re-pointed profile
        // renames itself. A name the operator chose is left exactly as written.
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_sqlite(dir.path().join("memory.db"))
            .await
            .unwrap();

        let mut config = config_with_connection_and_profiles();
        let mut auto = config.multi_agent.agents["deepseek_pro"].clone();
        auto.name = "ds flash small brain ocg".to_string();
        auto.name_is_custom = false;
        auto.provider.model = "deepseek-v4.1-flash".to_string();
        // Inline (no connection row to satisfy the FK) — the naming rule does
        // not depend on how the endpoint is stored.
        auto.connection = None;
        save_profile("ds_flash_ocg", &auto, 0, &store)
            .await
            .unwrap();

        let mut chosen = config.multi_agent.agents["deepseek_flash"].clone();
        chosen.name = "Night Shift".to_string();
        chosen.name_is_custom = true;
        chosen.provider.model = "z-ai/glm-5.2:free".to_string();
        chosen.connection = None;
        save_profile("night_shift", &chosen, 1, &store)
            .await
            .unwrap();

        // A profile with no model yet is labeled by its id rather than an empty
        // row — the model it will run is still being chosen.
        let mut blank = config.multi_agent.agents["deepseek_pro"].clone();
        blank.name = "jank".to_string();
        blank.name_is_custom = false;
        blank.provider.model = String::new();
        blank.connection = None;
        save_profile("blank_profile", &blank, 2, &store)
            .await
            .unwrap();

        hydrate_providers(&mut config, &store).await.unwrap();

        let auto = &config.multi_agent.agents["ds_flash_ocg"];
        assert_eq!(auto.name, "deepseek-v4.1-flash");
        assert!(!auto.name_is_custom);
        let chosen = &config.multi_agent.agents["night_shift"];
        assert_eq!(chosen.name, "Night Shift");
        assert!(chosen.name_is_custom);
        assert_eq!(
            config.multi_agent.agents["blank_profile"].name,
            "blank_profile"
        );
    }

    #[tokio::test]
    async fn turn_text_cap_round_trips_through_sqlite() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_sqlite(dir.path().join("memory.db"))
            .await
            .unwrap();
        let mut config = config_with_connection_and_profiles();
        config
            .multi_agent
            .agents
            .get_mut("deepseek_flash")
            .unwrap()
            .behavior
            .turn_text_char_cap = Some(0);

        hydrate_providers(&mut config, &store).await.unwrap();
        assert_eq!(
            config.multi_agent.agents["deepseek_flash"]
                .behavior
                .turn_text_char_cap,
            Some(0)
        );
        assert_eq!(
            config.multi_agent.agents["deepseek_pro"]
                .behavior
                .turn_text_char_cap,
            None
        );
    }

    #[tokio::test]
    async fn stream_output_char_cap_round_trips_through_sqlite() {
        // A per-profile streaming budget imports, hydrates back verbatim, and
        // reaches the effective provider; an unset profile stays None (the
        // built-in 1,000,000-char guard).
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_sqlite(dir.path().join("memory.db"))
            .await
            .unwrap();
        let mut config = config_with_connection_and_profiles();

        config
            .multi_agent
            .agents
            .get_mut("deepseek_flash")
            .unwrap()
            .provider
            .stream_output_char_cap = Some(600_000);

        hydrate_providers(&mut config, &store).await.unwrap();
        assert_eq!(
            config.multi_agent.agents["deepseek_flash"]
                .provider
                .stream_output_char_cap,
            Some(600_000)
        );
        assert_eq!(
            config.multi_agent.agents["deepseek_pro"]
                .provider
                .stream_output_char_cap,
            None,
            "an untouched profile keeps the built-in guard"
        );

        // Resolution: the profile's own pin carries onto the effective
        // provider config (what the pool constructor reads).
        let flash = &config.multi_agent.agents["deepseek_flash"];
        let resolved = flash
            .resolve_provider(&config.multi_agent.connections)
            .unwrap();
        assert_eq!(resolved.stream_output_char_cap, Some(600_000));
    }

    #[tokio::test]
    async fn stream_stall_seconds_round_trips_through_sqlite() {
        // The stall-budget sibling of the cap: a per-profile value imports,
        // hydrates back verbatim, and reaches the effective provider; an
        // unset profile stays None (the built-in 600 s watch).
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_sqlite(dir.path().join("memory.db"))
            .await
            .unwrap();
        let mut config = config_with_connection_and_profiles();

        config
            .multi_agent
            .agents
            .get_mut("deepseek_flash")
            .unwrap()
            .provider
            .stream_stall_seconds = Some(120);

        hydrate_providers(&mut config, &store).await.unwrap();
        assert_eq!(
            config.multi_agent.agents["deepseek_flash"]
                .provider
                .stream_stall_seconds,
            Some(120)
        );
        assert_eq!(
            config.multi_agent.agents["deepseek_pro"]
                .provider
                .stream_stall_seconds,
            None,
            "an untouched profile keeps the built-in watch"
        );

        let flash = &config.multi_agent.agents["deepseek_flash"];
        let resolved = flash
            .resolve_provider(&config.multi_agent.connections)
            .unwrap();
        assert_eq!(resolved.stream_stall_seconds, Some(120));
    }

    #[tokio::test]
    async fn recover_leaked_tool_calls_round_trips_and_defaults_off() {
        // The per-provider opt-in imports from TOML, hydrates back through
        // SQLite, and an untouched profile reads false (default off) —
        // recovery is opt-in per profile.
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_sqlite(dir.path().join("memory.db"))
            .await
            .unwrap();
        let mut config = config_with_connection_and_profiles();

        config
            .multi_agent
            .agents
            .get_mut("deepseek_pro")
            .unwrap()
            .provider
            .recover_leaked_tool_calls = true;

        hydrate_providers(&mut config, &store).await.unwrap();
        assert!(
            config.multi_agent.agents["deepseek_pro"]
                .provider
                .recover_leaked_tool_calls
        );
        assert!(
            !config.multi_agent.agents["deepseek_flash"]
                .provider
                .recover_leaked_tool_calls
        );
    }

    #[tokio::test]
    async fn reasoning_effort_and_thinking_style_round_trip_through_sqlite() {
        // Profile-level level + style pin import, hydrate back, and resolve
        // onto the effective provider; an unset profile stays None (nothing
        // emitted, connection default inherited).
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_sqlite(dir.path().join("memory.db"))
            .await
            .unwrap();
        let mut config = config_with_connection_and_profiles();

        config
            .multi_agent
            .agents
            .get_mut("deepseek_flash")
            .unwrap()
            .provider
            .reasoning_effort = Some(shared::ReasoningEffort::High);
        config
            .multi_agent
            .agents
            .get_mut("deepseek_flash")
            .unwrap()
            .provider
            .thinking_style = Some(llm_providers::ThinkingStyle::DeepseekModel);

        hydrate_providers(&mut config, &store).await.unwrap();
        let flash = &config.multi_agent.agents["deepseek_flash"];
        assert_eq!(
            flash.provider.reasoning_effort,
            Some(shared::ReasoningEffort::High)
        );
        assert_eq!(
            flash.provider.thinking_style,
            Some(llm_providers::ThinkingStyle::DeepseekModel)
        );
        // The untouched profile round-trips as unset.
        assert_eq!(
            config.multi_agent.agents["deepseek_pro"]
                .provider
                .reasoning_effort,
            None
        );
        assert_eq!(
            config.multi_agent.agents["deepseek_pro"]
                .provider
                .thinking_style,
            None
        );

        // Resolution: profile values win; a profile without its own inherits
        // the connection's.
        let conn = config.multi_agent.connections.get_mut("deepseek").unwrap();
        conn.reasoning_effort = Some(shared::ReasoningEffort::Low);
        // SQLite is authoritative: persist the connection before re-hydrating
        // (the gateway upsert path goes through save_connection too).
        save_connection("deepseek", conn, &store).await.unwrap();
        hydrate_providers(&mut config, &store).await.unwrap();
        let pro = &config.multi_agent.agents["deepseek_pro"];
        let resolved = pro
            .resolve_provider(&config.multi_agent.connections)
            .unwrap();
        assert_eq!(
            resolved.reasoning_effort,
            Some(shared::ReasoningEffort::Low)
        );
        let flash = &config.multi_agent.agents["deepseek_flash"];
        let resolved = flash
            .resolve_provider(&config.multi_agent.connections)
            .unwrap();
        assert_eq!(
            resolved.reasoning_effort,
            Some(shared::ReasoningEffort::High)
        );
    }

    #[tokio::test]
    async fn headers_round_trip_through_sqlite_and_resolve_to_profiles() {
        // The connection's headers map is the per-endpoint header set: it
        // persists, hydrates back verbatim, and reaches a connection-backed
        // profile through resolve_provider (headers are connection-owned
        // transport, like base_url).
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_sqlite(dir.path().join("memory.db"))
            .await
            .unwrap();
        let mut config = config_with_connection_and_profiles();
        let conn_cfg = config.multi_agent.connections.get_mut("deepseek").unwrap();
        conn_cfg
            .headers
            .insert("User-Agent".to_string(), "oxagent-test/1".to_string());
        conn_cfg
            .headers
            .insert("X-Title".to_string(), "OxAgent".to_string());

        hydrate_providers(&mut config, &store).await.unwrap();

        let conn = &config.multi_agent.connections["deepseek"];
        assert_eq!(conn.headers.len(), 2);
        assert_eq!(
            conn.headers.get("User-Agent").map(String::as_str),
            Some("oxagent-test/1")
        );
        // The profile inherits the connection's headers on resolution.
        let pro = &config.multi_agent.agents["deepseek_pro"];
        let resolved = pro
            .resolve_provider(&config.multi_agent.connections)
            .unwrap();
        assert_eq!(
            resolved.headers.get("X-Title").map(String::as_str),
            Some("OxAgent")
        );
    }

    #[tokio::test]
    async fn hydrate_preserves_default_agent_from_toml() {
        // default_agent is config-level policy and must survive hydration
        // untouched (it's not provider identity).
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_sqlite(dir.path().join("memory.db"))
            .await
            .unwrap();
        let mut config = config_with_connection_and_profiles();
        let default_before = config.multi_agent.default_agent.clone();

        hydrate_providers(&mut config, &store).await.unwrap();

        assert_eq!(config.multi_agent.default_agent, default_before);
    }

    #[tokio::test]
    async fn stale_default_agent_is_repaired_to_first_profile() {
        // The onboard footgun: a DB already holding profiles (here `custom`,
        // imported by an earlier run) plus a regenerated `onboard --auto`
        // config whose default names `local` — a profile the store doesn't
        // have. Hydration swaps the maps wholesale, so the default dangles;
        // it must be repaired to the first profile (ordinal order), not fail
        // the boot in Config::validate.
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_sqlite(dir.path().join("memory.db"))
            .await
            .unwrap();

        // Seed: an earlier run with one TOML profile `custom`.
        let mut seed = config::Config {
            multi_agent: default_multi_agent_config(),
            ..config::Config::default()
        };
        seed.multi_agent.agents.retain(|_, _| false);
        seed.multi_agent.agents.insert(
            "custom".to_string(),
            AgentConfig {
                name: "custom".to_string(),
                name_is_custom: true,
                archived: false,
                connection: None,
                provider: ProviderConfig {
                    stream_output_char_cap: None,
                    stream_stall_seconds: None,
                    reasoning_effort: None,
                    thinking_style: None,
                    base_url: "http://localhost:1234/v1".to_string(),
                    api_key_ref: None,
                    model: "some-model".to_string(),
                    temperature: 0.7,
                    timeout_seconds: 60,
                    max_retries: 3,
                    provider_type: None,
                    api_mode: ApiMode::ChatCompletions,
                    auth_mode: AuthMode::ApiKey,
                    experimental_text_tool_protocol: false,
                    vision: false,
                    recover_leaked_tool_calls: false,

                    fallback_providers: Vec::new(),
                    request_options: BTreeMap::new(),
                    headers: BTreeMap::new(),
                    secret_configured: false,
                },
                behavior: AgentBehaviorConfig::default(),
                role: AgentRole::Big,
            },
        );
        seed.multi_agent.default_agent = Some("custom".to_string());
        hydrate_providers(&mut seed, &store).await.unwrap();
        assert_eq!(seed.multi_agent.default_agent.as_deref(), Some("custom"));

        // The regenerated onboard config: fresh `local` profile + default in
        // the TOML, run against the same (populated) store.
        let mut regenerated = config::Config {
            multi_agent: default_multi_agent_config(),
            ..config::Config::default()
        };
        regenerated.multi_agent.default_agent = Some("local".to_string());
        hydrate_providers(&mut regenerated, &store).await.unwrap();

        // The store is authoritative: only `custom` remains, and the stale
        // `local` default was repaired to it — the config now validates.
        assert_eq!(regenerated.multi_agent.agents.len(), 1);
        assert!(regenerated.multi_agent.agents.contains_key("custom"));
        assert_eq!(
            regenerated.multi_agent.default_agent.as_deref(),
            Some("custom"),
            "a stale default must be repaired, not left to fail validate"
        );
        regenerated
            .validate()
            .expect("post-hydrate config must validate");
    }

    #[tokio::test]
    async fn empty_profile_store_leaves_default_for_validate() {
        // No profiles anywhere (empty store, empty TOML agents): nothing to
        // repair to — leave the default untouched so Config::validate raises
        // its clearer "must define at least one provider profile" error.
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_sqlite(dir.path().join("memory.db"))
            .await
            .unwrap();
        let mut config = config::Config {
            multi_agent: default_multi_agent_config(),
            ..config::Config::default()
        };
        config.multi_agent.agents.clear();
        config.multi_agent.default_agent = Some("local".to_string());

        hydrate_providers(&mut config, &store).await.unwrap();

        assert!(config.multi_agent.agents.is_empty());
        assert_eq!(
            config.multi_agent.default_agent.as_deref(),
            Some("local"),
            "no repair target — validate owns the empty-agents error"
        );
    }

    #[test]
    fn retired_transport_storage_value_resolves_to_disabled() {
        // A row written before the transport retired spells its value in the
        // old vocabulary; it must hydrate as `disabled`, which refuses use,
        // and never as a wire.
        assert_eq!(parse_api_mode("messages").unwrap(), ApiMode::Disabled);
        assert_eq!(parse_api_mode("disabled").unwrap(), ApiMode::Disabled);
        assert_eq!(ApiMode::Disabled.as_str(), "disabled");
        assert!(parse_api_mode("unknown-wire").is_err());
    }

    #[tokio::test]
    async fn a_disabled_connection_hydrates_disabled_and_keeps_its_profiles_disabled() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_sqlite(dir.path().join("memory.db"))
            .await
            .unwrap();
        let mut config = config_with_connection_and_profiles();
        config
            .multi_agent
            .connections
            .get_mut("deepseek")
            .unwrap()
            .api_mode = ApiMode::Disabled;

        hydrate_providers(&mut config, &store).await.unwrap();

        assert_eq!(
            config.multi_agent.connections["deepseek"].api_mode,
            ApiMode::Disabled
        );
        // Resolution is where a profile inherits the connection's transport:
        // a disabled connection cannot hand its profiles a live wire.
        let resolved = config.multi_agent.agents["deepseek_pro"]
            .resolve_provider(&config.multi_agent.connections)
            .unwrap();
        assert_eq!(resolved.api_mode, ApiMode::Disabled);
    }
}
