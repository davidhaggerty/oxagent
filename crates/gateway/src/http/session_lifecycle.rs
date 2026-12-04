//! The session lifecycle surface: list / archive / unarchive / fork / create /
//! get / export / update / delete plus the history, search, and run-iteration
//! reads, and the auto-workspace derivation shared by create and update.

use super::json_error_message;
use super::json_value;
use super::session_api::{
    build_session_info_from_meta, session_not_found, store_uploaded_attachment,
};
use super::TransportState;
use anyhow::Context;
use axum::extract::Path;
use axum::extract::Query;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use runtime::agent::apply_approval_policy;
use runtime::agent::apply_project_root;
use runtime::agent::selected_agent as selected_agent_from_meta;
use runtime::agent::selected_project_root as selected_project_root_from_meta;
use serde::{Deserialize, Serialize};
use shared::api::CreateSessionRequest;
use shared::api::SessionListQuery;
use shared::api::UpdateSessionRequest;
use shared::supervisor::RunSupervisor;
use shared::types::ChecklistStatus;
use shared::types::InboxStatus;
use shared::types::SessionMetadata;
use shared::types::AUTO_SESSION_WORKSPACE_KEY;
use std::fs;
use std::path::Path as FilePath;

fn auto_workspace_for_title(
    base_workspace: &FilePath,
    title: &str,
    session_id: &str,
) -> Option<std::path::PathBuf> {
    let slug = sanitize_workspace_title(title);
    (!slug.is_empty())
        .then(|| base_workspace.join(format!("{}-{}", slug, stable_workspace_suffix(session_id))))
}

fn sanitize_workspace_title(title: &str) -> String {
    let mut slug = String::new();
    let mut last_was_separator = false;

    for character in title.trim().chars().flat_map(char::to_lowercase) {
        if character.is_ascii_alphanumeric() {
            slug.push(character);
            last_was_separator = false;
        } else if matches!(character, '_' | '-' | ' ' | '.' | '/') && !last_was_separator {
            slug.push('_');
            last_was_separator = true;
        }

        if slug.len() >= 80 {
            break;
        }
    }

    slug.trim_matches('_').to_string()
}

fn stable_workspace_suffix(value: &str) -> String {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in value.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

fn selected_project_root_is_auto(meta: &SessionMetadata) -> bool {
    meta.metadata
        .get(AUTO_SESSION_WORKSPACE_KEY)
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

fn apply_auto_workspace_for_title(
    meta: &mut SessionMetadata,
    base_workspace: &FilePath,
    title: &str,
    session_id: &str,
) -> anyhow::Result<Option<String>> {
    let Some(workspace) = auto_workspace_for_title(base_workspace, title, session_id) else {
        return Ok(selected_project_root_from_meta(Some(meta)));
    };
    let current_project = selected_project_root_from_meta(Some(meta));
    if current_project.is_some() && !selected_project_root_is_auto(meta) {
        return Ok(current_project);
    }

    fs::create_dir_all(&workspace)
        .with_context(|| format!("failed to create workspace {}", workspace.display()))?;
    let workspace = workspace.to_string_lossy().to_string();
    apply_project_root(meta, Some(&workspace));
    meta.metadata.insert(
        AUTO_SESSION_WORKSPACE_KEY.to_string(),
        serde_json::Value::Bool(true),
    );
    Ok(Some(workspace))
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct AuditQuery {
    limit: Option<usize>,
    /// Per-run child loading (steps, events, approvals). Defaults to `true` —
    /// the historical wire shape — so existing callers are unchanged; clients
    /// that only read run summaries (the desktop open path consumes
    /// `active_run` + `runs[0]`) opt into `detail=false` to skip the three
    /// child-table queries for up to 20 runs.
    detail: Option<bool>,
}

pub(super) async fn list_sessions(
    State(state): State<TransportState>,
    Query(query): Query<SessionListQuery>,
) -> Response {
    let include_archived = query.archived.unwrap_or(false);
    // One pool checkout serves the whole list: ids, metadata, message
    // summaries, and pending-work counts for the requested archive slice
    // (live threads vs `?archived=true`), with the slice filter applied in
    // SQL — the `archived` virtual generated column over `oxagent.archived`.
    // Four separate checkouts would drop
    // archived rows in Rust after building a SessionInfo for each.
    // A failing read must 500 the list — answering 200 with an empty array
    // over a broken store is the R35 empty-read blindness (a stale gateway
    // rendered "no sessions" over 380 rows).
    let snapshot = match state
        .runtime
        .sessions()
        .session_list_snapshot(include_archived)
        .await
    {
        Ok(snapshot) => snapshot,
        Err(error) => return json_error_message(error),
    };
    // The supervisor's in-process truth for the rail's live "running" badge:
    // one active-runs read covers the whole page (the per-session worker-state
    // rows lag — a run is live before its worker row flips).
    let active_sessions: std::collections::HashSet<String> = state
        .runtime
        .runs()
        .active_runs()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|run| run.ticket.session_id)
        .collect();
    let mut sessions = Vec::with_capacity(snapshot.ids.len());
    for session_id in snapshot.ids {
        let summary = snapshot
            .summaries
            .get(&session_id)
            .cloned()
            .unwrap_or_default();
        let pending = snapshot
            .pending_counts
            .get(&session_id)
            .copied()
            .unwrap_or(0);
        // Skip sessions whose metadata didn't load (shouldn't happen — the id
        // list and metadata read scan the same rows — but a missing row would
        // otherwise render as an unknown session).
        let Some(meta) = snapshot.metadata.get(&session_id) else {
            continue;
        };
        let active = active_sessions.contains(&session_id);
        let info = build_session_info_from_meta(
            &session_id,
            &summary,
            pending,
            Some(meta.clone()),
            active,
        );
        sessions.push(info);
    }

    let total = sessions.len();
    Json(SessionListResponse { sessions, total }).into_response()
}

/// `GET /api/v1/sessions` body. Typed so the session array serializes
/// directly to the response body without an intermediate
/// `serde_json::Value` tree. Envelope field order matches the historical
/// json!-built bytes.
#[derive(serde::Serialize)]
struct SessionListResponse {
    sessions: Vec<shared::api::SessionInfo>,
    total: usize,
}

pub(super) async fn archive_session(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    match state.session_service().archive(&session_id).await {
        Ok(true) => json_value(serde_json::json!({
            "session_id": session_id,
            "archived": true
        })),
        Ok(false) => session_not_found(&session_id),
        Err(error) => json_error_message(error),
    }
}

pub(super) async fn unarchive_session(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    match state.session_service().unarchive(&session_id).await {
        Ok(true) => json_value(serde_json::json!({
            "session_id": session_id,
            "archived": false
        })),
        Ok(false) => session_not_found(&session_id),
        Err(error) => json_error_message(error),
    }
}

/// Fork a session at its last completed turn (fork-at-boundary): a new
/// session bound to the same workspace, seeded with the source
/// transcript up to the last completed turn (interrupted tail trimmed). The
/// response carries the new session id, title, and copy/trim counts so a
/// client can navigate to the fork immediately.
pub(super) async fn fork_session(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    // Sibling routes (archive/unarchive/export) answer 404 for a missing
    // session; the runtime's not-found error would otherwise surface as a 500.
    if !state.session_service().exists(&session_id).await {
        return session_not_found(&session_id);
    }
    match state.session_service().fork(&session_id).await {
        Ok(forked) => (StatusCode::CREATED, Json(forked)).into_response(),
        Err(error) => json_error_message(error),
    }
}

/// The body of `POST /api/v1/sessions/:id/uploads` — one file as base64 (the
/// same encoding the desktop shell's clipboard spool takes, and what a
/// browser composer can build from a pasted or picked `File` without a
/// multipart parser).
#[derive(Debug, Deserialize)]
pub(super) struct UploadAttachmentBody {
    filename: String,
    bytes_base64: String,
}

/// `POST /api/v1/sessions/:id/uploads` — spool one attachment on behalf of a
/// browser client and return the staged absolute path. The phone composer has
/// no filesystem of its own: paste and pick hand the gateway bytes, and the
/// response's `path` joins the draft's attachment list exactly like a desktop
/// pick, flowing through the normal send shape. Device tokens are the point —
/// a paired phone is the client this exists for — so unlike pairing routes
/// there is no operator-only gate; the auth middleware's token check is the
/// gate, and the write stays inside the session's own workspace.
pub(super) async fn upload_session_attachment(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(body): Json<UploadAttachmentBody>,
) -> Response {
    use base64::Engine as _;
    if !state.session_service().exists(&session_id).await {
        return session_not_found(&session_id);
    }
    let bytes = match base64::engine::general_purpose::STANDARD.decode(body.bytes_base64.as_bytes())
    {
        Ok(bytes) => bytes,
        Err(error) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": format!("bytesBase64 is not valid base64: {error}")
                })),
            )
                .into_response()
        }
    };
    let workspace = state.workspace_for_session(&session_id).await;
    match store_uploaded_attachment(&workspace, &body.filename, &bytes) {
        Ok(stored) => (
            StatusCode::CREATED,
            Json(serde_json::json!({
                "path": stored.path,
                "name": stored.name,
                "size": stored.size,
                "mime_type": stored.mime_type,
            })),
        )
            .into_response(),
        Err(error) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": error.to_string() })),
        )
            .into_response(),
    }
}

pub(super) async fn create_session(
    State(state): State<TransportState>,
    Json(req): Json<CreateSessionRequest>,
) -> Response {
    // Resolve the workspace BEFORE moving fields out of `req`. An explicit
    // `project_root` binds the session to that folder (optionally creating it)
    // and skips the per-title auto-derivation; without one, the handler below
    // falls back to the legacy auto-workspace behavior.
    let explicit_project_root = match resolve_create_project_root(&req) {
        Ok(value) => value,
        Err(error_body) => return json_value(error_body),
    };

    let session_id = req
        .session_id
        .unwrap_or_else(|| format!("session-{}", uuid::Uuid::new_v4()));

    let mut metadata = shared::types::SessionMetadata::new();
    if let Some(extra) = req.metadata {
        metadata.metadata = extra;
    }

    // Every session gets its own workspace. Use the provided title or fall back to a default.
    let title = req
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| "Untitled".to_string());
    metadata.title = Some(title.clone());

    let project_root = match explicit_project_root {
        Some((path, create_it)) => {
            if create_it && !path.exists() {
                if let Err(error) = fs::create_dir_all(&path) {
                    return json_error_message(
                        anyhow::Error::new(error)
                            .context(format!("failed to create workspace {}", path.display())),
                    );
                }
            }
            if path.is_dir() {
                // A fresh OxAgent project starts with a .gitignore that keeps
                // our own runtime state out of the user's repo. The e2e audit
                // (F9) watched an agent's `git add -A` commit
                // `.oxagent/checkpoints-git` + spool files — exactly the
                // "never commit local runtime state" class this prevents at
                // the source. Only written when the folder isn't already a
                // repository; an existing project's gitignore (or lack of
                // one) is never touched — attached repos are covered below by
                // the local-only `.git/info/exclude` instead.
                //
                // Written BEFORE the baseline commit so the fresh tree is
                // clean — an untracked .gitignore here would block every
                // later swarm child apply ("Target tree has uncommitted
                // changes"). `ensure_repository` is the same primitive
                // `sessions git-bootstrap` uses: it baseline-commits whatever
                // the tree holds (here: the .gitignore) and no-ops on an
                // existing repository.
                let gitignore = path.join(".gitignore");
                if !path.join(".git").exists() && !gitignore.exists() {
                    let _ = fs::write(
                        &gitignore,
                        "# OxAgent runtime state (checkpoints, spool, project memory)\n.oxagent/\n",
                    );
                }
                match runtime::git::ensure_repository(&path).await {
                    Ok(was_initialized) => {
                        if was_initialized {
                            tracing::info!(
                                project_root = %path.display(),
                                "initialized project as a Git repository with a baseline commit"
                            );
                        }
                        // Button-free ignore hygiene for attached repos:
                        // `.oxagent/` stays out of `git status` via the repo's
                        // local-only exclude. Never a tracked-file edit —
                        // touching `.gitignore` here would dirty the tree the
                        // moment the session attaches.
                        runtime::git::ensure_local_oxagent_exclude(&path);
                    }
                    Err(error) => return json_error_message(error),
                }
            }
            // Stamp as an explicit project (not auto-derived) so later title
            // edits don't try to re-derive a workspace.
            apply_project_root(&mut metadata, Some(&path.to_string_lossy()));
            Some(path.to_string_lossy().to_string())
        }
        None => match apply_auto_workspace_for_title(
            &mut metadata,
            &state.runtime.generation().config.agent.workspace,
            &title,
            &session_id,
        ) {
            Ok(project_root) => project_root,
            Err(error) => return json_error_message(error),
        },
    };

    // Optional per-session approval-policy override. Validate it parses as an
    // ApprovalPolicy before stamping — the agent reads it back via the same
    // serde path at run time, so a value that doesn't deserialize would be
    // silently ignored. Rejecting here gives the client a clear error.
    let approval_policy = match req
        .approval_policy
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(policy) => {
            if let Err(error) = serde_json::from_value::<config::ApprovalPolicy>(
                serde_json::Value::String(policy.to_string()),
            ) {
                return json_value(serde_json::json!({
                    "error": format!(
                        "approval_policy must be one of prompt|workspace|unattended: {error}"
                    ),
                }));
            }
            apply_approval_policy(&mut metadata, Some(policy));
            Some(policy.to_string())
        }
        None => None,
    };

    if let Err(error) = state
        .runtime
        .sessions()
        .create_with_metadata(session_id.clone(), metadata)
        .await
    {
        return json_error_message(error);
    }

    json_value(serde_json::json!({
        "session_id": session_id,
        "created": true,
        "project_root": project_root,
        "approval_policy": approval_policy,
    }))
}

/// Interpret a `CreateSessionRequest`'s explicit `project_root` /
/// `create_project_root` fields. Returns:
/// - `Ok(Some((path, create_it)))` when an explicit project root is supplied
///   (and validated absolute). The caller binds + optionally creates it.
/// - `Ok(None)` when no explicit root is supplied → caller falls back to the
///   auto-workspace derivation.
/// - `Err(error_json)` when the request is invalid (non-absolute path), to be
///   returned to the client verbatim.
fn resolve_create_project_root(
    req: &CreateSessionRequest,
) -> Result<Option<(std::path::PathBuf, bool)>, serde_json::Value> {
    let Some(raw) = req
        .project_root
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return Ok(None);
    };
    let path = std::path::PathBuf::from(raw);
    if !path.is_absolute() {
        return Err(serde_json::json!({
            "error": "project_root must be an absolute path"
        }));
    }
    let create_it = req.create_project_root.unwrap_or(false);
    Ok(Some((path, create_it)))
}

pub(super) async fn get_session(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let default_agent = state
        .agent_pool()
        .await
        .default_agent_name()
        .map(str::to_string);
    let sessions = state.runtime.sessions();
    // The metadata row is the existence probe: messages carry a foreign key to
    // the sessions row, so a session without metadata cannot have messages.
    // (This handler serves the desktop's post-send title poll — 10 requests
    // in 15s — so the probe must stay a metadata read, never a history load.)
    let Some(meta) = sessions.metadata(&session_id).await else {
        return json_value(serde_json::json!({
            "error": format!("Session '{}' not found", session_id)
        }));
    };

    let work = sessions.work_state(&session_id).await;
    let session = {
        let summary = sessions.message_summary(&session_id).await;
        let pending = work
            .as_ref()
            .map(|work| {
                work.checklist
                    .iter()
                    .filter(|item| {
                        matches!(
                            item.status,
                            ChecklistStatus::Pending | ChecklistStatus::InProgress
                        )
                    })
                    .count()
                    + work
                        .inbox
                        .iter()
                        .filter(|item| item.status == InboxStatus::Pending)
                        .count()
            })
            .unwrap_or_default();
        build_session_info_from_meta(
            &session_id,
            &summary,
            pending,
            Some(meta.clone()),
            state
                .runtime
                .runs()
                .session_has_active_run(&session_id)
                .await,
        )
    };

    json_value(serde_json::json!({
        "session": session,
        "selected_agent": selected_agent_from_meta(Some(&meta)),
        "project_root": selected_project_root_from_meta(Some(&meta)),
        "default_agent": default_agent,
        "work": work,
    }))
}

/// Export a session as a single JSON document — session metadata + the full
/// message transcript — for archival or migration (a single JSON artifact
/// needs no ZIP container, the content is the
/// contract). Served as an attachment download; the desktop's "Export
/// Thread…" menu item fetches it and saves it client-side.
pub(super) async fn export_session(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let sessions = state.runtime.sessions();
    let history = sessions.history(&session_id).await;
    let meta = sessions.metadata(&session_id).await;
    if history.is_empty() && meta.is_none() {
        // Canonical unknown-session response (404), matching the rest of the
        // session CRUD surface.
        return session_not_found(&session_id);
    }
    // The export carries the operator's feedback too (message ratings + the
    // `/feedback` entries) so a shared transcript keeps its annotations —
    // card 53. Best-effort: a feedback read failure
    // yields empty lists rather than failing the export.
    let message_feedback = sessions
        .list_message_feedback(&session_id)
        .await
        .unwrap_or_default();
    let session_feedback = sessions
        .list_session_feedback(&session_id)
        .await
        .unwrap_or_default();
    let payload = serde_json::json!({
        "session_id": session_id,
        "exported_at": Utc::now(),
        "session": meta,
        "message_count": history.len(),
        "messages": history,
        "message_feedback": message_feedback,
        "session_feedback": session_feedback,
    });
    let body = match serde_json::to_vec(&payload) {
        Ok(body) => body,
        Err(error) => {
            return json_value(serde_json::json!({
                "error": format!("Failed to serialize session export: {error}")
            }));
        }
    };
    Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "application/json")
        .header(
            "Content-Disposition",
            format!("attachment; filename=\"oxagent-session-{session_id}.json\""),
        )
        .body(axum::body::Body::from(body))
        .unwrap_or_else(|_| {
            json_value(serde_json::json!({
                "error": "Failed to build export response"
            }))
        })
}

pub(super) async fn update_session(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(req): Json<UpdateSessionRequest>,
) -> Response {
    let sessions = state.runtime.sessions();
    if !sessions.exists(&session_id).await {
        return session_not_found(&session_id);
    }
    let mut workspace_error = None;
    match sessions
        .update_metadata(&session_id, |meta| {
            if let Some(title) = &req.title {
                let trimmed = title.trim();
                meta.title = Some(trimmed.to_string());
                // An operator-named title is authoritative.
                shared::types::clear_auto_title(meta);
                if !trimmed.is_empty() {
                    if let Err(error) = apply_auto_workspace_for_title(
                        meta,
                        &state.runtime.generation().config.agent.workspace,
                        trimmed,
                        &session_id,
                    ) {
                        workspace_error = Some(error.to_string());
                    }
                }
            }
            if let Some(extra) = &req.metadata {
                for (key, value) in extra {
                    if value.is_null() {
                        meta.metadata.remove(key);
                    } else {
                        meta.metadata.insert(key.clone(), value.clone());
                    }
                }
            }
        })
        .await
    {
        Ok(_) => {
            if let Some(error) = workspace_error {
                return json_error_message(error);
            }
            let project_root =
                selected_project_root_from_meta(sessions.metadata(&session_id).await.as_ref());
            json_value(serde_json::json!({
                "updated": true,
                "session_id": session_id,
                "project_root": project_root
            }))
        }
        Err(error) => json_error_message(error),
    }
}

pub(super) async fn delete_session(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    if !state.runtime.sessions().exists(&session_id).await {
        return session_not_found(&session_id);
    }
    if cancel_session_work(&state, &session_id).await {
        park_session_work(&state, &session_id).await;
    }
    // Keep the session row until the runner finishes its terminal writes. A
    // hung run must not orphan its live task or silently lose those writes.
    let settled = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while state.has_active_run(&session_id).await
            || state
                .runtime
                .runs()
                .session_watch_snapshot(&session_id)
                .await
                .is_some()
        {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    })
    .await;
    if settled.is_err() {
        return super::error::json_error(
            StatusCode::CONFLICT,
            "Session run has not stopped; retry deletion once it has settled",
        );
    }
    // Remove the session's tool-result spool before the row goes — the
    // project-root metadata that locates the workspace dies with the row.
    // The spool is write-only from the runner's side, so without this the
    // directory outlives its session forever.
    runtime::spool::remove_session_spool(&state.runtime, &session_id).await;
    // Same lifecycle for the canvas artifacts (`.oxagent/canvas/<session>/`).
    runtime::canvas::remove_session_canvas(&state.runtime, &session_id).await;
    if let Err(error) = state.runtime.sessions().delete(&session_id).await {
        return json_error_message(error);
    }
    // Drop any cached auto-compaction summary for this session so a reused
    // session id never inherits the prior conversation's LLM-compaction recap.
    // Without this, summarize_with_throttle's growth check underflows against
    // the stale older_count and serves the deleted session's summary.
    state
        .agent_pool()
        .await
        .invalidate_compaction_cache(&session_id)
        .await;
    // Drop the session's "always allow" command grants — a reused session id
    // must never inherit the prior conversation's auto-approvals.
    state.runtime.approvals().clear_session_grants(&session_id);
    state
        .agent_pool()
        .await
        .clear_approved_prefixes(&session_id)
        .await;

    json_value(serde_json::json!({
        "session_id": session_id,
        "deleted": true
    }))
}

/// `GET /api/v1/sessions/:id/history[?limit=N&before_id=ID]` — the session's
/// transcript, oldest first.
///
/// The window is additive and off by default: no parameters returns the whole
/// history, byte-identical to the historical response. `limit=N` returns the
/// newest N messages; adding `before_id=ID` returns the newest N older than
/// that message id — the cursor a client walks backwards to backfill a long
/// thread after painting its tail. `message_count` is the number of messages
/// in THIS response (its historical meaning), so a client that sees
/// `history.len() == limit` knows more may exist and pages until a short page
/// arrives.
pub(super) async fn get_session_history(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Query(query): Query<HistoryQuery>,
) -> Response {
    let sessions = state.runtime.sessions();
    let windowed = query.limit.is_some()
        || query.before_id.is_some()
        || query.after_id.is_some()
        || query.oldest_first;
    let (history, history_offset) = if windowed {
        sessions
            .history_page(
                &session_id,
                query.limit,
                query.before_id,
                query.after_id,
                query.oldest_first,
            )
            .await
    } else {
        (sessions.history(&session_id).await, 0)
    };

    if history.is_empty() && sessions.metadata(&session_id).await.is_none() {
        return json_value(serde_json::json!({
            "error": format!("Session '{}' not found", session_id)
        }));
    }

    let message_count = history.len();
    let history_total = sessions.history_length(&session_id).await;
    Json(SessionHistoryResponse {
        history,
        message_count,
        session_id,
        history_total,
        // to the historical one (and 0 would be a lie there only if a
        // concurrent append landed mid-read, which no client can act on).
        history_offset: windowed.then_some(history_offset),
    })
    .into_response()
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct HistoryQuery {
    /// Newest-side cap. Absent = no cap (full history). `0` returns an empty
    /// window — a well-defined answer for a caller that asked for nothing.
    limit: Option<usize>,
    /// Exclusive upper bound on the message id — the backward-paging cursor.
    before_id: Option<i64>,
    /// Exclusive lower bound on the message id — the forward-paging cursor.
    after_id: Option<i64>,
    /// Return the initial window from the beginning rather than the tail.
    /// `bool` is a required serde field unless defaulted — without this, the
    /// no-parameter full-history read (the historical contract) would 400.
    #[serde(default)]
    oldest_first: bool,
}

/// `GET /api/v1/sessions/search?q=<term>&limit=<n>` — message-content search
/// across sessions. The desktop sidebar filter matches title/metadata only;
/// this finds what was actually *said*, returning one
/// hit per session (the most recent matching user/assistant message, with a
/// bounded snippet) newest first. `q` is required (trimmed; empty → `400`);
/// `limit` defaults to 20 and is clamped to `[1, 100]`.
pub(super) async fn search_sessions(
    State(state): State<TransportState>,
    Query(query): Query<SearchSessionsQuery>,
) -> Response {
    let term = query.q.unwrap_or_default().trim().to_string();
    if term.is_empty() {
        return json_error_message("`q` is required — nothing to search for");
    }
    let limit = query.limit.unwrap_or(20).clamp(1, 100);
    let hits = state.runtime.sessions().search_messages(&term, limit).await;
    // Routing decisions live in `router_runs`, never `messages` — without
    // this scan the Auto transparency data stays invisible to the search
    // surface even though the recall path finds it (#766). Additive keys:
    // older clients keep reading `hits`/`count` untouched.
    let decisions = state
        .runtime
        .sessions()
        .search_router_decisions(&term, limit)
        .await;
    json_value(serde_json::json!({
        "query": term,
        "hits": hits,
        "count": hits.len(),
        "decisions": decisions,
        "decision_count": decisions.len(),
    }))
}

#[derive(Debug, Deserialize)]
pub(super) struct SearchSessionsQuery {
    q: Option<String>,
    limit: Option<usize>,
}

/// `GET /api/v1/sessions/:id/history` body — typed, one-pass serialization
/// of the app's largest body (the full transcript).
#[derive(serde::Serialize)]
struct SessionHistoryResponse {
    history: Vec<runtime::memory::Message>,
    message_count: usize,
    session_id: String,
    history_total: usize,
    /// The count of transcript rows on the window's unloaded side (only
    /// present on a windowed read): tail-side reads count rows above the
    /// window, `oldest_first` head reads count rows below it. A windowed
    /// client's absolute offset for backfill/paging decisions.
    #[serde(skip_serializing_if = "Option::is_none")]
    history_offset: Option<usize>,
}

pub(super) async fn get_session_runs(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Query(query): Query<AuditQuery>,
) -> Response {
    let sessions = state.runtime.sessions();
    if !sessions.exists(&session_id).await {
        return json_value(serde_json::json!({
            "error": format!("Session '{}' not found", session_id)
        }));
    }
    let runs = match state
        .session_service()
        .list_runs(
            &session_id,
            query.limit.unwrap_or(20).min(100),
            query.detail.unwrap_or(true),
        )
        .await
    {
        Ok(runs) => runs,
        Err(error) => return json_error_message(error),
    };
    let active_run = if query.detail.unwrap_or(true) {
        state
            .active_run_for_session(&session_id)
            .await
            .map(|run| ActiveRunView::Full(Box::new(run)))
    } else {
        state
            .active_run_light_for_session(&session_id)
            .await
            .map(ActiveRunView::Light)
    };
    // The pool's per-agent map only fills when the OxLoop starts, and its
    // entry can be superseded or cleared while the dispatch-lifecycle ticket
    // still holds — a live run must never read as absent here: the desktop's
    // run adoption (Stop button, live view) keys on `active_run`.
    //
    // The WATCH view, not the dispatch view: a swarm child's OxLoop runs on a
    // scoped `Agent` outside the pool and its ticket is deliberately not
    // top-level, so both earlier reads miss it — while its own thread is
    // exactly the surface showing it. Its activity envelopes already ride this
    // session's re-attach stream, so reporting the run identity is what makes
    // a child transcript stream live (tokens/s, tools, Stop) instead of
    // reading as a run that stopped mid-flight.
    let supervisor = state.runtime.runs();
    let active_run = match active_run {
        Some(view) => {
            let generation_id = supervisor
                .snapshot(view.run_id())
                .await
                .ok()
                .flatten()
                .map(|snapshot| snapshot.ticket.generation_id);
            Some(SessionActiveRun {
                view,
                generation_id,
            })
        }
        None => supervisor
            .session_watch_snapshot(&session_id)
            .await
            .map(|snapshot| SessionActiveRun {
                view: ActiveRunView::Light(runtime::agent::ActiveRunLight::from_supervisor_ticket(
                    &snapshot.ticket,
                )),
                generation_id: Some(snapshot.ticket.generation_id),
            }),
    };

    // The per-run durable cost lines, keyed by each run's own answer row. One
    // grouped step-timing read covers every run; a read
    // failure degrades to no lines, since the line is decoration and never a
    // reason to fail a thread open.
    let run_usage = match runtime::session_run_usage(&state.runtime, &runs).await {
        Ok(usage) => usage,
        Err(error) => {
            tracing::warn!(error = %error, "Failed to read per-run usage");
            Vec::new()
        }
    };

    Json(SessionRunsResponse {
        active_run,
        run_count: runs.len(),
        runs,
        run_usage,
        runtime: runtime::agent::OXLOOP_RUNTIME,
        session_id,
    })
    .into_response()
}

/// `GET /api/v1/sessions/:id/oxloop` body — typed, one-pass serialization so
/// the run array (with per-run children under `detail=true`) never becomes a
/// `serde_json::Value` tree.
#[derive(serde::Serialize)]
struct SessionRunsResponse {
    active_run: Option<SessionActiveRun>,
    run_count: usize,
    runs: Vec<runtime::memory::AgentRunRecord>,
    /// One durable cost line per run, in `runs` order — the transcript hangs
    /// each under that run's own answer row (`final_message_id`).
    run_usage: Vec<runtime::RunUsageEntry>,
    runtime: &'static str,
    session_id: String,
}

/// The `active_run` wire shape by detail level: `detail=true` (the
/// hydration path) keeps the full live [`runtime::agent::RunState`];
/// `detail=false` (the 3 s poll path) ships the light view whose consumers
/// (run-watch stall clock, activity strip) read identity, liveness, the
/// newest event stamp, and the in-flight step. Untagged: the variant
/// serializes as the bare shape either way.
#[derive(serde::Serialize)]
#[serde(untagged)]
enum ActiveRunView {
    Full(Box<runtime::agent::RunState>),
    Light(runtime::agent::ActiveRunLight),
}

impl ActiveRunView {
    fn run_id(&self) -> &str {
        match self {
            Self::Full(run) => &run.run_id,
            Self::Light(run) => &run.run_id,
        }
    }
}

#[derive(Serialize)]
struct SessionActiveRun {
    #[serde(flatten)]
    view: ActiveRunView,
    #[serde(skip_serializing_if = "Option::is_none")]
    generation_id: Option<u64>,
}

#[derive(Deserialize)]
pub(super) struct SessionCancelQuery {
    expected_generation: Option<u64>,
    expected_run_id: Option<String>,
}

pub(super) async fn cancel_session_run(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Query(query): Query<SessionCancelQuery>,
) -> Response {
    let cancelled = if query.expected_generation.is_some() || query.expected_run_id.is_some() {
        if let Err(error) = state
            .runtime
            .runs()
            .cancel_guarded_session_run(
                &session_id,
                query.expected_generation,
                query.expected_run_id.as_deref(),
            )
            .await
        {
            return super::command_center::cancel_refusal(&error);
        }
        true
    } else {
        cancel_session_work(&state, &session_id).await
    };
    let (goal_paused, worker_parked) = if cancelled {
        park_session_work(&state, &session_id).await
    } else {
        (false, false)
    };
    json_value(serde_json::json!({
        "session_id": session_id,
        "runtime": runtime::agent::OXLOOP_RUNTIME,
        "cancelled": cancelled,
        "goal_paused": goal_paused,
        "worker_parked": worker_parked
    }))
}

async fn cancel_session_work(state: &TransportState, session_id: &str) -> bool {
    let fired = state.runtime.runs().cancel_session_runs(session_id).await;
    let pool_cancelled = state
        .agent_pool()
        .await
        .cancel_session(&session_id.to_string())
        .await;
    pool_cancelled || fired > 0
}

async fn park_session_work(state: &TransportState, session_id: &str) -> (bool, bool) {
    let goal_paused = matches!(
        runtime::goal::park_for_operator_stop(&state.runtime, session_id).await,
        Ok(Some(_))
    );
    let worker_parked = state
        .runtime
        .park_work_for_operator_stop(session_id)
        .await
        .unwrap_or(false);
    (goal_paused, worker_parked)
}
