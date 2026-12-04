//! System-prompt presets and assembled-prompt preview.
//!
//! Durable system-prompt catalog and assembled-prompt preview.
//!
//! Repository Markdown defaults are imported into SQLite at store startup.
//! User-created prompts use the same catalog and provider profiles reference
//! one or more prompt IDs, so prompt bodies are not copied into provider rows.

use axum::{extract::State, http::StatusCode, Json};
use serde::Deserialize;

use crate::http::{json_error, json_response, TransportState};

pub async fn list_system_prompts(State(state): State<TransportState>) -> axum::response::Response {
    match state.prompt_service().list_system_prompts().await {
        Ok(prompts) => json_response(serde_json::json!({
            "prompts": prompts.iter().map(prompt_json).collect::<Vec<_>>(),
        })),
        Err(error) => json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    }
}

fn prompt_json(prompt: &runtime::memory::sqlite::PromptAssetRow) -> serde_json::Value {
    serde_json::json!({
        "id": prompt.id,
        "name": prompt.display_name,
        "description": prompt.description,
        "body": prompt.body,
        "built_in": prompt.built_in != 0,
        "source_path": prompt.source_path,
    })
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct PreviewPromptRequest {
    /// Mirrors `agent.compact_mode` — selects the compact vs full base preamble.
    #[serde(default)]
    pub compact_mode: bool,
    /// Ordered durable system-prompt asset IDs to compose for preview.
    #[serde(default)]
    pub system_prompt_ids: Vec<String>,
}

/// `POST /api/v1/system-prompts/preview`
///
/// Assembles a static-only preview of the system prompt the agent loop will
/// emit: the base OxAgent preamble plus the supplied custom prompt. The dynamic
/// sections (session brief, workspace brief, history, the live tool list) are
/// added at run time and are not part of this preview; the base preamble shows
/// where they slot in.
pub(crate) async fn preview_prompt(
    State(state): State<TransportState>,
    Json(payload): Json<PreviewPromptRequest>,
) -> axum::response::Response {
    let custom = if payload.system_prompt_ids.is_empty() {
        None
    } else {
        let prompts = match state.prompt_service().list_system_prompts().await {
            Ok(prompts) => prompts,
            Err(error) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
        };
        let bodies = prompts
            .into_iter()
            .map(|prompt| (prompt.id, prompt.body))
            .collect::<std::collections::HashMap<_, _>>();
        let mut selected = Vec::new();
        for id in &payload.system_prompt_ids {
            let Some(body) = bodies.get(id) else {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    format!("Unknown system prompt '{id}'"),
                );
            };
            selected.push(body.trim());
        }
        Some(selected.join("\n\n---\n\n"))
    };
    let preview = runtime::agent::preview_system_prompt(payload.compact_mode, custom.as_deref());
    if preview.base_prompt.is_empty() {
        return json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to assemble prompt preview.".to_string(),
        );
    }
    json_response(preview)
}
