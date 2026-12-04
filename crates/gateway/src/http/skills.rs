//! Agent Skills management — filesystem-backed CRUD over the shared catalog.
//!
//! Skills live canonically as packages discovered at bundled, user, and
//! workspace scopes. These handlers are thin: validation
//! (name rules, frontmatter shape, size limits, symlink safety, scope
//! shadowing) lives in the `skills` crate, so the gateway is a structured
//! editor over the canonical files, not a parallel store. The one piece of
//! state the gateway owns beyond the filesystem is the per-skill enabled
//! toggle (`skill_overrides`), layered onto every catalog read.

use super::{json_error_message, json_not_found, json_response, TransportState};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::Response,
    Json,
};
use runtime::skills::{SkillCatalog, SkillDraft, SkillScope, SkillSummary};
use serde::{Deserialize, Serialize};
use shared::api::ImportSkillsRequest;

// Typed response envelopes for single-pass serialization via `json_response`.

/// A catalog entry as the UI/API consumes it: the discovered summary plus the
/// layer-on `enabled` flag (absent override ⇒ `true`) and, for shadowed
/// copies, the scope that wins.
#[derive(Debug, Serialize)]
struct SkillEntry {
    #[serde(flatten)]
    summary: SkillSummary,
    enabled: bool,
}

#[derive(Debug, Serialize)]
struct ListSkillsResponse {
    skills: Vec<SkillEntry>,
    skill_count: usize,
}

#[derive(Debug, Serialize)]
struct SkillDocumentBody {
    #[serde(flatten)]
    summary: SkillSummary,
    enabled: bool,
    instructions: String,
}

#[derive(Debug, Serialize)]
struct GetSkillResponse {
    skill: SkillDocumentBody,
}

#[derive(Debug, Serialize)]
struct CreateSkillResponse {
    skill: SkillEntry,
}

#[derive(Debug, Serialize)]
struct DeleteSkillResponse {
    deleted: String,
}

#[derive(Debug, Serialize)]
struct ImportSkillsResponse {
    imported: Vec<SkillSummary>,
    imported_count: usize,
}

#[derive(Debug, Serialize)]
struct SetEnabledResponse {
    name: String,
    scope: String,
    enabled: bool,
}

/// Body for `PATCH /api/v1/skills/:name/enabled`. `scope` defaults to the
/// highest-precedence scope at which the skill is discovered.
#[derive(Debug, Deserialize)]
pub(super) struct SetEnabledRequest {
    enabled: bool,
    scope: Option<String>,
}

/// Discover the multi-scope catalog for the current generation and layer the
/// operator's enabled overrides onto every discovered copy. Used by both the
/// list and single-skill reads so the UI always shows consistent enabled state.
async fn catalog_with_enabled(
    state: &TransportState,
) -> Result<(SkillCatalog, Vec<(String, String, bool)>), String> {
    let generation = state.runtime.generation();
    let workspace = generation.config.agent.workspace.clone();
    let bundled_root = generation
        .config
        .agent
        .loop_config
        .skills_bundled_root
        .clone();
    let user_root = generation.config.agent.loop_config.skills_user_root.clone();
    let catalog = match tokio::task::spawn_blocking(move || {
        SkillCatalog::discover_all(&workspace, bundled_root.as_deref(), user_root.as_deref())
    })
    .await
    {
        Ok(Ok(catalog)) => catalog,
        Ok(Err(error)) => return Err(error.to_string()),
        Err(join_error) => return Err(join_error.to_string()),
    };
    let overrides = state.runtime.sessions().skill_overrides().await;
    Ok((catalog, overrides))
}

fn enabled_for(overrides: &[(String, String, bool)], scope: SkillScope, name: &str) -> bool {
    overrides
        .iter()
        .find(|(s, n, _)| s.as_str() == scope.as_str() && n == name)
        .map(|(_, _, enabled)| *enabled)
        .unwrap_or(true)
}

pub(super) async fn list_skills(State(state): State<TransportState>) -> Response {
    let (catalog, overrides) = match catalog_with_enabled(&state).await {
        Ok(value) => value,
        Err(message) => return json_error_message(message),
    };
    let skills = catalog
        .all_copy_summaries()
        .into_iter()
        .map(|summary| {
            let enabled = enabled_for(&overrides, summary.scope, &summary.name);
            SkillEntry { summary, enabled }
        })
        .collect::<Vec<_>>();
    let skill_count = skills.iter().filter(|s| s.enabled).count();
    json_response(ListSkillsResponse {
        skills,
        skill_count,
    })
}

pub(super) async fn get_skill(
    State(state): State<TransportState>,
    Path(name): Path<String>,
) -> Response {
    let (catalog, overrides) = match catalog_with_enabled(&state).await {
        Ok(value) => value,
        Err(message) => return json_error_message(message),
    };
    match catalog.load(&name) {
        Ok(document) => {
            let enabled = enabled_for(&overrides, document.summary.scope, &document.summary.name);
            json_response(GetSkillResponse {
                skill: SkillDocumentBody {
                    summary: document.summary,
                    enabled,
                    instructions: document.instructions,
                },
            })
        }
        Err(_) => json_not_found("Skill", &name),
    }
}

pub(super) async fn create_skill(
    State(state): State<TransportState>,
    Json(draft): Json<SkillDraft>,
) -> Response {
    let workspace = state.runtime.generation().config.agent.workspace.clone();
    match tokio::task::spawn_blocking(move || SkillCatalog::create(&workspace, &draft)).await {
        Ok(Ok(summary)) => json_response(CreateSkillResponse {
            skill: SkillEntry {
                summary,
                enabled: true,
            },
        }),
        Ok(Err(error)) => {
            let message = error.to_string();
            if message.contains("already exists") {
                super::json_error(
                    StatusCode::CONFLICT,
                    format!("Skill '{}' already exists", message),
                )
            } else {
                json_error_message(error)
            }
        }
        Err(join_error) => json_error_message(join_error.to_string()),
    }
}

pub(super) async fn update_skill(
    State(state): State<TransportState>,
    Path(name): Path<String>,
    Json(mut draft): Json<SkillDraft>,
) -> Response {
    // PUT carries the name in the path; force the draft's name to match so a
    // rename via payload drift can't silently create a different package.
    draft.name = name.clone();
    let workspace = state.runtime.generation().config.agent.workspace.clone();
    match tokio::task::spawn_blocking(move || SkillCatalog::update(&workspace, &draft.name, &draft))
        .await
    {
        Ok(Ok(summary)) => json_response(CreateSkillResponse {
            skill: SkillEntry {
                summary,
                enabled: true,
            },
        }),
        Ok(Err(error)) => {
            let message = error.to_string();
            if message.contains("unknown skill") {
                json_not_found("Skill", &name)
            } else {
                json_error_message(error)
            }
        }
        Err(join_error) => json_error_message(join_error.to_string()),
    }
}

pub(super) async fn delete_skill(
    State(state): State<TransportState>,
    Path(name): Path<String>,
) -> Response {
    let workspace = state.runtime.generation().config.agent.workspace.clone();
    let delete_name = name.clone();
    match tokio::task::spawn_blocking(move || SkillCatalog::delete(&workspace, &delete_name)).await
    {
        Ok(Ok(true)) => json_response(DeleteSkillResponse { deleted: name }),
        Ok(Ok(false)) => json_not_found("Skill", &name),
        Ok(Err(error)) => json_error_message(error),
        Err(join_error) => json_error_message(join_error.to_string()),
    }
}

pub(super) async fn import_skills(
    State(state): State<TransportState>,
    Json(req): Json<ImportSkillsRequest>,
) -> Response {
    let workspace = state.runtime.generation().config.agent.workspace.clone();
    match tokio::task::spawn_blocking(move || {
        SkillCatalog::import(&workspace, &req.path, req.force)
    })
    .await
    {
        Ok(Ok(imported)) => json_response(ImportSkillsResponse {
            imported_count: imported.len(),
            imported,
        }),
        Ok(Err(error)) => json_error_message(error),
        Err(join_error) => json_error_message(join_error.to_string()),
    }
}

/// `PATCH /api/v1/skills/:name/enabled` — toggle a skill's enabled state
/// . The body's optional `scope` targets a specific copy;
/// absent ⇒ the highest-precedence scope at which the skill is discovered.
pub(super) async fn set_skill_enabled(
    State(state): State<TransportState>,
    Path(name): Path<String>,
    Json(req): Json<SetEnabledRequest>,
) -> Response {
    let (catalog, _overrides) = match catalog_with_enabled(&state).await {
        Ok(value) => value,
        Err(message) => return json_error_message(message),
    };
    // Resolve the scope: explicit, else the active (highest-precedence) copy.
    let scope = if let Some(requested) = req.scope.as_deref() {
        match SkillScope::parse(requested) {
            Some(scope) => {
                if !catalog
                    .all_copy_summaries()
                    .iter()
                    .any(|s| s.name == name && s.scope == scope)
                {
                    return super::json_error(
                        StatusCode::NOT_FOUND,
                        format!("Skill '{name}' not found at the {requested} scope"),
                    );
                }
                scope
            }
            None => {
                return super::json_error(
                    StatusCode::BAD_REQUEST,
                    format!("unknown scope '{requested}' (expected bundled | user | workspace)"),
                );
            }
        }
    } else {
        match catalog.list().into_iter().find(|s| s.name == name) {
            Some(summary) => summary.scope,
            None => return json_not_found("Skill", &name),
        }
    };
    if let Err(error) = state
        .runtime
        .sessions()
        .set_skill_enabled(scope.as_str(), &name, req.enabled)
        .await
    {
        return json_error_message(error);
    }
    json_response(SetEnabledResponse {
        name,
        scope: scope.as_str().to_string(),
        enabled: req.enabled,
    })
}
