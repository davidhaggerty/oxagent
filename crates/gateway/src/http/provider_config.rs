use axum::{
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use runtime::llm_providers::{
    AgentBehaviorConfig, AgentRole, ApiMode, AuthMode, ProviderAgentConfig, ProviderConfig,
    ProviderType, ThinkingStyle, ToolUsePolicy,
};
use serde::{Deserialize, Serialize};
use shared::types::wire_temperature;

use crate::http::{json_error, json_response, TransportState};
use runtime::agent::AUTO_AGENT_ID;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct UpsertProviderConfigRequest {
    pub display_name: Option<String>,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub api_key_ref: Option<String>,
    #[serde(default)]
    pub preserve_api_key: bool,
    pub model: Option<String>,
    pub temperature: Option<f32>,
    /// Outbound thinking control for this profile. Double-Option: absent =
    /// keep the stored value, `null` = clear (fall back to the connection
    /// default or auto-detection), a value = set.
    #[serde(default, deserialize_with = "double_option")]
    pub thinking_style: Option<Option<ThinkingStyle>>,
    #[serde(default, deserialize_with = "double_option")]
    pub reasoning_effort: Option<Option<shared::types::ReasoningEffort>>,
    pub timeout_seconds: Option<u64>,
    pub max_retries: Option<u32>,
    pub provider_type: Option<ProviderType>,
    pub role: Option<AgentRole>,
    pub api_mode: Option<ApiMode>,
    pub auth_mode: Option<AuthMode>,
    pub experimental_text_tool_protocol: Option<bool>,
    pub recover_leaked_tool_calls: Option<bool>,
    pub vision: Option<bool>,
    pub fallback_providers: Option<Vec<String>>,
    pub request_options: Option<std::collections::BTreeMap<String, serde_json::Value>>,
    /// Extra HTTP headers for this provider (inline profiles only — a
    /// connection-backed profile inherits its connection's headers). Auth and
    /// encoding headers stay harness-managed and win over entries here.
    pub headers: Option<std::collections::BTreeMap<String, String>>,
    pub set_default: Option<bool>,
    pub compact_mode: Option<bool>,
    pub tool_use_policy: Option<ToolUsePolicy>,
    pub inline_images: Option<bool>,
    pub max_iterations: Option<usize>,
    pub max_history_window: Option<usize>,
    pub max_tool_output_chars: Option<usize>,
    /// Ordered IDs from the durable prompt asset catalog. The bodies are
    /// managed through `/api/v1/system-prompts`, never copied into profiles.
    pub system_prompt_ids: Option<Vec<String>>,
    /// Reference a reusable connection under `multi_agent.connections.<id>`.
    /// When set, this profile inherits the connection's endpoint + key +
    /// transport; the caller supplies only the `model` (+ optional behavior).
    /// Send an empty string to detach a profile from its connection and revert
    /// to the inline `provider` block.
    pub connection: Option<String>,
    /// Explicit context window (tokens) for the profile's model. Beats the
    /// built-in model catalog and the global `[agent.loop]` default. Must be a
    /// positive integer; an explicit `null` clears back to catalog-or-global
    /// resolution (double-Option: absent key = no change, `null` = clear,
    /// number = set).
    #[serde(default, deserialize_with = "double_option")]
    pub context_window_tokens: Option<Option<usize>>,
    /// Retained turn text per field in bytes; absent keeps the current pin,
    /// and explicit null clears it back to the global default.
    #[serde(default, deserialize_with = "double_option")]
    pub turn_text_char_cap: Option<Option<usize>>,
    /// Per-profile streaming runaway-output budget (chars). Double-Option
    /// like `context_window_tokens`: absent = keep, `null` = clear (back to
    /// the built-in 1,000,000-char guard), a value = set. Validated to
    /// >= 1000 by `Config::validate` on the reload.
    #[serde(default, deserialize_with = "double_option")]
    pub stream_output_char_cap: Option<Option<usize>>,
    /// Per-profile stream-stall budget (seconds) — how long a streaming
    /// response may produce keep-alives without model output before the
    /// stream is reaped. Double-Option like the cap: absent = keep,
    /// `null` = clear (back to the built-in 600 s), a value = set.
    /// Validated to >= 30 by `Config::validate` on the reload.
    #[serde(default, deserialize_with = "double_option")]
    pub stream_stall_seconds: Option<Option<u64>>,
}

/// Body of the role switch. The role is the whole request on purpose: which
/// side of a swarm a model plays is a usage-time choice, not profile identity.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct SetProviderRoleRequest {
    pub role: AgentRole,
}

/// Body of the archive switch. The latch is the whole request on purpose: a
/// retired model is a visibility decision about a profile, not an edit of it,
/// so nothing here can restate a name, model, or key.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct SetProviderArchivedRequest {
    pub archived: bool,
}

/// Request body for the wholesale form of the same intent: archive or restore
/// every model profile riding one connection.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct SetConnectionArchivedRequest {
    pub archived: bool,
}

/// Deserialize a "double option": distinguishes an absent key (outer `None`,
/// no change) from an explicit `null` (inner `None`, clear the value).
fn double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Ok(Some(Option::<T>::deserialize(deserializer)?))
}

/// Request body for creating/updating a reusable connection. A connection owns
/// one endpoint + one API key; profiles reference it by id and layer on their
/// own model. The key handling mirrors `UpsertProviderConfigRequest`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct UpsertConnectionRequest {
    pub display_name: Option<String>,
    pub base_url: String,
    pub api_key: Option<String>,
    pub api_key_ref: Option<String>,
    #[serde(default)]
    pub preserve_api_key: bool,
    pub provider_type: Option<ProviderType>,
    pub api_mode: Option<ApiMode>,
    /// The connection's credential story: absent = keep (an `api_key` default
    /// for a new connection). `chatgpt_subscription` turns the connection
    /// into the ChatGPT-plan sign-in every profile under it inherits.
    pub auth_mode: Option<AuthMode>,
    /// Per-endpoint thinking defaults profiles inherit. Double-Option:
    /// absent = keep, `null` = clear, a value = set.
    #[serde(default, deserialize_with = "double_option")]
    pub thinking_style: Option<Option<ThinkingStyle>>,
    #[serde(default, deserialize_with = "double_option")]
    pub reasoning_effort: Option<Option<shared::types::ReasoningEffort>>,
    pub timeout_seconds: Option<u64>,
    pub max_retries: Option<u32>,
    pub request_options: Option<std::collections::BTreeMap<String, serde_json::Value>>,
    /// Extra HTTP headers sent with every request to this endpoint. Values are
    /// literal strings; auth headers stay harness-managed and win.
    pub headers: Option<std::collections::BTreeMap<String, String>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct DiscoverProviderModelsRequest {
    pub base_url: String,
    pub api_key: Option<String>,
    /// Discover on behalf of a shared connection: when the body carries no
    /// explicit key, the connection's stored key (`file:connection/<id>/api_key`
    /// — the ref every UI-saved connection key lives at) is resolved
    /// server-side. The connection-backed profile form has no key field (the
    /// key never leaves the gateway), so without this its Detect Models probe
    /// Was keyless and could never verify. A connection with
    /// no stored key (local endpoints) probes keyless, exactly as before.
    pub connection_id: Option<String>,
    /// The profile auth mode the picker is set to: `chatgpt_subscription`
    /// routes discovery through the stored sign-in credential and the plan's
    /// catalog shape instead of a typed API key.
    #[serde(default)]
    pub auth_mode: Option<AuthMode>,
    pub timeout_seconds: Option<u64>,
}

#[derive(Debug, Serialize)]
struct DiscoverProviderModelsResponse {
    /// Discovered models with the provider-reported context window when the
    /// endpoint includes one (`context_length`/`max_model_len`/...). Pickers
    /// can prefill the profile's context-window field from it.
    models: Vec<DiscoveredModel>,
    /// Whether discovery actually proved the API key works (an authed probe
    /// answered 2xx). `false` for public catalogs with no probeable authed
    /// endpoint — reachability only; the picker must not claim the key was
    /// checked.
    key_verified: bool,
}

#[derive(Debug, Serialize)]
struct DiscoveredModel {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    context_length: Option<u64>,
}

pub(crate) async fn get_provider_config(
    State(state): State<TransportState>,
) -> axum::response::Response {
    match load_config_snapshot(&state) {
        Ok(config) => json_response(provider_config_payload(&state, &config)),
        Err(error) => json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    }
}

pub(crate) async fn upsert_provider_config(
    State(state): State<TransportState>,
    Path(id): Path<String>,
    Json(payload): Json<UpsertProviderConfigRequest>,
) -> axum::response::Response {
    match upsert_provider(&state, &id, payload).await {
        Ok(config) => match state.apply_config(config).await {
            Ok(()) => json_response(provider_config_payload(&state, &fresh_snapshot(&state))),
            Err(error) => json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Provider was saved but the live runtime could not reload it: {error}"),
            ),
        },
        Err(error) => json_error(StatusCode::BAD_REQUEST, error.to_string()),
    }
}

/// Switch a profile's swarm role in place. The model picker and the provider
/// list toggle it while the operator is choosing or running a model, so this
/// route writes the role column and nothing else — a full upsert round-trip
/// would restate the profile's name and every behavior field to change one
/// word.
pub(crate) async fn set_provider_role(
    State(state): State<TransportState>,
    Path(id): Path<String>,
    Json(payload): Json<SetProviderRoleRequest>,
) -> axum::response::Response {
    match set_role(&state, &id, payload.role).await {
        Ok(config) => match state.apply_config(config).await {
            Ok(()) => json_response(provider_config_payload(&state, &fresh_snapshot(&state))),
            Err(error) => json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("The role was saved but the live runtime could not reload it: {error}"),
            ),
        },
        Err(error) => json_error(StatusCode::BAD_REQUEST, error.to_string()),
    }
}

async fn set_role(
    state: &TransportState,
    id: &str,
    role: AgentRole,
) -> shared::error::Result<config::Config> {
    let agent_id = id.trim();
    let mut config = load_config_snapshot(state)?;
    let known = config.multi_agent.agents.contains_key(agent_id);
    // The stored row is what a reload hydrates from, so the write is the
    // change; the snapshot is only carried forward for the reload's response.
    if !known
        || !state
            .provider_service()
            .set_profile_role(agent_id, role)
            .await?
    {
        return Err(shared::error::Error::Config(format!(
            "Provider profile '{agent_id}' does not exist"
        )));
    }
    if let Some(agent) = config.multi_agent.agents.get_mut(agent_id) {
        agent.role = role;
    }
    Ok(config)
}

/// Archive or restore a profile — the operator's answer to a model the upstream
/// retired (a withdrawn free tier, a slug dropped from the catalog).
///
/// Archiving is a **visibility latch, never a delete**: the profile stops being
/// offered (the composer's picker lists it nowhere it could be chosen, and
/// automatic selection skips it) while staying fully resolvable, so a thread
/// already pinned to it and every run, log, and artifact recorded against its
/// id and model string keep working.
///
/// Archiving the profile that is currently the default agent re-pairs the
/// default to the first live profile in list order, and the response names the
/// replacement (`default_agent_repaired_to`) — a default left standing on a
/// retired model would quietly point every unpinned send at it.
pub(crate) async fn set_provider_archived(
    State(state): State<TransportState>,
    Path(id): Path<String>,
    Json(payload): Json<SetProviderArchivedRequest>,
) -> axum::response::Response {
    match set_archived(&state, &id, payload.archived).await {
        Ok((config, repaired)) => match state.apply_config(config).await {
            Ok(()) => {
                let mut body = provider_config_payload(&state, &fresh_snapshot(&state));
                body["default_agent_repaired_to"] = serde_json::json!(repaired);
                json_response(body)
            }
            Err(error) => json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!(
                    "The archive state was saved but the live runtime could not reload it: {error}"
                ),
            ),
        },
        Err(error) => json_error(StatusCode::BAD_REQUEST, error.to_string()),
    }
}

/// The write half of [`set_provider_archived`]: returns the snapshot to apply
/// plus the profile the default was re-paired to, if the archive forced one.
async fn set_archived(
    state: &TransportState,
    id: &str,
    archived: bool,
) -> shared::error::Result<(config::Config, Option<String>)> {
    let agent_id = id.trim();
    let mut config = load_config_snapshot(state)?;
    let known = config.multi_agent.agents.contains_key(agent_id);
    // The stored row is what a reload hydrates from, so the write is the change;
    // the snapshot is only carried forward for the reload's response.
    if !known
        || !state
            .provider_service()
            .set_profile_archived(agent_id, archived)
            .await?
    {
        return Err(shared::error::Error::Config(format!(
            "Provider profile '{agent_id}' does not exist"
        )));
    }
    if let Some(agent) = config.multi_agent.agents.get_mut(agent_id) {
        agent.archived = archived;
    }
    // Only an archive can strand the default; restoring a profile never
    // re-points anything.
    let repaired = if archived && config.multi_agent.default_agent.as_deref() == Some(agent_id) {
        first_live_agent(&config, &[agent_id]).inspect(|next| set_default_agent(&mut config, next))
    } else {
        None
    };
    Ok((config, repaired))
}

/// The first profile that is still offered, by profile id — the one stable
/// order the hydrated config carries (it is a map; the row's `ordinal` does not
/// survive hydration). `excluding` names every id being retired by the current
/// write (one for a profile archive, the whole cascade for a connection).
/// `None` when every other profile is archived too: there is nothing to point
/// at, so the default is left as it stands rather than cleared.
fn first_live_agent(config: &config::Config, excluding: &[&str]) -> Option<String> {
    let mut live = config
        .multi_agent
        .agents
        .iter()
        .filter(|(id, agent)| !excluding.contains(&id.as_str()) && !agent.archived)
        .map(|(id, _)| id.clone())
        .collect::<Vec<_>>();
    live.sort();
    live.into_iter().next()
}

/// Archive or restore every model profile riding a connection — the wholesale
/// form of [`set_provider_archived`]: a canceled provider subscription retires
/// the whole group in one write instead of one click per model. Each profile
/// gets the same latch the per-profile route writes (offered nowhere
/// choosable, history and artifacts keep resolving); the connection row
/// itself carries no latch, so the group's state IS its profiles' latches —
/// the Providers screen reads it back from the rows.
///
/// Archiving a connection that owns the current default re-pairs the default
/// to the first live profile outside the cascade, and the response names the
/// replacement (`default_agent_repaired_to`) plus the covered profile ids
/// (`archived_profile_ids`).
pub(crate) async fn set_connection_archived(
    State(state): State<TransportState>,
    Path(id): Path<String>,
    Json(payload): Json<SetConnectionArchivedRequest>,
) -> axum::response::Response {
    match set_connection_archived_impl(&state, &id, payload.archived).await {
        Ok((config, archived_ids, repaired)) => match state.apply_config(config).await {
            Ok(()) => {
                let mut body = provider_config_payload(&state, &fresh_snapshot(&state));
                body["archived_profile_ids"] = serde_json::json!(archived_ids);
                body["default_agent_repaired_to"] = serde_json::json!(repaired);
                json_response(body)
            }
            Err(error) => json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!(
                    "The archive state was saved but the live runtime could not reload it: {error}"
                ),
            ),
        },
        Err(error) => json_error(StatusCode::BAD_REQUEST, error.to_string()),
    }
}

/// The write half of [`set_connection_archived`]: returns the snapshot to
/// apply, the profile ids the cascade covered, and the profile the default
/// was re-paired to, if the archive forced one.
async fn set_connection_archived_impl(
    state: &TransportState,
    id: &str,
    archived: bool,
) -> shared::error::Result<(config::Config, Vec<String>, Option<String>)> {
    let connection_id = id.trim();
    let mut config = load_config_snapshot(state)?;
    let Some(archived_ids) = state
        .provider_service()
        .set_connection_profiles_archived(connection_id, archived)
        .await?
    else {
        return Err(shared::error::Error::Config(format!(
            "Provider connection '{connection_id}' does not exist"
        )));
    };
    // The stored rows are what a reload hydrates from, so the row write is
    // the change; the snapshot is carried forward so the live runtime sees
    // the latches without a reload.
    for agent_id in &archived_ids {
        if let Some(agent) = config.multi_agent.agents.get_mut(agent_id) {
            agent.archived = archived;
        }
    }
    // Only an archive can strand the default; restoring a connection never
    // re-points anything.
    let repaired = if archived
        && config
            .multi_agent
            .default_agent
            .as_deref()
            .is_some_and(|default| archived_ids.iter().any(|aid| aid == default))
    {
        let excluded: Vec<&str> = archived_ids.iter().map(String::as_str).collect();
        first_live_agent(&config, &excluded).inspect(|next| set_default_agent(&mut config, next))
    } else {
        None
    };
    Ok((config, archived_ids, repaired))
}

pub(crate) async fn delete_provider_config(
    State(state): State<TransportState>,
    Path(id): Path<String>,
) -> axum::response::Response {
    match delete_provider(&state, &id).await {
        Ok((config, repaired)) => match state.apply_config(config).await {
            Ok(()) => {
                let mut body = provider_config_payload(&state, &fresh_snapshot(&state));
                body["default_agent_repaired_to"] = serde_json::json!(repaired);
                json_response(body)
            }
            Err(error) => json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Provider was deleted but the live runtime could not reload it: {error}"),
            ),
        },
        Err(error) => json_error(StatusCode::BAD_REQUEST, error.to_string()),
    }
}

/// Snapshot the live config for the response payload. Best-effort: a failure
/// here (rare — the reload just succeeded) falls back to default so the handler
/// never panics on the response path.
fn fresh_snapshot(state: &TransportState) -> config::Config {
    state.config_snapshot().unwrap_or_default()
}

pub async fn discover_provider_models(
    State(state): State<TransportState>,
    mut payload: Json<DiscoverProviderModelsRequest>,
) -> axum::response::Response {
    if payload.base_url.trim().is_empty() {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Enter the provider's base URL first.",
        );
    }

    let timeout = payload.timeout_seconds.unwrap_or(5).clamp(1, 30);
    // A connection-backed form has no auth picker of its own: inherit the
    // bound connection's credential story so Detect Models probes the same
    // endpoint-and-credential pair a run will use. Without this, a plan
    // connection fell into the keyless API-key probe and 401'd — the UI read
    // it as breakage and operators hand-typed models instead.
    if let Some(connection_id) = payload.connection_id.as_deref() {
        let config = match load_config_snapshot(&state) {
            Ok(config) => config,
            Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
        };
        if let Some(connection) = config.multi_agent.connections.get(connection_id.trim()) {
            if connection.api_mode == ApiMode::Disabled {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "Connection disabled. Select and save a supported provider before discovery.",
                );
            }
            payload.auth_mode.get_or_insert(connection.auth_mode);
        }
    }
    let base_url = payload.base_url.trim();
    // The plan branch is decided by auth_mode, not by the URL: the sign-in
    // bearer must only ever be sent to the public API root the plan token is
    // valid for, and the catalog there is the plan's own body shape.
    if payload.auth_mode == Some(AuthMode::ChatGptSubscription) {
        return discover_chatgpt_plan_models(&payload, timeout).await;
    }
    let api_key = match effective_discovery_key(&payload) {
        Ok(key) => key,
        Err(message) => return json_error(StatusCode::BAD_REQUEST, message),
    };
    match runtime::llm_providers::fetch_model_catalog_detailed(base_url, &api_key, timeout).await {
        Ok(mut models) => {
            // A public catalog (OpenRouter) answers 200 with any key, so a
            // discovery success alone cannot claim the key works. Probe the
            // provider's authed endpoint where one exists: a rejected key
            // fails discovery with the classified Auth reason (a garbage key
            // must not get the same green light as a real one — e2e soak F5),
            // and the response says whether the key was actually verified so
            // the picker can word its success honestly.
            let key_verification =
                runtime::llm_providers::verify_api_key(base_url, &api_key, timeout).await;
            if let runtime::llm_providers::KeyVerification::Rejected { status } = key_verification {
                return json_error(
                    StatusCode::BAD_GATEWAY,
                    runtime::llm_providers::ModelDiscoveryError::Auth { status }.to_string(),
                );
            }
            models.sort_by_key(|model| model.id.to_lowercase());
            let models = models
                .into_iter()
                .map(|entry| DiscoveredModel {
                    id: entry.id,
                    context_length: entry.context_length,
                })
                .collect();
            let key_verified = matches!(
                key_verification,
                runtime::llm_providers::KeyVerification::Verified
            );
            json_response(DiscoverProviderModelsResponse {
                models,
                key_verified,
            })
        }
        // The classified failure carries a user-facing reason (unreachable
        // endpoint, rejected key, timeout, wrong URL) that the picker renders
        // verbatim — never the old empty-success `{models: []}` that the UI
        // read as "Connected, but no models". A timeout is a 504, everything
        // else upstream is a 502.
        Err(error) => match error {
            runtime::llm_providers::ModelDiscoveryError::Timeout { .. } => {
                json_error(StatusCode::GATEWAY_TIMEOUT, error.to_string())
            }
            _ => json_error(StatusCode::BAD_GATEWAY, error.to_string()),
        },
    }
}

/// The ChatGPT-plan discovery branch: the credential is the stored sign-in
/// (never a typed key), the endpoint is pinned to the plan's public API root,
/// and the result keeps the server's ordering (no re-sort, no key probe —
/// the authed catalog 200 IS the verification).
async fn discover_chatgpt_plan_models(
    payload: &DiscoverProviderModelsRequest,
    timeout: u64,
) -> axum::response::Response {
    let canonical = runtime::llm_providers::subscription::RESOURCE;
    let requested = payload.base_url.trim().trim_end_matches('/');
    if !requested.is_empty() && !requested.eq_ignore_ascii_case(canonical) {
        return json_error(
            StatusCode::BAD_REQUEST,
            format!(
                "The ChatGPT plan sign-in is only valid at {canonical} — clear the base URL or set it to that endpoint."
            ),
        );
    }
    let token = match runtime::llm_providers::chatgpt_access_token().await {
        Ok(token) => token,
        // A missing or unrefreshable sign-in is a configuration problem the
        // operator fixes by signing in, not a bad gateway.
        Err(error) => return json_error(StatusCode::BAD_REQUEST, error.to_string()),
    };
    match runtime::llm_providers::fetch_chatgpt_model_catalog(canonical, &token, timeout).await {
        Ok(models) => json_response(DiscoverProviderModelsResponse {
            models: models
                .into_iter()
                .map(|entry| DiscoveredModel {
                    id: entry.id,
                    context_length: entry.context_length,
                })
                .collect(),
            key_verified: true,
        }),
        Err(error) => match error {
            runtime::llm_providers::ModelDiscoveryError::Timeout { .. } => {
                json_error(StatusCode::GATEWAY_TIMEOUT, error.to_string())
            }
            _ => json_error(StatusCode::BAD_GATEWAY, error.to_string()),
        },
    }
}

/// Body of `POST /api/v1/provider-config/thinking-preview`. Pure compute —
/// no network, no key: the answer to "what would this endpoint + model
/// actually ship when I change the thinking level?".
#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ThinkingPreviewRequest {
    pub base_url: String,
    pub model: String,
    pub api_mode: Option<ApiMode>,
    /// An operator pin to evaluate instead of auto-detection (the value the
    /// profile form's thinking-style picker writes).
    pub thinking_style: Option<ThinkingStyle>,
    /// The level to evaluate; omit to see the nothing-configured shape.
    pub reasoning_effort: Option<shared::types::ReasoningEffort>,
    /// Raw request options merged into the preview body exactly as a real
    /// request would merge them.
    #[serde(default)]
    pub request_options: std::collections::BTreeMap<String, serde_json::Value>,
}

pub(crate) async fn preview_thinking(
    State(_state): State<TransportState>,
    Json(payload): Json<ThinkingPreviewRequest>,
) -> axum::response::Response {
    if payload.base_url.trim().is_empty() {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Enter the endpoint's base URL first.",
        );
    }
    if payload.model.trim().is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "Enter the model name first.");
    }
    match runtime::llm_providers::thinking_preview(
        payload.base_url.trim(),
        payload.model.trim(),
        payload.api_mode.unwrap_or_default(),
        payload.thinking_style,
        payload.reasoning_effort,
        &payload.request_options,
    ) {
        Ok(preview) => json_response(preview),
        Err(error) => json_error(StatusCode::BAD_REQUEST, error.to_string()),
    }
}

/// The key discovery probes with: an explicit body key wins; otherwise a
/// `connection_id` resolves that connection's stored key server-side (the
/// no-prompt file store — `resolve_secret_ref` is the same read path a real
/// provider request uses). An id with path-shaped characters can't be a
/// gateway-written id and is rejected rather than interpolated into a secret
/// ref; a missing/unresolvable key degrades to a keyless probe, whose
/// "reachable (API key not verified)" wording stays honest.
fn effective_discovery_key(payload: &DiscoverProviderModelsRequest) -> Result<String, String> {
    if let Some(key) = payload
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty())
    {
        return Ok(key.to_string());
    }
    let Some(connection_id) = payload
        .connection_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    else {
        return Ok(String::new());
    };
    if connection_id
        .chars()
        .any(|c| c.is_whitespace() || c == '/' || c == '\\' || c == ':')
    {
        return Err(format!("Unknown connection '{connection_id}'."));
    }
    let reference = connection_api_key_ref_file(connection_id);
    Ok(runtime::llm_providers::resolve_secret_ref(Some(&reference))
        .ok()
        .flatten()
        .unwrap_or_default())
}

fn load_config_snapshot(state: &TransportState) -> shared::error::Result<config::Config> {
    state.config_snapshot()
}

async fn upsert_provider(
    state: &TransportState,
    id: &str,
    payload: UpsertProviderConfigRequest,
) -> shared::error::Result<config::Config> {
    let agent_id = id.trim();
    if agent_id.is_empty() {
        return Err(shared::error::Error::Config(
            "Provider profile id must not be empty".to_string(),
        ));
    }

    // Resolve the connection binding. An explicit non-empty string attaches the
    // profile to that connection; an explicit empty string detaches it (reverts
    // to the inline provider block). `None` preserves the prior binding.
    let connection_change = match payload.connection.as_deref().map(str::trim) {
        Some(value) if !value.is_empty() => Some(Some(value.to_string())),
        Some(_) => Some(None),
        None => None,
    };

    let mut config = load_config_snapshot(state)?;
    let existing = config.multi_agent.agents.get(agent_id).cloned();

    // If the profile binds to a connection, the endpoint + key + transport live
    // on the connection — only model + behavior are profile-level. A connection
    // must exist before a profile can reference it.
    if let Some(Some(conn_id)) = &connection_change {
        if !config.multi_agent.connections.contains_key(conn_id) {
            return Err(shared::error::Error::Config(format!(
                "Cannot bind profile to connection '{conn_id}': no such connection under multi_agent.connections"
            )));
        }
    }

    // Start from the existing agent or a fresh inline default. We keep the
    // default so an `existing` profile that was inline-only but is now being
    // attached to a connection still has a model placeholder to layer on.
    let mut agent = existing
        .clone()
        .unwrap_or_else(|| default_provider_agent(agent_id, payload.display_name.as_deref()));

    // An empty/absent name means "let the runtime label this profile" — the
    // stored name stays empty and the row records that it is not the
    // operator's, so the label tracks the model + role.
    let custom_name = payload
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    agent.name = custom_name.unwrap_or_default().to_string();
    agent.name_is_custom = custom_name.is_some();

    // Apply the connection binding first — it determines whether base_url/key
    // are even relevant for this profile.
    if let Some(binding) = connection_change {
        agent.connection = binding;
    }
    let uses_connection = agent.connection.is_some();

    // Model is always profile-level (even connection-backed profiles pick their
    // own model). A payload model overrides; otherwise keep the existing model
    // (which the default seeds with "auto" so validate()'s non-empty check holds).
    if let Some(model) = payload.model.as_deref() {
        let model = model.trim();
        if !model.is_empty() {
            agent.provider.model = model.to_string();
        }
    }

    // Auth mode is profile-owned and absent = keep: a save that does not
    // send the field never flips a subscription profile back onto API-key
    // billing.
    if let Some(auth_mode) = payload.auth_mode {
        agent.provider.auth_mode = auth_mode;
    }

    // Profile-level behavior fields apply regardless of binding.
    agent.provider.temperature = payload.temperature.unwrap_or(agent.provider.temperature);
    // Thinking control is profile-level even on a connection-backed profile:
    // it overrides the connection's per-endpoint default when set.
    if let Some(style) = payload.thinking_style {
        agent.provider.thinking_style = style;
    }
    if let Some(effort) = payload.reasoning_effort {
        agent.provider.reasoning_effort = effort;
    }
    if let Some(cap) = payload.stream_output_char_cap {
        agent.provider.stream_output_char_cap = cap;
    }
    if let Some(secs) = payload.stream_stall_seconds {
        agent.provider.stream_stall_seconds = secs;
    }
    agent.provider.experimental_text_tool_protocol = payload
        .experimental_text_tool_protocol
        .unwrap_or(agent.provider.experimental_text_tool_protocol);
    agent.provider.recover_leaked_tool_calls = payload
        .recover_leaked_tool_calls
        .unwrap_or(agent.provider.recover_leaked_tool_calls);
    agent.provider.vision = payload.vision.unwrap_or(agent.provider.vision);
    if let Some(fallback_providers) = &payload.fallback_providers {
        agent.provider.fallback_providers = fallback_providers
            .iter()
            .map(|provider| provider.trim().to_string())
            .filter(|provider| !provider.is_empty())
            .collect();
    }
    agent.role = payload.role.unwrap_or(agent.role);

    // Transport fields only apply to inline (non-connection) profiles. A
    // connection-backed profile gets these from its connection, so writing them
    // here would be dead data that the resolver ignores — skip to keep the
    // saved row clean and avoid confusion.
    if !uses_connection {
        let base_url = payload
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        if let Some(base_url) = base_url {
            agent.provider.base_url = base_url.to_string();
        }
        agent.provider.timeout_seconds = payload
            .timeout_seconds
            .unwrap_or(agent.provider.timeout_seconds);
        agent.provider.max_retries = payload.max_retries.unwrap_or(agent.provider.max_retries);
        let new_provider_type = payload
            .provider_type
            .unwrap_or_else(|| ProviderType::from_url(&agent.provider.base_url));
        agent.provider.provider_type = Some(new_provider_type);
        agent.provider.api_mode = payload.api_mode.unwrap_or(agent.provider.api_mode);
        if let Some(request_options) = &payload.request_options {
            agent.provider.request_options = request_options.clone();
        }
        if let Some(headers) = &payload.headers {
            agent.provider.headers = headers.clone();
        }
        let (api_key_ref, secret_configured) =
            resolved_api_key_ref(agent_id, existing.as_ref(), &payload)?;
        agent.provider.api_key_ref = api_key_ref;
        agent.provider.secret_configured = secret_configured;
    } else {
        // A connection owns all transport identity. Clear any values left on
        // an older inline profile so the persisted row cannot retain a stale
        // endpoint or credential that looks authoritative in the database.
        agent.provider.base_url.clear();
        agent.provider.api_key_ref = None;
        agent.provider.provider_type = None;
        agent.provider.api_mode = ApiMode::ChatCompletions;
        agent.provider.timeout_seconds = 60;
        agent.provider.max_retries = 3;
        agent.provider.request_options.clear();
        agent.provider.headers.clear();
        agent.provider.secret_configured = false;
    }

    agent.behavior.compact_mode = payload.compact_mode.unwrap_or(agent.behavior.compact_mode);
    agent.behavior.tool_use_policy = payload
        .tool_use_policy
        .unwrap_or(agent.behavior.tool_use_policy);
    agent.behavior.inline_images = payload
        .inline_images
        .unwrap_or(agent.behavior.inline_images);
    agent.behavior.max_iterations = payload
        .max_iterations
        .unwrap_or(agent.behavior.max_iterations);
    agent.behavior.max_history_window = payload
        .max_history_window
        .unwrap_or(agent.behavior.max_history_window);
    agent.behavior.max_tool_output_chars = payload
        .max_tool_output_chars
        .unwrap_or(agent.behavior.max_tool_output_chars);
    if let Some(prompt_ids) = payload.system_prompt_ids {
        agent.behavior.system_prompt_ids = prompt_ids;
    }
    if let Some(cap) = payload.turn_text_char_cap {
        let max = shared::output_guard::MAX_TURN_TEXT_CHAR_CAP;
        if cap.is_some_and(|cap| cap > max) {
            return Err(shared::error::Error::Config(format!(
                "turn_text_char_cap must be in 0..={max}"
            )));
        }
        agent.behavior.turn_text_char_cap = cap;
    }
    if let Some(window) = payload.context_window_tokens {
        if window.is_some_and(|tokens| tokens == 0) {
            return Err(shared::error::Error::Config(
                "context_window_tokens must be greater than zero".to_string(),
            ));
        }
        agent.behavior.context_window_tokens = window;
    }

    // Persist the profile to SQLite. The ordinal preserves list position: keep
    // the existing row's ordinal if present, else append after the current max.
    let ordinal = existing_ordinal(state, agent_id).await?;
    state
        .provider_service()
        .save_profile(agent_id, &agent, ordinal)
        .await?;

    // Config-level policy (default_agent) is not provider identity — it stays in
    // the TOML. Apply it to the snapshot we hand to apply_config so it persists.
    let should_set_default = should_promote_saved_profile_to_default(&config, &payload.set_default);
    if should_set_default {
        set_default_agent(&mut config, agent_id);
    }

    Ok(config)
}

/// Whether saving a profile promotes it to the session/thread default agent.
/// True only on explicit operator intent (`set_default`) or when no default
/// exists yet (first profile becomes the default). A bare second-profile save
/// must never hijack an EXPLICIT `default_agent`: the old `len() == 1` arm
/// fired while a deliberate default pointed elsewhere, silently re-pointing
/// every new thread at the just-saved profile.
fn should_promote_saved_profile_to_default(
    config: &config::Config,
    set_default: &Option<bool>,
) -> bool {
    set_default.unwrap_or(false) || config.multi_agent.default_agent.is_none()
}

/// The ordinal of an existing profile row, or one past the current max if new.
/// Used to keep profile list order stable across edits. Resolved in a single
/// targeted round-trip (existing ordinal + max) rather than loading every
/// profile row to compute a max in Rust.
async fn existing_ordinal(state: &TransportState, agent_id: &str) -> shared::error::Result<i64> {
    state.provider_service().profile_ordinal(agent_id).await
}

/// The write half of [`delete_provider_config`]: returns the snapshot to apply
/// plus the profile the default was re-paired to, if the delete forced one.
async fn delete_provider(
    state: &TransportState,
    id: &str,
) -> shared::error::Result<(config::Config, Option<String>)> {
    let agent_id = id.trim();
    let mut config = load_config_snapshot(state)?;
    let existing = config.multi_agent.agents.get(agent_id).cloned();
    if existing.is_none() {
        return Err(shared::error::Error::Config(format!(
            "Provider profile '{agent_id}' does not exist"
        )));
    }
    if config.multi_agent.agents.len() <= 1 {
        return Err(shared::error::Error::Config(
            "Cannot delete the last provider profile; keep at least one configured model"
                .to_string(),
        ));
    }

    // Delete the SQLite profile row first.
    state.provider_service().delete_profile(agent_id).await?;

    // Clean up an OxAgent-owned key that lived on this profile's inline block.
    // A connection-backed profile's key lives on its connection and is cleaned
    // up via the connection delete path.
    if let Some(agent) = &existing {
        delete_owned_api_key_ref(agent_id, agent.provider.api_key_ref.as_deref())?;
    }

    // Re-pick a default if we just removed it, and report the replacement. A
    // default left naming a deleted profile is not cosmetic: the pool cannot
    // resolve the name, so every unpinned send fails. Nothing here can repair a
    // pin that already names this profile (each thread's key is its own row),
    // so the send path drops a stale pin and falls back to this default instead.
    let repaired = if config.multi_agent.default_agent.as_deref() == Some(agent_id) {
        replacement_default(&config, agent_id).inspect(|next| set_default_agent(&mut config, next))
    } else {
        None
    };

    Ok((config, repaired))
}

/// The profile a stranded default moves to: the first live profile by id, else
/// the first profile at all. Live first — an archived profile is a model the
/// operator retired — but pointing the default at one still beats leaving it on
/// a name the pool cannot resolve, since an archived profile still does.
fn replacement_default(config: &config::Config, excluding: &str) -> Option<String> {
    let mut candidates = config
        .multi_agent
        .agents
        .keys()
        .filter(|id| id.as_str() != excluding)
        .cloned()
        .collect::<Vec<_>>();
    candidates.sort();
    let live = candidates.iter().find(|id| {
        config
            .multi_agent
            .agents
            .get(id.as_str())
            .is_some_and(|agent| !agent.archived)
    });
    live.or_else(|| candidates.first()).cloned()
}

pub(crate) async fn upsert_connection(
    State(state): State<TransportState>,
    Path(id): Path<String>,
    Json(payload): Json<UpsertConnectionRequest>,
) -> axum::response::Response {
    match upsert_connection_impl(&state, &id, payload).await {
        Ok(config) => match state.apply_config(config).await {
            Ok(()) => json_response(provider_config_payload(&state, &fresh_snapshot(&state))),
            Err(error) => json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Connection was saved but the live runtime could not reload it: {error}"),
            ),
        },
        Err(error) => json_error(StatusCode::BAD_REQUEST, error.to_string()),
    }
}

pub async fn delete_connection(
    State(state): State<TransportState>,
    Path(id): Path<String>,
) -> axum::response::Response {
    match delete_connection_impl(&state, &id).await {
        Ok(config) => match state.apply_config(config).await {
            Ok(()) => json_response(provider_config_payload(&state, &fresh_snapshot(&state))),
            Err(error) => json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Connection was deleted but the live runtime could not reload it: {error}"),
            ),
        },
        Err(error) => json_error(StatusCode::BAD_REQUEST, error.to_string()),
    }
}

async fn upsert_connection_impl(
    state: &TransportState,
    id: &str,
    payload: UpsertConnectionRequest,
) -> shared::error::Result<config::Config> {
    let connection_id = id.trim();
    if connection_id.is_empty() {
        return Err(shared::error::Error::Config(
            "Connection id must not be empty".to_string(),
        ));
    }
    if payload.base_url.trim().is_empty() {
        return Err(shared::error::Error::Config(
            "Connection base_url must not be empty".to_string(),
        ));
    }

    let config = load_config_snapshot(state)?;
    let existing = config.multi_agent.connections.get(connection_id).cloned();
    let mut connection = existing
        .clone()
        .unwrap_or(runtime::llm_providers::ConnectionConfig {
            reasoning_effort: None,
            thinking_style: None,
            name: None,
            base_url: String::new(),
            api_key_ref: None,
            provider_type: None,
            api_mode: runtime::llm_providers::ApiMode::ChatCompletions,
            auth_mode: runtime::llm_providers::AuthMode::ApiKey,
            timeout_seconds: 60,
            max_retries: 3,
            request_options: std::collections::BTreeMap::new(),
            headers: std::collections::BTreeMap::new(),
            secret_configured: false,
        });

    connection.name = payload
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .or(connection.name);
    connection.base_url = payload.base_url.trim().to_string();
    connection.provider_type = Some(
        payload
            .provider_type
            .unwrap_or_else(|| ProviderType::from_url(&connection.base_url)),
    );
    connection.api_mode = payload.api_mode.unwrap_or(connection.api_mode);
    if let Some(style) = payload.thinking_style {
        connection.thinking_style = style;
    }
    if let Some(effort) = payload.reasoning_effort {
        connection.reasoning_effort = effort;
    }
    connection.timeout_seconds = payload
        .timeout_seconds
        .unwrap_or(connection.timeout_seconds);
    connection.max_retries = payload.max_retries.unwrap_or(connection.max_retries);
    if let Some(request_options) = &payload.request_options {
        connection.request_options = request_options.clone();
    }
    if let Some(headers) = &payload.headers {
        connection.headers = headers.clone();
    }
    // Credential story. A `chatgpt_subscription` connection IS the sign-in:
    // the bearer is only ever sent to the pinned public API root (the token's
    // resource), the wire is the Responses endpoint the token is accepted by,
    // and a second key source is refused — a second key source is how a
    // request silently moves onto separately billed API usage. Anything else
    // keeps the one-shared-key model.
    connection.auth_mode = payload.auth_mode.unwrap_or(connection.auth_mode);
    if connection.auth_mode == runtime::llm_providers::AuthMode::ChatGptSubscription {
        if payload
            .api_key
            .as_deref()
            .is_some_and(|key| !key.trim().is_empty())
            || payload.api_key_ref.is_some()
        {
            return Err(shared::error::Error::Config(
                "a ChatGPT subscription connection is authenticated by the sign-in \
                 credential store and must not carry an API key"
                    .to_string(),
            ));
        }
        connection.base_url = runtime::llm_providers::subscription::RESOURCE.to_string();
        connection.api_key_ref = None;
        connection.secret_configured = false;
        connection.api_mode = runtime::llm_providers::ApiMode::Responses;
    } else {
        // Key handling is connection-scoped: one key per connection, keyed by
        // the connection id. Reuses the same secret helpers as profiles.
        let (api_key_ref, secret_configured) =
            resolved_connection_key_ref(connection_id, existing.as_ref(), &payload)?;
        connection.api_key_ref = api_key_ref;
        connection.secret_configured = secret_configured;
    }

    // Persist the connection to SQLite. Profiles referencing it will resolve
    // through it on the next hydrate.
    state
        .provider_service()
        .save_connection(connection_id, &connection)
        .await?;

    Ok(config)
}

async fn delete_connection_impl(
    state: &TransportState,
    id: &str,
) -> shared::error::Result<config::Config> {
    let connection_id = id.trim();
    let mut config = load_config_snapshot(state)?;

    // A connection owns its model profiles, so deleting it deletes them too.
    // Refusing while any profile still referenced it made a populated group
    // impossible to remove: the operator had to delete a dozen model rows one
    // click at a time before the connection's own Delete would work. Keep only
    // the pool-emptying guard — a delete that leaves no profile at all strands
    // every unpinned send, which is a different error than a group cleanup.
    let referencing: Vec<String> = config
        .multi_agent
        .agents
        .iter()
        .filter(|(_, agent)| agent.connection.as_deref() == Some(connection_id))
        .map(|(id, _)| id.clone())
        .collect();
    if !referencing.is_empty() && referencing.len() == config.multi_agent.agents.len() {
        return Err(shared::error::Error::Config(format!(
            "Connection '{connection_id}' owns every configured model profile ({}) and cannot be deleted; add another provider first",
            referencing.join(", ")
        )));
    }

    for agent_id in &referencing {
        let existing = config.multi_agent.agents.get(agent_id).cloned();
        state.provider_service().delete_profile(agent_id).await?;
        if let Some(agent) = &existing {
            delete_owned_api_key_ref(agent_id, agent.provider.api_key_ref.as_deref())?;
        }
    }

    // A default naming a cascaded profile must land on a survivor for the same
    // reason the single-profile delete repairs it: the pool cannot resolve a
    // name with no row, so every unpinned send would fail.
    if let Some(current) = config.multi_agent.default_agent.clone() {
        if referencing.iter().any(|doomed| doomed == &current) {
            let mut candidates: Vec<String> = config
                .multi_agent
                .agents
                .keys()
                .filter(|id| !referencing.iter().any(|doomed| doomed == *id))
                .cloned()
                .collect();
            candidates.sort();
            let replacement = candidates
                .iter()
                .find(|id| {
                    config
                        .multi_agent
                        .agents
                        .get(id.as_str())
                        .is_some_and(|agent| !agent.archived)
                })
                .or_else(|| candidates.first())
                .cloned();
            if let Some(next) = &replacement {
                set_default_agent(&mut config, next);
            }
        }
    }

    // Delete the SQLite row + any OxAgent-owned key on the connection.
    if let Some(connection) = config.multi_agent.connections.get(connection_id) {
        delete_owned_api_key_ref(connection_id, connection.api_key_ref.as_deref())?;
    }
    state
        .provider_service()
        .delete_connection(connection_id)
        .await?;
    Ok(config)
}

/// Connection-scoped twin of [`resolved_api_key_ref`]. The secret is keyed by
/// the connection id (`file:connection/<id>/api_key`) so profiles sharing the
/// connection share one stored key.
fn resolved_connection_key_ref(
    connection_id: &str,
    existing: Option<&runtime::llm_providers::ConnectionConfig>,
    payload: &UpsertConnectionRequest,
) -> shared::error::Result<(Option<String>, bool)> {
    let explicit = payload
        .api_key
        .as_deref()
        .map(str::trim)
        .unwrap_or_default()
        .to_string();

    if !explicit.is_empty() {
        let reference = payload
            .api_key_ref
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToString::to_string)
            .or_else(|| existing.and_then(|c| c.api_key_ref.clone()))
            .unwrap_or_else(|| connection_api_key_ref_file(connection_id));
        runtime::llm_providers::set_secret_ref(&reference, &explicit)?;
        Ok((Some(reference), true))
    } else if payload.preserve_api_key {
        Ok(existing
            .map(|c| (c.api_key_ref.clone(), c.secret_configured))
            .unwrap_or((None, false)))
    } else if let Some(reference) = payload
        .api_key_ref
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let prior = existing.map(|c| c.secret_configured).unwrap_or(false);
        Ok((Some(reference.to_string()), prior))
    } else {
        Ok(existing
            .map(|c| (c.api_key_ref.clone(), c.secret_configured))
            .unwrap_or((None, false)))
    }
}

/// Default file-backend secret reference for a connection's key. One key per
/// connection; every profile that references the connection shares it. Mirrors
/// [`provider_api_key_ref_file`] but under a `connection/` namespace so it
/// never collides with a legacy per-profile key.
fn connection_api_key_ref_file(connection_id: &str) -> String {
    format!("file:connection/{connection_id}/api_key")
}

fn default_provider_agent(agent_id: &str, display_name: Option<&str>) -> ProviderAgentConfig {
    // A caller-supplied name is the operator's own; without one the runtime
    // labels the profile from its model + role once it is saved.
    let custom_name = display_name
        .map(str::trim)
        .filter(|value| !value.is_empty());
    ProviderAgentConfig {
        name: custom_name.unwrap_or(agent_id).to_string(),
        name_is_custom: custom_name.is_some(),
        // A brand-new profile is never archived; an existing one keeps the
        // latch it already carries (the upsert starts from the hydrated row).
        archived: false,
        provider: ProviderConfig {
            reasoning_effort: None,
            thinking_style: None,
            base_url: "http://localhost:1234/v1".to_string(),
            api_key_ref: None,
            model: "auto".to_string(),
            // Interactive default (matches config::AgentConfig).
            temperature: 1.0,
            timeout_seconds: 60,
            max_retries: 3,
            provider_type: Some(ProviderType::Local),
            api_mode: runtime::llm_providers::ApiMode::ChatCompletions,
            auth_mode: runtime::llm_providers::AuthMode::ApiKey,
            experimental_text_tool_protocol: false,
            recover_leaked_tool_calls: false,
            vision: false,
            fallback_providers: Vec::new(),
            request_options: std::collections::BTreeMap::new(),
            headers: std::collections::BTreeMap::new(),
            stream_output_char_cap: None,
            stream_stall_seconds: None,
            secret_configured: false,
        },
        behavior: AgentBehaviorConfig::default(),
        role: AgentRole::Big,
        connection: None,
    }
}

/// Resolve the api_key_ref for a provider upsert, performing any keychain
/// side-effects. Returns `(reference, secret_configured)`:
/// - `(Some(ref), true)`  — a plaintext key was just written to the keychain.
/// - `(Some(ref), flag)`  — a reference-only update; `flag` preserves the prior
///   configured state (we can't know it without a keychain read, which the
///   metadata model deliberately avoids on writes too).
/// - `(None, false)`      — the key was cleared (and any owned entry deleted).
fn resolved_api_key_ref(
    agent_id: &str,
    existing: Option<&ProviderAgentConfig>,
    payload: &UpsertProviderConfigRequest,
) -> shared::error::Result<(Option<String>, bool)> {
    let explicit = payload
        .api_key
        .as_deref()
        .map(str::trim)
        .unwrap_or_default()
        .to_string();

    if !explicit.is_empty() {
        let reference = payload
            .api_key_ref
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToString::to_string)
            .or_else(|| existing.and_then(|agent| agent.provider.api_key_ref.clone()))
            .unwrap_or_else(|| runtime::llm_providers::provider_api_key_ref_file(agent_id));
        runtime::llm_providers::set_secret_ref(&reference, &explicit)?;
        Ok((Some(reference), true))
    } else if payload.preserve_api_key {
        // Keep the existing ref and its configured flag untouched.
        Ok(existing
            .map(|agent| {
                (
                    agent.provider.api_key_ref.clone(),
                    agent.provider.secret_configured,
                )
            })
            .unwrap_or((None, false)))
    } else if let Some(reference) = payload
        .api_key_ref
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        // Reference-only update: preserve prior configured state.
        let prior = existing
            .map(|agent| agent.provider.secret_configured)
            .unwrap_or(false);
        Ok((Some(reference.to_string()), prior))
    } else {
        // No key info in the payload — preserve existing ref/flag instead
        // of deleting the keychain entry. A delete should only happen when
        // the caller explicitly signals intent (e.g. by clearing the key
        // field via a separate delete-provider endpoint, or by setting a
        // reference-only update that omits the key).
        Ok(existing
            .map(|agent| {
                (
                    agent.provider.api_key_ref.clone(),
                    agent.provider.secret_configured,
                )
            })
            .unwrap_or((None, false)))
    }
}

fn delete_owned_api_key_ref(agent_id: &str, reference: Option<&str>) -> shared::error::Result<()> {
    delete_owned_api_key_ref_with(
        agent_id,
        reference,
        runtime::llm_providers::delete_secret_ref,
    )
}

fn delete_owned_api_key_ref_with(
    agent_id: &str,
    reference: Option<&str>,
    delete: impl FnOnce(Option<&str>) -> shared::error::Result<bool>,
) -> shared::error::Result<()> {
    // Clean up either OxAgent-owned provider backend: the legacy keychain ref
    // (`keyring:oxmark/provider/<id>/api_key`) or the default file ref
    // (`file:provider/<id>/api_key`). Connections use the same helper with
    // their id and the separate `file:connection/<id>/api_key` namespace.
    // User-supplied `keyring:`/`env:` refs are left alone — OxAgent didn't
    // create them and shouldn't delete them.
    let owned_keyring = runtime::llm_providers::provider_api_key_ref(agent_id);
    let owned_file = runtime::llm_providers::provider_api_key_ref_file(agent_id);
    let owned_connection_file = connection_api_key_ref_file(agent_id);
    let is_owned = reference
        .map(str::trim)
        .is_some_and(|r| r == owned_keyring || r == owned_file || r == owned_connection_file);
    if is_owned {
        // Result bool intentionally ignored here: whether the entry existed is
        // surfaced to the caller via the secret_configured flag instead.
        let _ = delete(reference)?;
    }
    Ok(())
}

fn set_default_agent(config: &mut config::Config, agent_id: &str) {
    config.multi_agent.default_agent = Some(agent_id.to_string());
    if let Some(agent) = config.multi_agent.agents.get(agent_id) {
        config.agent.model = agent.provider.model.clone();
        config.agent.temperature = agent.provider.temperature;
    }
}

fn provider_config_payload(state: &TransportState, config: &config::Config) -> serde_json::Value {
    // The gateway projects a richer shape than the CLI's
    // the runtime provider projection (behavior config, secret
    // status). Secret status here is **metadata only**: `api_key_configured`
    // is the persisted `ProviderConfig::secret_configured` flag and
    // `api_key_hint` is a prefix-derived label (`keyring`/`env`) — neither
    // touches the OS keychain, so the desktop's ~60s poll of this endpoint can
    // never trigger a password prompt. (The fleet poll is kept keychain-free
    // the same way: its health probe is unauthenticated, and auth-configured
    // state rides on the same persisted flag, surfaced as `auth_configured` in
    // the fleet response.) The actual secret is resolved lazily only when a
    // real provider request needs it.
    //
    // Each provider row is projected from the *resolved* provider — a profile
    // that references a `multi_agent.connections.<id>` entry surfaces that
    // connection's endpoint + key ref, and carries a `connection` field naming
    // it so the UI can group profiles under their shared provider.
    let connections = &config.multi_agent.connections;
    let mut providers = config
        .multi_agent
        .agents
        .iter()
        .map(|(agent_id, agent)| {
            // A dangling connection ref should have been rejected by validate();
            // fall back to the inline provider so the projection never panics.
            let provider = agent
                .resolve_provider(connections)
                .unwrap_or_else(|_| agent.provider.clone());
            // The resolved thinking control rides this payload so the desktop
            // adapts or hides its thinking picker without re-implementing the
            // host/model detection in JS.
            let thinking_style = runtime::llm_providers::resolve_thinking_style(
                provider.thinking_style,
                &provider.base_url,
                &provider.model,
                provider.api_mode,
            );
            let thinking_control = runtime::llm_providers::control_shape(thinking_style);
            let thinking_levels = runtime::llm_providers::model_control_levels(thinking_style, &provider.model);
            // The level this endpoint runs on its own when nothing is pinned
            // anywhere, so a control surface names the effective level instead
            // of "whatever the model decides"; null where no vendor documents
            // one (per-model OpenAI-style/OpenRouter defaults).
            let thinking_default =
                runtime::llm_providers::control_default(thinking_style, &provider.model);
            serde_json::json!({
                "agent_id": agent_id,
                "display_name": agent.name,
                // False = `display_name` is the runtime's model + role label,
                // so the profile form opens with an empty name field (and its
                // auto label as the placeholder) instead of re-saving a label
                // as if the operator had chosen it.
                "name_is_custom": agent.name_is_custom,
                // Archived profiles still ride this list: the picker filters them out
                // of what it OFFERS, while the provider screen needs them to show what
                // is archived and to offer Unarchive.
                "archived": agent.archived,
                "connection": agent.connection,
                "provider_kind": provider_kind(&provider.base_url, &provider.model),
                "base_url": provider.base_url,
                "model": provider.model,
                "temperature": wire_temperature(f64::from(provider.temperature)),
                "reasoning_effort": provider.reasoning_effort,
                "thinking_style": thinking_style,
                // The raw operator pin (None = auto-detect), distinct from the
                // resolved `thinking_style` above — the profile form prefills
                // from this so a save never pins a merely-detected style.
                "thinking_style_pin": provider.thinking_style,
                "thinking_control": thinking_control,
                // The wire-accepted effort levels for the resolved style, in
                // display order — the picker renders exactly these instead of
                // a hardcoded list, so a GLM-5.3 profile offers low/high/max
                // and an OpenAI-style profile never offers the max tier its
                // API rejects. Empty for toggle/pair shapes.
                "thinking_levels": thinking_levels,
                // The level the endpoint applies when no level is configured
                // here or overridden per session (null when no vendor
                // documents one — a control surface then names the actor
                // instead of guessing a level).
                "thinking_default": thinking_default.map(|effort| effort.as_str()),
                "timeout_seconds": provider.timeout_seconds,
                "max_retries": provider.max_retries,
                "provider_type": provider.provider_type.unwrap_or_else(|| ProviderType::from_url(&provider.base_url)),
                "role": agent.role,
                "api_mode": provider.api_mode,
                "auth_mode": provider.auth_mode,
                "experimental_text_tool_protocol": provider.experimental_text_tool_protocol,
                "recover_leaked_tool_calls": provider.recover_leaked_tool_calls,
                "fallback_providers": provider.fallback_providers,
                "request_options": provider.request_options,
                "headers": provider.headers,
                "api_key_configured": provider.secret_configured,
                "api_key_hint": runtime::llm_providers::secret_category_hint(provider.api_key_ref.as_deref()),
                "compact_mode": agent.behavior.compact_mode,
                "tool_use_policy": agent.behavior.tool_use_policy,
                "inline_images": agent.behavior.inline_images,
                "max_iterations": agent.behavior.max_iterations,
                "max_history_window": agent.behavior.max_history_window,
                "max_tool_output_chars": agent.behavior.max_tool_output_chars,
                "context_window_tokens": agent.behavior.context_window_tokens,
                "turn_text_char_cap": agent.behavior.turn_text_char_cap,
                "resolved_context_window_tokens": agent.behavior.context_window_tokens
                    .or_else(|| shared::model_catalog::context_window_tokens_for(&provider.model)),
                "stream_output_char_cap": provider.stream_output_char_cap,
                "system_prompt_ids": agent.behavior.system_prompt_ids,
                "is_default": config.multi_agent.default_agent.as_deref() == Some(agent_id.as_str()),
            })
        })
        .collect::<Vec<_>>();
    providers.sort_by(|left, right| left["agent_id"].as_str().cmp(&right["agent_id"].as_str()));

    // Project the reusable connections so the desktop can list providers that
    // share one key. Same keychain-free metadata model as the provider rows.
    let mut connection_rows = connections
        .iter()
        .map(|(id, connection)| {
            serde_json::json!({
                "id": id,
                "display_name": connection.name.as_ref().unwrap_or(id),
                "base_url": connection.base_url,
                "provider_type": connection.provider_type.unwrap_or_else(|| ProviderType::from_url(&connection.base_url)),
                "api_mode": connection.api_mode,
                "auth_mode": connection.auth_mode,
                "timeout_seconds": connection.timeout_seconds,
                "max_retries": connection.max_retries,
                "request_options": connection.request_options,
                "headers": connection.headers,
                "reasoning_effort": connection.reasoning_effort,
                "thinking_style": connection.thinking_style,
                "api_key_configured": connection.secret_configured,
                "api_key_hint": runtime::llm_providers::secret_category_hint(connection.api_key_ref.as_deref()),
                "model_count": config.multi_agent.agents.values()
                    .filter(|agent| agent.connection.as_deref() == Some(id.as_str()))
                    .count(),
            })
        })
        .collect::<Vec<_>>();
    connection_rows.sort_by(|left, right| left["id"].as_str().cmp(&right["id"].as_str()));

    let mut agent_choices = vec![serde_json::json!({
        "agent_id": AUTO_AGENT_ID,
        "display_name": "Auto",
        "is_auto": true,
        "is_default": false,
    })];
    agent_choices.extend(providers.iter().cloned());

    serde_json::json!({
        "config_path": state.config_path.as_ref(),
        "default_agent_id": config.multi_agent.default_agent,
        "auto_agent_id": AUTO_AGENT_ID,
        "agent_choices": agent_choices,
        "providers": providers,
        "connections": connection_rows,
    })
}

fn provider_kind(base_url: &str, _model: &str) -> &'static str {
    let url = base_url.to_lowercase();
    if url.contains("localhost") || url.contains("127.0.0.1") || url.contains("lmstudio") {
        return "local";
    }
    "openai_compatible"
}

#[cfg(test)]
mod tests;
