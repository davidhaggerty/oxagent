//! The viewer-presence surface ("phone is watching this run"): a client
//! heartbeats while its view of the session is foregrounded, and any client
//! lists the live viewers. State lives in `crate::view_state` — gateway
//! memory only, TTL-bounded.

use super::json_error;
use super::json_value;
use super::session_api::session_not_found;
use super::TransportState;
use axum::extract::Path;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::Json;
use serde::Deserialize;

#[derive(Deserialize)]
pub struct ViewStateHeartbeat {
    viewer: String,
    #[serde(default)]
    view: Option<String>,
}

fn heartbeat_response(
    state: &TransportState,
    session_id: String,
    viewer: &str,
    view: Option<String>,
) -> Response {
    let viewers = state.view_state.heartbeat(&session_id, viewer, view);
    json_value(serde_json::json!({
        "session_id": session_id,
        "ttl_seconds": crate::view_state::VIEW_STATE_TTL.as_secs(),
        "viewers": viewers,
    }))
}

/// `POST /api/v1/sessions/:id/view-state` — one presence heartbeat. The
/// heartbeat response carries the live viewer list so a refresh doubles as
/// the read.
pub(super) async fn post_view_state(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(req): Json<ViewStateHeartbeat>,
) -> Response {
    let Some(viewer) = crate::view_state::ViewStateRegistry::validate_label(&req.viewer) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "'viewer' must be a non-empty label of at most 64 characters",
        );
    };
    let view = match req
        .view
        .as_deref()
        .map(crate::view_state::ViewStateRegistry::validate_label)
    {
        None => None,
        Some(Some(tag)) => Some(tag),
        Some(None) => {
            return json_error(
                StatusCode::BAD_REQUEST,
                "'view' must be a non-empty label of at most 64 characters",
            )
        }
    };
    if !state.runtime.sessions().exists(&session_id).await {
        return session_not_found(&session_id);
    }
    heartbeat_response(&state, session_id, &viewer, view)
}

/// `GET /api/v1/sessions/:id/view-state` — the session's live viewers.
pub(super) async fn get_view_state(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    if !state.runtime.sessions().exists(&session_id).await {
        return session_not_found(&session_id);
    }
    let viewers = state.view_state.active_viewers(&session_id);
    json_value(serde_json::json!({
        "session_id": session_id,
        "ttl_seconds": crate::view_state::VIEW_STATE_TTL.as_secs(),
        "viewers": viewers,
    }))
}
