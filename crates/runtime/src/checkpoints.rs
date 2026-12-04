//! Operator checkpoint surface.
//!
//! The model-facing `workspace_snapshot` / `workspace_restore` tools (loop
//! 11) write into the workspace's shadow git repo; these service functions
//! give the OPERATOR the same view: list the snapshots (hash + reason) and
//! restore the workspace to one, from the CLI or the gateway. Restore is
//! destructive by design — it rewinds the workspace to the snapshot — and
//! rides the same `git::ShadowRepo` as the tools, so both sides can never
//! drift.

use std::path::PathBuf;

use shared::error::{Error, Result};

use crate::OxAgentRuntime;

/// One checkpoint commit in the session workspace's shadow repo.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct CheckpointEntry {
    /// The snapshot hash to pass to a restore.
    pub hash: String,
    /// The reason the snapshot was taken (its commit subject).
    pub subject: String,
}

/// Resolve the session's project root from its metadata (the same source the
/// agent's `session_workspace` uses), erroring when the session has none.
pub async fn session_workspace(runtime: &OxAgentRuntime, session_id: &str) -> Result<PathBuf> {
    let meta = runtime.sessions().metadata(&session_id.to_string()).await;
    let root = crate::agent::selected_project_root(meta.as_ref())
        .ok_or_else(|| Error::Agent(format!("session {session_id} has no project root set")))?;
    Ok(PathBuf::from(root))
}

/// List the workspace's checkpoint commits, newest first. The shadow repo's
/// root commit is always present (it is the empty baseline a restore can rewind
/// to), so a session that never snapshotted still returns one entry.
pub async fn list_checkpoints(
    runtime: &OxAgentRuntime,
    session_id: &str,
) -> Result<Vec<CheckpointEntry>> {
    let workspace = session_workspace(runtime, session_id).await?;
    let repo =
        git::ShadowRepo::open(&workspace, &workspace.join(".oxagent/checkpoints-git")).await?;
    let entries = repo.list().await?;
    Ok(entries
        .into_iter()
        .map(|(hash, subject)| CheckpointEntry { hash, subject })
        .collect())
}

/// Rewind the session workspace to a checkpoint commit. Returns the
/// workspace-relative paths that were reverted.
pub async fn restore_checkpoint(
    runtime: &OxAgentRuntime,
    session_id: &str,
    hash: &str,
) -> Result<Vec<String>> {
    let workspace = session_workspace(runtime, session_id).await?;
    let repo =
        git::ShadowRepo::open(&workspace, &workspace.join(".oxagent/checkpoints-git")).await?;
    let outcome = repo.restore(hash).await?;
    Ok(outcome.reverted)
}

/// Outcome of [`undo_last_checkpoint`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoOutcome {
    /// Workspace-relative paths reverted to the popped checkpoint.
    pub reverted: Vec<String>,
    /// The checkpoint the workspace was rewound to.
    pub snapshot: String,
}

/// Revert the workspace to the most recent checkpoint and pop it, so a
/// repeated undo walks back one edit at a time (undo the
/// last AI edit). The runner's auto-snapshot pins
/// a checkpoint before every mutation, so this is usually the state right
/// before the last edit. `Ok(None)` when there is nothing to undo: no
/// snapshot beyond the root commit **and** the worktree already matches the
/// root (the pre-mutation snapshot skips clean worktrees, so the first edit
/// in a fresh workspace is guarded only by the root — rewinding to it is
/// that edit's undo).
pub async fn undo_last_checkpoint(
    runtime: &OxAgentRuntime,
    session_id: &str,
) -> Result<Option<UndoOutcome>> {
    let workspace = session_workspace(runtime, session_id).await?;
    let repo =
        git::ShadowRepo::open(&workspace, &workspace.join(".oxagent/checkpoints-git")).await?;
    let head = repo.head().await?;
    if !repo.pop().await? {
        // HEAD is the root commit. The pre-mutation auto-snapshot skips
        // clean worktrees (`Snapshot::clean` — no commit), so the first AI
        // edit in a fresh workspace is guarded by no snapshot beyond the
        // root. That edit is still rewindable: when the worktree is dirty
        // against the root, restoring to the root is the "undo the last
        // edit" — without this, `/undo` could never revert a fresh
        // workspace's first edit even though the file sits right there.
        let dirty = repo.diff_worktree().await?;
        if dirty.diff.trim().is_empty() && dirty.untracked.is_empty() {
            return Ok(None);
        }
    }
    let outcome = repo.restore(&head).await?;
    Ok(Some(UndoOutcome {
        reverted: outcome.reverted,
        snapshot: head,
    }))
}

/// Diff the session workspace against the latest checkpoint — the last AI
/// edit's changes: the tracked `git diff HEAD` plus
/// a list of untracked non-ignored files the edit created. Empty when the
/// workspace matches the last checkpoint.
pub async fn diff_last_edit(runtime: &OxAgentRuntime, session_id: &str) -> Result<String> {
    let workspace = session_workspace(runtime, session_id).await?;
    let repo =
        git::ShadowRepo::open(&workspace, &workspace.join(".oxagent/checkpoints-git")).await?;
    let outcome = repo.diff_worktree().await?;
    Ok(render_diff(outcome))
}

/// Diff the session workspace against a specific checkpoint — what a restore
/// to `hash` would change (the desktop sibling of `diff_last_edit`, one hash
/// per checkpoint row). Errors when the hash is not in the shadow repo.
pub async fn diff_checkpoint(
    runtime: &OxAgentRuntime,
    session_id: &str,
    hash: &str,
) -> Result<String> {
    let workspace = session_workspace(runtime, session_id).await?;
    let repo =
        git::ShadowRepo::open(&workspace, &workspace.join(".oxagent/checkpoints-git")).await?;
    let outcome = repo.diff_against(hash).await?;
    Ok(render_diff(outcome))
}

/// Render a diff outcome as text: the tracked diff, then untracked files
/// listed separately (git diff never shows them). Shared by `diff_last_edit`
/// and `diff_checkpoint` so the two surfaces can't drift.
fn render_diff(outcome: git::DiffOutcome) -> String {
    let mut text = String::new();
    if !outcome.diff.trim().is_empty() {
        text.push_str(outcome.diff.trim_end());
    }
    if !outcome.untracked.is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str("Untracked files:\n");
        for path in outcome.untracked {
            text.push_str(&format!("- {path}\n"));
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::test_runtime;

    #[tokio::test]
    async fn list_and_restore_checkpoints_round_trip() {
        let (runtime, store) = test_runtime().await;
        let session_id = "checkpoint-service-session".to_string();
        let workspace = tempfile::tempdir().unwrap();
        store
            .create_session(session_id.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        store
            .update_session_metadata(&session_id, |meta| {
                shared::types::apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
            })
            .await
            .unwrap();

        // No snapshots yet: the root commit is the only entry.
        let entries = list_checkpoints(&runtime, &session_id).await.unwrap();
        assert_eq!(entries.len(), 1);
        let root_hash = entries[0].hash.clone();

        // Take a snapshot through the shadow repo directly (the tools do
        // this; the service only reads/restores).
        std::fs::write(workspace.path().join("a.txt"), "v1\n").unwrap();
        let repo = git::ShadowRepo::open(
            workspace.path(),
            &workspace.path().join(".oxagent/checkpoints-git"),
        )
        .await
        .unwrap();
        let snapshot = repo.snapshot("before the refactor").await.unwrap();

        let entries = list_checkpoints(&runtime, &session_id).await.unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].hash, snapshot.hash);
        assert_eq!(entries[0].subject, "before the refactor");

        // Restore the root: the snapshot's file disappears.
        std::fs::write(workspace.path().join("a.txt"), "v2\n").unwrap();
        let reverted = restore_checkpoint(&runtime, &session_id, &root_hash)
            .await
            .unwrap();
        assert!(reverted.iter().any(|path| path == "a.txt"));
        assert!(!workspace.path().join("a.txt").exists());
    }

    #[tokio::test]
    async fn migration_preserves_checkpoint_restore_by_hash() {
        // The M3 acceptance test (the 0.4.0 changelog entry): a pre-rename
        // workspace keeps its shadow repo under `.oxagent/checkpoints-git/`.
        // After the lazy migration moves it to `.oxagent/`, an existing
        // checkpoint must still restore by hash — the shadow repo is
        // self-contained (worktree = the workspace), so a directory rename
        // preserves it fully.
        let (runtime, store) = test_runtime().await;
        let session_id = "checkpoint-migration-session".to_string();
        let workspace = tempfile::tempdir().unwrap();
        store
            .create_session(session_id.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        store
            .update_session_metadata(&session_id, |meta| {
                shared::types::apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
            })
            .await
            .unwrap();

        // Seed the checkpoint through the LEGACY layout, exactly as a
        // pre-rename binary would have left it.
        let legacy_repo_dir = workspace
            .path()
            .join(shared::workspace_state::LEGACY_WORKSPACE_STATE_DIR)
            .join("checkpoints-git");
        std::fs::create_dir_all(&legacy_repo_dir).unwrap();
        std::fs::write(workspace.path().join("a.txt"), "v1\n").unwrap();
        let repo = git::ShadowRepo::open(workspace.path(), &legacy_repo_dir)
            .await
            .unwrap();
        let root = repo.snapshot("root state").await.unwrap();
        drop(repo);

        // Migrate the way the runner does at run start, then restore by hash
        // through the migrated (new-name) path.
        assert!(shared::workspace_state::migrate_workspace_state_dir(workspace.path()).unwrap());
        assert!(!workspace
            .path()
            .join(shared::workspace_state::LEGACY_WORKSPACE_STATE_DIR)
            .exists());
        assert!(workspace
            .path()
            .join(shared::workspace_state::WORKSPACE_STATE_DIR)
            .join("checkpoints-git")
            .is_dir());

        std::fs::write(workspace.path().join("a.txt"), "v2\n").unwrap();
        let restored = restore_checkpoint(&runtime, &session_id, &root.hash)
            .await
            .unwrap();
        assert!(restored.iter().any(|path| path == "a.txt"));
        assert_eq!(
            std::fs::read_to_string(workspace.path().join("a.txt")).unwrap(),
            "v1\n",
            "checkpoint history must survive the state-dir rename"
        );
    }

    #[tokio::test]
    async fn service_rejects_unknown_session_and_hash() {
        let (runtime, store) = test_runtime().await;
        assert!(list_checkpoints(&runtime, "missing-session").await.is_err());
        let session_id = "no-root-session".to_string();
        store
            .create_session(session_id.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        assert!(
            list_checkpoints(&runtime, &session_id).await.is_err(),
            "a session without a project root must error"
        );
    }

    #[tokio::test]
    async fn diff_checkpoint_shows_what_restore_would_change() {
        let (runtime, store) = test_runtime().await;
        let session_id = "diff-service-session".to_string();
        let workspace = tempfile::tempdir().unwrap();
        store
            .create_session(session_id.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        store
            .update_session_metadata(&session_id, |meta| {
                shared::types::apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
            })
            .await
            .unwrap();

        std::fs::write(workspace.path().join("a.txt"), "v1\n").unwrap();
        let repo = git::ShadowRepo::open(
            workspace.path(),
            &workspace.path().join(".oxagent/checkpoints-git"),
        )
        .await
        .unwrap();
        let first = repo.snapshot("first edit").await.unwrap();

        // A second edit changes the file and creates an untracked one.
        std::fs::write(workspace.path().join("a.txt"), "v2\n").unwrap();
        std::fs::write(workspace.path().join("new.txt"), "hello\n").unwrap();

        // Diffing the first checkpoint surfaces both changes; diffing the
        // latest (HEAD) surfaces them too (nothing snapshotted since).
        // list_checkpoints is newest-first — the root baseline is last.
        let root = list_checkpoints(&runtime, &session_id)
            .await
            .unwrap()
            .last()
            .unwrap()
            .hash
            .clone();
        let by_first = diff_checkpoint(&runtime, &session_id, &first.hash)
            .await
            .unwrap();
        assert!(by_first.contains("a.txt"), "{by_first}");
        assert!(by_first.contains("+v2"), "{by_first}");
        assert!(by_first.contains("Untracked files:"), "{by_first}");
        assert!(by_first.contains("new.txt"), "{by_first}");

        // Diffing the root baseline shows the whole workspace state.
        let by_root = diff_checkpoint(&runtime, &session_id, &root).await.unwrap();
        assert!(by_root.contains("a.txt"), "{by_root}");

        // An unknown hash errors like restore.
        assert!(diff_checkpoint(&runtime, &session_id, "deadbeef")
            .await
            .is_err());
    }

    #[tokio::test]
    async fn undo_walks_back_one_edit_at_a_time() {
        let (runtime, store) = test_runtime().await;
        let session_id = "undo-service-session".to_string();
        let workspace = tempfile::tempdir().unwrap();
        store
            .create_session(session_id.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        store
            .update_session_metadata(&session_id, |meta| {
                shared::types::apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
            })
            .await
            .unwrap();

        // Nothing to undo on a fresh workspace (only the root commit).
        assert!(
            undo_last_checkpoint(&runtime, &session_id)
                .await
                .unwrap()
                .is_none(),
            "no snapshots yet means nothing to undo"
        );

        // Simulate the runner's auto-snapshot before each of two edits.
        std::fs::write(workspace.path().join("a.txt"), "v1\n").unwrap();
        let repo = git::ShadowRepo::open(
            workspace.path(),
            &workspace.path().join(".oxagent/checkpoints-git"),
        )
        .await
        .unwrap();
        repo.snapshot("auto: before apply_patch").await.unwrap();
        std::fs::write(workspace.path().join("a.txt"), "v2\n").unwrap();
        repo.snapshot("auto: before apply_patch").await.unwrap();
        std::fs::write(workspace.path().join("a.txt"), "v3\n").unwrap();

        // First undo reverts the last edit.
        let first = undo_last_checkpoint(&runtime, &session_id)
            .await
            .unwrap()
            .expect("one snapshot to undo");
        assert_eq!(
            std::fs::read_to_string(workspace.path().join("a.txt")).unwrap(),
            "v2\n"
        );
        assert!(first.reverted.iter().any(|path| path == "a.txt"));

        // Second undo reverts the edit before that.
        let second = undo_last_checkpoint(&runtime, &session_id)
            .await
            .unwrap()
            .expect("a second snapshot to undo");
        assert_eq!(
            std::fs::read_to_string(workspace.path().join("a.txt")).unwrap(),
            "v1\n"
        );
        assert!(second.reverted.iter().any(|path| path == "a.txt"));

        // Both snapshots are popped, but the workspace started empty, so the
        // v1 residue is the first edit itself — dirty against the root. The
        // third undo rewinds to the root (the first edit's only guard: the
        // pre-mutation snapshot of an empty worktree commits nothing), and
        // only THEN is there nothing left to undo.
        let third = undo_last_checkpoint(&runtime, &session_id)
            .await
            .unwrap()
            .expect("the first edit is rewindable via the root baseline");
        assert!(!workspace.path().join("a.txt").exists());
        assert!(third.reverted.iter().any(|path| path == "a.txt"));
        assert!(undo_last_checkpoint(&runtime, &session_id)
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn undo_reverts_the_first_edit_in_a_fresh_workspace() {
        let (runtime, store) = test_runtime().await;
        let session_id = "undo-fresh-workspace-session".to_string();
        let workspace = tempfile::tempdir().unwrap();
        store
            .create_session(session_id.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        store
            .update_session_metadata(&session_id, |meta| {
                shared::types::apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
            })
            .await
            .unwrap();

        // A fresh workspace's first AI edit: the pre-mutation auto-snapshot
        // finds a clean worktree and commits nothing (Snapshot::clean), so
        // the only checkpoint is the empty root. The edit must still undo.
        std::fs::write(workspace.path().join("first.txt"), "the first edit\n").unwrap();
        let outcome = undo_last_checkpoint(&runtime, &session_id)
            .await
            .unwrap()
            .expect("the first edit in a fresh workspace must be undoable");
        assert!(!workspace.path().join("first.txt").exists());
        assert!(outcome.reverted.iter().any(|path| path == "first.txt"));

        // Clean against the root — nothing further to undo.
        assert!(undo_last_checkpoint(&runtime, &session_id)
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn undo_ignores_workspaces_that_match_the_root() {
        let (runtime, store) = test_runtime().await;
        let session_id = "undo-clean-root-session".to_string();
        let workspace = tempfile::tempdir().unwrap();
        store
            .create_session(session_id.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        store
            .update_session_metadata(&session_id, |meta| {
                shared::types::apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
            })
            .await
            .unwrap();

        // Nothing was ever edited (and ignored-only dirt does not count):
        // /undo must say nothing to undo, not rewind anything.
        std::fs::create_dir_all(workspace.path().join(".oxagent/spool")).unwrap();
        std::fs::write(
            workspace.path().join(".oxagent/spool/junk.txt"),
            "ignored\n",
        )
        .unwrap();
        assert!(undo_last_checkpoint(&runtime, &session_id)
            .await
            .unwrap()
            .is_none());
    }
}
