//! Session workspace-state management: undo and diff since the last
//! checkpoint, transcript clear, AGENTS.md init, git status and bootstrap,
//! the checkpoint list/restore/diff trio, and the project-memory CRUD trio.
//! All effects flow through the runtime checkpoint services (shadow git
//! repo) and the session store — this module is transport glue only.

use super::json_error;
use super::json_error_message;
use super::json_feature_disabled;
use super::json_value;
use super::session_api::{session_metadata_for_route, session_not_found};
use super::TransportState;
use axum::extract::Path;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::Json;

/// `POST /api/v1/sessions/:id/undo` — revert the workspace to the most
/// recent checkpoint and pop it, so a repeated undo walks back one edit at a
/// time. The `/undo` slash command's REST+CLI parity: the same action, an
/// operator-authorized structured payload (`undid` + `reverted` paths +
/// `checkpoint` hash) instead of the slash surface's prose.
pub(super) async fn undo_session(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    if !state
        .runtime
        .generation()
        .config
        .agent
        .loop_config
        .checkpoint_tools
    {
        return json_feature_disabled("checkpoints");
    }
    if session_metadata_for_route(&state, &session_id)
        .await
        .is_err()
    {
        return session_not_found(&session_id);
    }
    match runtime::checkpoints::undo_last_checkpoint(&state.runtime, &session_id).await {
        Ok(Some(outcome)) => {
            let checkpoint = &outcome.snapshot[..outcome.snapshot.len().min(12)];
            json_value(serde_json::json!({
                "session_id": session_id,
                "undid": true,
                "reverted": outcome.reverted,
                "checkpoint": checkpoint,
                "message": format!(
                    "Undid the last edit: {} path(s) reverted (checkpoint {}).",
                    outcome.reverted.len(),
                    checkpoint
                ),
            }))
        }
        Ok(None) => json_value(serde_json::json!({
            "session_id": session_id,
            "undid": false,
            "reverted": [],
            "checkpoint": null,
            "message": "Nothing to undo — no edit has been checkpointed in this workspace yet.",
        })),
        Err(error) => json_error_message(error),
    }
}

/// `GET /api/v1/sessions/:id/diff` — the last AI edit's diff (changes since
/// the last checkpoint), the `/diff` slash command's REST+CLI parity. The
/// same 8k-char cap as the slash path applies; `truncated` reports it.
pub(super) async fn session_diff(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    if !state
        .runtime
        .generation()
        .config
        .agent
        .loop_config
        .checkpoint_tools
    {
        return json_feature_disabled("checkpoints");
    }
    if session_metadata_for_route(&state, &session_id)
        .await
        .is_err()
    {
        return session_not_found(&session_id);
    }
    const DIFF_CAP_CHARS: usize = 8000;
    let diff = match runtime::checkpoints::diff_last_edit(&state.runtime, &session_id).await {
        Ok(diff) => diff,
        Err(error) => return json_error_message(error),
    };
    if diff.trim().is_empty() {
        return json_value(serde_json::json!({
            "session_id": session_id,
            "diff": "",
            "truncated": false,
        }));
    }
    let (body, truncated) = if diff.len() > DIFF_CAP_CHARS {
        // Slice at the nearest char boundary so a multibyte character is
        // never split mid-sequence (same guard as the slash path).
        let mut end = DIFF_CAP_CHARS;
        while !diff.is_char_boundary(end) {
            end -= 1;
        }
        (&diff[..end], true)
    } else {
        (diff.as_str(), false)
    };
    json_value(serde_json::json!({
        "session_id": session_id,
        "diff": body,
        "truncated": truncated,
    }))
}

/// `POST /api/v1/sessions/:id/commit-message` — draft a commit message for
/// the session workspace's repository changes with a one-shot provider call
/// over the working-tree diff. Pure read of the repository: nothing is
/// staged or committed. An optional `{note}` steers the draft ("focus on the
/// migration"). Errors are informative, not failures of the session: a clean
/// tree, a non-git workspace, and a provider outage each return their own
/// message.
pub(super) async fn draft_commit_message(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    body: Option<Json<serde_json::Value>>,
) -> Response {
    if session_metadata_for_route(&state, &session_id)
        .await
        .is_err()
    {
        return session_not_found(&session_id);
    }
    let note = body
        .as_ref()
        .and_then(|Json(value)| value.get("note"))
        .and_then(serde_json::Value::as_str);
    match runtime::commit_message::draft_commit_message(&state.runtime, &session_id, note).await {
        Ok(message) => json_value(serde_json::json!({
            "session_id": session_id,
            "message": message,
        })),
        Err(error) => json_error_message(error),
    }
}

/// `POST /api/v1/sessions/:id/clear` — truncate the session transcript only.
/// Goal, settings, and work state survive (unlike `clear_history`, which
/// deletes the whole session row). The `/clear` slash command's REST+CLI
/// parity.
pub(super) async fn clear_session(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    if session_metadata_for_route(&state, &session_id)
        .await
        .is_err()
    {
        return session_not_found(&session_id);
    }
    let sessions = state.runtime.sessions();
    let count = sessions.history_length(&session_id).await;
    if count == 0 {
        return json_value(serde_json::json!({
            "session_id": session_id,
            "cleared": 0,
            "message": "Nothing to clear — the transcript is already empty.",
        }));
    }
    match sessions.truncate_messages_from_index(&session_id, 0).await {
        Ok(_) => json_value(serde_json::json!({
            "session_id": session_id,
            "cleared": count,
            "message": format!(
                "Cleared {count} messages from the session transcript. The goal and session settings are kept."
            ),
        })),
        Err(error) => json_error_message(error),
    }
}

/// `POST /api/v1/sessions/:id/init` — analyze the session workspace and
/// scaffold a starter AGENTS.md from the detected project stack (the `/init`
/// slash command's REST+CLI parity). Written only when no AGENTS.md exists,
/// so operator content is never overwritten.
pub(super) async fn init_session(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    if session_metadata_for_route(&state, &session_id)
        .await
        .is_err()
    {
        return session_not_found(&session_id);
    }
    let workspace = match runtime::checkpoints::session_workspace(&state.runtime, &session_id).await
    {
        Ok(path) => path,
        Err(error) => return json_error_message(error),
    };
    match runtime::project_init::scaffold_agents_md(&workspace) {
        Ok(outcome) => {
            let message = if outcome.written {
                format!(
                    "Created {} from the detected project stack — edit it to fit, and the agent will load it on every context build.",
                    outcome.path
                )
            } else {
                format!(
                    "{} already exists — left untouched. Delete it and run /init again to regenerate from the detected stack.",
                    outcome.path
                )
            };
            json_value(serde_json::json!({
                "session_id": session_id,
                "written": outcome.written,
                "path": outcome.path,
                "message": message,
            }))
        }
        Err(error) => json_error_message(error),
    }
}

/// `GET /api/v1/sessions/:id/git-status` — on-demand git status for the
/// session's resolved workspace. Returns `{ is_clean, dirty_files, head,
/// branch }`. Used by the desktop UI to surface dirty-tree state for project
/// sessions without running a message. Computed per-call (not cached) so it's
/// only hit when the UI needs it, not on every session list load.
pub(super) async fn get_session_git_status(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let workspace = {
        let sessions = state.runtime.sessions();
        if sessions.metadata(&session_id).await.is_none()
            && sessions.history(&session_id).await.is_empty()
        {
            return session_not_found(&session_id);
        }
        state.workspace_for_session(&session_id).await
    };
    match runtime::git::repo_status(&workspace).await {
        Ok(status) => json_value(serde_json::json!({
            "session_id": session_id,
            "is_clean": status.is_clean,
            "dirty_files": status.dirty_files,
            "head": status.head,
            "branch": status.branch,
        })),
        Err(error) => json_error(
            StatusCode::NOT_FOUND,
            format!(
                "git status unavailable for {}: {}",
                workspace.display(),
                error
            ),
        ),
    }
}

/// `POST /api/v1/sessions/:id/git-bootstrap` — initialize the session's
/// workspace as a Git repository with a baseline commit, so swarm isolation
/// (detached worktrees branching from HEAD) can run on workspaces that were
/// never git repos. Unlike the New Project empty-folder init, this handles a
/// **non-empty** tree: the current contents are committed as the baseline
/// (`git add -A`, respecting `.gitignore`). Safe by construction — command-
/// local identity/signing overrides (the user's Git config is untouched), no
/// remotes, no-op on an existing repository, `.git` rolled back on failure.
/// Operator surface only (the model-facing alternative is the sandboxed
/// `git init` that the command-policy approval gate blocks).
pub(super) async fn bootstrap_workspace_repo(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    if session_metadata_for_route(&state, &session_id)
        .await
        .is_err()
    {
        return session_not_found(&session_id);
    }
    match runtime::git_bootstrap::ensure_workspace_repository(&state.runtime, &session_id).await {
        Ok(initialized) => json_value(serde_json::json!({
            "session_id": session_id,
            "initialized": initialized,
        })),
        Err(error) => json_error_message(error),
    }
}

/// `GET /api/v1/sessions/:id/checkpoints` — list the session workspace's
/// checkpoint commits (hash + subject), newest first. The operator's view of
/// the model-facing `workspace_snapshot` tool's shadow repo.
pub(super) async fn list_checkpoints(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    if !state
        .runtime
        .generation()
        .config
        .agent
        .loop_config
        .checkpoint_tools
    {
        return json_feature_disabled("checkpoints");
    }
    if session_metadata_for_route(&state, &session_id)
        .await
        .is_err()
    {
        return session_not_found(&session_id);
    }
    match runtime::checkpoints::list_checkpoints(&state.runtime, &session_id).await {
        Ok(entries) => json_value(serde_json::json!({
            "session_id": session_id,
            "checkpoints": entries,
        })),
        Err(error) => json_error_message(error),
    }
}

/// `POST /api/v1/sessions/:id/checkpoints/restore` — rewind the session
/// workspace to a checkpoint commit (`{"hash": "..."}`). Destructive by
/// design: the operator's undo for the model's `workspace_snapshot` /
/// `workspace_restore` tools.
pub(super) async fn restore_checkpoint(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(body): Json<serde_json::Value>,
) -> Response {
    if !state
        .runtime
        .generation()
        .config
        .agent
        .loop_config
        .checkpoint_tools
    {
        return json_feature_disabled("checkpoints");
    }
    if session_metadata_for_route(&state, &session_id)
        .await
        .is_err()
    {
        return session_not_found(&session_id);
    }
    let hash = body
        .get("hash")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    if hash.is_empty() {
        // Client-input validation — `Error::Gateway` keeps this in the 400
        // bucket. `Error::Agent` is reserved for server/agent failures, which
        // map to 5xx.
        return json_error_message(shared::error::Error::Gateway(
            "checkpoint restore requires a non-empty 'hash'".to_string(),
        ));
    }
    match runtime::checkpoints::restore_checkpoint(&state.runtime, &session_id, hash).await {
        Ok(reverted) => json_value(serde_json::json!({
            "session_id": session_id,
            "snapshot": hash,
            "reverted": reverted,
        })),
        Err(error) => json_error_message(error),
    }
}

/// `GET /api/v1/sessions/:id/checkpoints/:hash/diff` — diff the session
/// workspace against one checkpoint: what a restore to it would change (the
/// desktop sibling of the CLI `/diff`, one hash per checkpoint row). The
/// operator's pre-restore review; the shadow repo owns the diff.
pub(super) async fn diff_checkpoint(
    State(state): State<TransportState>,
    Path((session_id, hash)): Path<(String, String)>,
) -> Response {
    if !state
        .runtime
        .generation()
        .config
        .agent
        .loop_config
        .checkpoint_tools
    {
        return json_feature_disabled("checkpoints");
    }
    if session_metadata_for_route(&state, &session_id)
        .await
        .is_err()
    {
        return session_not_found(&session_id);
    }
    match runtime::checkpoints::diff_checkpoint(&state.runtime, &session_id, &hash).await {
        Ok(diff) => json_value(serde_json::json!({
            "session_id": session_id,
            "hash": hash,
            "diff": diff,
        })),
        Err(error) => json_error_message(error),
    }
}

/// `GET /api/v1/sessions/:id/memory` — read the session workspace's
/// project-memory file (the operator's view of the `project_memory` tool).
pub(super) async fn get_project_memory(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    if !state
        .runtime
        .generation()
        .config
        .agent
        .loop_config
        .project_memory
    {
        return json_feature_disabled("project_memory");
    }
    if session_metadata_for_route(&state, &session_id)
        .await
        .is_err()
    {
        return session_not_found(&session_id);
    }
    match runtime::project_memory::read_memory(&state.runtime, &session_id).await {
        Ok(content) => {
            // The caps and the retention numbers travel with the content so the
            // operator editor renders server truth. A client that hardcodes
            // these numbers drifts silently the moment a cap moves.
            let retention = content
                .as_deref()
                .map(runtime::project_memory::Retention::for_content);
            json_value(serde_json::json!({
                "session_id": session_id,
                "content": content,
                "retention": retention.map(|retention| retention.to_json()),
                "save_cap": runtime::project_memory::MAX_PROJECT_MEMORY_CHARS,
                "injection_cap": runtime::project_memory::MAX_PROJECT_MEMORY_INJECTION_CHARS,
            }))
        }
        Err(error) => json_error_message(error),
    }
}

/// `PUT /api/v1/sessions/:id/memory` — rewrite the session workspace's
/// project-memory file (`{"content": "..."}`). The operator seeds or
/// corrects what the model remembers; the file is injected into every
/// future context build.
pub(super) async fn put_project_memory(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Json(body): Json<serde_json::Value>,
) -> Response {
    if !state
        .runtime
        .generation()
        .config
        .agent
        .loop_config
        .project_memory
    {
        return json_feature_disabled("project_memory");
    }
    if session_metadata_for_route(&state, &session_id)
        .await
        .is_err()
    {
        return session_not_found(&session_id);
    }
    let content = body
        .get("content")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    match runtime::project_memory::write_memory(&state.runtime, &session_id, content).await {
        Ok(retention) => json_value(serde_json::json!({
            "session_id": session_id,
            "written": true,
            "retention": retention.to_json(),
        })),
        Err(error) => json_error_message(error),
    }
}

/// `DELETE /api/v1/sessions/:id/memory` — remove the session workspace's
/// project-memory file.
pub(super) async fn delete_project_memory(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    if !state
        .runtime
        .generation()
        .config
        .agent
        .loop_config
        .project_memory
    {
        return json_feature_disabled("project_memory");
    }
    if session_metadata_for_route(&state, &session_id)
        .await
        .is_err()
    {
        return session_not_found(&session_id);
    }
    match runtime::project_memory::clear_memory(&state.runtime, &session_id).await {
        Ok(removed) => json_value(serde_json::json!({
            "session_id": session_id,
            "removed": removed,
        })),
        Err(error) => json_error_message(error),
    }
}
