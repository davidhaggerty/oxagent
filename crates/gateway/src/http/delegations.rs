//! The delegation read: one session's child sessions (swarm wave seats,
//! consults, `grug_agent` subagents) as durable rows.
//!
//! The desktop's Delegation window renders LIVE child activity off the run's
//! own stream. This route is the other half of that surface: what a reloaded
//! thread, a dismissed strip, or a window reopened after the run can still
//! say — which children ran, for which specialist, on what task, at which
//! access tier, and how each one settled.
//!
//! Ordering is the store's (oldest first), so a client numbers the seats
//! without inventing an index the rows do not carry.

use axum::extract::{Path, State};
use axum::response::Response;

use super::session_api::session_not_found;
use super::{json_error_message, json_value, TransportState};

pub(super) async fn get_delegations(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let children = match state
        .runtime
        .sessions()
        .delegation_children(&session_id)
        .await
    {
        Ok(Some(children)) => children,
        Ok(None) => return session_not_found(&session_id),
        Err(error) => return json_error_message(error),
    };
    json_value(serde_json::json!({
        "session_id": session_id,
        "children": children
            .into_iter()
            .map(|child| serde_json::json!({
                "session_id": child.session_id,
                "title": child.title,
                "specialist": child.specialist,
                "task_preview": child.task_preview,
                "status": child.status,
                "access": child.access,
                "wave_index": child.wave_index,
                "channel": child.channel,
                "created_at": child.created_at,
                "updated_at": child.updated_at,
            }))
            .collect::<Vec<_>>(),
    }))
}
