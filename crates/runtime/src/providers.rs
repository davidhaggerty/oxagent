//! Provider profile projection shared by the gateway and CLI.
//!
//! [`project_provider_rows`] reads the config TOML and returns typed rows.
//! **Never resolves secrets** — it surfaces the `api_key_ref` string
//! (`env:...`, `keyring:...`, or `None`) and never touches the OS keychain. The
//! non-secret configured/absent state lives as persisted metadata on
//! [`ProviderConfig::secret_configured`](llm_providers::ProviderConfig), which
//! the gateway's `provider-config` handler reads directly (along with a
//! prefix-derived category label). Because that handler resolves nothing,
//! polling it — which the desktop does every 60s — can never trigger a keychain
//! prompt. The actual secret is resolved lazily only when a real provider
//! request needs it (see `OpenAIProvider::api_key`).

use config::Config;
use serde::Serialize;

/// One provider profile, projected from `ProviderAgentConfig`. The shared,
/// transport-agnostic shape; both surfaces render from this.
#[derive(Debug, Clone, Serialize)]
pub struct ProviderRow {
    pub agent_id: String,
    pub display_name: String,
    pub provider_type: String,
    pub base_url: String,
    pub model: String,
    pub temperature: f32,
    pub timeout_seconds: u64,
    pub max_retries: u32,
    /// The configured secret *reference* (e.g. `env:OPENAI_API_KEY`,
    /// `keyring:oxmark/.../api_key`), or `None` if unset. Never resolved.
    pub api_key_ref: Option<String>,
    pub fallback_providers: Vec<String>,
    pub is_default: bool,
    /// Archived profiles stay fully resolvable (runs, logs, and threads pinned
    /// to them keep working) but are offered nowhere choosable. The SQLite
    /// profile row owns this latch; TOML has no say in it.
    pub archived: bool,
}

/// Project the configured agents into display rows, sorted by id for stable
/// output. Mirrors the gateway's `provider_config_payload` projection, minus
/// the live secret resolution (we show the ref string, never touch the
/// keychain on read — see [`ProviderRow::api_key_ref`]).
pub(crate) fn project_provider_rows(config: &Config) -> Vec<ProviderRow> {
    let default_id = config.multi_agent.default_agent.as_deref();
    let mut rows = config
        .multi_agent
        .agents
        .iter()
        .map(|(agent_id, agent)| {
            // Resolve through the connection layer so connection-backed profiles
            // surface their connection's endpoint + key ref. A failure here
            // means a dangling connection ref, which validate() should have
            // caught — fall back to the inline provider so the projection is
            // best-effort rather than panicking the caller (e.g. the CLI).
            let provider = agent
                .resolve_provider(&config.multi_agent.connections)
                .unwrap_or_else(|_| agent.provider.clone());
            let provider_type = provider
                .provider_type
                .unwrap_or_else(|| llm_providers::ProviderType::from_url(&provider.base_url));
            ProviderRow {
                agent_id: agent_id.clone(),
                display_name: agent.name.clone(),
                provider_type: serde_json::to_value(provider_type)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_else(|| "unknown".to_string()),
                base_url: provider.base_url,
                model: provider.model,
                temperature: provider.temperature,
                timeout_seconds: provider.timeout_seconds,
                max_retries: provider.max_retries,
                api_key_ref: provider.api_key_ref,
                fallback_providers: provider.fallback_providers,
                is_default: default_id == Some(agent_id.as_str()),
                archived: agent.archived,
            }
        })
        .collect::<Vec<_>>();
    rows.sort_by(|a, b| a.agent_id.cmp(&b.agent_id));
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent_config(name: &str, archived: bool) -> llm_providers::AgentConfig {
        llm_providers::AgentConfig {
            name: name.to_string(),
            archived,
            provider: llm_providers::ProviderConfig {
                base_url: format!("http://{name}/v1"),
                api_key_ref: None,
                model: format!("{name}-model"),
                temperature: 0.0,
                timeout_seconds: 60,
                max_retries: 3,
                provider_type: Some(llm_providers::ProviderType::Cloud),
                api_mode: llm_providers::ApiMode::ChatCompletions,
                auth_mode: llm_providers::AuthMode::ApiKey,
                experimental_text_tool_protocol: false,
                vision: false,
                fallback_providers: Vec::new(),
                request_options: Default::default(),
                headers: Default::default(),
                secret_configured: false,
                stream_output_char_cap: None,
                stream_stall_seconds: None,
                recover_leaked_tool_calls: false,
                reasoning_effort: None,
                thinking_style: None,
            },
            behavior: Default::default(),
            role: Default::default(),
            connection: None,
            name_is_custom: false,
        }
    }

    #[test]
    fn projection_carries_the_archived_latch() {
        // The latch lives on the hydrated agent (populated from the SQLite
        // profile row); the display rows must carry it so both surfaces can
        // mark archived profiles without a second store read.
        let mut config = Config::default();
        config
            .multi_agent
            .agents
            .insert("live".to_string(), agent_config("live", false));
        config
            .multi_agent
            .agents
            .insert("retired".to_string(), agent_config("retired", true));

        let rows = project_provider_rows(&config);
        let by_id = |id: &str| {
            rows.iter()
                .find(|row| row.agent_id == id)
                .unwrap_or_else(|| panic!("no row for {id}"))
        };
        assert!(!by_id("live").archived);
        assert!(by_id("retired").archived, "the latch must reach the rows");
    }
}
