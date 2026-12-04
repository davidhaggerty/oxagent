//! Operator persona discovery and authoring for the desktop picker.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};

use super::TransportState;

#[derive(Debug, Serialize)]
pub(super) struct PersonaListResponse {
    personas: Vec<PersonaEntryResponse>,
}

#[derive(Debug, Serialize)]
pub(super) struct PersonaEntryResponse {
    name: String,
    source: &'static str,
}

#[derive(Debug, Deserialize)]
pub(super) struct CreatePersonaRequest {
    name: String,
    content: String,
}

#[derive(Debug, Serialize)]
pub(super) struct PersonaContentResponse {
    name: String,
    source: &'static str,
    content: String,
}

#[derive(Debug, Serialize)]
pub(super) struct DeletedPersonaResponse {
    deleted: String,
}

/// The user-scope personas directory — the ONLY scope authoring writes to.
/// The facade resolves (and creates) it at every generation start, so a
/// `None` here means root resolution never ran for this generation.
fn user_persona_root(state: &TransportState) -> Option<std::path::PathBuf> {
    state
        .runtime
        .generation()
        .config
        .agent
        .loop_config
        .persona_user_root
        .clone()
}

/// `GET /api/v1/personas` — every selectable persona across the three
/// scopes (workspace > user > bundled), precedence-deduped by name, for
/// the Settings picker. Selection itself rides
/// `PATCH /api/v1/agent-loop-settings` (`persona`, null clears).
pub(super) async fn list_personas(State(state): State<TransportState>) -> Response {
    let generation = state.runtime.generation();
    let workspace = generation.config.agent.workspace.clone();
    let user_root = generation
        .config
        .agent
        .loop_config
        .persona_user_root
        .clone();
    let bundled_root = generation
        .config
        .agent
        .loop_config
        .persona_bundled_root
        .clone();
    let entries = tokio::task::spawn_blocking(move || {
        runtime::agent::list_persona_entries(
            &workspace,
            user_root.as_deref(),
            bundled_root.as_deref(),
        )
    })
    .await
    .unwrap_or_default();
    axum::Json(PersonaListResponse {
        personas: entries
            .into_iter()
            .map(|entry| PersonaEntryResponse {
                name: entry.name,
                source: entry.source,
            })
            .collect(),
    })
    .into_response()
}

/// `POST /api/v1/personas` — create or update a USER-scope persona
/// (`~/.oxagent/personas/<name>.md`, created on demand): the desktop
/// authoring surface's write path. Bundled voices are binary content and
/// workspace personas are repo files, so neither is writable here. A
/// stem-unsafe name or empty/oversized content is a 400 from the writer's
/// own validation.
pub(super) async fn create_persona(
    State(state): State<TransportState>,
    axum::Json(request): axum::Json<CreatePersonaRequest>,
) -> Response {
    let Some(root) = user_persona_root(&state) else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            "no user personas directory could be resolved",
        )
            .into_response();
    };
    let name = request.name.trim().to_string();
    let content = request.content;
    let name_for_write = name.clone();
    let written = tokio::task::spawn_blocking(move || {
        runtime::agent::write_user_persona(&root, &name_for_write, &content)
    })
    .await;
    match written {
        Ok(Ok(_path)) => (
            StatusCode::CREATED,
            axum::Json(serde_json::json!({
                "name": name,
                "source": "user",
            })),
        )
            .into_response(),
        Ok(Err(error)) => (StatusCode::BAD_REQUEST, error.to_string()).into_response(),
        Err(join_error) => {
            (StatusCode::INTERNAL_SERVER_ERROR, join_error.to_string()).into_response()
        }
    }
}

/// `GET /api/v1/personas/:name` — one persona's content, from the first
/// scope that has it (workspace > user > bundled). Bundled and workspace
/// personas read fine but can only be EDITED by re-saving under the same
/// name, which lands in the user scope and shadows the original.
pub(super) async fn get_persona(
    State(state): State<TransportState>,
    Path(name): Path<String>,
) -> Response {
    let generation = state.runtime.generation();
    let workspace = generation.config.agent.workspace.clone();
    let user_root = generation
        .config
        .agent
        .loop_config
        .persona_user_root
        .clone();
    let bundled_root = generation
        .config
        .agent
        .loop_config
        .persona_bundled_root
        .clone();
    let name_for_lookup = name.clone();
    let resolved = tokio::task::spawn_blocking(move || {
        runtime::agent::resolve_persona_path(
            &workspace,
            Some(&name_for_lookup),
            user_root.as_deref(),
            bundled_root.as_deref(),
        )
        .map(|path| {
            let source = if path.starts_with(workspace.join(".oxagent").join("personas")) {
                "workspace"
            } else if user_root.is_some_and(|root| path.starts_with(root)) {
                "user"
            } else {
                "bundled"
            };
            (source, std::fs::read_to_string(path))
        })
    })
    .await;
    match resolved {
        Ok(Some((source, Ok(content)))) => axum::Json(PersonaContentResponse {
            name,
            source,
            content,
        })
        .into_response(),
        Ok(Some((_, Err(error)))) => {
            (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response()
        }
        Ok(None) => (
            StatusCode::NOT_FOUND,
            format!("no persona named {name:?} in any scope"),
        )
            .into_response(),
        Err(join_error) => {
            (StatusCode::INTERNAL_SERVER_ERROR, join_error.to_string()).into_response()
        }
    }
}

/// `DELETE /api/v1/personas/:name` — remove the USER-scope persona file.
/// Bundled voices cannot be deleted (binary material) and workspace
/// personas are repo files — delete those in the repo. Deleting a user
/// persona that shadows a same-named bundled voice silently unpins the
/// shadow; the pin itself is untouched and keeps resolving to the bundled
/// copy.
pub(super) async fn delete_persona(
    State(state): State<TransportState>,
    Path(name): Path<String>,
) -> Response {
    let Some(root) = user_persona_root(&state) else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            "no user personas directory could be resolved",
        )
            .into_response();
    };
    let name_for_delete = name.clone();
    let deleted = tokio::task::spawn_blocking(move || {
        runtime::agent::delete_user_persona(&root, &name_for_delete)
    })
    .await;
    match deleted {
        Ok(Ok(())) => axum::Json(DeletedPersonaResponse { deleted: name }).into_response(),
        Ok(Err(error)) if error.kind() == std::io::ErrorKind::NotFound => (
            StatusCode::NOT_FOUND,
            format!("no user persona named {name:?}"),
        )
            .into_response(),
        Ok(Err(error)) => (StatusCode::BAD_REQUEST, error.to_string()).into_response(),
        Err(join_error) => {
            (StatusCode::INTERNAL_SERVER_ERROR, join_error.to_string()).into_response()
        }
    }
}
