//! Operator-initiated workspace Git bootstrap for swarm isolation.
//!
//! `swarm_spawn` branches child worktrees from the session workspace's HEAD,
//! so a workspace that is not a Git repository blocks swarm entirely — and the
//! only in-band workaround (the model running `git init` through `process_exec`)
//! hits the sandbox command-policy approval gate, so the Big Brain thrashes.
//! This service is the operator surface that fixes it safely:
//!
//! - `git::ensure_repository` handles **non-empty** workspaces (unlike the
//!   New Project empty-folder init) — an existing tree gets `git init` + a
//!   baseline commit of its current contents.
//! - Command-local identity/signing overrides; the user's Git config is never
//!   touched; already-repositories are no-ops.
//! - Only reachable from the gateway route / CLI — never an agent tool.

use shared::error::{Error, Result};

/// Ensure the session's workspace is a Git repository with a baseline commit.
/// Returns `Ok(true)` when a repository was initialized, `Ok(false)` when the
/// workspace already was one (nothing changed).
pub async fn ensure_workspace_repository(
    runtime: &crate::OxAgentRuntime,
    session_id: &str,
) -> Result<bool> {
    let workspace = crate::checkpoints::session_workspace(runtime, session_id).await?;
    if !workspace.is_dir() {
        return Err(Error::Tool(format!(
            "session workspace {} is not a directory",
            workspace.display()
        )));
    }
    let initialized = crate::git::ensure_repository(&workspace).await?;
    // Ignore hygiene for the repo we just confirmed (or created): the local
    // exclude keeps `.oxagent/` out of `git status`. The CLI bootstrap path
    // writes no committed .gitignore (unlike the gateway's fresh-project
    // path), so this line is the only protection here.
    crate::git::ensure_local_oxagent_exclude(&workspace);
    Ok(initialized)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::test_runtime;
    use crate::OxAgentRuntime;
    use std::sync::Arc;

    /// Create a session bound to `workspace`, then run the bootstrap service.
    async fn bootstrap_for(
        workspace: &std::path::Path,
    ) -> (OxAgentRuntime, Arc<memory::Store>, String) {
        let (runtime, store) = test_runtime().await;
        let session_id = "git-bootstrap-session".to_string();
        store
            .create_session(session_id.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        store
            .update_session_metadata(&session_id, |meta| {
                shared::types::apply_project_root(meta, Some(&workspace.to_string_lossy()));
            })
            .await
            .unwrap();
        (runtime, store, session_id)
    }

    #[tokio::test]
    async fn bootstraps_a_nonempty_workspace_once() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("README.md"), "hello").unwrap();

        let (runtime, _store, session_id) = bootstrap_for(dir.path()).await;
        let first = ensure_workspace_repository(&runtime, &session_id)
            .await
            .expect("bootstrap must succeed");
        assert!(first, "a non-git workspace must be initialized");

        // The bootstrap also keeps runtime state out of `git status` via the
        // repo's local-only exclude.
        let exclude = dir.path().join(".git/info/exclude");
        let exclude_content = std::fs::read_to_string(&exclude).unwrap();
        assert!(exclude_content.lines().any(|l| l.trim() == ".oxagent/"));

        // The baseline commit carries the existing file and the tree is clean.
        let head = crate::git::current_head(dir.path())
            .await
            .expect("repo must have HEAD");
        assert!(!head.is_empty(), "baseline commit must exist");
        assert!(
            crate::git::repo_is_clean(dir.path()).await.unwrap(),
            "the baseline commit must include the workspace contents"
        );

        // Second call is a no-op.
        let second = ensure_workspace_repository(&runtime, &session_id)
            .await
            .expect("idempotent");
        assert!(!second, "an existing repository must be left untouched");
        assert_eq!(
            std::fs::read_to_string(&exclude).unwrap(),
            exclude_content,
            "the no-op bootstrap must not duplicate the exclude block"
        );
    }

    #[tokio::test]
    async fn refuses_a_session_without_a_project_root() {
        let (runtime, _store) = test_runtime().await;
        let session_id = "git-bootstrap-noroot".to_string();
        runtime
            .sessions()
            .create(&session_id, None, "test")
            .await
            .unwrap();
        let error = ensure_workspace_repository(&runtime, &session_id)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("no project root"),
            "a session without a workspace must be rejected: {error}"
        );
    }
}
