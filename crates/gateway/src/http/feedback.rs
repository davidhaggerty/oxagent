//! The session feedback read/write surface: per-message ratings
//! (`/feedback`) and the per-session `/feedback <text>`
//! entries (`/session-feedback`).

use super::session_api::session_not_found;
use super::{json_error, json_error_message, json_not_found, json_value, TransportState};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::Json;
use runtime::memory::FeedbackRating;
use serde::Deserialize;

/// `PUT /api/v1/sessions/:id/messages/:message_id/feedback` body — the
/// put payload: a two-valued rating plus an optional note.
/// The rating is `"positive" | "negative"` (serde `rename_all = "lowercase"`);
/// omitting `note` clears a stored note (the version-matched put
/// contract).
#[derive(Deserialize)]
pub(super) struct MessageFeedbackRequest {
    pub(super) rating: FeedbackRating,
    #[serde(default)]
    pub(super) note: Option<String>,
}

/// The largest note `put` accepts (UTF-8 chars; an 8192-byte
/// guard — 8192 chars is the same order
/// and simpler to state honestly for a sidecar note).
const MAX_FEEDBACK_NOTE_CHARS: usize = 8192;

/// `GET /api/v1/sessions/:id/feedback` — every feedback row for the session,
/// oldest first. The desktop hydrates its
/// per-message thumbs from this on history load.
pub(super) async fn list_session_feedback(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let sessions = state.runtime.sessions();
    if !sessions.exists(&session_id).await {
        return session_not_found(&session_id);
    }
    match sessions.list_message_feedback(&session_id).await {
        Ok(feedback) => json_value(serde_json::json!({
            "session_id": session_id,
            "feedback": feedback,
        })),
        Err(error) => json_error_message(error),
    }
}

/// `PUT /api/v1/sessions/:id/messages/:message_id/feedback` — rate one
/// assistant message. Re-rating replaces the rating + note and preserves the
/// original `created_at`; a blank note is stored as absent. 404s when the
/// session or the target message is unknown / not an assistant turn.
pub(super) async fn put_message_feedback(
    State(state): State<TransportState>,
    Path((session_id, message_id)): Path<(String, i64)>,
    Json(req): Json<MessageFeedbackRequest>,
) -> Response {
    let sessions = state.runtime.sessions();
    if !sessions.exists(&session_id).await {
        return session_not_found(&session_id);
    }
    if !sessions.message_is_assistant(&session_id, message_id).await {
        return json_not_found("Message", &message_id.to_string());
    }
    if req
        .note
        .as_deref()
        .is_some_and(|note| note.chars().count() > MAX_FEEDBACK_NOTE_CHARS)
    {
        return json_error(
            StatusCode::BAD_REQUEST,
            format!("feedback note exceeds {MAX_FEEDBACK_NOTE_CHARS} chars"),
        );
    }
    match sessions
        .put_message_feedback(&session_id, message_id, req.rating, req.note)
        .await
    {
        Ok(feedback) => json_value(serde_json::json!({
            "session_id": session_id,
            "feedback": feedback,
        })),
        Err(error) => json_error_message(error),
    }
}

/// `DELETE /api/v1/sessions/:id/messages/:message_id/feedback` — remove the
/// row. Absent rows are a no-op success ; the
/// response always reports `deleted: true` once the pair is gone.
pub(super) async fn delete_message_feedback(
    State(state): State<TransportState>,
    Path((session_id, message_id)): Path<(String, i64)>,
) -> Response {
    let sessions = state.runtime.sessions();
    if !sessions.exists(&session_id).await {
        return session_not_found(&session_id);
    }
    match sessions
        .delete_message_feedback(&session_id, message_id)
        .await
    {
        Ok(()) => json_value(serde_json::json!({
            "session_id": session_id,
            "message_id": message_id,
            "deleted": true,
        })),
        Err(error) => json_error_message(error),
    }
}

/// `GET /api/v1/sessions/:id/session-feedback` — the session's feedback
/// entries, newest first. Distinct from
/// `/feedback` (the per-message ratings) — this is the `/feedback <text>`
/// slash's read side.
pub(super) async fn list_session_feedback_entries(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let sessions = state.runtime.sessions();
    if !sessions.exists(&session_id).await {
        return session_not_found(&session_id);
    }
    match sessions.list_session_feedback(&session_id).await {
        Ok(feedback) => json_value(serde_json::json!({
            "session_id": session_id,
            "feedback": feedback,
        })),
        Err(error) => json_error_message(error),
    }
}

/// `DELETE /api/v1/sessions/:id/session-feedback/:feedback_id` — remove one
/// entry; absent rows are a no-op success.
pub(super) async fn delete_session_feedback_entry(
    State(state): State<TransportState>,
    Path((session_id, feedback_id)): Path<(String, String)>,
) -> Response {
    let sessions = state.runtime.sessions();
    if !sessions.exists(&session_id).await {
        return session_not_found(&session_id);
    }
    match sessions
        .delete_session_feedback(&session_id, &feedback_id)
        .await
    {
        Ok(()) => json_value(serde_json::json!({
            "session_id": session_id,
            "feedback_id": feedback_id,
            "deleted": true,
        })),
        Err(error) => json_error_message(error),
    }
}
