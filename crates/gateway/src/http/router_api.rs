//! Brain Router (Auto mode) REST handlers — the parallel of `session_api`'s
//! swarm run handlers for router runs.
//!
//! A router run is one classification call (`RouterEngine::route`) plus one
//! normal agent turn on the chosen brain. Far lighter than a swarm run — no
//! children, no worktrees, no apply/discard. The handlers here mirror the
//! swarm shape (launch → 202 + decision, supervised background turn, SSE
//! progress, snapshot, cancel) so the desktop can reuse its swarm-style
//! subscribe/fold pipeline almost verbatim.

use std::sync::Arc;

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use shared::supervisor::RunSupervisor;
use tokio_util::sync::CancellationToken;

use super::{
    error::{json_error, json_feature_disabled, json_not_found, json_value},
    TransportState,
};
use crate::protocol::events;

/// 404 for a missing session. Inlined (rather than reusing session_api's
/// private helper) so this module stays self-contained.
fn session_not_found(session_id: &str) -> Response {
    json_not_found("Session", session_id)
}

/// Lifecycle status used while constructing and finalizing a router result.
/// The authoritative live/persisted status is the runtime supervisor and the
/// `router_runs` SQLite row, respectively.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RouterRunStatus {
    Running,
    Completed,
    Failed,
    Cancelled,
}

impl RouterRunStatus {
    fn as_str(self) -> &'static str {
        match self {
            RouterRunStatus::Running => "running",
            RouterRunStatus::Completed => "completed",
            RouterRunStatus::Failed => "failed",
            RouterRunStatus::Cancelled => "cancelled",
        }
    }
}

/// Final result of a router run, filled at termination.
#[derive(Debug, Clone, Serialize)]
pub struct RouterRunResult {
    pub status: RouterRunStatus,
    pub content: String,
    pub agent: Option<String>,
    pub run_tokens: Option<u64>,
    pub duration_ms: u64,
    pub error: Option<String>,
}

/// Request body for `POST /api/v1/sessions/:id/router`.
#[derive(Debug, Deserialize)]
pub(super) struct RouterRunRequest {
    /// The user's message to route and run.
    pub message: String,
    /// Optional explicit override — forces this brain and skips the engine.
    /// Lets the operator pin a turn without leaving Auto mode.
    pub agent: Option<String>,
}

/// `POST /api/v1/sessions/:id/router` — route a message and run the chosen
/// brain's turn.
///
/// The classification runs inline so its decision is in the 202 body (the
/// desktop renders the decision badge immediately). The chosen brain's turn
/// then runs in a supervised background task; live token deltas ride the
/// gateway broadcast bus as `oxloop.event`s and the terminal
/// `router.completed` fires when the turn ends. One active router run per
/// session — a second launch while non-terminal returns `409 Conflict`.
pub(super) async fn run_router_message(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(req): Json<RouterRunRequest>,
) -> Response {
    {
        if !state.runtime.sessions().exists(&session_id).await {
            return session_not_found(&session_id);
        }
    }
    let message = req.message.trim();
    if message.is_empty() {
        return router_error_response(
            &state,
            &session_id,
            "",
            StatusCode::BAD_REQUEST,
            "Message must not be empty",
            0,
        );
    }

    // Resolve the decision through the shared Auto-routing path — the same
    // resolver the armed (`/auto-pick-model-for-turn`) send paths use, so
    // the two surfaces cannot drift. An explicit `agent` override skips the
    // engine (manual pin, strategy "manual").
    let decision = match runtime::router::resolve_router_decision(
        &state.runtime,
        &session_id,
        message,
        req.agent.as_deref(),
    )
    .await
    {
        Ok(decision) => decision,
        Err(error) => {
            let status = match &error {
                runtime::router::RouteDecisionError::UnknownOverrideAgent(_) => {
                    StatusCode::BAD_REQUEST
                }
                runtime::router::RouteDecisionError::Engine(_) => StatusCode::INTERNAL_SERVER_ERROR,
                _ => StatusCode::CONFLICT,
            };
            return router_error_response(&state, &session_id, "", status, error.message(), 0);
        }
    };

    // Pick-and-pin: the winner becomes the session's selected agent (the
    // same key `/model` writes), so later turns run on it without another
    // router call — prefix-cache-stable until a re-route picks a different
    // model. `previous_agent` powers the cache-reset note clients render
    // when the pick changes models mid-thread.
    let previous_agent =
        match runtime::router::pin_router_decision(&state.runtime, &session_id, &decision).await {
            Ok(previous) => previous,
            Err(error) => {
                return router_error_response(
                    &state,
                    &session_id,
                    "",
                    StatusCode::INTERNAL_SERVER_ERROR,
                    error.to_string(),
                    0,
                )
            }
        };

    let router_run_id = uuid::Uuid::new_v4().to_string();
    let created_at = chrono::Utc::now();
    let message_excerpt = truncate_excerpt(message, 500);

    // Register Auto with the same host supervisor used by Chat and Swarm so
    // the one-top-level-run-per-session policy is enforced across modes.
    let supervisor_cancel = {
        let runtime = &state.runtime;
        let generation = runtime.generation();
        let ticket = shared::supervisor::RunTicket {
            run_id: router_run_id.clone(),
            session_id: Some(session_id.clone()),
            kind: shared::supervisor::RunKind::Auto,
            parent_run_id: None,
            generation_id: generation.id,
            created_at,
        };
        if let Err(error) = runtime.runs().register(ticket).await {
            return json_error(StatusCode::CONFLICT, error.to_string());
        }
        runtime.runs().cancellation_token(&router_run_id).await
    };

    // Persist the launch + decision so the run survives a restart.
    {
        let _ = state
            .runtime
            .durable_runs()
            .upsert_router_run(
                &router_run_id,
                &session_id,
                &message_excerpt,
                "running",
                Some(&decision.chosen_agent),
                Some(decision.chosen_role.as_str()),
                Some(decision.strategy),
                Some(decision.confidence as f64),
                Some(&decision.rationale),
                decision.router_tokens.map(|t| t as i64),
                Some(decision.router_latency_ms as i64),
                &created_at,
                None,
            )
            .await;
    }

    let cancel_token = supervisor_cancel.unwrap_or_else(CancellationToken::new);

    // Emit the decision as a progress event so SSE subscribers render the badge.
    emit_router_progress(&state, &session_id, &router_run_id, &decision);

    // Spawn the supervised turn. Owns clones of everything it needs so the
    // handler returns 202 immediately.
    let task_state = state.clone();
    let task_session_id = session_id.clone();
    let task_run_id = router_run_id.clone();
    let task_chosen = decision.chosen_agent.clone();
    let task_message = message.to_string();
    tokio::spawn(async move {
        run_router_supervised(
            task_state,
            task_session_id,
            task_run_id,
            task_chosen,
            task_message,
            cancel_token,
        )
        .await;
    });

    // 202 + the decision — the client shows the badge right away.
    (
        StatusCode::ACCEPTED,
        Json(serde_json::json!({
            "router_run_id": router_run_id,
            "session_id": session_id,
            "status": "running",
            "decision": decision_json(&decision),
            "pinned": true,
            "previous_agent": previous_agent,
        })),
    )
        .into_response()
}

/// Supervised chosen-brain turn. Runs `process_message` under a cancel select,
/// then finalizes the run + emits the terminal `router.completed`.
async fn run_router_supervised(
    state: TransportState,
    session_id: String,
    router_run_id: String,
    chosen_agent: String,
    user_message: String,
    cancel_token: CancellationToken,
) {
    let start = std::time::Instant::now();
    let turn = async {
        let generation = state.runtime.generation();
        let pause = state.runtime.runs().pause_signal(&router_run_id).await;
        // Live activities: broadcast the chosen brain's oxloop events on the
        // same bus the router SSE forwards, so Auto mode renders the live
        // bubble — per-token content AND reasoning deltas plus the lifecycle
        // events (run_started, tool_*, run_completed with content + reasoning).
        // The turn runs through the streaming path (per-token deltas), not the
        // coarse whole-turn emitter. The AgentActivityEvent carries the
        // session/run ids, so the router stream's session filter keeps
        // cross-session events out.
        let event_tx = state.event_tx.clone();
        let sink: runtime::agent::ActivitySink = Arc::new(move |event| {
            let message = crate::protocol::GatewayMessage::event(
                events::OXLOOP_EVENT,
                serde_json::to_value(&event).unwrap_or_else(|_| serde_json::json!({})),
            );
            // Pre-serialized on publish — see crate::event_bus. Direct send
            // rather than `state.publish_bus`: oxloop.event is excluded from
            // the channel-level replay ring, so no sequence stamp is needed.
            let _ = event_tx.send(std::sync::Arc::new(crate::event_bus::BusEvent::new(
                message,
            )));
        });
        // Grug Agents (P0): Auto-routed turns delegate like chat turns — the
        // chat swarm binding rides the launch, no router changes needed.
        let swarm = generation
            .swarm
            .for_chat_run(
                &session_id,
                &router_run_id,
                &generation.config.security,
                cancel_token.clone(),
            )
            .await;
        state
            .process_message_streaming_with_pool(
                Arc::clone(&generation.agents),
                session_id.clone(),
                &user_message,
                "api",
                None,
                Some(&chosen_agent),
                sink,
                runtime::agent::RunBindings {
                    run_id: router_run_id.clone(),
                    generation_id: generation.id,
                    cancellation: cancel_token.clone(),
                    pause,
                    approval_broker: None,
                    swarm,
                    consult: generation.consult.clone(),
                    router_probe: generation.router_probe.clone(),
                    benchmark: generation.benchmark.clone(),
                    benchmark_control: generation.benchmark_control.clone(),
                    wave_channel: None,
                    approved_command_prefixes: state
                        .runtime
                        .approvals()
                        .session_grants(&session_id),
                    approval_policy_override: None,
                    sandbox_read_only: false,
                },
                runtime::agent::AgentSeat::Profile,
            )
            .await
    };
    let outcome = tokio::select! {
        biased;
        () = cancel_token.cancelled() => {
            let duration_ms = start.elapsed().as_millis() as u64;
            tracing::info!(session = %session_id, %router_run_id, duration_ms, "router run cancelled");
            finalize_router_run(
                &state, &session_id, &router_run_id,
                RouterRunResult {
                    status: RouterRunStatus::Cancelled,
                    content: String::new(),
                    agent: Some(chosen_agent),
                    run_tokens: None,
                    duration_ms,
                    error: Some("Auto run cancelled by the operator".to_string()),
                },
            ).await;
            finish_router_supervisor(&state, &router_run_id, shared::supervisor::RunStatus::Cancelled).await;
            return;
        }
        result = turn => result,
    };

    let duration_ms = start.elapsed().as_millis() as u64;
    match outcome {
        Ok((agent_name, response)) => {
            let agent_status = state
                .session_service()
                .get_run(&router_run_id)
                .await
                .ok()
                .flatten()
                .map(|run| run.status);
            let (router_status, supervisor_status, status_error) =
                map_agent_run_status(agent_status.as_deref(), &response.content);
            if router_status != RouterRunStatus::Completed {
                let error = status_error
                    .unwrap_or_else(|| "Chosen brain did not complete successfully".to_string());
                tracing::warn!(
                    session = %session_id,
                    %router_run_id,
                    status = ?agent_status,
                    %error,
                    "router chosen-brain turn ended without completion"
                );
                finalize_router_run(
                    &state,
                    &session_id,
                    &router_run_id,
                    RouterRunResult {
                        status: router_status,
                        content: response.content,
                        agent: agent_name,
                        run_tokens: response.tokens_used.map(|t| t as u64),
                        duration_ms,
                        error: Some(error),
                    },
                )
                .await;
                finish_router_supervisor(&state, &router_run_id, supervisor_status).await;
                return;
            }
            tracing::info!(
                session = %session_id, %router_run_id,
                agent = ?agent_name, duration_ms,
                tokens = ?response.tokens_used,
                "router run completed"
            );
            finalize_router_run(
                &state,
                &session_id,
                &router_run_id,
                RouterRunResult {
                    status: RouterRunStatus::Completed,
                    content: response.content,
                    agent: agent_name,
                    run_tokens: response.tokens_used.map(|t| t as u64),
                    duration_ms,
                    error: None,
                },
            )
            .await;
            finish_router_supervisor(
                &state,
                &router_run_id,
                shared::supervisor::RunStatus::Completed,
            )
            .await;
        }
        Err(error) => {
            let error = error.to_string();
            tracing::warn!(session = %session_id, %router_run_id, %error, "router run failed");
            finalize_router_run(
                &state,
                &session_id,
                &router_run_id,
                RouterRunResult {
                    status: RouterRunStatus::Failed,
                    content: String::new(),
                    agent: Some(chosen_agent),
                    run_tokens: None,
                    duration_ms,
                    error: Some(error),
                },
            )
            .await;
            finish_router_supervisor(
                &state,
                &router_run_id,
                shared::supervisor::RunStatus::Failed,
            )
            .await;
        }
    }
}

async fn finish_router_supervisor(
    state: &TransportState,
    run_id: &str,
    status: shared::supervisor::RunStatus,
) {
    let _ = state.runtime.runs().transition(run_id, status).await;
    let _ = state.runtime.runs().remove(run_id).await;
}

/// Stamp the run terminal, persist the result, emit `router.completed`.
async fn finalize_router_run(
    state: &TransportState,
    session_id: &str,
    router_run_id: &str,
    result: RouterRunResult,
) {
    let status = result.status;
    let run_tokens = result.run_tokens;
    let duration_ms = result.duration_ms;
    let error = result.error.clone();

    {
        let _ = state
            .runtime
            .durable_runs()
            .update_router_run_status(
                router_run_id,
                status.as_str(),
                Some(&chrono::Utc::now()),
                run_tokens.map(|t| t as i64),
                Some(duration_ms as i64),
                error.as_deref(),
            )
            .await;
    }
    emit_router_terminal(
        state,
        session_id,
        router_run_id,
        status.as_str(),
        run_tokens,
        duration_ms,
        error.as_deref(),
    );
}

fn router_error_response(
    state: &TransportState,
    session_id: &str,
    router_run_id: &str,
    status: StatusCode,
    error: impl Into<String>,
    duration_ms: u64,
) -> Response {
    let error = error.into();
    emit_router_terminal(
        state,
        session_id,
        router_run_id,
        "failed",
        None,
        duration_ms,
        Some(&error),
    );
    json_error(status, error)
}

fn emit_router_progress(
    state: &TransportState,
    session_id: &str,
    router_run_id: &str,
    decision: &shared::brain_router::RouterDecision,
) {
    let _ = state.runtime.events().emit(shared::events::RuntimeEvent {
        sequence: 0,
        occurred_at: chrono::Utc::now(),
        session_id: Some(session_id.to_string()),
        run_id: Some(router_run_id.to_string()),
        payload: shared::events::RuntimeEventPayload::RouterDecision(decision.clone()),
    });
}

fn emit_router_terminal(
    state: &TransportState,
    session_id: &str,
    router_run_id: &str,
    status: &str,
    run_tokens: Option<u64>,
    duration_ms: u64,
    error: Option<&str>,
) {
    let _ = state.runtime.events().emit(shared::events::RuntimeEvent {
        sequence: 0,
        occurred_at: chrono::Utc::now(),
        session_id: Some(session_id.to_string()),
        run_id: Some(router_run_id.to_string()),
        payload: shared::events::RuntimeEventPayload::RunTerminal(shared::events::RunTerminal {
            run_id: router_run_id.to_string(),
            kind: "router".to_string(),
            status: status.to_string(),
            tokens_used: run_tokens,
            duration_ms,
            error: error.map(ToString::to_string),
        }),
    });
}

/// Serialize a `RouterDecision` to its wire shape. Shared by the 202 response,
/// the progress event, and the snapshot so they always agree.
pub(super) fn decision_json(decision: &shared::brain_router::RouterDecision) -> serde_json::Value {
    serde_json::json!({
        "chosen_agent": decision.chosen_agent,
        "chosen_role": decision.chosen_role.as_str(),
        "strategy": decision.strategy,
        "confidence": decision.confidence,
        "rationale": decision.rationale,
        "router_tokens": decision.router_tokens,
        "router_latency_ms": decision.router_latency_ms,
    })
}

/// `GET /api/v1/sessions/:id/router/runs/:run_id/events` — SSE stream of the
/// router decision + the live oxloop token deltas + the terminal
/// `router.completed` for one run. Mirrors `swarm_run_events_stream`.
pub(super) async fn router_run_events_stream(
    State(state): State<TransportState>,
    Path((session_id, run_id)): Path<(String, String)>,
) -> Response {
    use axum::response::sse::{Event, KeepAlive, Sse};
    use std::convert::Infallible;
    use tokio_stream::wrappers::ReceiverStream;

    if !state.runtime.sessions().exists(&session_id).await {
        return session_not_found(&session_id);
    }
    {
        match state.runtime.durable_runs().router_run(&run_id).await {
            Ok(Some(row)) if row.session_id == session_id => {}
            Ok(_) => return json_not_found("Router run", &run_id),
            Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
        }
    }

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(64);

    let event_tx = state.event_tx.clone();
    let mut rx_bus = event_tx.subscribe();
    let run_id_for_task = run_id.clone();
    let session_id_for_task = session_id.clone();
    tokio::spawn(async move {
        loop {
            match rx_bus.recv().await {
                Ok(message) => {
                    // Forward router events for this run (terminal closes the
                    // stream) AND oxloop token deltas for this session (the
                    // chosen brain's streamed answer). One-active-run-per-
                    // session is enforced, so a session's oxloop events during
                    // a router run belong to that run.
                    let (forward, terminal) = match classify_for_router_stream(
                        &message.message,
                        &run_id_for_task,
                        &session_id_for_task,
                    ) {
                        Some((f, t)) => (f, t),
                        None => continue,
                    };
                    if !forward {
                        continue;
                    }
                    let name = message.event().name.as_str();
                    // Pre-serialized by the publisher — see crate::event_bus.
                    let sse_event = Event::default().event(name).data(&message.data_json);
                    if tx.send(Ok(sse_event)).await.is_err() {
                        break;
                    }
                    if terminal {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
        drop(tx);
    });

    let stream = ReceiverStream::new(rx);
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

/// Classify a bus event for the router run stream: returns
/// `(should_forward, is_terminal)`. Router events (progress/completed) are
/// filtered by run id; oxloop token events are filtered by session id (the
/// chosen brain's streamed answer belongs to this run).
fn classify_for_router_stream(
    message: &crate::protocol::GatewayMessage,
    router_run_id: &str,
    session_id: &str,
) -> Option<(bool, bool)> {
    let crate::protocol::GatewayMessage::Event(event) = message;
    let name = event.name.as_str();
    if name == events::ROUTER_PROGRESS || name == events::ROUTER_COMPLETED {
        let event_run = event
            .data
            .get("router_run_id")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if event_run != router_run_id {
            return None;
        }
        return Some((true, name == events::ROUTER_COMPLETED));
    }
    if name == events::OXLOOP_EVENT {
        let event_session = event
            .data
            .get("session_id")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        return Some((event_session == session_id, false));
    }
    None
}

/// `GET /api/v1/sessions/:id/router/runs` — list persisted router runs.
pub(super) async fn list_router_runs(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    match state
        .runtime
        .durable_runs()
        .router_runs_for_session(&session_id, 20)
        .await
    {
        Ok(rows) => json_value(serde_json::json!({
            "session_id": session_id,
            "runs": rows.iter().map(router_run_summary_json).collect::<Vec<_>>(),
        })),
        Err(error) => json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    }
}

/// `GET /api/v1/sessions/:id/router/runs/:run_id` — snapshot one router run.
/// The SQLite row is authoritative so snapshots survive gateway reloads.
/// Returned as a plain 200: the row's `error` field is DOMAIN data (why a
/// failed/cancelled run ended), not an HTTP error — routing it through
/// `json_value`'s error-key sniffing made every cancelled/failed snapshot
/// answer 400, which the client's poll treated as a transport failure and
/// never finalized (the Auto banner stayed "Running" after a cancel).
pub(super) async fn get_router_run(
    State(state): State<TransportState>,
    Path((session_id, run_id)): Path<(String, String)>,
) -> Response {
    match state.runtime.durable_runs().router_run(&run_id).await {
        Ok(Some(row)) if row.session_id == session_id => {
            (StatusCode::OK, Json(router_run_row_json(&row))).into_response()
        }
        Ok(_) => json_not_found("Router run", &run_id),
        Err(error) => json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    }
}

/// `POST /api/v1/sessions/:id/router/runs/:run_id/cancel` — cancel a router run.
pub(super) async fn cancel_router_run(
    State(state): State<TransportState>,
    Path((session_id, run_id)): Path<(String, String)>,
) -> Response {
    let row = match state.runtime.durable_runs().router_run(&run_id).await {
        Ok(Some(row)) if row.session_id == session_id => row,
        Ok(_) => return json_not_found("Router run", &run_id),
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    if router_status_is_terminal(&row.status) {
        return json_value(serde_json::json!({
            "router_run_id": run_id,
            "status": row.status,
            "already_terminal": true,
        }));
    }
    // The runtime supervisor owns the live cancellation token and cascades it
    // to any registered children. Also fan cancel into the chosen brain's
    // session so pending approvals resolve as denied.
    let _ = state.runtime.runs().cancel(&run_id, None).await;
    let agents = state.agent_pool().await;
    let _ = agents.cancel_session(&session_id).await;
    json_value(serde_json::json!({
        "router_run_id": run_id,
        "status": "cancelled",
    }))
}

fn router_status_is_terminal(status: &str) -> bool {
    matches!(status, "completed" | "failed" | "cancelled" | "interrupted")
}

fn map_agent_run_status(
    status: Option<&str>,
    final_response: &str,
) -> (
    RouterRunStatus,
    shared::supervisor::RunStatus,
    Option<String>,
) {
    match status {
        None | Some("completed") => (
            RouterRunStatus::Completed,
            shared::supervisor::RunStatus::Completed,
            None,
        ),
        Some("cancelled") => (
            RouterRunStatus::Cancelled,
            shared::supervisor::RunStatus::Cancelled,
            Some("Chosen brain cancelled the agent run".to_string()),
        ),
        Some("max_iterations") if is_reconciled_report(final_response) => (
            RouterRunStatus::Completed,
            shared::supervisor::RunStatus::Completed,
            None,
        ),
        Some(status) => (
            RouterRunStatus::Failed,
            shared::supervisor::RunStatus::Failed,
            Some(format!("Chosen brain ended with status {status}")),
        ),
    }
}

fn is_reconciled_report(final_response: &str) -> bool {
    let response = final_response.trim();
    !response.is_empty()
        && response != "I stopped after reaching the iteration limit. I need a different approach or a narrower request."
}

// ---------------------------------------------------------------------------
// Auto settings: GET/PATCH the [brain_router] config block
// ---------------------------------------------------------------------------

fn brain_router_settings_payload(config: &config::Config) -> serde_json::Value {
    let cohort_members = config
        .brain_router
        .cohort
        .members
        .iter()
        .map(|(name, member)| {
            serde_json::json!({
                "name": name,
                "priority": member.priority,
                "execution_only": member.execution_only,
            })
        })
        .collect::<Vec<_>>();
    serde_json::json!({
        "enabled": config.brain_router.enabled,
        "engine": config.brain_router.engine.as_str(),
        "router_model": config.brain_router.router_model,
        "prefer_local": config.brain_router.prefer_local,
        "max_message_chars": config.brain_router.max_message_chars,
        "cohort": {
            "label": config.brain_router.cohort.label,
            "members": cohort_members,
        },
        // The full agent roster, so the settings UI can offer every configured
        // brain for cohort membership without a second round-trip.
        "available_agents": config.multi_agent.agents.iter().map(|(name, agent)| {
            // Resolve through the connection layer so connection-backed profiles
            // report their connection's provider_type/base_url.
            let provider = agent.resolve_provider(&config.multi_agent.connections)
                .unwrap_or_else(|_| agent.provider.clone());
            serde_json::json!({
                "name": name,
                "role": match agent.role {
                    runtime::llm_providers::AgentRole::Big => "big",
                    runtime::llm_providers::AgentRole::Small => "small",
                },
                "model": provider.model,
                "provider_type": match provider.provider_type
                    .unwrap_or_else(|| runtime::llm_providers::ProviderType::from_url(&provider.base_url)) {
                    runtime::llm_providers::ProviderType::Local => "local",
                    runtime::llm_providers::ProviderType::Cloud => "cloud",
                    runtime::llm_providers::ProviderType::Hybrid => "hybrid",
                },
            })
        }).collect::<Vec<_>>(),
    })
}

pub(super) async fn get_brain_router_settings(State(state): State<TransportState>) -> Response {
    if !state.runtime.generation().config.brain_router.enabled {
        return json_feature_disabled("brain_router");
    }
    let config = match state.config_snapshot() {
        Ok(config) => config,
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    json_value(brain_router_settings_payload(&config))
}

#[derive(Debug, Deserialize)]
pub(super) struct BrainRouterSettingsRequest {
    enabled: Option<bool>,
    engine: Option<String>,
    router_model: Option<Option<String>>,
    prefer_local: Option<bool>,
    max_message_chars: Option<usize>,
    cohort_label: Option<Option<String>>,
    /// Full replacement of the cohort members. Each entry must name a
    /// configured agent (validated on save). To remove a member, omit it.
    cohort_members: Option<Vec<CohortMemberInput>>,
}

#[derive(Debug, Deserialize)]
struct CohortMemberInput {
    name: String,
    priority: Option<i32>,
    execution_only: Option<bool>,
}

pub(super) async fn update_brain_router_settings(
    State(state): State<TransportState>,
    Json(req): Json<BrainRouterSettingsRequest>,
) -> Response {
    if !state.runtime.generation().config.brain_router.enabled {
        return json_feature_disabled("brain_router");
    }
    let mut config = match state.config_snapshot() {
        Ok(config) => config,
        Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    if let Some(enabled) = req.enabled {
        config.brain_router.enabled = enabled;
    }
    if let Some(engine) = req.engine {
        config.brain_router.engine = match engine.as_str() {
            "prompt" => config::BrainRouterEngine::Prompt,
            "deterministic" => config::BrainRouterEngine::Deterministic,
            "classifier" => config::BrainRouterEngine::Classifier,
            other => {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    format!("engine must be prompt|deterministic|classifier, got '{other}'"),
                )
            }
        };
    }
    if let Some(router_model) = req.router_model {
        config.brain_router.router_model = router_model;
    }
    if let Some(prefer_local) = req.prefer_local {
        config.brain_router.prefer_local = prefer_local;
    }
    if let Some(max_chars) = req.max_message_chars {
        config.brain_router.max_message_chars = max_chars;
    }
    if let Some(label) = req.cohort_label {
        config.brain_router.cohort.label = label;
    }
    if let Some(members) = req.cohort_members {
        config.brain_router.cohort.members = members
            .into_iter()
            .map(|m| {
                (
                    m.name,
                    config::CohortMemberConfig {
                        priority: m.priority.unwrap_or(0),
                        execution_only: m.execution_only.unwrap_or(false),
                    },
                )
            })
            .collect();
    }
    if let Err(error) = state.apply_config(config.clone()).await {
        return json_error(StatusCode::BAD_REQUEST, error.to_string());
    }
    json_value(brain_router_settings_payload(&config))
}

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

/// Build the candidate roster from a config. Honors the cohort filter and
/// per-member overrides. Mirrors the construction in `wire_router_engine`.
fn truncate_excerpt(message: &str, max_chars: usize) -> String {
    if message.chars().count() <= max_chars {
        return message.to_string();
    }
    let mut end = max_chars;
    let bytes = message.as_bytes();
    while end > 0 && !message.is_char_boundary(bytes[..end].len()) {
        end -= 1;
    }
    format!("{}…", &message[..end])
}

fn router_run_summary_json(row: &runtime::memory::sqlite::RouterRunRow) -> serde_json::Value {
    serde_json::json!({
        "router_run_id": row.run_id,
        "session_id": row.session_id,
        "message_excerpt": row.message_excerpt,
        "status": row.status,
        "chosen_agent": row.chosen_agent,
        "chosen_role": row.chosen_role,
        "strategy": row.strategy,
        "confidence": row.confidence,
        "rationale": row.rationale,
        "created_at": row.created_at,
        "finished_at": row.finished_at,
        "error": row.error,
    })
}

fn router_run_row_json(row: &runtime::memory::sqlite::RouterRunRow) -> serde_json::Value {
    serde_json::json!({
        "router_run_id": row.run_id,
        "session_id": row.session_id,
        "message_excerpt": row.message_excerpt,
        "status": row.status,
        "decision": {
            "chosen_agent": row.chosen_agent,
            "chosen_role": row.chosen_role,
            "strategy": row.strategy,
            "confidence": row.confidence,
            "rationale": row.rationale,
            "router_tokens": row.router_tokens,
            "router_latency_ms": row.router_latency_ms,
        },
        "run_tokens": row.run_tokens,
        "run_latency_ms": row.run_latency_ms,
        "created_at": row.created_at,
        "finished_at": row.finished_at,
        "error": row.error,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_matches_router_events_by_run_and_oxloop_by_session() {
        // Router progress for this run → forward, not terminal.
        let progress = crate::protocol::GatewayMessage::event(
            events::ROUTER_PROGRESS,
            serde_json::json!({"router_run_id": "r1"}),
        );
        assert_eq!(
            classify_for_router_stream(&progress, "r1", "s1"),
            Some((true, false))
        );
        // Wrong run id → drop.
        assert_eq!(classify_for_router_stream(&progress, "other", "s1"), None);

        // Router completed for this run → forward, terminal.
        let completed = crate::protocol::GatewayMessage::event(
            events::ROUTER_COMPLETED,
            serde_json::json!({"router_run_id": "r1"}),
        );
        assert_eq!(
            classify_for_router_stream(&completed, "r1", "s1"),
            Some((true, true))
        );

        // Oxloop token delta for this session → forward, not terminal.
        let oxloop_evt = crate::protocol::GatewayMessage::event(
            events::OXLOOP_EVENT,
            serde_json::json!({"session_id": "s1"}),
        );
        assert_eq!(
            classify_for_router_stream(&oxloop_evt, "r1", "s1"),
            Some((true, false))
        );
        // Oxloop for a different session → drop.
        assert_eq!(
            classify_for_router_stream(&oxloop_evt, "r1", "s2"),
            Some((false, false))
        );

        // Unrelated event name → drop.
        let other = crate::protocol::GatewayMessage::event("other.event", serde_json::json!({}));
        assert_eq!(classify_for_router_stream(&other, "r1", "s1"), None);
    }

    #[test]
    fn truncate_excerpt_cuts_on_char_boundary() {
        let msg = "aé".repeat(300);
        let cut = truncate_excerpt(&msg, 100);
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn map_agent_run_status_preserves_iteration_exhaustion() {
        let (router_status, supervisor_status, error) = map_agent_run_status(
            Some("max_iterations"),
            "I stopped after reaching the iteration limit. I need a different approach or a narrower request.",
        );
        assert_eq!(router_status, RouterRunStatus::Failed);
        assert_eq!(supervisor_status, shared::supervisor::RunStatus::Failed);
        assert_eq!(
            error.as_deref(),
            Some("Chosen brain ended with status max_iterations")
        );
    }

    #[test]
    fn map_agent_run_status_accepts_reconciled_iteration_limit() {
        let (router_status, supervisor_status, error) = map_agent_run_status(
            Some("max_iterations"),
            "Implemented the change and verified it.",
        );
        assert_eq!(router_status, RouterRunStatus::Completed);
        assert_eq!(supervisor_status, shared::supervisor::RunStatus::Completed);
        assert_eq!(error, None);
    }
}
