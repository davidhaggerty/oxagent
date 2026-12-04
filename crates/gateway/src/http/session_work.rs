//! The session work-state surface: todos, work state, briefing, context breakdown,
//! operator compaction, stats, consults, checklist/tasks, guidance, schedules,
//! inbox curation, and the session worker tick.

use super::briefing::{build_session_briefing_from_app, prerun_session_briefing};
use super::json_error_message;
use super::json_feature_disabled;
use super::json_response;
use super::json_value;
use super::schedule::next_scheduled_time;
use super::schedule::validate_schedule_expression;
use super::session_api::{session_metadata_for_route, session_not_found};
use super::TransportState;
use axum::extract::Path;
use axum::extract::Query;
use axum::extract::State;
use axum::response::Response;
use axum::Json;
use chrono::Utc;
use runtime::memory::ChecklistItem;
use runtime::memory::SessionGuidance;
use runtime::memory::SessionWorkState;
use runtime::memory::WorkerStatus;
use runtime::memory::{InboxItem, ScheduledTask, ScheduledTaskDelivery};
use shared::api::RunSessionRequest;
use shared::types::session_todos;
use shared::types::InboxStatus;
use shared::types::SESSION_TODOS_KEY;

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct SessionTaskRequest {
    title: String,
    details: Option<String>,
    guidance_ids: Option<Vec<String>>,
    auto_run: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct SessionGuidanceRequest {
    name: String,
    guidance: String,
    tags: Option<Vec<String>>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct SessionScheduleRequest {
    title: String,
    #[serde(alias = "details")]
    prompt: String,
    #[serde(alias = "cron")]
    schedule: String,
    delivery: Option<ScheduledTaskDelivery>,
    guidance_ids: Option<Vec<String>>,
    enabled: Option<bool>,
    auto_run: Option<bool>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct UpdateSessionScheduleRequest {
    title: Option<String>,
    #[serde(default, alias = "details")]
    prompt: Option<String>,
    #[serde(default, alias = "cron")]
    schedule: Option<String>,
    delivery: Option<ScheduledTaskDelivery>,
    guidance_ids: Option<Vec<String>>,
    enabled: Option<bool>,
    auto_run: Option<bool>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct ContextQuery {
    message: Option<String>,
}

#[derive(Debug, Serialize)]
struct SessionSchedulesResponse {
    session_id: String,
    schedules: Vec<ScheduledTask>,
}

#[derive(Debug, Serialize)]
struct SessionScheduleResponse {
    session_id: String,
    schedule: ScheduledTask,
    schedules: Vec<ScheduledTask>,
}

#[derive(Debug, Serialize)]
struct DeleteSessionScheduleResponse {
    session_id: String,
    schedule_id: String,
    deleted: bool,
    schedules: Vec<ScheduledTask>,
}

#[derive(Debug, Serialize)]
struct DeleteInboxItemResponse {
    session_id: String,
    item_id: String,
    deleted: bool,
    inbox: Vec<InboxItem>,
}

#[derive(Debug, Serialize)]
struct RetryInboxItemResponse {
    session_id: String,
    item_id: String,
    requeued: bool,
    inbox: Vec<InboxItem>,
}

use serde::{Deserialize, Serialize};
// ---- shared validation helpers (their only callers live below) ----

fn validate_guidance_ids(work: &SessionWorkState, guidance_ids: &[String]) -> Option<Vec<String>> {
    let missing = guidance_ids
        .iter()
        .filter(|guidance_id| !work.guidance.iter().any(|entry| &entry.id == *guidance_id))
        .cloned()
        .collect::<Vec<_>>();
    if missing.is_empty() {
        None
    } else {
        Some(missing)
    }
}

fn validate_schedule_request_fields(
    title: &str,
    prompt: &str,
    schedule: &str,
) -> Result<(String, String, String), String> {
    let title = title.trim();
    if title.is_empty() {
        return Err("Schedule title cannot be empty".to_string());
    }

    let prompt = prompt.trim();
    if prompt.is_empty() {
        return Err("Schedule prompt cannot be empty".to_string());
    }

    let schedule = schedule.trim();
    if schedule.is_empty() {
        return Err("Schedule expression cannot be empty".to_string());
    }

    if let Err(error) = validate_schedule_expression(schedule) {
        return Err(error.to_string());
    }

    Ok((title.to_string(), prompt.to_string(), schedule.to_string()))
}

/// The agent-maintained todo list (`oxagent.todos`), read-only. The `todo` tool
/// writes the full list each call; the session brief re-injects it every turn
/// so the model sees its own progress. This endpoint lets a UI render the live
/// plan on cold load (before any streaming activity arrives); during a run the
/// `todos_updated` activity carries incremental updates. Read-only — todos are
/// agent-owned. To steer, set the [`objective`](update_session_objective)
/// instead. Returns an empty list (not 404) when no todos are set, mirroring
/// `session_todos()`'s graceful-empty contract.
pub(super) async fn get_session_todos(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let metadata = match session_metadata_for_route(&state, &session_id).await {
        Ok(metadata) => metadata,
        Err(response) => return response,
    };
    let todos = metadata.map_or_else(Vec::new, |meta| session_todos(&meta));
    json_value(serde_json::json!({
        "session_id": session_id,
        "todos": todos,
        "metadata_key": SESSION_TODOS_KEY,
    }))
}

pub(super) async fn get_session_work(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let sessions = state.runtime.sessions();
    if sessions.metadata(&session_id).await.is_none()
        && sessions.history(&session_id).await.is_empty()
    {
        return json_value(serde_json::json!({
            "error": format!("Session '{}' not found", session_id)
        }));
    }

    json_value(serde_json::json!({
        "session_id": session_id,
        "work": sessions.work_state(&session_id).await.unwrap_or_default(),
    }))
}

pub(super) async fn get_session_briefing(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let sessions = state.runtime.sessions();
    if sessions.metadata(&session_id).await.is_none()
        && sessions.history(&session_id).await.is_empty()
        && sessions.work_state(&session_id).await.is_none()
    {
        return json_value(serde_json::json!({
            "error": format!("Session '{}' not found", session_id)
        }));
    }

    // A session that never ran gets a pre-run mission brief whose
    // body is the live workspace-context preview — the operator can preview
    // AGENTS.md pickup before messaging — and every payload carries the
    // preview alongside the briefing.
    let workspace_context = sessions.workspace_context(&session_id).await;
    let briefing = match build_session_briefing_from_app(&state, &session_id).await {
        Some(briefing) => briefing,
        None => prerun_session_briefing(&session_id, workspace_context.as_ref()),
    };
    json_value(serde_json::json!({
        "session_id": session_id,
        "briefing": briefing,
        "workspace_context": workspace_context
            .map(|preview| serde_json::to_value(preview).unwrap_or(serde_json::Value::Null))
            .unwrap_or(serde_json::Value::Null),
    }))
}

pub(super) async fn get_session_context(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Query(query): Query<ContextQuery>,
) -> Response {
    let sessions = state.runtime.sessions();
    if sessions.metadata(&session_id).await.is_none()
        && sessions.history(&session_id).await.is_empty()
        && sessions.work_state(&session_id).await.is_none()
    {
        return json_value(serde_json::json!({
            "error": format!("Session '{}' not found", session_id)
        }));
    }
    let message = query.message.unwrap_or_default();
    // The compaction truth every context surface reads, on the one session-
    // scoped read they already share: whether a compaction is in flight right
    // now, and when this session last landed one. `last` comes from the pinned
    // `oxagent.compaction` cursor, which every entry point writes — so the
    // board's rows, the header meter, the Context window, and a paired phone
    // read one answer instead of each keeping a private optimistic flag. The
    // summary text is deliberately omitted: it can be large, and no surface
    // renders it here.
    let compaction = serde_json::json!({
        "in_flight": runtime::compaction_in_flight(&state.runtime, &session_id),
        "last": sessions
            .metadata(&session_id)
            .await
            .and_then(|meta| {
                meta.metadata
                    .get(shared::types::SESSION_COMPACTION_KEY)
                    .cloned()
            })
            .and_then(|value| {
                serde_json::from_value::<shared::types::CompactionCursor>(value).ok()
            })
            .map(|cursor| {
                serde_json::json!({
                    "compacted_at": cursor.compacted_at,
                    "summarized_up_to": cursor.summarized_up_to,
                    "window": cursor.window,
                })
            }),
    });
    match state
        .inspect_context_for_session(&session_id, &message, None)
        .await
    {
        Ok((agent_name, context)) => json_value(serde_json::json!({
            "session_id": session_id,
            "message": message,
            "agent": agent_name,
            "context": context,
            "compaction": compaction,
        })),
        Err(error) => json_error_message(error),
    }
}

/// `POST /api/v1/sessions/:id/compact` — operator-triggered context
/// compaction. Estimates the current prompt pressure (before), computes a
/// summary of the older message prefix + a protected recent window, pins the
/// result into session metadata (`oxagent.compaction`) so the next run honors
/// it instead of recomputing from the full history, and returns before/after
/// token + pressure numbers.
///
/// Summary strategy follows `[agent.loop] compaction_strategy` (default `llm`):
/// an LLM-generated semantic recap, the cheaper `preview` one-line digest, or
/// `archive` — the older prefix written verbatim into the session workspace's
/// `.oxagent/compaction/` with a pointer-plus-digest summary riding in context.
/// The LLM path is a one-shot provider call bounded by the agent's manual
/// summarization timeout and falls back to the preview digest on any provider
/// error or timeout, so this never errors into the run path. The archive path
/// is filesystem-only and degrades to the digest the same way. Because the LLM
/// call can take several seconds, the Tauri proxy grants `/compact` the
/// long-running (660s) timeout — see `request_timeout` in the desktop shell.
///
/// The pinned cursor is the behavior-changing half: the agent's `build_context`
/// reads it back and serves the windowed+summarized context directly, so this
/// actually reduces the next turn's token pressure (unlike the auto path's
/// audit-only `AgentCompressedSummaryRecord`). If the user adds turns after
/// compacting, the cursor goes stale and `build_context` falls through to live
/// recomputation — it can never corrupt context.
pub(super) async fn compact_session(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    // 404 check.
    if session_metadata_for_route(&state, &session_id)
        .await
        .is_err()
    {
        return session_not_found(&session_id);
    }

    // The transport-neutral compaction core (shared with the `/compact`
    // slash command): window the recent messages, summarize the older prefix
    // with the configured strategy, and pin the durable checkpoint.
    let outcome = match runtime::compact_session(&state.runtime, &session_id).await {
        Ok(outcome) => outcome,
        Err(error) => return json_error_message(error),
    };
    // Session-resolved denominators off the same ContextUsageReport the meter
    // reads (per-profile override → model catalog → global default). The
    // global `[agent.loop]` default made a profile-overridden session report
    // before-pressure 4.007 against a 16k window it didn't run (e2e audit
    // F-E2E-2 residual).
    let budget = outcome.budget_tokens.max(1);
    let before_pressure = outcome.before_tokens as f32 / budget as f32;
    let after_pressure = outcome.after_tokens as f32 / budget as f32;

    json_value(serde_json::json!({
        "session_id": session_id,
        "agent": outcome.agent,
        // The exact text of the durable receipt row the compaction left in the
        // transcript, so a client's toast and the thread's record agree
        // word-for-word instead of each formatting the numbers itself.
        "receipt": runtime::receipt_text(&outcome),
        "strategy": match outcome.strategy {
            config::CompactionStrategy::Llm => "llm",
            config::CompactionStrategy::Preview => "preview",
            config::CompactionStrategy::Archive => "archive",
        },
        "context_window_tokens": outcome.context_window_tokens,
        "budget_tokens": outcome.budget_tokens,
        "before": {
            "estimated_tokens": outcome.before_tokens,
            "pressure": before_pressure,
        },
        "after": {
            "estimated_tokens": outcome.after_tokens,
            "pressure": after_pressure,
        },
        "window_messages": outcome.window_messages,
        "summarized_messages": outcome.summarized_messages,
        "summary_chars": outcome.summary_chars,
        "checkpoint_id": outcome.checkpoint_id,
        "checkpointed": true,
        "files_read": outcome.read_files,
        "files_modified": outcome.modified_files,
    }))
}

/// `GET /api/v1/sessions/:id/stats` — cumulative session usage: run count,
/// prompt/completion token totals, decode throughput (with the coverage
/// counts behind it), tool-call
/// count, and per-model / per-status breakdowns over the session's persisted
/// `agent_runs`. Pure DB aggregation — no LLM call. Shares the reduction with
/// the `/stats` slash command via `runtime::session_stats`.
///
/// Returns `200 {stats}` when the session has runs, `200 {stats: null}` when
/// it has none (so the client can render an empty surface), and `404` when the
/// session does not exist.
pub(super) async fn get_session_stats(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    if !state.runtime.generation().config.features.session_stats {
        return json_feature_disabled("session_stats");
    }
    if session_metadata_for_route(&state, &session_id)
        .await
        .is_err()
    {
        return session_not_found(&session_id);
    }
    match runtime::session_stats(&state.runtime, &session_id).await {
        Ok(stats) => json_value(serde_json::json!({
            "session_id": session_id,
            "stats": stats,
        })),
        Err(error) => json_error_message(error),
    }
}

/// `GET /api/v1/sessions/:id/consults` — the consult read-projection: every
/// Big-Brain consult this (Small Brain's) session has had, newest first, with
/// the live supervisor status overlaid while a consult is still running.
/// Shares the projection with the CLI's `sessions consults` and the
/// `/consult` slash read via `runtime::consults::list_session_consults` —
/// pure read, no LLM call.
///
/// Returns `200 {session_id, consults: [...]}` (empty list when the session
/// has never consulted) and `404` when the session does not exist.
pub(super) async fn get_session_consults(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    if !state.runtime.generation().config.consult.enabled {
        return json_feature_disabled("consult");
    }
    if session_metadata_for_route(&state, &session_id)
        .await
        .is_err()
    {
        return session_not_found(&session_id);
    }
    match runtime::consults::list_session_consults(&state.runtime, &session_id).await {
        Ok(projection) => {
            // R32: `turn_budget` rides `skip_serializing_if = "Option::is_none"`
            // on the DTO — None means "nothing to report" (uncapped, no active
            // turn, or not yet charged) and must be ABSENT from the wire, not
            // an explicit null. Extracting the field through `json!` would
            // erase the skip (the macro converts None to Value::Null into a
            // fresh map), so the key is inserted only when Some.
            let mut body = serde_json::json!({
                "session_id": session_id,
                "consults": projection.consults,
            });
            if let Some(budget) = projection.turn_budget {
                body["turn_budget"] =
                    serde_json::to_value(budget).unwrap_or(serde_json::Value::Null);
            }
            json_value(body)
        }
        Err(error) => json_error_message(error),
    }
}

pub(super) async fn get_session_checklist(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    // Same shape as the guidance read: a fresh session has no checklist yet —
    // empty is a valid state, not a 400 (R22 family).
    let sessions = state.runtime.sessions();
    if !sessions.exists(&session_id).await {
        return session_not_found(&session_id);
    }
    let work = sessions.work_state(&session_id).await.unwrap_or_default();

    json_value(serde_json::json!({
        "session_id": session_id,
        "goal": work.goal,
        "checklist": work.checklist,
        "worker": work.worker,
    }))
}

pub(super) async fn get_session_tasks(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    get_session_checklist(State(state), Path(session_id)).await
}

pub(super) async fn add_session_task(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(req): Json<SessionTaskRequest>,
) -> Response {
    let title = req.title.trim();
    if title.is_empty() {
        return json_value(serde_json::json!({ "error": "Task title cannot be empty" }));
    }

    let guidance_ids = req.guidance_ids.unwrap_or_default();
    let sessions = state.runtime.sessions();
    if !sessions.exists(&session_id).await {
        return session_not_found(&session_id);
    }
    let work = sessions.work_state(&session_id).await.unwrap_or_default();
    if let Some(missing) = validate_guidance_ids(&work, &guidance_ids) {
        return json_value(serde_json::json!({
            "error": format!("Unknown guidance id(s): {}", missing.join(", "))
        }));
    }

    let task = ChecklistItem::pending_with_guidance(title, req.details.clone(), guidance_ids);
    let updated = {
        let sessions = state.runtime.sessions();
        if !sessions.exists(&session_id).await {
            return session_not_found(&session_id);
        }
        sessions
            .update_work_state(&session_id, |work_state| {
                work_state.checklist.push(task.clone());
                if let Some(auto_run) = req.auto_run {
                    work_state.worker.auto_run = auto_run;
                }
                if work_state.worker.auto_run || req.auto_run == Some(true) {
                    // An explicit arm is a resume.
                    work_state.worker.paused = false;
                    work_state.worker.run_requested = true;
                }
            })
            .await
    };

    match updated {
        Ok(work) => json_value(serde_json::json!({
            "session_id": session_id,
            "task": task,
            "work": work,
        })),
        Err(error) => json_error_message(error),
    }
}

pub(super) async fn get_session_guidance(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    // An absent work state is not an error — a fresh session simply has no
    // guidance yet (the schedules read below uses the same shape). Returning
    // a domain error here made `json_value` answer 400, so the desktop's
    // Guidance modal — the only surface that CREATES guidance — could never
    // open for a fresh session (R22).
    let sessions = state.runtime.sessions();
    if !sessions.exists(&session_id).await {
        return session_not_found(&session_id);
    }
    let work = sessions.work_state(&session_id).await.unwrap_or_default();

    json_value(serde_json::json!({
        "session_id": session_id,
        "guidance": work.guidance,
    }))
}

pub(super) async fn get_session_schedules(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let sessions = state.runtime.sessions();
    if !sessions.exists(&session_id).await {
        return json_value(serde_json::json!({
            "error": format!("Session '{}' not found", session_id)
        }));
    }
    let work = sessions.work_state(&session_id).await.unwrap_or_default();

    json_response(SessionSchedulesResponse {
        session_id,
        schedules: work.scheduled_tasks,
    })
}

pub(super) async fn add_session_schedule(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(req): Json<SessionScheduleRequest>,
) -> Response {
    let (title, prompt, schedule) =
        match validate_schedule_request_fields(&req.title, &req.prompt, &req.schedule) {
            Ok(fields) => fields,
            Err(error) => return json_error_message(error),
        };

    let enabled = req.enabled.unwrap_or(true);
    let guidance_ids = req.guidance_ids.unwrap_or_default();
    let next_run_at = if enabled {
        match next_scheduled_time(&schedule, Utc::now()) {
            Ok(next_run_at) => Some(next_run_at),
            Err(error) => return json_error_message(error),
        }
    } else {
        None
    };

    let sessions = state.runtime.sessions();
    if !sessions.exists(&session_id).await {
        return session_not_found(&session_id);
    }

    let mut work = sessions.work_state(&session_id).await.unwrap_or_default();
    if let Some(missing) = validate_guidance_ids(&work, &guidance_ids) {
        return json_value(serde_json::json!({
            "error": format!("Unknown guidance id(s): {}", missing.join(", "))
        }));
    }

    let mut scheduled_task = ScheduledTask::new(title, prompt, schedule, guidance_ids, next_run_at);
    scheduled_task.delivery = req.delivery.unwrap_or_default();
    scheduled_task.enabled = enabled;
    scheduled_task.updated_at = Utc::now();
    work.scheduled_tasks.push(scheduled_task.clone());
    if let Some(auto_run) = req.auto_run {
        work.worker.auto_run = auto_run;
        // Arming alongside a schedule create is an explicit resume.
        if auto_run {
            work.worker.paused = false;
        }
    }

    match sessions.set_work_state(&session_id, work.clone()).await {
        Ok(()) => json_response(SessionScheduleResponse {
            session_id,
            schedule: scheduled_task,
            schedules: work.scheduled_tasks,
        }),
        Err(error) => json_error_message(error),
    }
}

pub(super) async fn update_session_schedule(
    State(state): State<TransportState>,
    Path((session_id, schedule_id)): Path<(String, String)>,
    Json(req): Json<UpdateSessionScheduleRequest>,
) -> Response {
    let sessions = state.runtime.sessions();
    if !sessions.exists(&session_id).await {
        return json_value(serde_json::json!({
            "error": format!("Session '{}' not found", session_id)
        }));
    }
    let Some(mut work) = sessions.work_state(&session_id).await else {
        return json_value(serde_json::json!({
            "error": format!("Schedule '{}' not found", schedule_id)
        }));
    };

    let Some(index) = work
        .scheduled_tasks
        .iter()
        .position(|schedule| schedule.id == schedule_id)
    else {
        return json_value(serde_json::json!({
            "error": format!("Schedule '{}' not found", schedule_id)
        }));
    };

    let existing = work.scheduled_tasks[index].clone();
    let title = req.title.as_deref().unwrap_or(&existing.title);
    let prompt = req.prompt.as_deref().unwrap_or(&existing.prompt);
    let schedule = req.schedule.as_deref().unwrap_or(&existing.schedule);
    let (title, prompt, schedule) = match validate_schedule_request_fields(title, prompt, schedule)
    {
        Ok(fields) => fields,
        Err(error) => return json_error_message(error),
    };

    let guidance_ids = req
        .guidance_ids
        .unwrap_or_else(|| existing.guidance_ids.clone());
    if let Some(missing) = validate_guidance_ids(&work, &guidance_ids) {
        return json_value(serde_json::json!({
            "error": format!("Unknown guidance id(s): {}", missing.join(", "))
        }));
    }

    let enabled = req.enabled.unwrap_or(existing.enabled);
    let mut updated = existing.clone();
    let schedule_changed = updated.schedule != schedule;
    let enabled_changed = updated.enabled != enabled;

    updated.title = title;
    updated.prompt = prompt;
    updated.schedule = schedule;
    updated.delivery = req.delivery.unwrap_or(updated.delivery);
    updated.guidance_ids = guidance_ids;
    updated.enabled = enabled;
    updated.updated_at = Utc::now();
    if let Some(auto_run) = req.auto_run {
        work.worker.auto_run = auto_run;
        // Arming alongside a schedule create is an explicit resume.
        if auto_run {
            work.worker.paused = false;
        }
    }

    if !updated.enabled {
        updated.next_run_at = None;
    } else if schedule_changed || enabled_changed || updated.next_run_at.is_none() {
        updated.next_run_at = match next_scheduled_time(&updated.schedule, updated.updated_at) {
            Ok(next_run_at) => Some(next_run_at),
            Err(error) => return json_error_message(error),
        };
    }

    work.scheduled_tasks[index] = updated.clone();

    match sessions.set_work_state(&session_id, work.clone()).await {
        Ok(()) => json_response(SessionScheduleResponse {
            session_id,
            schedule: updated,
            schedules: work.scheduled_tasks,
        }),
        Err(error) => json_error_message(error),
    }
}

pub(super) async fn delete_session_schedule(
    State(state): State<TransportState>,
    Path((session_id, schedule_id)): Path<(String, String)>,
) -> Response {
    let sessions = state.runtime.sessions();
    if !sessions.exists(&session_id).await {
        return json_value(serde_json::json!({
            "error": format!("Session '{}' not found", session_id)
        }));
    }
    let Some(mut work) = sessions.work_state(&session_id).await else {
        return json_value(serde_json::json!({
            "error": format!("Schedule '{}' not found", schedule_id)
        }));
    };

    let previous_len = work.scheduled_tasks.len();
    work.scheduled_tasks
        .retain(|schedule| schedule.id != schedule_id);
    if work.scheduled_tasks.len() == previous_len {
        return json_value(serde_json::json!({
            "error": format!("Schedule '{}' not found", schedule_id)
        }));
    }

    match sessions.set_work_state(&session_id, work.clone()).await {
        Ok(()) => json_response(DeleteSessionScheduleResponse {
            session_id,
            schedule_id,
            deleted: true,
            schedules: work.scheduled_tasks,
        }),
        Err(error) => json_error_message(error),
    }
}

/// Dismiss an inbox item (DELETE /api/v1/sessions/:id/inbox/:item_id). The
/// Desktop Inbox modal's per-row Dismiss — the runtime consumes
/// pending items into the work brief automatically, so removing one is the
/// operator's only manual control. Mirrors `delete_session_schedule`.
pub(super) async fn delete_session_inbox(
    State(state): State<TransportState>,
    Path((session_id, item_id)): Path<(String, String)>,
) -> Response {
    let sessions = state.runtime.sessions();
    if !sessions.exists(&session_id).await {
        return json_value(serde_json::json!({
            "error": format!("Session '{}' not found", session_id)
        }));
    }
    let Some(mut work) = sessions.work_state(&session_id).await else {
        return json_value(serde_json::json!({
            "error": format!("Inbox item '{}' not found", item_id)
        }));
    };

    let previous_len = work.inbox.len();
    work.inbox.retain(|item| item.id != item_id);
    if work.inbox.len() == previous_len {
        return json_value(serde_json::json!({
            "error": format!("Inbox item '{}' not found", item_id)
        }));
    }

    match sessions.set_work_state(&session_id, work.clone()).await {
        Ok(()) => json_response(DeleteInboxItemResponse {
            session_id,
            item_id,
            deleted: true,
            inbox: work.inbox,
        }),
        Err(error) => json_error_message(error),
    }
}

/// Re-arm a parked inbox item (POST /api/v1/sessions/:id/inbox/:item_id/retry)
/// and wake the session's waiter, so the message launches on the next idle
/// window rather than waiting for the sweep's tick.
///
/// The queue parks a message whose retry budget is spent instead of dropping it
/// — this is the operator's half of that contract: the `failed` row keeps the
/// message readable, and Retry is how it comes back. Only a parked item can be
/// re-armed; re-queueing a pending one would reset a backoff the queue is
/// deliberately waiting out.
pub(super) async fn retry_session_inbox(
    State(state): State<TransportState>,
    Path((session_id, item_id)): Path<(String, String)>,
) -> Response {
    let sessions = state.runtime.sessions();
    if !sessions.exists(&session_id).await {
        return json_value(serde_json::json!({
            "error": format!("Session '{}' not found", session_id)
        }));
    }
    let Some(mut work) = sessions.work_state(&session_id).await else {
        return json_value(serde_json::json!({
            "error": format!("Inbox item '{}' not found", item_id)
        }));
    };
    let Some(item) = work.inbox.iter_mut().find(|item| item.id == item_id) else {
        return json_value(serde_json::json!({
            "error": format!("Inbox item '{}' not found", item_id)
        }));
    };
    if item.status != InboxStatus::Failed {
        return json_value(serde_json::json!({
            "error": format!(
                "Inbox item '{}' is {} — only a failed item can be retried",
                item_id,
                item.status.as_str()
            )
        }));
    }
    item.status = InboxStatus::Pending;
    item.attempts = 0;
    item.last_attempt_at = None;
    item.processed_at = None;

    match sessions.set_work_state(&session_id, work.clone()).await {
        Ok(()) => {
            // Idle sessions launch on the next 500 ms poll; a busy one keeps
            // the item queued behind the live run, exactly like a fresh Queue.
            super::messaging::spawn_followup_waiter(state.clone(), session_id.clone());
            json_response(RetryInboxItemResponse {
                session_id,
                item_id,
                requeued: true,
                inbox: work.inbox,
            })
        }
        Err(error) => json_error_message(error),
    }
}

pub(super) async fn add_session_guidance(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(req): Json<SessionGuidanceRequest>,
) -> Response {
    let name = req.name.trim();
    let guidance = req.guidance.trim();
    if name.is_empty() || guidance.is_empty() {
        return json_value(serde_json::json!({
            "error": "Guidance name and text cannot be empty"
        }));
    }

    let entry = SessionGuidance::new(name, guidance, req.tags.unwrap_or_default());
    let updated = {
        let sessions = state.runtime.sessions();
        if !sessions.exists(&session_id).await {
            return session_not_found(&session_id);
        }
        sessions
            .update_work_state(&session_id, |work_state| {
                work_state.guidance.push(entry.clone());
            })
            .await
    };

    match updated {
        Ok(work) => json_value(serde_json::json!({
            "session_id": session_id,
            "guidance_entry": entry,
            "guidance": work.guidance,
        })),
        Err(error) => json_error_message(error),
    }
}

pub(super) async fn run_session_worker(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(req): Json<RunSessionRequest>,
) -> Response {
    let updated = {
        let sessions = state.runtime.sessions();
        if !sessions.exists(&session_id).await {
            return session_not_found(&session_id);
        }
        sessions
            .update_work_state(&session_id, |work_state| {
                if let Some(auto_run) = req.auto_run {
                    work_state.worker.auto_run = auto_run;
                }
                // An explicit run demand is a resume: clear an operator stop's
                // park alongside the queued demand.
                work_state.worker.paused = false;
                work_state.worker.run_requested = true;
                if matches!(work_state.worker.status, WorkerStatus::Blocked) {
                    work_state.worker.status = WorkerStatus::Idle;
                }
            })
            .await
    };

    match updated {
        Ok(work) => json_value(serde_json::json!({
            "session_id": session_id,
            "queued": true,
            "work": work,
        })),
        Err(error) => json_error_message(error),
    }
}
