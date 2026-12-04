//! Swarm child artifact review and apply routes — Phase 3 of the execution UX overhaul.
//!
//! After a `workspace_write` child finishes, its worktree changes are captured as a
//! host-authored commit + durable ref (`refs/oxagent/swarm/<run_id>/<child_index>`)
//! and stored on the child's flight receipt. These routes let the operator:
//!
//! - Review the artifact summary and full diff
//! - Apply the changes to the parent project via cherry-pick
//! - Discard the artifact (clean up the durable ref)
//!
//! All routes resolve the run and child from durable SQLite rows and validate
//! session ownership. Apply requires a clean target tree and an `expected_head`
//! to prevent time-of-check/time-of-use races.

use super::{json_error, json_error_message, json_not_found, json_value, TransportState};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::Response,
    Json,
};
use serde::Deserialize;
use std::sync::Arc;

/// Resolve the session's workspace from the run handle's session id.
#[allow(clippy::result_large_err)]
async fn workspace_for_run(
    state: &TransportState,
    session_id: &str,
) -> Result<std::path::PathBuf, Response> {
    Ok(state.workspace_for_session(session_id).await)
}

/// Read the child's artifact metadata from the flight receipt.
///
/// Returns the receipt metadata (which holds `integration_state`, `artifact_ref`,
/// `artifact_commit`, etc.) and the `changes_diff` string.
#[allow(clippy::result_large_err)]
async fn child_artifact_from_receipt(
    state: &TransportState,
    child_session_id: &str,
) -> Result<(Option<String>, serde_json::Map<String, serde_json::Value>), Response> {
    let Some(receipt) = state
        .receipt_service()
        .child_artifact(&child_session_id.to_string())
        .await
        .map_err(json_error_message)?
    else {
        return Err(json_not_found("Child receipt", child_session_id));
    };
    let metadata = receipt.metadata.as_object().cloned().unwrap_or_default();
    let diff = receipt.changes_diff;
    Ok((diff, metadata))
}

/// Resolve a child session id from the persisted run/child rows.
#[allow(clippy::result_large_err)]
async fn child_session_id_for_index(
    state: &TransportState,
    session_id: &str,
    run_id: &str,
    child_index: usize,
) -> Result<String, Response> {
    let Some(run) = state
        .runtime
        .durable_runs()
        .swarm_run(run_id)
        .await
        .map_err(json_error_message)?
    else {
        return Err(json_not_found("Swarm run", run_id));
    };
    if run.session_id != session_id {
        return Err(json_not_found("Swarm run", run_id));
    }
    let children = state
        .runtime
        .durable_runs()
        .swarm_children(run_id)
        .await
        .map_err(json_error_message)?;
    let Some(child) = children
        .into_iter()
        .find(|child| child.child_index == child_index as i64)
    else {
        return Err(json_not_found(
            "Child",
            &format!("{}/{}", run_id, child_index),
        ));
    };
    Ok(child.child_session_id)
}

/// Body for `POST .../children/:child_index/apply`.
#[derive(Debug, Deserialize)]
pub(super) struct ApplyArtifactRequest {
    /// The HEAD the caller expects the target branch to be at. The server
    /// checks this before cherry-picking to prevent a time-of-check/time-of-use
    /// race where the parent branch moves between the review and the apply.
    pub expected_head: String,
}

/// `GET /sessions/:session_id/swarm/runs/:run_id/children/:child_index/artifact`
///
/// Returns the artifact summary from the child's flight receipt: status,
/// changed files, insertions/deletions, base/head revisions, integration state,
/// and artifact ref metadata.
pub(super) async fn get_child_artifact(
    State(state): State<TransportState>,
    Path((session_id, run_id, child_index)): Path<(String, String, usize)>,
) -> Response {
    let child_session_id =
        match child_session_id_for_index(&state, &session_id, &run_id, child_index).await {
            Ok(id) => id,
            Err(response) => return response,
        };

    let (_diff, metadata) = match child_artifact_from_receipt(&state, &child_session_id).await {
        Ok(v) => v,
        Err(response) => return response,
    };

    let integration_state = metadata
        .get("integration_state")
        .and_then(|v| v.as_str())
        .unwrap_or("no_changes");

    // The parent project's current HEAD — the value the apply TOCTOU guard
    // (`apply_under_lock`) compares `expected_head` against. The desktop needs
    // this to send a correct `expected_head`; without it, it was sending the
    // child's `head_revision` (a different commit) and apply could only
    // succeed by accident. Best-effort: a non-project session has no workspace
    // git repo, so `head` is null there (apply is a no-op for those anyway).
    let workspace = state.workspace_for_session(&session_id).await;
    let head = runtime::git::current_head(&workspace).await.ok();

    json_value(serde_json::json!({
        "swarm_run_id": run_id,
        "session_id": session_id,
        "child_index": child_index,
        "child_session_id": child_session_id,
        "integration_state": integration_state,
        "artifact_ref": metadata.get("artifact_ref"),
        "artifact_commit": metadata.get("artifact_commit"),
        "base_revision": metadata.get("base_revision"),
        "head_revision": metadata.get("head_revision"),
        "head": head,
        "changed_file_count": metadata.get("changed_file_count"),
        "insertions": metadata.get("insertions"),
        "deletions": metadata.get("deletions"),
    }))
}

/// `GET /sessions/:session_id/swarm/runs/:run_id/children/:child_index/diff`
///
/// Returns the full captured diff from the child's flight receipt `changes_diff`
/// field. The diff was captured by `capture_worktree_artifact` before the
/// worktree was disposed.
pub(super) async fn get_child_diff(
    State(state): State<TransportState>,
    Path((session_id, run_id, child_index)): Path<(String, String, usize)>,
) -> Response {
    let child_session_id =
        match child_session_id_for_index(&state, &session_id, &run_id, child_index).await {
            Ok(id) => id,
            Err(response) => return response,
        };

    let (diff, metadata) = match child_artifact_from_receipt(&state, &child_session_id).await {
        Ok(v) => v,
        Err(response) => return response,
    };

    let integration_state = metadata
        .get("integration_state")
        .and_then(|v| v.as_str())
        .unwrap_or("no_changes");

    json_value(serde_json::json!({
        "swarm_run_id": run_id,
        "session_id": session_id,
        "child_index": child_index,
        "child_session_id": child_session_id,
        "status": integration_state,
        "diff": diff,
        "base_revision": metadata.get("base_revision"),
        "head_revision": metadata.get("head_revision"),
        "artifact_commit": metadata.get("artifact_commit"),
    }))
}

/// `POST /sessions/:session_id/swarm/runs/:run_id/children/:child_index/apply`
///
/// Cherry-pick the child's captured commit onto the parent project. Requires:
/// - A clean target tree (no uncommitted changes)
/// - `expected_head` matching the current HEAD of the target branch (TOCTOU guard)
///
/// On success, deletes the durable ref and updates integration state to
/// `"applied"`. On conflict, aborts the cherry-pick, keeps the ref, and
/// updates integration state to `"conflict"` with diagnostics.
///
/// Body: `{ expected_head: string }`
pub(super) async fn apply_child_artifact(
    State(state): State<TransportState>,
    Path((session_id, run_id, child_index)): Path<(String, String, usize)>,
    Json(req): Json<ApplyArtifactRequest>,
) -> Response {
    let child_session_id =
        match child_session_id_for_index(&state, &session_id, &run_id, child_index).await {
            Ok(id) => id,
            Err(response) => return response,
        };

    // Resolve the project workspace for the parent session.
    let workspace = match workspace_for_run(&state, &session_id).await {
        Ok(w) => w,
        Err(response) => return response,
    };

    // Read the artifact commit from receipt metadata BEFORE taking the workspace
    // lock (receipt lookup hits the memory store, not the repo). Doing this
    // outside the lock keeps the critical section as tight as possible.
    let (_, metadata) = match child_artifact_from_receipt(&state, &child_session_id).await {
        Ok(v) => v,
        Err(response) => return response,
    };

    let commit_sha = metadata
        .get("artifact_commit")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let ref_name = metadata
        .get("artifact_ref")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    let Some(commit) = commit_sha else {
        return json_error(
            StatusCode::NOT_FOUND,
            "No artifact commit found for this child (child may have had no changes).",
        );
    };

    // A discarded artifact is terminal (R25): discard deletes the
    // durable ref, but the commit object — and the receipt's `artifact_commit`
    // — both survive, so without this gate a stale inspector or a raw API call
    // could cherry-pick discarded work right back onto the workspace. The
    // desktop already hides the Apply button for non-pending states; the
    // server must not rely on that.
    let integration_state = metadata
        .get("integration_state")
        .and_then(|v| v.as_str())
        .unwrap_or("pending_review");
    if integration_state == "discarded" {
        return json_error(
            StatusCode::CONFLICT,
            "This child's artifact was discarded — its changes can no longer be applied.",
        );
    }

    // Validate the artifact commit is a hex SHA before handing it to git. The
    // value originates from receipt metadata (host-authored, but stored as
    // arbitrary text); argv-splitting already prevents shell injection, but a
    // tampered receipt could otherwise point cherry-pick at an arbitrary ref.
    // Accept abbreviated (>=7) or full (40) lowercase hex. See [P2] apply TOCTOU.
    if !is_hex_sha(&commit) {
        return json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("Artifact commit '{commit}' is not a valid hex SHA."),
        );
    }

    // Acquire a per-workspace serial lock so the clean-tree + expected-head
    // checks and the cherry-pick run atomically. Without this, two concurrent
    // applies for children sharing a parent workspace can both pass the checks,
    // then the second cherry-picks onto a moved HEAD. See [P2] apply TOCTOU.
    let workspace_lock = workspace_apply_lock(&state, &workspace).await;

    // The check-and-apply window runs under the per-workspace lock.
    let result = apply_under_lock(&workspace, &req.expected_head, &commit, &ref_name).await;
    drop(workspace_lock);

    match result {
        Ok(ApplyOutcome::Applied { new_head }) => {
            update_receipt_integration_state(&state, &child_session_id, "applied").await;
            update_child_row_integration_state(&state, &run_id, child_index, "applied").await;
            json_value(serde_json::json!({
                "swarm_run_id": run_id,
                "session_id": session_id,
                "child_index": child_index,
                "status": "applied",
                "new_head": new_head,
            }))
        }
        Ok(ApplyOutcome::Conflict { message }) => {
            // Conflict: abort already happened inside cherry_pick, repo is clean.
            update_receipt_integration_state(&state, &child_session_id, "conflict").await;
            update_child_row_integration_state(&state, &run_id, child_index, "conflict").await;
            json_value(serde_json::json!({
                "swarm_run_id": run_id,
                "session_id": session_id,
                "child_index": child_index,
                "status": "conflict",
                "message": message,
            }))
        }
        Ok(ApplyOutcome::Rejected(response)) => response,
        Err(error) => json_error_message(error),
    }
}

/// Outcome of a locked apply attempt.
enum ApplyOutcome {
    Applied {
        new_head: String,
    },
    Conflict {
        message: String,
    },
    /// A guard rejected the apply (dirty tree or stale HEAD) — the wrapped
    /// Response carries the 409.
    Rejected(Response),
}

/// Run the clean-tree + expected-head checks and the cherry-pick under the
/// already-acquired per-workspace lock. Returns the outcome or a reject
/// response. See AUDIT_REPORT.md [P2] apply_child_artifact TOCTOU.
async fn apply_under_lock(
    workspace: &std::path::Path,
    expected_head: &str,
    commit: &str,
    ref_name: &Option<String>,
) -> Result<ApplyOutcome, shared::error::Error> {
    // 1. Check clean tree.
    match runtime::git::repo_is_clean(workspace).await? {
        true => {} // clean — proceed
        false => {
            return Ok(ApplyOutcome::Rejected(json_error(
                StatusCode::CONFLICT,
                "Target tree has uncommitted changes. Commit or stash them before applying.",
            )));
        }
    }

    // 2. Check expected_head matches current HEAD.
    let head = runtime::git::current_head(workspace).await?;
    if head != expected_head.trim() {
        return Ok(ApplyOutcome::Rejected(json_error(
            StatusCode::CONFLICT,
            format!(
                "Expected HEAD '{}' does not match current HEAD '{head}'. \
                 The target branch has moved since the review. Rebase or reset and retry.",
                expected_head.trim()
            ),
        )));
    }

    // 3. Cherry-pick the commit (still under the lock — HEAD can't move here).
    let outcome = match runtime::git::cherry_pick(workspace, commit).await? {
        runtime::git::CherryPickResult::Applied { new_head } => {
            // Success: delete the durable ref.
            if let Some(ref_name) = ref_name {
                let _ = runtime::git::delete_ref(workspace, ref_name).await;
            }
            ApplyOutcome::Applied { new_head }
        }
        runtime::git::CherryPickResult::Conflict { message } => ApplyOutcome::Conflict { message },
    };
    Ok(outcome)
}

/// Acquire (or lazily create) the per-workspace serial apply lock. The returned
/// `Arc<Mutex<()>>` is the lock to `.lock().await` for the check-and-cherry-pick
/// window in `apply_child_artifact`. Canonical keying so two paths to the same
/// workspace share one lock.
async fn workspace_apply_lock(
    state: &TransportState,
    workspace: &std::path::Path,
) -> Arc<tokio::sync::Mutex<()>> {
    let key = workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf());
    // Fast path: an existing lock for this workspace.
    if let Some(lock) = state.workspace_apply_locks.read().await.get(&key).cloned() {
        return lock;
    }
    // Slow path: create on first use under a write guard. `entry().or_default`
    // yields the existing entry if another request raced one in.
    state
        .workspace_apply_locks
        .write()
        .await
        .entry(key)
        .or_default()
        .clone()
}

/// True if `s` looks like a git hex SHA — abbreviated (>=7) or full (40),
/// lowercase/uppercase hex. Rejects anything that could be interpreted as a
/// ref/branch/tag.
fn is_hex_sha(s: &str) -> bool {
    let len = s.len();
    if !(7..=40).contains(&len) {
        return false;
    }
    s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `POST /sessions/:session_id/swarm/runs/:run_id/children/:child_index/discard`
///
/// Delete the durable ref and mark the artifact as discarded. Idempotent:
/// already-discarded or missing artifacts return success without error.
pub(super) async fn discard_child_artifact(
    State(state): State<TransportState>,
    Path((session_id, run_id, child_index)): Path<(String, String, usize)>,
) -> Response {
    let child_session_id =
        match child_session_id_for_index(&state, &session_id, &run_id, child_index).await {
            Ok(id) => id,
            Err(response) => return response,
        };

    // Resolve the project workspace for the parent session.
    let workspace = match workspace_for_run(&state, &session_id).await {
        Ok(w) => w,
        Err(response) => return response,
    };

    // Read artifact ref from receipt metadata.
    let (_, metadata) = match child_artifact_from_receipt(&state, &child_session_id).await {
        Ok(v) => v,
        Err(response) => return response,
    };

    let ref_name = metadata
        .get("artifact_ref")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    // Delete the durable ref (best-effort: missing ref is not an error).
    if let Some(ref_name) = &ref_name {
        let _ = runtime::git::delete_ref(&workspace, ref_name).await;
    }

    // Update receipt integration state to "discarded".
    update_receipt_integration_state(&state, &child_session_id, "discarded").await;
    update_child_row_integration_state(&state, &run_id, child_index, "discarded").await;

    json_value(serde_json::json!({
        "swarm_run_id": run_id,
        "session_id": session_id,
        "child_index": child_index,
        "status": "discarded",
    }))
}

/// Body for `PATCH .../children/:child_index/activity`.
#[derive(Debug, Deserialize)]
pub(super) struct UpdateActivityRequest {
    /// JSON-serialized tool timeline (`null`/omitted leaves it unchanged).
    #[serde(default)]
    tool_timeline: Option<serde_json::Value>,
    /// JSON-serialized pending-approval card (`null` clears it).
    #[serde(default)]
    pending_approval: Option<serde_json::Value>,
}

/// `PATCH /sessions/:session_id/swarm/runs/:run_id/children/:child_index/activity`
///
/// Persist per-child live activity (tool timeline + pending approval card) so
/// the desktop survives a reload mid-run. The desktop fires this best-effort
/// (fire-and-forget) after each activity event; a missing run/child is a 404.
/// See AUDIT_REPORT.md [P3] toolTimeline/pendingApproval not persisted.
pub(super) async fn update_child_activity(
    State(state): State<TransportState>,
    Path((session_id, run_id, child_index)): Path<(String, String, i64)>,
    Json(req): Json<UpdateActivityRequest>,
) -> Response {
    // Validate the run + child exist (reuses the same resolver as the artifact
    // routes). We don't need the child session id itself, just the existence
    // check — child_index is the persistence key on swarm_children.
    let child_index_usize = match usize::try_from(child_index) {
        Ok(n) => n,
        Err(_) => return json_not_found("Child", &format!("{run_id}/{child_index}")),
    };
    if child_session_id_for_index(&state, &session_id, &run_id, child_index_usize)
        .await
        .is_err()
    {
        return json_not_found("Child", &format!("{run_id}/{child_index}"));
    }

    let tool_timeline_json = req
        .tool_timeline
        .and_then(|v| serde_json::to_string(&v).ok());
    let pending_approval_json = req
        .pending_approval
        .and_then(|v| serde_json::to_string(&v).ok());

    if let Err(error) = state
        .runtime
        .durable_runs()
        .update_swarm_child_activity(
            &run_id,
            child_index,
            tool_timeline_json.as_deref(),
            pending_approval_json.as_deref(),
        )
        .await
    {
        return json_error_message(error);
    }

    json_value(serde_json::json!({
        "swarm_run_id": run_id,
        "session_id": session_id,
        "child_index": child_index,
        "status": "updated",
    }))
}

/// Update the child's `swarm_children` row integration state alongside the
/// receipt. The row is the read projection behind the run snapshot and the
/// desktop wave grid — without this, an applied or discarded child keeps
/// Reading `pending_review` in every subsequent snapshot (R24).
/// Best-effort: a store failure logs and never fails the apply/discard.
async fn update_child_row_integration_state(
    state: &TransportState,
    run_id: &str,
    child_index: usize,
    integration_state: &str,
) {
    if let Err(error) = state
        .runtime
        .durable_runs()
        .update_swarm_child_integration_state(run_id, child_index as i64, integration_state)
        .await
    {
        tracing::warn!(
            error = %error,
            run_id,
            child_index,
            integration_state,
            "swarm: failed to update swarm_children integration state"
        );
    }
}

/// Update the `integration_state` field in the child's flight receipt metadata.
/// Best-effort: a missing receipt is silently ignored.
async fn update_receipt_integration_state(
    state: &TransportState,
    child_session_id: &str,
    new_state: &str,
) {
    let Ok(Some(mut receipt)) = state
        .receipt_service()
        .child_artifact(&child_session_id.to_string())
        .await
    else {
        return;
    };
    let _ = state
        .receipt_service()
        .set_child_artifact_integration_state(&mut receipt, new_state)
        .await;
}
