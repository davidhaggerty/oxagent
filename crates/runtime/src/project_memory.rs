//! Operator project-memory surface.
//!
//! The model curates `<workspace>/.oxagent/project-memory.md` through the
//! `project_memory` tool; these service functions give the OPERATOR the same
//! view and control: read the memory, seed it (e.g. with facts the model
//! should remember before a run), or clear it. All resolve the session
//! workspace from metadata, exactly like `runtime::checkpoints`.

use shared::error::{Error, Result};

use crate::OxAgentRuntime;

/// The retention view and both caps, re-exported for the application boundary:
/// the gateway serves them to the operator editor so the UI renders server
/// truth rather than cap constants copied into client source, and the gateway
/// reaches no crate below `runtime`.
pub use agent::project_memory_tools::{
    Retention, MAX_PROJECT_MEMORY_CHARS, MAX_PROJECT_MEMORY_INJECTION_CHARS,
};

/// Read the session workspace's project-memory content. `Ok(None)` when the
/// session has no project root or no memory file exists yet.
pub async fn read_memory(runtime: &OxAgentRuntime, session_id: &str) -> Result<Option<String>> {
    let workspace = crate::checkpoints::session_workspace(runtime, session_id).await?;
    let path = workspace.join(agent::project_memory_tools::PROJECT_MEMORY_REL);
    match std::fs::read_to_string(&path) {
        Ok(content) if !content.trim().is_empty() => Ok(Some(content)),
        Ok(_) => Ok(None),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(Error::Tool(format!(
            "failed to read the project memory {}: {error}",
            path.display()
        ))),
    }
}

/// Rewrite the session workspace's project-memory content (the operator
/// seeds or corrects what the model remembers). Content over the save cap is
/// refused rather than truncated: a silent cut returns success for content the
/// operator will never read back, which is worse than a 400 they can fix.
/// Returns the retention view so the caller can report how much of what was
/// written actually reaches a run.
pub async fn write_memory(
    runtime: &OxAgentRuntime,
    session_id: &str,
    content: &str,
) -> Result<agent::project_memory_tools::Retention> {
    let workspace = crate::checkpoints::session_workspace(runtime, session_id).await?;
    let path = workspace.join(agent::project_memory_tools::PROJECT_MEMORY_REL);
    let stored_chars = content.trim().chars().count();
    if stored_chars > agent::project_memory_tools::MAX_PROJECT_MEMORY_CHARS {
        return Err(Error::Tool(format!(
            "project memory is {stored_chars} chars, over the {}-char save cap — nothing was \
             written. Trim it to {} chars and try again; only the first {} chars reach a \
             context build, so keep the rules that must survive at the top.",
            agent::project_memory_tools::MAX_PROJECT_MEMORY_CHARS,
            agent::project_memory_tools::MAX_PROJECT_MEMORY_CHARS,
            agent::project_memory_tools::MAX_PROJECT_MEMORY_INJECTION_CHARS,
        )));
    }
    let retention = agent::project_memory_tools::Retention::for_content(content);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            Error::Tool(format!(
                "failed to create the project memory dir {}: {error}",
                parent.display()
            ))
        })?;
    }
    std::fs::write(&path, content).map_err(|error| {
        Error::Tool(format!(
            "failed to write the project memory {}: {error}",
            path.display()
        ))
    })?;
    Ok(retention)
}

/// Remove the session workspace's project-memory file.
pub async fn clear_memory(runtime: &OxAgentRuntime, session_id: &str) -> Result<bool> {
    let workspace = crate::checkpoints::session_workspace(runtime, session_id).await?;
    let path = workspace.join(agent::project_memory_tools::PROJECT_MEMORY_REL);
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(Error::Tool(format!(
            "failed to remove the project memory {}: {error}",
            path.display()
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::test_runtime;
    use serde_json::json;

    #[tokio::test]
    async fn memory_read_write_clear_round_trip() {
        let (runtime, store) = test_runtime().await;
        let session_id = "memory-service-session".to_string();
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

        // Missing file reads as None.
        assert!(read_memory(&runtime, &session_id).await.unwrap().is_none());

        // Write (operator seeding), read back.
        write_memory(&runtime, &session_id, "- Tests: run with `uv run`")
            .await
            .unwrap();
        let content = read_memory(&runtime, &session_id).await.unwrap().unwrap();
        assert!(content.contains("uv run"));

        // Clear removes it.
        assert!(clear_memory(&runtime, &session_id).await.unwrap());
        assert!(read_memory(&runtime, &session_id).await.unwrap().is_none());
        // Clearing again reports not-present without error.
        assert!(!clear_memory(&runtime, &session_id).await.unwrap());
    }

    #[tokio::test]
    async fn write_memory_refuses_oversize_content_and_leaves_the_file_intact() {
        let (runtime, store) = test_runtime().await;
        let session_id = "memory-cap-session".to_string();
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
        write_memory(&runtime, &session_id, "# Kept\n\n- a rule worth keeping")
            .await
            .unwrap();

        let oversized = "x".repeat(MAX_PROJECT_MEMORY_CHARS + 1);
        let error = write_memory(&runtime, &session_id, &oversized)
            .await
            .expect_err("an over-cap operator write must fail loudly");
        assert!(
            error.to_string().contains("save cap"),
            "the refusal must name the cap: {error}"
        );

        let stored = read_memory(&runtime, &session_id).await.unwrap().unwrap();
        assert_eq!(
            stored, "# Kept\n\n- a rule worth keeping",
            "a refused write must leave the previous memory untouched"
        );
    }

    #[tokio::test]
    async fn write_memory_returns_the_retention_view_for_what_was_written() {
        let (runtime, store) = test_runtime().await;
        let session_id = "memory-retention-session".to_string();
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

        // Under the save cap, over the injection budget: the response has to
        // carry the distinction or the operator cannot see the loss. The section
        // count grows to the budget so it cannot rot when the budget moves.
        let mut content = String::from("# Rules\n\n");
        let mut index = 0;
        while content.chars().count() <= MAX_PROJECT_MEMORY_INJECTION_CHARS {
            content.push_str(&format!(
                "## Section {index}\n\n- rule {index}: a convention worth keeping\n"
            ));
            index += 1;
        }
        let retention = write_memory(&runtime, &session_id, &content).await.unwrap();
        assert!(!retention.complete);
        assert!(retention.elided_chars > 0);
        assert!(!retention.elided_sections.is_empty());
        assert!(
            retention.injected_chars < retention.stored_chars,
            "the view must distinguish stored from injected: {retention:?}"
        );
        assert!(
            retention.injected_chars <= MAX_PROJECT_MEMORY_INJECTION_CHARS,
            "the view must fit the injection budget: {retention:?}"
        );
        let view = retention.to_json();
        assert_eq!(view["save_cap"], json!(MAX_PROJECT_MEMORY_CHARS));
        assert_eq!(
            view["injection_cap"],
            json!(MAX_PROJECT_MEMORY_INJECTION_CHARS)
        );
    }

    #[tokio::test]
    async fn memory_service_rejects_sessions_without_a_root() {
        let (runtime, store) = test_runtime().await;
        let session_id = "no-root-session".to_string();
        store
            .create_session(session_id.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        assert!(read_memory(&runtime, &session_id).await.is_err());
    }
}
