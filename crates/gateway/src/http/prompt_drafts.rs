//! Global prompt drafts — operator-authored reusable prompt snippets saved
//! from the composer and recalled via the `#` picker or the Drafts modal.
//! Thin CRUD mapping layer: validation and id/timestamp stamping happen at
//! the memory write boundary (`PromptDraft::from_input` /
//! `PromptDraftInput::normalized`), so these handlers only map outcomes to
//! statuses.

use super::{json_error_message, json_not_found, json_response, TransportState};
use axum::{
    extract::{Path, Query, State},
    response::Response,
    Json,
};
use serde::{Deserialize, Serialize};
use shared::types::{PromptDraft, PromptDraftInput};

#[derive(Debug, Serialize)]
struct ListPromptDraftsResponse {
    drafts: Vec<PromptDraft>,
    draft_count: usize,
}

#[derive(Debug, Serialize)]
struct PromptDraftResponse {
    draft: PromptDraft,
}

#[derive(Debug, Serialize)]
struct DeletePromptDraftResponse {
    deleted: String,
}

/// `?q=<substring>` — case-insensitive filter on title, body, and tags.
#[derive(Debug, Default, Deserialize)]
pub(super) struct ListPromptDraftsQuery {
    q: Option<String>,
}

pub(super) async fn list_prompt_drafts(
    State(state): State<TransportState>,
    Query(query): Query<ListPromptDraftsQuery>,
) -> Response {
    match state.prompt_draft_service().list(query.q).await {
        Ok(drafts) => {
            let draft_count = drafts.len();
            json_response(ListPromptDraftsResponse {
                drafts,
                draft_count,
            })
        }
        Err(error) => json_error_message(error),
    }
}

pub(super) async fn get_prompt_draft(
    State(state): State<TransportState>,
    Path(id): Path<String>,
) -> Response {
    match state.prompt_draft_service().get(&id).await {
        Ok(Some(draft)) => json_response(PromptDraftResponse { draft }),
        Ok(None) => json_not_found("Prompt draft", &id),
        Err(error) => json_error_message(error),
    }
}

pub(super) async fn create_prompt_draft(
    State(state): State<TransportState>,
    Json(input): Json<PromptDraftInput>,
) -> Response {
    match state.prompt_draft_service().create(input).await {
        Ok(draft) => json_response(PromptDraftResponse { draft }),
        Err(error) => json_error_message(error),
    }
}

pub(super) async fn update_prompt_draft(
    State(state): State<TransportState>,
    Path(id): Path<String>,
    Json(input): Json<PromptDraftInput>,
) -> Response {
    match state.prompt_draft_service().update(&id, input).await {
        Ok(Some(draft)) => json_response(PromptDraftResponse { draft }),
        Ok(None) => json_not_found("Prompt draft", &id),
        Err(error) => json_error_message(error),
    }
}

pub(super) async fn delete_prompt_draft(
    State(state): State<TransportState>,
    Path(id): Path<String>,
) -> Response {
    if let Err(error) = state.prompt_draft_service().delete(&id).await {
        return json_error_message(error);
    }
    json_response(DeletePromptDraftResponse { deleted: id })
}
