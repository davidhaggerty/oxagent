//! System-level endpoints: health, info, fleet status, and gateway runtime
//! settings. Extracted from `http/mod.rs` so the parent module holds only
//! `TransportState`, the router builder, and the auth middleware.

use super::{json_error, json_response, TransportState};
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use chrono::Utc;
use serde::Serialize;
use std::collections::BTreeMap;

use runtime::agent::AUTO_AGENT_ID;

// Typed response envelope for the `/api/v1/info` endpoint.

#[derive(Debug, Serialize)]
struct InfoResponse {
    name: &'static str,
    version: &'static str,
    /// Build identity (short git hash, or an epoch stamp when git was
    /// unavailable at build time; `"dev"` only if the build script did not
    /// run). The desktop manager compares it beside `version` so same-version
    /// content skew — a stale `0.4.0` binary from weeks of commits ago — is
    /// detected instead of adopted.
    build: &'static str,
    model: String,
    llm_base_url: String,
    default_agent: Option<String>,
    multi_agent_enabled: bool,
    workspace: String,
    /// Parent directory a new project folder is created under. The desktop
    /// New Project modal pre-fills this, so real work does not default into
    /// the scratch `workspace` above.
    projects_root: String,
    gateway_port: u16,
    /// The backend that actually serves `web_search` (`None` when the tool is
    /// disabled) — including the honest fallback note when a configured paid
    /// backend is not implemented.
    web_search_backend: Option<String>,
    features: InfoFeatures,
    /// Resolved `[features]` master switches (config-driven; the static
    /// capability flags above stay true regardless).
    feature_flags: shared::features::FeatureFlags,
    /// The caller's delivery profile: `phone` for device-token clients, whose
    /// restricted surface hides operator-only pairing/device management; the
    /// master token and configured API keys are `operator`.
    profile: &'static str,
}

#[derive(Debug, Serialize)]
struct InfoFeatures {
    rest_api: bool,
    vision: bool,
    browser_automation: bool,
    memory: bool,
    always_on: bool,
    guidance: bool,
    schedules: bool,
    context_compiler: bool,
    mission_brief: bool,
}

pub(super) async fn health_endpoint(State(state): State<TransportState>) -> impl IntoResponse {
    // Intentionally minimal: this endpoint is unauthenticated (the only /api/v1
    // route without a token), so it leaks only a liveness signal plus the
    // default provider's reachability — nothing an operator would consider
    // sensitive (no model name, agent roster, version, or multi-agent flag).
    // Authenticated clients get the full picture from /api/v1/info.
    let agents = state.agent_pool().await;
    let statuses = agents.statuses_snapshot().await;
    let llm_reachable = statuses
        .iter()
        .find(|agent| agent.is_default)
        .and_then(|agent| agent.health_checked_at.map(|_| agent.health));

    Json(serde_json::json!({
        "status": "ok",
        "llm_reachable": llm_reachable,
        "timestamp": Utc::now(),
    }))
}

pub(super) async fn info_endpoint(
    State(state): State<TransportState>,
    identity: Option<axum::Extension<crate::devices::DeviceIdentity>>,
) -> axum::response::Response {
    let agents = state.agent_pool().await;
    let config = match state.config_snapshot() {
        Ok(config) => config,
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    let default_provider = config
        .multi_agent
        .default_agent
        .as_deref()
        .and_then(|id| config.multi_agent.agents.get(id));
    // Resolve through the connection layer so a connection-backed default
    // profile surfaces its connection's endpoint + model catalog. A dangling
    // ref would have been rejected by validate(); fall back to the inline block.
    let resolved_default = default_provider
        .and_then(|agent| agent.resolve_provider(&config.multi_agent.connections).ok());
    let default_model = resolved_default
        .as_ref()
        .map(|provider| provider.model.clone())
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| config.agent.model.clone());
    let default_base_url = resolved_default
        .as_ref()
        .map(|provider| provider.base_url.clone())
        .unwrap_or_default();

    json_response(InfoResponse {
        name: "OxAgent",
        version: env!("CARGO_PKG_VERSION"),
        build: crate::BUILD_ID,
        model: default_model,
        llm_base_url: default_base_url,
        default_agent: agents.default_agent_name().map(str::to_string),
        multi_agent_enabled: agents.has_saved_profiles(),
        workspace: config.agent.workspace.to_string_lossy().to_string(),
        projects_root: config.agent.projects_root.to_string_lossy().to_string(),
        gateway_port: config.gateway.port,
        web_search_backend: config
            .web_search
            .enabled
            .then(|| config.web_search.effective_backend().to_string()),
        feature_flags: config.features,
        profile: if identity.is_some() {
            "phone"
        } else {
            "operator"
        },
        features: InfoFeatures {
            rest_api: true,
            vision: true,
            browser_automation: true,
            memory: true,
            always_on: true,
            guidance: true,
            schedules: true,
            context_compiler: true,
            mission_brief: true,
        },
    })
}

pub(super) async fn fleet_endpoint(
    State(state): State<TransportState>,
    Query(query): Query<BTreeMap<String, String>>,
) -> axum::response::Response {
    let refresh = query
        .get("refresh")
        .is_some_and(|value| matches!(value.as_str(), "1" | "true" | "yes"));
    let force = query
        .get("force")
        .is_some_and(|value| matches!(value.as_str(), "1" | "true" | "yes"));
    let pool = state.agent_pool().await;
    let agents = if refresh {
        let ttl = std::time::Duration::from_secs(
            state
                .config_snapshot()
                .map(|config| {
                    config
                        .gateway
                        .runtime
                        .effective()
                        .provider_health_refresh_seconds
                })
                .unwrap_or(60),
        );
        pool.statuses_cached(ttl, force).await
    } else {
        pool.statuses_snapshot().await
    };
    let mut providers: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let agent_rows = agents
        .iter()
        .map(|agent| {
            let entry = providers
                .entry(agent.provider_name.clone())
                .or_insert((0, 0));
            entry.0 += 1;
            if agent.health {
                entry.1 += 1;
            }

            serde_json::json!({
                "agent_id": agent.id,
                "name": agent.id,
                "display_name": agent.id,
                "provider_name": agent.provider_name,
                "provider_type": agent.provider_type,
                "model": agent.model,
                // `healthy`/`status` are reachability only (unauthenticated
                // probe — never resolves the key). `auth_configured` is the
                // persisted secret_configured flag, surfaced so the UI can tell
                // a 401'd-but-keyed cloud provider from a genuinely-down host.
                "status": if agent.health { "healthy" } else { "degraded" },
                "healthy": agent.health,
                "auth_configured": agent.auth_configured,
                "health_checked_at": agent.health_checked_at,
                "is_default": agent.is_default,
                "request_count": agent.request_count,
                "base_url": agent.base_url,
            })
        })
        .collect::<Vec<_>>();
    let provider_rows = providers
        .into_iter()
        .map(|(provider_name, (agent_count, healthy_agent_count))| {
            serde_json::json!({
                "provider_id": provider_name,
                "name": provider_name,
                "status": if healthy_agent_count == agent_count { "healthy" } else { "degraded" },
                "agent_count": agent_count,
                "healthy_agent_count": healthy_agent_count,
            })
        })
        .collect::<Vec<_>>();

    let mut agent_choices = vec![serde_json::json!({
        "agent_id": AUTO_AGENT_ID,
        "name": "Auto",
        "display_name": "Auto",
        "is_auto": true,
        "is_default": false,
    })];
    agent_choices.extend(agent_rows.iter().cloned());

    json_response(serde_json::json!({
        "enabled": pool.has_saved_profiles(),
        "default_agent": pool.default_agent_name(),
        "auto_agent": AUTO_AGENT_ID,
        "selected_agent": pool.default_agent_name().map(|s| serde_json::Value::String(s.to_string())).unwrap_or(serde_json::Value::Null),
        "agent_choices": agent_choices,
        "agents": agent_rows,
        "providers": provider_rows,
        "updated_at": Utc::now(),
    }))
}

pub(super) async fn get_gateway_settings(
    State(state): State<TransportState>,
) -> axum::response::Response {
    let runtime = match state.config_snapshot() {
        Ok(config) => config.gateway.runtime.effective(),
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    let (max_concurrency, available_slots) = state.benchmark_capacity().await;
    json_response(gateway_settings_payload(
        &runtime,
        max_concurrency,
        available_slots,
    ))
}

#[derive(Debug, serde::Deserialize)]
pub(super) struct GatewaySettingsRequest {
    background_refresh_seconds: Option<u64>,
    provider_health_refresh_seconds: Option<u64>,
    benchmark_max_concurrency: Option<usize>,
    benchmark_default_samples: Option<u32>,
    benchmark_cell_concurrency: Option<usize>,
}

pub(super) async fn update_gateway_settings(
    State(state): State<TransportState>,
    Json(req): Json<GatewaySettingsRequest>,
) -> axum::response::Response {
    let mut config = match state.config_snapshot() {
        Ok(config) => config,
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    let min = config::GatewayRuntimeConfig::MIN_REFRESH_SECONDS;
    if let Some(value) = req.background_refresh_seconds {
        config.gateway.runtime.background_refresh_seconds = value.max(min);
    }
    if let Some(value) = req.provider_health_refresh_seconds {
        config.gateway.runtime.provider_health_refresh_seconds = value.max(min);
    }
    if let Some(value) = req.benchmark_max_concurrency {
        let clamped = value.clamp(1, config::GatewayRuntimeConfig::MAX_BENCHMARK_CONCURRENCY);
        config.gateway.runtime.benchmark_max_concurrency = clamped;
    }
    if let Some(value) = req.benchmark_default_samples {
        let clamped = value.clamp(1, config::GatewayRuntimeConfig::MAX_BENCHMARK_SAMPLES);
        config.gateway.runtime.benchmark_default_samples = clamped;
    }
    if let Some(value) = req.benchmark_cell_concurrency {
        let clamped = value.clamp(
            1,
            config::GatewayRuntimeConfig::MAX_BENCHMARK_CELL_CONCURRENCY,
        );
        config.gateway.runtime.benchmark_cell_concurrency = clamped;
    }
    if let Err(error) = state.apply_config(config.clone()).await {
        return json_error(StatusCode::BAD_REQUEST, error.to_string());
    }
    let effective = config.gateway.runtime.effective();
    let (max_concurrency, available_slots) = state.benchmark_capacity().await;
    json_response(gateway_settings_payload(
        &effective,
        max_concurrency,
        available_slots,
    ))
}

fn gateway_settings_payload(
    runtime: &config::GatewayRuntimeConfig,
    max_concurrency: usize,
    available_slots: usize,
) -> serde_json::Value {
    let queued = max_concurrency.saturating_sub(available_slots);
    serde_json::json!({
        "background_refresh_seconds": runtime.background_refresh_seconds,
        "provider_health_refresh_seconds": runtime.provider_health_refresh_seconds,
        "benchmark_max_concurrency": runtime.benchmark_max_concurrency,
        "benchmark_default_samples": runtime.benchmark_default_samples,
        "benchmark_cell_concurrency": runtime.benchmark_cell_concurrency,
        "minimum_refresh_seconds": config::GatewayRuntimeConfig::MIN_REFRESH_SECONDS,
        "max_benchmark_concurrency": config::GatewayRuntimeConfig::MAX_BENCHMARK_CONCURRENCY,
        "max_benchmark_samples": config::GatewayRuntimeConfig::MAX_BENCHMARK_SAMPLES,
        "max_benchmark_cell_concurrency":
            config::GatewayRuntimeConfig::MAX_BENCHMARK_CELL_CONCURRENCY,
        "benchmark_available_slots": available_slots,
        "benchmark_max_slots": max_concurrency,
        "benchmark_active_slots": queued,
    })
}

/// The `[agent]` table's operator-facing knobs, behind `/api/v1/agent-settings`.
///
/// `projects_root` is the only writable value: it seeds the New Project
/// suggestion and nothing else, so changing it cannot move a live workspace.
/// `workspace` rides along read-only — it anchors every session's sandbox and
/// git state, which is a deployment decision, not a settings toggle.
pub(super) async fn get_agent_settings(
    State(state): State<TransportState>,
) -> axum::response::Response {
    let config = match state.config_snapshot() {
        Ok(config) => config,
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    json_response(agent_settings_payload(&config))
}

#[derive(Debug, serde::Deserialize)]
pub(super) struct AgentSettingsRequest {
    projects_root: Option<String>,
}

pub(super) async fn update_agent_settings(
    State(state): State<TransportState>,
    Json(req): Json<AgentSettingsRequest>,
) -> axum::response::Response {
    let mut config = match state.config_snapshot() {
        Ok(config) => config,
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    if let Some(raw) = req.projects_root.as_deref() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return json_error(StatusCode::BAD_REQUEST, "projects_root must not be empty");
        }
        let candidate = std::path::PathBuf::from(trimmed);
        if !candidate.is_absolute() {
            return json_error(
                StatusCode::BAD_REQUEST,
                "projects_root must be an absolute path",
            );
        }
        config.agent.projects_root = candidate;
    }
    if let Err(error) = state.apply_config(config.clone()).await {
        return json_error(StatusCode::BAD_REQUEST, error.to_string());
    }
    json_response(agent_settings_payload(&config))
}

fn agent_settings_payload(config: &config::Config) -> serde_json::Value {
    serde_json::json!({
        "projects_root": config.agent.projects_root.to_string_lossy(),
        "workspace": config.agent.workspace.to_string_lossy(),
    })
}

/// The brief-budget knobs behind `[agent.loop]`.
///
/// They live apart from `/api/v1/gateway-settings` because that route is scoped
/// to `[gateway.runtime]` and its reload is tuned for refresh intervals; these
/// decide what the model is told at all, so an operator reaching for a way to
/// trim the brief needs them somewhere they would look for it.
pub(super) async fn get_agent_loop_settings(
    State(state): State<TransportState>,
) -> axum::response::Response {
    let config = match state.config_snapshot() {
        Ok(config) => config,
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    json_response(agent_loop_settings_payload(&config.agent.loop_config))
}

#[derive(Debug, serde::Deserialize)]
pub(super) struct AgentLoopSettingsRequest {
    /// Inject `.oxagent/project-memory.md` into the brief. One knob by
    /// contract: turning it off also unregisters the `project_memory` tool, so
    /// the model stops both receiving the file and curating it.
    project_memory: Option<bool>,
    /// Inject the ranked repository map into the volatile post-history tail.
    repo_map: Option<bool>,
    /// Per-file character cap for injected instruction files. `0` means "no
    /// cap" — files are injected whole.
    max_instruction_file_chars: Option<u64>,
    /// Combined character budget across every eagerly-injected instruction
    /// tier. `0` means "no budget". Over budget the broadest tier is dropped
    /// whole before any file is shortened, so the file nearest the work is the
    /// one that survives intact.
    instruction_budget_chars: Option<u64>,
    /// Commit attribution mode: `off` | `strip` | `oxagent`.
    commit_attribution: Option<String>,
    /// Auto-compaction level: the fraction of the effective window the
    /// projected prompt may reach before compaction fires. Past ~0.95 the
    /// summarizer's own headroom (`compaction_reserve_tokens`) is all that is
    /// left before the model's hard window, so the meter's warning arrives
    /// later.
    compression_threshold: Option<f64>,
    /// Compaction summary strategy: `llm` (default) for the semantic recap,
    /// `preview` for the deterministic digest, `archive` for the verbatim
    /// on-disk context archive plus pointer. Scored benchmark cells ignore an
    /// `archive` pick (they pin the digest so a cell never writes into its
    /// fixture workspace).
    compaction_strategy: Option<String>,
    /// Context archives kept per session for `archive`. `0` keeps every
    /// archive ever written; the default is 5.
    compaction_archive_retention: Option<u64>,
    /// Headroom the compaction trigger reserves inside the effective window
    /// (tokens). `0` restores the at-the-wall trigger.
    compaction_reserve_tokens: Option<u64>,
    /// Fraction of the compaction trigger at which the micro-compact tier
    /// clears old tool rows. `0` disables the tier.
    microcompact_ratio: Option<f64>,
    /// Tool-result rows the micro-compact tier keeps verbatim, newest first.
    microcompact_keep_recent: Option<u64>,
    /// Wave width for one response's independent read-only tool calls: `1`
    /// disables the wave, `2..=4` caps it. Scored benchmark cells pin `1`.
    parallel_tool_call_width: Option<u64>,
    /// Re-prompt budget for tool calls whose arguments never formed valid
    /// JSON (including streams that ended mid-fragment).
    malformed_tool_arg_retries: Option<u64>,
    /// Overflow-recovery compactions allowed per run before the provider's
    /// overflow error surfaces.
    overflow_recovery_max_attempts: Option<u64>,
    /// Re-presented-evidence calls before the inspection guard nudges on the
    /// repeat signal alone.
    inspection_repeat_nudge_after: Option<u64>,
    /// Explore-class calls before the delegation nudge steers a
    /// sweep-shaped run toward `grug_agent` (0 disables the nudge).
    delegation_nudge_after: Option<u64>,
    /// Posture pin for the delegation nudge: `null` follows the registry
    /// tier, `true`/`false` force it on/off regardless of posture.
    #[serde(default, deserialize_with = "deserialize_some")]
    delegation_nudge: Option<Option<bool>>,
    /// The verification hold: absent leaves it alone, a bool arms or disarms
    /// it. Default on — an agent's own new checks are not evidence that the
    /// repo's existing suites still pass.
    verification_nudge: Option<bool>,
    /// Posture pin for the repeated-*success* tripwire: `null` follows the
    /// registry tier, `true`/`false` force it on/off regardless of posture.
    #[serde(default, deserialize_with = "deserialize_some")]
    repeated_thrash_success: Option<Option<bool>>,
    /// Posture pin for the repeated-*failure* tripwire, same semantics.
    #[serde(default, deserialize_with = "deserialize_some")]
    repeated_thrash_failure: Option<Option<bool>>,
    /// The operator persona: a persona NAME, `Some(Some(name))` selects it,
    /// `Some(None)` clears it, outer `None` (absent key) leaves it alone.
    /// Serde collapses JSON `null` into the outer layer for a plain
    /// `Option<Option<T>>`, so the inner layer is materialized only through
    /// [`deserialize_some`]. `Config::validate` rejects names that could
    /// traverse the personas directories, and `apply_config` runs that
    /// validation, so a hostile name is a 400.
    #[serde(default, deserialize_with = "deserialize_some")]
    persona: Option<Option<String>>,
    /// How many times a dispatch ladder walks its candidates before the send
    /// gives up. Clamped to `[1, 4]` at the point of use by
    /// `shared::failover::RoundPolicy`, which is the single clamp authority.
    failover_max_rounds: Option<u64>,
    /// Base of the between-round failover backoff, doubling per round.
    failover_backoff_base_seconds: Option<u64>,
    /// Ceiling on a single between-round failover sleep.
    failover_backoff_cap_seconds: Option<u64>,
}

pub(super) async fn update_agent_loop_settings(
    State(state): State<TransportState>,
    Json(req): Json<AgentLoopSettingsRequest>,
) -> axum::response::Response {
    let mut config = match state.config_snapshot() {
        Ok(config) => config,
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    if let Some(value) = req.project_memory {
        config.agent.loop_config.project_memory = value;
    }
    if let Some(value) = req.repo_map {
        config.agent.loop_config.repo_map = value;
    }
    if let Some(value) = req.max_instruction_file_chars {
        config.agent.loop_config.max_instruction_file_chars =
            usize::try_from(value).ok().filter(|chars| *chars > 0);
    }
    if let Some(value) = req.instruction_budget_chars {
        config.agent.loop_config.instruction_budget_chars =
            usize::try_from(value).ok().filter(|chars| *chars > 0);
    }
    if let Some(value) = &req.commit_attribution {
        config.agent.loop_config.commit_attribution = match value.as_str() {
            "off" => config::CommitAttribution::Off,
            "strip" => config::CommitAttribution::Strip,
            "oxagent" => config::CommitAttribution::OxAgent,
            other => {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "unknown commit_attribution {other:?} — expected off | strip | oxagent"
                    ),
                )
            }
        };
    }
    if let Some(value) = req.persona {
        config.agent.loop_config.persona = value;
    }
    // Every knob here is a cap or a cadence the operator may legitimately
    // want to move; each validates through `Config::validate` at
    // `apply_config`, so an out-of-range value is a 400, never a silently
    // clamped surprise.
    if let Some(value) = req.compaction_reserve_tokens {
        match usize::try_from(value) {
            Ok(tokens) => config.agent.loop_config.compaction_reserve_tokens = tokens,
            Err(_) => {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "compaction_reserve_tokens must fit the platform's usize".to_string(),
                )
            }
        }
    }
    if let Some(value) = req.compression_threshold {
        if !(value > 0.0 && value <= 1.0) {
            return json_error(
                StatusCode::BAD_REQUEST,
                "compression_threshold must be > 0.0 and <= 1.0 — the share of the \
                 effective window the prompt may reach before compaction fires"
                    .to_string(),
            );
        }
        config.agent.loop_config.compression_threshold = value as f32;
    }
    if let Some(value) = &req.compaction_strategy {
        config.agent.loop_config.compaction_strategy = match value.as_str() {
            "llm" => config::CompactionStrategy::Llm,
            "preview" => config::CompactionStrategy::Preview,
            "archive" => config::CompactionStrategy::Archive,
            other => {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "unknown compaction_strategy {other:?} — expected llm | preview | archive"
                    ),
                )
            }
        };
    }
    if let Some(value) = req.compaction_archive_retention {
        match usize::try_from(value) {
            Ok(retention) => config.agent.loop_config.compaction_archive_retention = retention,
            Err(_) => {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "compaction_archive_retention must fit the platform's usize".to_string(),
                )
            }
        }
    }
    if let Some(value) = req.microcompact_ratio {
        if !(0.0..=1.0).contains(&value) {
            return json_error(
                StatusCode::BAD_REQUEST,
                "microcompact_ratio must be >= 0.0 and <= 1.0 (0 disables the tier)".to_string(),
            );
        }
        config.agent.loop_config.microcompact_ratio = value as f32;
    }
    if let Some(value) = req.microcompact_keep_recent {
        match usize::try_from(value) {
            Ok(rows) => config.agent.loop_config.microcompact_keep_recent = rows,
            Err(_) => {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "microcompact_keep_recent must fit the platform's usize".to_string(),
                )
            }
        }
    }
    if let Some(value) = req.parallel_tool_call_width {
        match usize::try_from(value) {
            Ok(width) if (1..=shared::types::MAX_PARALLEL_TOOL_CALLS).contains(&width) => {
                config.agent.loop_config.parallel_tool_call_width = width;
            }
            _ => {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "parallel_tool_call_width must be in 1..={} (1 disables the wave)",
                        shared::types::MAX_PARALLEL_TOOL_CALLS
                    ),
                )
            }
        }
    }
    if let Some(value) = req.malformed_tool_arg_retries {
        match usize::try_from(value) {
            Ok(retries) => config.agent.loop_config.malformed_tool_arg_retries = retries,
            Err(_) => {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "malformed_tool_arg_retries must fit the platform's usize".to_string(),
                )
            }
        }
    }
    if let Some(value) = req.overflow_recovery_max_attempts {
        match usize::try_from(value) {
            Ok(attempts) => config.agent.loop_config.overflow_recovery_max_attempts = attempts,
            Err(_) => {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "overflow_recovery_max_attempts must fit the platform's usize".to_string(),
                )
            }
        }
    }
    if let Some(value) = req.inspection_repeat_nudge_after {
        match usize::try_from(value) {
            Ok(repeats) => config.agent.loop_config.inspection_repeat_nudge_after = repeats,
            Err(_) => {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "inspection_repeat_nudge_after must fit the platform's usize".to_string(),
                )
            }
        }
    }
    if let Some(value) = req.delegation_nudge_after {
        match usize::try_from(value) {
            Ok(after) => config.agent.loop_config.delegation_nudge_after = after,
            Err(_) => {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "delegation_nudge_after must fit the platform's usize".to_string(),
                )
            }
        }
    }
    if let Some(pin) = req.delegation_nudge {
        config.agent.loop_config.delegation_nudge = pin;
    }
    if let Some(value) = req.verification_nudge {
        config.agent.loop_config.verification_nudge = value;
    }
    if let Some(pin) = req.repeated_thrash_success {
        config.agent.loop_config.repeated_thrash_success = pin;
    }
    if let Some(pin) = req.repeated_thrash_failure {
        config.agent.loop_config.repeated_thrash_failure = pin;
    }
    // The failover knobs are stored as written: `RoundPolicy::effective()`
    // clamps rounds and the backoff pair at the point of use, so the write path
    // has one clamp authority rather than two that can disagree.
    if let Some(value) = req.failover_max_rounds {
        match usize::try_from(value) {
            Ok(rounds) => config.agent.loop_config.failover_max_rounds = rounds,
            Err(_) => {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "failover_max_rounds must fit the platform's usize".to_string(),
                )
            }
        }
    }
    if let Some(value) = req.failover_backoff_base_seconds {
        config.agent.loop_config.failover_backoff_base_seconds = value;
    }
    if let Some(value) = req.failover_backoff_cap_seconds {
        config.agent.loop_config.failover_backoff_cap_seconds = value;
    }
    if let Err(error) = state.apply_config(config.clone()).await {
        return json_error(StatusCode::BAD_REQUEST, error.to_string());
    }
    json_response(agent_loop_settings_payload(&config.agent.loop_config))
}

/// Materialize the inner layer of a `Option<Option<T>>` PATCH field: an
/// absent key deserializes through `#[serde(default)]` to the outer `None`
/// (leave the value alone), while an explicit JSON `null` lands as
/// `Some(None)` (clear it) only because this wrapper wraps whatever the
/// field's own deserializer produced.
fn deserialize_some<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: serde::Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    serde::Deserialize::deserialize(deserializer).map(Some)
}

fn agent_loop_settings_payload(loop_config: &config::AgentLoopConfig) -> serde_json::Value {
    serde_json::json!({
        "project_memory": loop_config.project_memory,
        "repo_map": loop_config.repo_map,
        "persona": loop_config.persona,
        "max_instruction_file_chars": loop_config.max_instruction_file_chars,
        "instruction_budget_chars": loop_config.instruction_budget_chars,
        "commit_attribution": loop_config.commit_attribution.as_str(),
        "compression_threshold": loop_config.compression_threshold,
        "compaction_strategy": loop_config.compaction_strategy.as_str(),
        "compaction_archive_retention": loop_config.compaction_archive_retention,
        "compaction_reserve_tokens": loop_config.compaction_reserve_tokens,
        "microcompact_ratio": loop_config.microcompact_ratio,
        "microcompact_keep_recent": loop_config.microcompact_keep_recent,
        "parallel_tool_call_width": loop_config.parallel_tool_call_width,
        "malformed_tool_arg_retries": loop_config.malformed_tool_arg_retries,
        "overflow_recovery_max_attempts": loop_config.overflow_recovery_max_attempts,
        "inspection_repeat_nudge_after": loop_config.inspection_repeat_nudge_after,
        "delegation_nudge_after": loop_config.delegation_nudge_after,
        "delegation_nudge": loop_config.delegation_nudge,
        "verification_nudge": loop_config.verification_nudge,
        "repeated_thrash_success": loop_config.repeated_thrash_success,
        "repeated_thrash_failure": loop_config.repeated_thrash_failure,
        "failover_max_rounds": loop_config.failover_max_rounds,
        "failover_backoff_base_seconds": loop_config.failover_backoff_base_seconds,
        "failover_backoff_cap_seconds": loop_config.failover_backoff_cap_seconds,
    })
}
