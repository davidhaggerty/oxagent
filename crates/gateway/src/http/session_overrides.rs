//! The per-session override surface: every `GET/PATCH /sessions/:id/<setting>`
//! pair (agent, project, temperature, system prompt, reasoning, compact mode,
//! plan mode, swarm tools, history window, tool-output cap, objective, approval
//! policy, loop posture, sandbox, recovery profile). Session override beats
//! provider config beats built-in default; `null` clears.

use super::session_api::{session_metadata_for_route, session_not_found};
use super::{json_error, json_error_message, json_value, TransportState};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::Json;
use runtime::agent::{
    apply_selected_agent, approval_policy_override, sandbox_mode_override,
    selected_agent as selected_agent_from_meta,
    selected_project_root as selected_project_root_from_meta, session_objective,
    APPROVAL_POLICY_KEY, AUTO_AGENT_ID, SANDBOX_MODE_KEY, SESSION_AGENT_KEY, SESSION_OBJECTIVE_KEY,
    SESSION_PROJECT_ROOT_KEY,
};
use runtime::SessionFieldUpdate;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use shared::api::{
    SessionAgentRequest, SessionApprovalPolicyRequest, SessionAutonomousRequest,
    SessionCompactModeRequest, SessionCompressionThresholdRequest, SessionDomainToolsRequest,
    SessionGrugRosterRequest, SessionLoopPostureRequest, SessionMaxHistoryWindowRequest,
    SessionMaxToolOutputCharsRequest, SessionObjectiveRequest, SessionPlanModeRequest,
    SessionProjectRequest, SessionReasoningEffortRequest, SessionReasoningReplayWindowRequest,
    SessionRosterRequest, SessionSandboxModeRequest, SessionSendReasoningRequest,
    SessionSwarmToolsRequest, SessionSystemPromptRequest, SessionTemperatureRequest,
};
use shared::types::{
    apply_reasoning_effort, compact_mode_override, compression_threshold_override,
    domain_tools_admission, grug_roster_override, loop_posture_override,
    max_history_window_override, max_tool_output_chars_override, plan_mode_override,
    reasoning_effort_override, reasoning_replay_window_override,
    send_reasoning_in_history_override, swarm_tools_override, system_prompt_override,
    temperature_override, unknown_domain_tool_names, wire_temperature, GrugRoster, GrugSurface,
    SessionMetadata, COMPACT_MODE_OVERRIDE_KEY, COMPRESSION_THRESHOLD_OVERRIDE_KEY,
    DOMAIN_TOOLS_ADMISSION_KEY, GRUG_ROSTER_KEY, LOOP_POSTURE_OVERRIDE_KEY,
    MAX_HISTORY_WINDOW_OVERRIDE_KEY, MAX_TOOL_OUTPUT_CHARS_OVERRIDE_KEY, PLAN_MODE_OVERRIDE_KEY,
    REASONING_EFFORT_OVERRIDE_KEY, REASONING_REPLAY_WINDOW_OVERRIDE_KEY,
    SEND_REASONING_OVERRIDE_KEY, SWARM_TOOLS_OVERRIDE_KEY, SYSTEM_PROMPT_OVERRIDE_KEY,
    TEMPERATURE_OVERRIDE_KEY,
};

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SessionRecoveryProfileRequest {
    profile: Option<String>,
}

pub(super) async fn get_session_recovery_profile(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let metadata = state.session_service().metadata(&session_id).await;
    let selected = metadata.as_ref().and_then(|meta| {
        meta.metadata
            .get(shared::recovery::SESSION_RECOVERY_PROFILE_KEY)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    });
    let default_profile = match state.recovery_service().active_profile_id().await {
        Ok(profile) => profile,
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    json_value(serde_json::json!({
        "value": selected,
        "default": default_profile,
    }))
}

pub(super) async fn update_session_recovery_profile(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(request): Json<SessionRecoveryProfileRequest>,
) -> Response {
    let profile = request
        .profile
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if let Some(profile) = profile {
        match state.recovery_service().get_recovery_profile(profile).await {
            Ok(Some(_)) => {}
            Ok(None) => {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    format!("unknown recovery profile '{profile}'"),
                )
            }
            Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
        }
    }
    let result = state
        .session_service()
        .update_metadata(&session_id, |meta| match profile {
            Some(profile) => {
                meta.metadata.insert(
                    shared::recovery::SESSION_RECOVERY_PROFILE_KEY.to_string(),
                    serde_json::Value::String(profile.to_string()),
                );
            }
            None => {
                meta.metadata
                    .remove(shared::recovery::SESSION_RECOVERY_PROFILE_KEY);
            }
        })
        .await;
    if let Err(error) = result {
        return json_error(StatusCode::BAD_REQUEST, error.to_string());
    }
    get_session_recovery_profile(State(state), Path(session_id)).await
}

pub(super) async fn get_session_agent(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let default_agent = state
        .agent_pool()
        .await
        .default_agent_name()
        .map(str::to_string);
    let selected = {
        let sessions = state.runtime.sessions();
        if sessions.metadata(&session_id).await.is_none()
            && sessions.history(&session_id).await.is_empty()
        {
            return session_not_found(&session_id);
        }
        selected_agent_from_meta(sessions.metadata(&session_id).await.as_ref())
    };

    json_value(serde_json::json!({
        "session_id": session_id,
        "selected_agent": selected,
        "auto_agent": AUTO_AGENT_ID,
        "default_agent": default_agent,
        "agent_metadata_key": SESSION_AGENT_KEY,
    }))
}

pub(super) async fn update_session_agent(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(req): Json<SessionAgentRequest>,
) -> Response {
    let requested_agent = req
        .agent
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let agents = state.agent_pool().await;
    // A connection-scoped pin (`<connection>::<model>`) is not a saved
    // profile: build it here so the thread can resolve it on every later send.
    if let Err(error) = agents.ensure_pinned_agent(requested_agent).await {
        return json_error_message(error);
    }
    let canonical_agent = match agents.resolve_agent_selector(requested_agent) {
        Ok(value) => value,
        Err(error) => return json_error_message(error),
    };

    let sessions = state.runtime.sessions();
    if !sessions.exists(&session_id).await {
        return session_not_found(&session_id);
    }
    let config = state.config_snapshot();
    match sessions
        .update_metadata(&session_id, |meta| {
            // The thinking pin re-expresses itself on the freshly selected
            // profile's dialect before the agent swap lands: a pin capping the
            // old dialect's ladder follows the new ceiling (high → max when
            // the next profile offers the tier), so a model switch never
            // silently drops the session's thinking intensity.
            let current = reasoning_effort_override(meta);
            let remapped = config.as_ref().ok().and_then(|config| {
                remap_reasoning_effort_for_switch(
                    config,
                    selected_agent_from_meta(Some(meta)).as_deref(),
                    canonical_agent.as_deref(),
                    current,
                )
            });
            apply_selected_agent(meta, canonical_agent.as_deref());
            if let Some(effort) = remapped.filter(|effort| Some(*effort) != current) {
                apply_reasoning_effort(meta, Some(effort));
            }
        })
        .await
    {
        Ok(_) => {
            let reasoning_effort = sessions
                .metadata(&session_id)
                .await
                .as_ref()
                .and_then(reasoning_effort_override)
                .map(shared::types::ReasoningEffort::as_str);
            json_value(serde_json::json!({
                "session_id": session_id,
                "selected_agent": canonical_agent,
                "auto_agent": AUTO_AGENT_ID,
                "default_agent": agents.default_agent_name(),
                "reasoning_effort": reasoning_effort,
                "updated": true,
            }))
        }
        Err(error) => json_error_message(error),
    }
}

/// The session's thinking pin re-expressed for the freshly selected profile:
/// a pin resting on the previous dialect's ceiling follows the ceiling on a
/// switch (`high` on the OpenAI-style ladder re-stores as `max` when the next
/// profile offers the tier), so switching models keeps the thinking intensity
/// the operator dialed. Unresolvable profiles and dialects without a level
/// ladder leave the pin untouched.
fn remap_reasoning_effort_for_switch(
    config: &config::Config,
    previous_agent: Option<&str>,
    next_agent: Option<&str>,
    current: Option<shared::types::ReasoningEffort>,
) -> Option<shared::types::ReasoningEffort> {
    Some(runtime::llm_providers::remap_effort_pin_for_levels(
        profile_thinking_levels(config, previous_agent?)?,
        profile_thinking_levels(config, next_agent?)?,
        current?,
    ))
}

/// A profile's thinking dialect from the config snapshot: saved profiles
/// resolve through their (possibly connection-referencing) provider;
/// connection-scoped model pins (`<connection>::<model>`) resolve through the
/// connection. Unknown ids yield `None` and the switch becomes a no-op.
fn profile_thinking_levels(
    config: &config::Config,
    agent_id: &str,
) -> Option<&'static [&'static str]> {
    let connections = &config.multi_agent.connections;
    if let Some(agent) = config.multi_agent.agents.get(agent_id) {
        let provider = agent
            .resolve_provider(connections)
            .unwrap_or_else(|_| agent.provider.clone());
        return Some(runtime::llm_providers::model_control_levels(
            runtime::llm_providers::resolve_thinking_style(
                provider.thinking_style,
                &provider.base_url,
                &provider.model,
                provider.api_mode,
            ),
            &provider.model,
        ));
    }
    let (connection_id, model) = agent_id.split_once("::")?;
    let connection = connections.get(connection_id)?;
    Some(runtime::llm_providers::model_control_levels(
        runtime::llm_providers::resolve_thinking_style(
            connection.thinking_style,
            &connection.base_url,
            model,
            connection.api_mode,
        ),
        model,
    ))
}

pub(super) async fn get_session_project(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let project_root = {
        let sessions = state.runtime.sessions();
        if sessions.metadata(&session_id).await.is_none()
            && sessions.history(&session_id).await.is_empty()
        {
            return session_not_found(&session_id);
        }
        selected_project_root_from_meta(sessions.metadata(&session_id).await.as_ref())
    };

    json_value(serde_json::json!({
        "session_id": session_id,
        "project_root": project_root,
        "project_metadata_key": SESSION_PROJECT_ROOT_KEY,
    }))
}
pub(super) async fn update_session_project(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(req): Json<SessionProjectRequest>,
) -> Response {
    // Validate the path is absolute before delegating; the service layer
    // assumes the caller has already canonicalized.
    let canonical_project_root = match req
        .project_root
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(project_root) => {
            let path = std::path::PathBuf::from(project_root);
            if !path.is_absolute() {
                return json_value(serde_json::json!({
                    "error": "project_root must be an absolute path"
                }));
            }
            Some(path.to_string_lossy().to_string())
        }
        None => None,
    };

    match state
        .session_service()
        .set_project(&session_id, canonical_project_root.as_deref())
        .await
    {
        Ok(update) if update.updated => json_value(serde_json::json!({
            "session_id": session_id,
            "project_root": update.current,
            "updated": true,
        })),
        Ok(_) => session_not_found(&session_id),
        Err(error) => json_error_message(error),
    }
}

/// The GET answer for a session override: the session's value, the configured
/// fallback it overrides, and the metadata key it lives under.
///
/// Every member of the family reports those three under the same three names
/// (`<label>`, `configured_<label>`, `<label>_metadata_key`), which is what
/// lets the bundled clients render "effective = X (default vs overridden)"
/// from one shape. `configured` arrives pre-serialized because the fallbacks
/// are not all strings — the sandbox mode's is an enum.
async fn session_override_view(
    state: &TransportState,
    session_id: &str,
    label: &str,
    key: &str,
    configured: serde_json::Value,
    read: impl FnOnce(&SessionMetadata) -> Option<String>,
) -> Response {
    let metadata = match session_metadata_for_route(state, session_id).await {
        Ok(metadata) => metadata,
        Err(response) => return response,
    };
    let mut body = serde_json::Map::new();
    body.insert("session_id".to_string(), serde_json::json!(session_id));
    body.insert(
        label.to_string(),
        serde_json::json!(metadata.as_ref().and_then(read)),
    );
    body.insert(format!("configured_{label}"), configured);
    body.insert(format!("{label}_metadata_key"), serde_json::json!(key));
    json_value(serde_json::Value::Object(body))
}

/// Validate a session override's wire value against the enum the agent reads
/// back through the same serde path, so a value that would not deserialize is
/// rejected at the write instead of being silently ignored at run time.
///
/// `Ok(None)` means "clear the override". `Err` is the refusal body — an
/// `error` field naming the ladder. The status is not chosen here because
/// `json_value` owns that decision for every route that answers with a body
/// (it infers `400` from the message).
fn validated_override<T: DeserializeOwned>(
    raw: Option<&str>,
    label: &str,
    ladder: &str,
) -> Result<Option<String>, serde_json::Value> {
    match raw.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value) => {
            let parsed = serde_json::from_value::<T>(serde_json::Value::String(value.to_string()));
            match parsed {
                Ok(_) => Ok(Some(value.to_string())),
                Err(error) => Err(serde_json::json!({
                    "error": format!("{label} must be one of {ladder}: {error}"),
                })),
            }
        }
        None => Ok(None),
    }
}

/// The PATCH answer for a session-override write: the new value, the one it
/// replaced, and `updated`; 404 when the session does not exist.
fn override_write_response(
    session_id: &str,
    label: &str,
    result: shared::error::Result<SessionFieldUpdate>,
) -> Response {
    match result {
        Ok(update) if update.updated => {
            let mut body = serde_json::Map::new();
            body.insert("session_id".to_string(), serde_json::json!(session_id));
            body.insert(label.to_string(), serde_json::json!(update.current));
            body.insert(
                format!("previous_{label}"),
                serde_json::json!(update.previous),
            );
            body.insert("updated".to_string(), serde_json::json!(true));
            json_value(serde_json::Value::Object(body))
        }
        Ok(_) => session_not_found(session_id),
        Err(error) => json_error_message(error),
    }
}

pub(super) async fn get_session_approval_policy(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let configured = state.runtime.generation().config.security.approval_policy;
    session_override_view(
        &state,
        &session_id,
        "approval_policy",
        APPROVAL_POLICY_KEY,
        serde_json::json!(configured),
        |meta| approval_policy_override(meta).map(str::to_string),
    )
    .await
}

pub(super) async fn update_session_approval_policy(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(req): Json<SessionApprovalPolicyRequest>,
) -> Response {
    let requested = match validated_override::<config::ApprovalPolicy>(
        req.approval_policy.as_deref(),
        "approval_policy",
        "prompt|workspace|unattended",
    ) {
        Ok(requested) => requested,
        Err(body) => return json_value(body),
    };
    let result = state
        .session_service()
        .set_approval_policy(&session_id, requested.as_deref())
        .await;
    override_write_response(&session_id, "approval_policy", result)
}

pub(super) async fn get_session_loop_posture(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let configured = state.runtime.generation().config.agent.loop_config.posture;
    session_override_view(
        &state,
        &session_id,
        "loop_posture",
        LOOP_POSTURE_OVERRIDE_KEY,
        serde_json::json!(configured),
        loop_posture_override,
    )
    .await
}

pub(super) async fn update_session_loop_posture(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(req): Json<SessionLoopPostureRequest>,
) -> Response {
    let requested = match validated_override::<config::Posture>(
        req.loop_posture.as_deref(),
        "loop_posture",
        "handholding|balanced|trusted",
    ) {
        Ok(requested) => requested,
        Err(body) => return json_value(body),
    };
    let result = state
        .session_service()
        .set_loop_posture(&session_id, requested.as_deref())
        .await;
    override_write_response(&session_id, "loop_posture", result)
}

pub(super) async fn get_session_sandbox_mode(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let configured = state.runtime.generation().config.security.sandbox_mode;
    session_override_view(
        &state,
        &session_id,
        "sandbox_mode",
        SANDBOX_MODE_KEY,
        serde_json::json!(configured),
        |meta| sandbox_mode_override(meta).map(str::to_string),
    )
    .await
}

pub(super) async fn update_session_sandbox_mode(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(req): Json<SessionSandboxModeRequest>,
) -> Response {
    let requested = match validated_override::<config::SandboxMode>(
        req.sandbox_mode.as_deref(),
        "sandbox_mode",
        "off|non-main|all|full-access",
    ) {
        Ok(requested) => requested,
        Err(body) => return json_value(body),
    };
    let result = state
        .session_service()
        .set_sandbox_mode(&session_id, requested.as_deref())
        .await;
    override_write_response(&session_id, "sandbox_mode", result)
}

pub(super) async fn get_session_temperature(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let metadata = match session_metadata_for_route(&state, &session_id).await {
        Ok(metadata) => metadata,
        Err(response) => return response,
    };
    let temperature = metadata.as_ref().and_then(temperature_override);
    let default = state.runtime.generation().config.agent.temperature;

    json_value(serde_json::json!({
        "session_id": session_id,
        "temperature": temperature.map(wire_temperature),
        "default": wire_temperature(f64::from(default)),
        "metadata_key": TEMPERATURE_OVERRIDE_KEY,
    }))
}

pub(super) async fn update_session_temperature(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(req): Json<SessionTemperatureRequest>,
) -> Response {
    // Reject out-of-range values with a 400 rather than silently clamping, so
    // a typo'd temperature surfaces instead of pinning generation to a boundary.
    if let Some(temperature) = req.temperature {
        if !(0.0..=2.0).contains(&temperature) {
            return json_value(serde_json::json!({
                "error": "temperature must be in [0.0, 2.0]"
            }));
        }
    }

    match state
        .session_service()
        .set_temperature(&session_id, req.temperature)
        .await
    {
        Ok(update) if update.updated => json_value(serde_json::json!({
            "session_id": session_id,
            "temperature": update.current.map(wire_temperature),
            "previous": update.previous.map(wire_temperature),
            "updated": true,
        })),
        Ok(_) => session_not_found(&session_id),
        Err(error) => json_error_message(error),
    }
}

/// The work-driver facts the autonomous route reports beside the flag.
///
/// `oxagent.autonomous` reorders the dispatch failover ladder *and* arms the
/// session work worker — the driver that actually continues unattended work
/// (`runtime::session_work::tick` launches the session's next pending
/// checklist item while `worker.auto_run` is set). That worker needs a goal to
/// plan from and an open checklist item to act on, so an armed session with
/// neither is inert; these fields are what let a client say so instead of
/// leaving the operator to wonder why an "autonomous" thread is sitting idle.
async fn work_driver_facts(state: &TransportState, session_id: &str) -> serde_json::Value {
    let Some(work) = state
        .runtime
        .sessions()
        .work_state(&session_id.to_string())
        .await
    else {
        return serde_json::json!({
            "worker": serde_json::Value::Null,
            "work_goal": serde_json::Value::Null,
            "open_items": 0,
        });
    };
    let open_items = work
        .checklist
        .iter()
        .filter(|item| item.status != shared::session_work::ChecklistStatus::Done)
        .count();
    serde_json::json!({
        "worker": work.worker,
        "work_goal": work.goal,
        "open_items": open_items,
    })
}

pub(super) async fn get_session_autonomous(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let metadata = match session_metadata_for_route(&state, &session_id).await {
        Ok(metadata) => metadata,
        Err(response) => return response,
    };
    let autonomous = metadata
        .as_ref()
        .is_some_and(shared::types::autonomous_mode);
    json_value(serde_json::json!({
        "session_id": session_id,
        "autonomous": autonomous,
        "metadata_key": shared::types::AUTONOMOUS_KEY,
        "work": work_driver_facts(&state, &session_id).await,
    }))
}

pub(super) async fn update_session_autonomous(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(req): Json<SessionAutonomousRequest>,
) -> Response {
    let autonomous = req.autonomous.unwrap_or(false);
    let previous = match session_metadata_for_route(&state, &session_id).await {
        Ok(metadata) => metadata
            .as_ref()
            .is_some_and(shared::types::autonomous_mode),
        Err(response) => return response,
    };
    match state
        .session_service()
        .update_metadata(&session_id, |meta| {
            shared::types::apply_autonomous(meta, autonomous);
        })
        .await
    {
        Ok(_) => {
            // Arming the flag arms the driver that continues work; disarming
            // it stands the driver down, so an unattended session cannot keep
            // launching checklist runs after the operator turned the mode off.
            // With no goal an armed worker simply finds nothing to launch, so
            // this write is inert rather than wrong on an unplanned session.
            let armed = state
                .runtime
                .sessions()
                .update_work_state(&session_id.to_string(), |work| {
                    work.worker.auto_run = autonomous;
                    if autonomous {
                        // Arming the driver is an explicit resume of an
                        // operator stop's park.
                        work.worker.paused = false;
                    } else {
                        // A queued demand belongs to the unattended chain —
                        // every finished item re-arms it while work remains —
                        // and `tick` launches on `auto_run || run_requested`,
                        // so it dies with the mode.
                        work.worker.run_requested = false;
                    }
                })
                .await
                .map(|work| work.worker.auto_run)
                .unwrap_or(false);
            json_value(serde_json::json!({
                "session_id": session_id,
                "autonomous": autonomous,
                "previous": previous,
                "updated": true,
                "worker_auto_run": armed,
                "work": work_driver_facts(&state, &session_id).await,
            }))
        }
        Err(_) => session_not_found(&session_id),
    }
}

pub(super) async fn get_session_roster(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let metadata = match session_metadata_for_route(&state, &session_id).await {
        Ok(metadata) => metadata,
        Err(response) => return response,
    };
    let roster = metadata.as_ref().and_then(shared::types::session_roster);
    json_value(serde_json::json!({
        "session_id": session_id,
        "roster": roster,
        "metadata_key": shared::types::ROSTER_KEY,
    }))
}

pub(super) async fn update_session_roster(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(req): Json<SessionRosterRequest>,
) -> Response {
    // A typo'd roster would store silently and shorten the ladder to one
    // candidate — validate every entry against the configured provider
    // profiles and reject the whole PATCH on the first unknown name.
    let Ok(config) = state.config_snapshot() else {
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, "config unavailable");
    };
    let configured: Vec<String> = config.multi_agent.agents.keys().cloned().collect();
    let names: Vec<String> = match req.roster {
        Some(roster) => roster
            .iter()
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty())
            .collect(),
        None => Vec::new(),
    };
    for name in &names {
        if !configured.iter().any(|id| id == name) {
            return json_error(
                StatusCode::BAD_REQUEST,
                format!(
                    "roster entry '{name}' is not a configured provider profile; available: {}",
                    configured.join(", ")
                ),
            );
        }
    }
    let previous = match session_metadata_for_route(&state, &session_id).await {
        Ok(metadata) => metadata.and_then(|meta| shared::types::session_roster(&meta)),
        Err(response) => return response,
    };
    let value = if names.is_empty() { None } else { Some(names) };
    match state
        .session_service()
        .update_metadata(&session_id, |meta| {
            shared::types::apply_session_roster(meta, value.as_deref());
        })
        .await
    {
        Ok(_) => json_value(serde_json::json!({
            "session_id": session_id,
            "roster": value,
            "previous": previous,
            "updated": true,
        })),
        Err(_) => session_not_found(&session_id),
    }
}

pub(super) async fn get_session_reasoning_effort(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let metadata = match session_metadata_for_route(&state, &session_id).await {
        Ok(metadata) => metadata,
        Err(response) => return response,
    };
    let effort = metadata.as_ref().and_then(reasoning_effort_override);
    json_value(serde_json::json!({
        "session_id": session_id,
        "reasoning_effort": effort.map(shared::types::ReasoningEffort::as_str),
        "metadata_key": REASONING_EFFORT_OVERRIDE_KEY,
    }))
}

pub(super) async fn update_session_reasoning_effort(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(req): Json<SessionReasoningEffortRequest>,
) -> Response {
    match state
        .session_service()
        .set_reasoning_effort(&session_id, req.reasoning_effort)
        .await
    {
        Ok(update) if update.updated => json_value(serde_json::json!({
            "session_id": session_id,
            "reasoning_effort": update.current.map(shared::types::ReasoningEffort::as_str),
            "previous": update.previous.map(shared::types::ReasoningEffort::as_str),
            "updated": true,
        })),
        Ok(_) => session_not_found(&session_id),
        Err(error) => json_error_message(error),
    }
}

pub(super) async fn get_session_system_prompt(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let metadata = match session_metadata_for_route(&state, &session_id).await {
        Ok(metadata) => metadata,
        Err(response) => return response,
    };
    let system_prompt = metadata.as_ref().and_then(system_prompt_override);
    json_value(serde_json::json!({
        "session_id": session_id,
        "system_prompt": system_prompt,
        "metadata_key": SYSTEM_PROMPT_OVERRIDE_KEY,
    }))
}

pub(super) async fn update_session_system_prompt(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(req): Json<SessionSystemPromptRequest>,
) -> Response {
    match state
        .session_service()
        .set_system_prompt(&session_id, req.system_prompt)
        .await
    {
        Ok(update) if update.updated => json_value(serde_json::json!({
            "session_id": session_id,
            "system_prompt": update.current,
            "previous": update.previous,
            "updated": true,
        })),
        Ok(_) => session_not_found(&session_id),
        Err(error) => json_error_message(error),
    }
}

/// GET the per-session `send_reasoning_in_history` override, plus the agent's
/// configured default so the UI can show "effective = X (default vs overridden)".
pub(super) async fn get_session_send_reasoning(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let metadata = match session_metadata_for_route(&state, &session_id).await {
        Ok(metadata) => metadata,
        Err(response) => return response,
    };
    let value = metadata
        .as_ref()
        .and_then(send_reasoning_in_history_override);
    json_value(serde_json::json!({
        "session_id": session_id,
        "send_reasoning_in_history": value,
        "default": state.runtime.generation().config.agent.send_reasoning_in_history,
        "metadata_key": SEND_REASONING_OVERRIDE_KEY,
    }))
}

pub(super) async fn update_session_send_reasoning(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(req): Json<SessionSendReasoningRequest>,
) -> Response {
    match state
        .session_service()
        .set_send_reasoning(&session_id, req.send_reasoning_in_history)
        .await
    {
        Ok(update) if update.updated => json_value(serde_json::json!({
            "session_id": session_id,
            "send_reasoning_in_history": update.current,
            "previous": update.previous,
            "updated": true,
        })),
        Ok(_) => session_not_found(&session_id),
        Err(error) => json_error_message(error),
    }
}

/// GET the per-session reasoning-replay window override + the agent's
/// configured default (the goal-channel lever is separate and not shown
/// here — it applies only when this override is unset).
pub(super) async fn get_session_reasoning_replay_window(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let metadata = match session_metadata_for_route(&state, &session_id).await {
        Ok(metadata) => metadata,
        Err(response) => return response,
    };
    let value = metadata.as_ref().and_then(reasoning_replay_window_override);
    json_value(serde_json::json!({
        "session_id": session_id,
        "reasoning_replay_window": value,
        "default": state.runtime.generation().config.agent.reasoning_replay_window,
        "metadata_key": REASONING_REPLAY_WINDOW_OVERRIDE_KEY,
    }))
}

pub(super) async fn update_session_reasoning_replay_window(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(req): Json<SessionReasoningReplayWindowRequest>,
) -> Response {
    match state
        .session_service()
        .set_reasoning_replay_window(&session_id, req.reasoning_replay_window)
        .await
    {
        Ok(update) if update.updated => json_value(serde_json::json!({
            "session_id": session_id,
            "reasoning_replay_window": update.current,
            "previous": update.previous,
            "updated": true,
        })),
        Ok(_) => session_not_found(&session_id),
        Err(error) => json_error_message(error),
    }
}

/// GET the per-session auto-compaction level + the agent's configured default.
pub(super) async fn get_session_compression_threshold(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let metadata = match session_metadata_for_route(&state, &session_id).await {
        Ok(metadata) => metadata,
        Err(response) => return response,
    };
    let value = metadata.as_ref().and_then(compression_threshold_override);
    json_value(serde_json::json!({
        "session_id": session_id,
        "compression_threshold": value,
        "default": state.runtime.generation().config.agent.loop_config.compression_threshold,
        "metadata_key": COMPRESSION_THRESHOLD_OVERRIDE_KEY,
    }))
}

pub(super) async fn update_session_compression_threshold(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(req): Json<SessionCompressionThresholdRequest>,
) -> Response {
    // The bound `Config::validate` enforces, checked here so the caller gets a
    // named 400 instead of a silently rejected reload: 0.0 would compact on
    // every build, and the model's hard window is the ceiling above 1.0.
    if let Some(value) = req.compression_threshold {
        if !(value > 0.0 && value <= 1.0) {
            return json_error_message(format!(
                "compression_threshold must be > 0.0 and <= 1.0, got {value}"
            ));
        }
    }
    match state
        .session_service()
        .set_compression_threshold(&session_id, req.compression_threshold)
        .await
    {
        Ok(update) if update.updated => json_value(serde_json::json!({
            "session_id": session_id,
            "compression_threshold": update.current,
            "previous": update.previous,
            "updated": true,
        })),
        Ok(_) => session_not_found(&session_id),
        Err(error) => json_error_message(error),
    }
}

/// GET the per-session `compact_mode` override + configured default.
pub(super) async fn get_session_compact_mode(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let metadata = match session_metadata_for_route(&state, &session_id).await {
        Ok(metadata) => metadata,
        Err(response) => return response,
    };
    let value = metadata.as_ref().and_then(compact_mode_override);
    json_value(serde_json::json!({
        "session_id": session_id,
        "compact_mode": value,
        "default": state.runtime.generation().config.agent.compact_mode,
        "metadata_key": COMPACT_MODE_OVERRIDE_KEY,
    }))
}

pub(super) async fn update_session_compact_mode(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(req): Json<SessionCompactModeRequest>,
) -> Response {
    match state
        .session_service()
        .set_compact_mode(&session_id, req.compact_mode)
        .await
    {
        Ok(update) if update.updated => json_value(serde_json::json!({
            "session_id": session_id,
            "compact_mode": update.current,
            "previous": update.previous,
            "updated": true,
        })),
        Ok(_) => session_not_found(&session_id),
        Err(error) => json_error_message(error),
    }
}

/// GET the per-session plan-mode override. There is no agent-config default
/// (plan mode is purely a per-session toggle), so the effective value is just
/// the override, defaulting to `false`.
pub(super) async fn get_session_plan_mode(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let metadata = match session_metadata_for_route(&state, &session_id).await {
        Ok(metadata) => metadata,
        Err(response) => return response,
    };
    let value = metadata.as_ref().and_then(plan_mode_override);
    json_value(serde_json::json!({
        "session_id": session_id,
        "plan_mode": value,
        "default": false,
        "metadata_key": PLAN_MODE_OVERRIDE_KEY,
    }))
}

pub(super) async fn update_session_plan_mode(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(req): Json<SessionPlanModeRequest>,
) -> Response {
    match state
        .session_service()
        .set_plan_mode(&session_id, req.plan_mode)
        .await
    {
        Ok(update) if update.updated => json_value(serde_json::json!({
            "session_id": session_id,
            "plan_mode": update.current,
            "previous": update.previous,
            "updated": true,
        })),
        Ok(_) => session_not_found(&session_id),
        Err(error) => json_error_message(error),
    }
}

/// GET the per-session swarm-tools override. There is no agent-config default
/// (the swarm tools are held out of a normal chat's surface), so the effective
/// value is just the override, defaulting to `false`.
pub(super) async fn get_session_swarm_tools(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let metadata = match session_metadata_for_route(&state, &session_id).await {
        Ok(metadata) => metadata,
        Err(response) => return response,
    };
    let value = metadata.as_ref().and_then(swarm_tools_override);
    json_value(serde_json::json!({
        "session_id": session_id,
        "swarm_tools": value,
        "default": false,
        "metadata_key": SWARM_TOOLS_OVERRIDE_KEY,
    }))
}

pub(super) async fn update_session_swarm_tools(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(req): Json<SessionSwarmToolsRequest>,
) -> Response {
    match state
        .session_service()
        .set_swarm_tools(&session_id, req.swarm_tools)
        .await
    {
        Ok(update) if update.updated => json_value(serde_json::json!({
            "session_id": session_id,
            "swarm_tools": update.current,
            "previous": update.previous,
            "updated": true,
        })),
        Ok(_) => session_not_found(&session_id),
        Err(error) => json_error_message(error),
    }
}

/// The configured Big- and Small-Brain profile ids (name-sorted), the roster
/// route's validation universe and the operator UI's offer lists. An archived
/// profile is not here: it is never offered as a roster member, so a saved
/// roster that names one drops it the same way it drops a profile that was
/// deleted since (the roster resolves live and never fails a launch).
fn grug_fleet_ids(config: &config::Config) -> (Vec<String>, Vec<String>) {
    let mut bigs = Vec::new();
    let mut smalls = Vec::new();
    for (id, profile) in &config.multi_agent.agents {
        if profile.archived {
            continue;
        }
        if profile.role == runtime::llm_providers::AgentRole::Small {
            smalls.push(id.clone());
        } else {
            bigs.push(id.clone());
        }
    }
    bigs.sort();
    smalls.sort();
    (bigs, smalls)
}

/// GET the session's Grug Agents roster (`oxagent.grug_roster`), resolved
/// surface included. The response names every configured Big and Small so an
/// operator can build a roster without consulting the Providers modal.
pub(super) async fn get_session_grug_roster(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let metadata = match session_metadata_for_route(&state, &session_id).await {
        Ok(metadata) => metadata,
        Err(response) => return response,
    };
    let roster = metadata.as_ref().and_then(grug_roster_override);
    let surface = roster
        .as_ref()
        .map(GrugRoster::surface)
        .unwrap_or(GrugSurface::Auto);
    let (available_bigs, available_workers, types) = match state.config_snapshot() {
        Ok(config) => {
            // The type catalog: built-ins + config `[grug_agents.named]`
            // definitions, name-sorted. Workspace/user AGENT.md files are
            // session-scoped and resolve at call time, so they are not
            // listed here.
            let mut types: Vec<serde_json::Value> = runtime::swarm::built_in_agent_types()
                .iter()
                .map(|agent_type| {
                    serde_json::json!({
                        "name": agent_type.name,
                        "description": agent_type.description,
                        "access": agent_type.access_pin
                            .map(|pin| match pin {
                                shared::swarm::SwarmTaskAccess::ReadOnly => "read_only",
                                shared::swarm::SwarmTaskAccess::WorkspaceWrite => {
                                    "workspace_write"
                                }
                                shared::swarm::SwarmTaskAccess::FullAccess => "full_access",
                            }),
                        "model": agent_type.model,
                    })
                })
                .collect();
            for (name, def) in &config.grug_agents.named {
                types.push(serde_json::json!({
                    "name": name,
                    "description": def.description,
                    "access": def.access,
                    "model": def.model,
                }));
            }
            types.sort_by_key(|entry| {
                entry
                    .get("name")
                    .and_then(|n| n.as_str())
                    .unwrap_or("")
                    .to_string()
            });
            let (bigs, smalls) = grug_fleet_ids(&config);
            // available_workers is the composer's pickable universe — every
            // configured profile — while available_bigs keeps naming the
            // planning tier for the readiness strip.
            let mut pickable = bigs.clone();
            pickable.extend(smalls.iter().cloned());
            pickable.sort();
            pickable.dedup();
            (bigs, pickable, types)
        }
        Err(_) => (Vec::new(), Vec::new(), Vec::new()),
    };
    json_value(serde_json::json!({
        "session_id": session_id,
        "roster": roster,
        "surface": surface.as_str(),
        "available_bigs": available_bigs,
        "available_workers": available_workers,
        "types": types,
        "metadata_key": GRUG_ROSTER_KEY,
    }))
}

/// PATCH the session's Grug Agents roster. The PATCH merges per-axis: fields
/// the payload carries replace that axis, omitted fields keep the stored
/// value, an explicit empty `workers` list clears the axis, `null` clears
/// everything. `workers` entries must name a CONFIGURED profile of any role —
/// an explicit session pick (the composer's subagent model list) outranks the
/// role taxonomy, the same rule Crews follow for their frozen rosters;
/// unknown names are a 400, never a silent drop. `worker_reasoning` keys must
/// name effective roster members, and levels must parse as reasoning efforts
/// — a typo'd roster would otherwise store silently and do nothing.
/// `full_access_children` stores the operator's answer verbatim — `true` (the
/// default, since a Full Access parent hands its tier down) or an explicit
/// `false` veto; the chat binding still requires the parent session's Full
/// Access posture before either has any effect. `worker_count` sets the
/// session's delegated-wave width (validated in `1..=swarm.max_workers`) —
/// both chat-path waves and launches that omit an explicit count size from
/// it, so the worker-slot dial reaches every delegation shape.
pub(super) async fn update_session_grug_roster(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(req): Json<SessionGrugRosterRequest>,
) -> Response {
    let Ok(config) = state.config_snapshot() else {
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, "config unavailable");
    };
    let (available_bigs, smalls) = grug_fleet_ids(&config);
    // The composer's pickable universe: every configured profile, sorted —
    // a Big Brain is a legitimate subagent for a session that says so.
    let mut pickable: Vec<String> = available_bigs.clone();
    pickable.extend(smalls.iter().cloned());
    pickable.sort();
    pickable.dedup();
    let Some(mut roster) = req.roster else {
        return clear_grug_roster(state, session_id).await;
    };
    if let Some(worker_count) = roster.worker_count {
        let max_workers = config.swarm.max_workers;
        if worker_count == 0 || worker_count > max_workers {
            return json_error(
                StatusCode::BAD_REQUEST,
                format!(
                    "roster.worker_count must be in 1..={max_workers} \
                     (the gateway's swarm.max_workers), got {worker_count}"
                ),
            );
        }
    }
    if let Some(surface) = roster.surface.as_deref() {
        if GrugSurface::parse(surface).is_none() {
            return json_error(
                StatusCode::BAD_REQUEST,
                format!("roster.surface must be one of auto|on|off, got '{surface}'"),
            );
        }
    }
    if let Some(workers) = roster.workers.as_ref() {
        let requested: Vec<String> = workers
            .iter()
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty())
            .collect();
        for name in &requested {
            if !pickable.contains(name) {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "roster.workers entry '{name}' is not a configured profile; \
                         available: {}",
                        pickable.join(", ")
                    ),
                );
            }
        }
        roster.workers = Some(requested);
    }
    if let Some(reasoning) = roster.worker_reasoning.as_ref() {
        // The validation universe is the EFFECTIVE roster: stored workers when
        // the payload sets them, else the cascade default (all configured
        // Small Brains, or every profile when none is marked small) — so a
        // reasoning key for a profile outside the roster is rejected, not
        // silently ignored at run time.
        let cascade_default = if smalls.is_empty() {
            pickable.clone()
        } else {
            smalls.clone()
        };
        let effective: std::collections::BTreeSet<String> = roster
            .workers
            .clone()
            .unwrap_or(cascade_default)
            .into_iter()
            .collect();
        for (id, level) in reasoning {
            if !effective.contains(id) {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "roster.worker_reasoning names '{id}', which is not in the effective \
                         worker roster"
                    ),
                );
            }
            if shared::ReasoningEffort::parse(level).is_none() {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    format!(
                        "roster.worker_reasoning['{id}'] must be one of \
                         off|minimal|low|medium|high, got '{level}'"
                    ),
                );
            }
        }
    }
    match state
        .session_service()
        .set_grug_roster(&session_id, Some(roster))
        .await
    {
        Ok(update) if update.updated => {
            let current = update.current.unwrap_or_default();
            json_value(serde_json::json!({
                "session_id": session_id,
                "roster": if current.is_empty() { serde_json::Value::Null } else { serde_json::to_value(&current).unwrap_or(serde_json::Value::Null) },
                "previous": update.previous,
                "surface": current.surface().as_str(),
                "updated": true,
            }))
        }
        Ok(_) => session_not_found(&session_id),
        Err(error) => json_error_message(error),
    }
}

async fn clear_grug_roster(state: TransportState, session_id: String) -> Response {
    match state
        .session_service()
        .set_grug_roster(&session_id, None)
        .await
    {
        Ok(update) if update.updated => json_value(serde_json::json!({
            "session_id": session_id,
            "roster": serde_json::Value::Null,
            "previous": update.previous,
            "surface": GrugSurface::Auto.as_str(),
            "updated": true,
        })),
        Ok(_) => session_not_found(&session_id),
        Err(error) => json_error_message(error),
    }
}

/// GET the session's admitted domain-tool list (the `oxagent.domain_tools`
/// set — empty when nothing is admitted and the gate falls back to keyword
/// admission). The response names every domain tool so an operator can copy
/// a valid name without consulting docs.
pub(super) async fn get_session_domain_tools(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let metadata = match session_metadata_for_route(&state, &session_id).await {
        Ok(metadata) => metadata,
        Err(response) => return response,
    };
    let admitted = metadata
        .as_ref()
        .and_then(domain_tools_admission)
        .unwrap_or_default();
    json_value(serde_json::json!({
        "session_id": session_id,
        "domain_tools": admitted,
        "available": shared::types::all_domain_tool_names(),
        "metadata_key": DOMAIN_TOOLS_ADMISSION_KEY,
    }))
}

/// PATCH the session's admitted domain-tool list. Unknown names are rejected
/// with a 400 naming them (a typo'd admission would otherwise be stored and
/// silently do nothing); `null` or `[]` clears the admissions.
pub(super) async fn update_session_domain_tools(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(req): Json<SessionDomainToolsRequest>,
) -> Response {
    if let Some(names) = &req.domain_tools {
        let unknown = unknown_domain_tool_names(names);
        if !unknown.is_empty() {
            return json_error(
                StatusCode::BAD_REQUEST,
                format!(
                    "unknown domain tool(s): {} — available: {}",
                    unknown.join(", "),
                    shared::types::all_domain_tool_names().join(", ")
                ),
            );
        }
    }
    match state
        .session_service()
        .set_domain_tools(&session_id, req.domain_tools)
        .await
    {
        Ok(update) if update.updated => json_value(serde_json::json!({
            "session_id": session_id,
            "domain_tools": update.current.unwrap_or_default(),
            "previous": update.previous,
            "updated": true,
        })),
        Ok(_) => session_not_found(&session_id),
        Err(error) => json_error_message(error),
    }
}

/// GET the per-session `max_history_window` override + configured default.
pub(super) async fn get_session_max_history_window(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let metadata = match session_metadata_for_route(&state, &session_id).await {
        Ok(metadata) => metadata,
        Err(response) => return response,
    };
    let value = metadata.as_ref().and_then(max_history_window_override);
    json_value(serde_json::json!({
        "session_id": session_id,
        "max_history_window": value,
        "default": state.runtime.generation().config.agent.max_history_window,
        "metadata_key": MAX_HISTORY_WINDOW_OVERRIDE_KEY,
    }))
}

pub(super) async fn update_session_max_history_window(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(req): Json<SessionMaxHistoryWindowRequest>,
) -> Response {
    // Reject < 1 with a 400 rather than clamping, so a typo surfaces.
    if let Some(window) = req.max_history_window {
        if window < 1 {
            return json_value(serde_json::json!({
                "error": "max_history_window must be >= 1"
            }));
        }
    }
    match state
        .session_service()
        .set_max_history_window(&session_id, req.max_history_window)
        .await
    {
        Ok(update) if update.updated => json_value(serde_json::json!({
            "session_id": session_id,
            "max_history_window": update.current,
            "previous": update.previous,
            "updated": true,
        })),
        Ok(_) => session_not_found(&session_id),
        Err(error) => json_error_message(error),
    }
}

/// GET the per-session `max_tool_output_chars` override + configured default.
pub(super) async fn get_session_max_tool_output_chars(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let metadata = match session_metadata_for_route(&state, &session_id).await {
        Ok(metadata) => metadata,
        Err(response) => return response,
    };
    let value = metadata.as_ref().and_then(max_tool_output_chars_override);
    json_value(serde_json::json!({
        "session_id": session_id,
        "max_tool_output_chars": value,
        "default": state.runtime.generation().config.agent.max_tool_output_chars,
        "metadata_key": MAX_TOOL_OUTPUT_CHARS_OVERRIDE_KEY,
    }))
}

pub(super) async fn update_session_max_tool_output_chars(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(req): Json<SessionMaxToolOutputCharsRequest>,
) -> Response {
    // Reject < 128 with a 400 rather than clamping.
    if let Some(chars) = req.max_tool_output_chars {
        if chars < 128 {
            return json_value(serde_json::json!({
                "error": "max_tool_output_chars must be >= 128"
            }));
        }
    }
    match state
        .session_service()
        .set_max_tool_output_chars(&session_id, req.max_tool_output_chars)
        .await
    {
        Ok(update) if update.updated => json_value(serde_json::json!({
            "session_id": session_id,
            "max_tool_output_chars": update.current,
            "previous": update.previous,
            "updated": true,
        })),
        Ok(_) => session_not_found(&session_id),
        Err(error) => json_error_message(error),
    }
}

/// The pinned session objective — the task the operator pinned (`/goal`,
/// PATCH), re-injected as a system message every turn so it survives
/// context compaction. `null` when unset.
pub(super) async fn get_session_objective(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let metadata = match session_metadata_for_route(&state, &session_id).await {
        Ok(metadata) => metadata,
        Err(response) => return response,
    };
    let objective = metadata.as_ref().and_then(session_objective);
    json_value(serde_json::json!({
        "session_id": session_id,
        "objective": objective,
        "metadata_key": SESSION_OBJECTIVE_KEY,
    }))
}

/// Set or clear the pinned session objective. Passing `null` (or an empty
/// string) clears it so the session brief stops injecting it.
///
/// Compat route: the write reduces through `runtime::goal` (set/clear), which
/// keeps the goal row and the `oxagent.objective` mirror in lockstep — the
/// JSON shape is unchanged for existing clients (the swarm bootstrap's
/// objective PATCH included).
pub(super) async fn update_session_objective(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(req): Json<SessionObjectiveRequest>,
) -> Response {
    let trimmed = req.objective.as_deref().map(str::trim);
    let non_empty = trimmed.filter(|v| !v.is_empty());
    let result = match non_empty {
        Some(objective) => runtime::goal::set_goal(&state.runtime, &session_id, objective, None)
            .await
            .map(|_| ()),
        None => runtime::goal::clear_goal(&state.runtime, &session_id)
            .await
            .map(|_| ()),
    };
    match result {
        Ok(()) => json_value(serde_json::json!({
            "session_id": session_id,
            "objective": non_empty,
            "updated": true,
        })),
        Err(error) => json_error_message(error),
    }
}
