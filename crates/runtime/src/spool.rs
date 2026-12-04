//! Tool-result spool lifecycle (the write-path bound lives in the agent's
//! `compile_history`; see `prune_spool_dir` there).
//!
//! Truncated tool outputs are spooled to
//! `<workspace>/.oxagent/spool/<session>/<name>.txt` so the model can `read`
//! what the truncation denied. The spool is write-only from the runner's
//! side — without a delete hook the directory outlives its session forever.
//! [`remove_session_spool`] is that hook: both session-delete surfaces (the
//! gateway's `DELETE /api/v1/sessions/:id` and the CLI's `sessions delete`)
//! call it before the row goes away, because the session's project-root
//! metadata dies with the row. Best-effort by design: a missing directory or
//! an unreadable workspace logs nothing — there is nothing to clean.

use std::path::PathBuf;

use crate::OxAgentRuntime;

/// Remove `<workspace>/.oxagent/spool/<session>/` for a session about to be
/// deleted. Resolves the workspace from the session's live metadata (the
/// same source `runtime::checkpoints::session_workspace` uses); a session
/// with no project root has no spool to remove. Sibling sessions sharing the
/// workspace keep their own directories — the path is per-session.
pub async fn remove_session_spool(runtime: &OxAgentRuntime, session_id: &str) {
    let meta = runtime.sessions().metadata(&session_id.to_string()).await;
    let Some(root) = crate::agent::selected_project_root(meta.as_ref()) else {
        return;
    };
    let dir = PathBuf::from(root)
        .join(".oxagent")
        .join("spool")
        .join(session_id);
    // Best-effort: a missing dir is the common case (sessions that never
    // truncated a tool output); a failed removal must never fail the delete.
    if let Err(error) = std::fs::remove_dir_all(&dir) {
        if error.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(
                ?error,
                dir = %dir.display(),
                "failed to remove the deleted session's tool spool dir"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn test_runtime() -> OxAgentRuntime {
        let dir = tempfile::tempdir().unwrap();
        let mut config = config::Config::default();
        config.agent.workspace = dir.path().to_path_buf();
        config.agent.memory_path = std::path::PathBuf::from("memory.db");
        let store = std::sync::Arc::new(memory::Store::from(
            memory::Memory::load_persistent(dir.path().join("memory.db"))
                .await
                .unwrap(),
        ));
        crate::RuntimeBuilder::from_config_and_store(config, store)
            .build()
            .await
            .unwrap()
    }

    async fn runtime_with_session_workspace(workspace: &std::path::Path) -> OxAgentRuntime {
        let runtime = test_runtime().await;
        runtime
            .sessions()
            .create_with_metadata(
                "session-a".to_string(),
                shared::types::SessionMetadata::new(),
            )
            .await
            .unwrap();
        runtime
            .sessions()
            .update_metadata(&"session-a".to_string(), |meta| {
                shared::types::apply_project_root(
                    meta,
                    Some(workspace.to_str().expect("utf-8 tempdir path")),
                );
            })
            .await
            .unwrap();
        runtime
    }

    #[tokio::test]
    async fn deleting_a_session_removes_only_its_spool_dir() {
        let workspace = tempfile::tempdir().unwrap();
        let spool = workspace.path().join(".oxagent/spool");
        std::fs::create_dir_all(spool.join("session-a")).unwrap();
        std::fs::create_dir_all(spool.join("session-b")).unwrap();
        std::fs::write(spool.join("session-a/call-1.txt"), "fat output").unwrap();
        std::fs::write(spool.join("session-b/call-1.txt"), "fat output").unwrap();

        let runtime = runtime_with_session_workspace(workspace.path()).await;
        remove_session_spool(&runtime, "session-a").await;

        assert!(
            !spool.join("session-a").exists(),
            "the deleted session's spool dir must go"
        );
        assert!(
            spool.join("session-b/call-1.txt").exists(),
            "a sibling session sharing the workspace keeps its spool"
        );
    }

    #[tokio::test]
    async fn a_session_without_a_project_root_is_a_silent_no_op() {
        let runtime = test_runtime().await;
        // No session row, no metadata, no root — nothing to clean, no panic.
        remove_session_spool(&runtime, "never-existed").await;
    }

    #[tokio::test]
    async fn a_missing_spool_dir_is_the_quiet_common_case() {
        let workspace = tempfile::tempdir().unwrap();
        let runtime = runtime_with_session_workspace(workspace.path()).await;
        // The workspace exists but nothing was ever spooled.
        remove_session_spool(&runtime, "session-a").await;
        assert!(
            !workspace.path().join(".oxagent/spool/session-a").exists(),
            "no directory may be created by the cleanup itself"
        );
    }
}
