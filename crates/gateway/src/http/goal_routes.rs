//! Session-goal operator routes: the goal lifecycle behind the desktop chip
//! and the CLI (`GET`/`PATCH`/`DELETE /api/v1/sessions/:id/goal`) plus the
//! per-session progress SSE stream (`GET .../goal/progress`). Every write
//! reduces through `runtime::goal` — the same service the `/goal` slash
//! command drives — so the surfaces cannot drift.

use crate::protocol::GatewayMessage;
use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;
use shared::goal::SessionGoalPatch;
use tokio_stream::wrappers::ReceiverStream;

use super::{
    json_error_message, json_feature_disabled, json_value, session_api::session_metadata_for_route,
    session_api::session_not_found, TransportState,
};

/// `GET /api/v1/sessions/:id/goal` — row + latest verification + recent
/// events. `{"goal": null}` when the session has no goal.
pub(super) async fn get_session_goal(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    if let Err(response) = ensure_session(&state, &session_id).await {
        return response;
    }
    match runtime::goal::goal_state(&state.runtime, &session_id).await {
        Ok(Some(view)) => json_value(serde_json::to_value(&view).unwrap_or_else(|_| json!({}))),
        Ok(None) => json_value(json!({ "session_id": session_id, "goal": null })),
        Err(error) => json_error_message(error),
    }
}

/// `PATCH /api/v1/sessions/:id/goal` — body `{objective?, status?,
/// token_budget?, title?, note?}`. Validated transitions; an objective change
/// is a full replace (usage/iteration reset) that also writes the metadata
/// mirror. The response is the goal row plus the patch's effect contract:
/// `changed` (an identity patch answers `false` — the client must not toast
/// "Goal resumed" for a no-op) and `granted_iterations` (the window an
/// operator resume bought).
pub(super) async fn patch_session_goal(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(patch): Json<SessionGoalPatch>,
) -> Response {
    if !state.runtime.generation().config.goal.enabled {
        return json_feature_disabled("goal");
    }
    if let Err(response) = ensure_session(&state, &session_id).await {
        return response;
    }
    match runtime::goal::patch_goal(&state.runtime, &session_id, patch).await {
        Ok(outcome) => json_value(serde_json::to_value(&outcome).unwrap_or_else(|_| json!({}))),
        Err(error) => json_error_message(error),
    }
}

/// `DELETE /api/v1/sessions/:id/goal` — clear (row removed, objective
/// unpinned; change log keeps the audit trail).
pub(super) async fn delete_session_goal(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    if !state.runtime.generation().config.goal.enabled {
        return json_feature_disabled("goal");
    }
    if let Err(response) = ensure_session(&state, &session_id).await {
        return response;
    }
    match runtime::goal::clear_goal(&state.runtime, &session_id).await {
        Ok(_) => json_value(json!({ "session_id": session_id, "cleared": true })),
        Err(error) => json_error_message(error),
    }
}

/// `POST /api/v1/sessions/:id/goal/verify` — Retry verification: clear the
/// verifier outage streak and wake the drain, which re-verifies the last
/// terminal run *before* spending a turn. A parked goal resumes through the
/// same path (preflight included); an already-complete goal answers 200 with
/// the row unchanged.
pub(super) async fn retry_session_goal_verification(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    if !state.runtime.generation().config.goal.enabled {
        return json_feature_disabled("goal");
    }
    if let Err(response) = ensure_session(&state, &session_id).await {
        return response;
    }
    match runtime::goal::retry_verification(&state.runtime, &session_id).await {
        Ok(Some(goal)) => json_value(serde_json::to_value(&goal).unwrap_or_else(|_| json!({}))),
        Ok(None) => json_error_message(format!(
            "session {session_id} has no goal to verify — set one with `/goal <text>`"
        )),
        Err(error) => json_error_message(error),
    }
}

/// `GET /api/v1/sessions/:id/goal/progress` — the per-session SSE stream for
/// goal events (`goal.progress` / `goal.status_changed` / `goal.completed` /
/// `goal.blocked`), the swarm-progress pattern. `goal.completed` closes the
/// stream; the rest flow until the client disconnects.
pub(super) async fn goal_progress_stream(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    if !state.runtime.sessions().exists(&session_id).await {
        return session_not_found(&session_id);
    }
    let (tx, rx) = tokio::sync::mpsc::channel::<
        Result<axum::response::sse::Event, std::convert::Infallible>,
    >(64);
    let mut bus = state.event_tx.subscribe();
    let session = session_id.clone();
    tokio::spawn(async move {
        loop {
            // Lagged (the shared ring wrapped while this subscriber was
            // slow) must not end the stream: skipped events are lost, but
            // the connection stays live and everything after still flows —
            // a dropped token delta self-heals from the persisted transcript
            // at finalize, a dead stream does not.
            let message = match bus.recv().await {
                Ok(message) => message,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                    tracing::warn!(skipped, session_id = %session, "event stream lagged; skipped events lost, stream continues");
                    continue;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            };
            let Some(terminal) = goal_event_for_session(&message.message, &session) else {
                continue;
            };
            let event = message.event();
            // Pre-serialized by the publisher — see crate::event_bus.
            if tx
                .send(Ok(axum::response::sse::Event::default()
                    .event(event.name.as_str())
                    .data(&message.data_json)))
                .await
                .is_err()
            {
                break;
            }
            if terminal {
                break;
            }
        }
    });
    axum::response::Sse::new(ReceiverStream::new(rx))
        .keep_alive(axum::response::sse::KeepAlive::default())
        .into_response()
}

/// Filter + terminality for the goal stream. Only the verified-complete frame
/// ends the stream; pause/resume/progress/blocked flow indefinitely.
fn goal_event_for_session(message: &GatewayMessage, session_id: &str) -> Option<bool> {
    let GatewayMessage::Event(event) = message;
    let name = event.name.as_str();
    if name != crate::protocol::events::GOAL_PROGRESS
        && name != crate::protocol::events::GOAL_STATUS_CHANGED
        && name != crate::protocol::events::GOAL_COMPLETED
        && name != crate::protocol::events::GOAL_BLOCKED
    {
        return None;
    }
    let event_session = event
        .data
        .get("session_id")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    (event_session == session_id).then_some(name == crate::protocol::events::GOAL_COMPLETED)
}

/// 404 on a missing session — the goal routes never auto-create (the slash
/// command's lazy path owns that).
#[allow(clippy::result_large_err)]
async fn ensure_session(state: &TransportState, session_id: &str) -> Result<(), Response> {
    match session_metadata_for_route(state, session_id).await {
        Ok(_) => Ok(()),
        Err(response) => {
            if response.status() == axum::http::StatusCode::NOT_FOUND {
                Err(session_not_found(session_id))
            } else {
                Err(response)
            }
        }
    }
}
