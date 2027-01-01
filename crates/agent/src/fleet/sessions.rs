//! Session-lifecycle cluster of `AgentPool`: swarm/consult child-session
//! creation, the consult-row timeout finalizer, and workspace resolution
//! (verbatim move from `fleet.rs`; visibilities unchanged — all `pub`,
//! cross-crate callers in swarm/consult/runtime).

use super::*;

impl AgentPool {
    /// Create a swarm-task (small-Brain / Grug) session on the named
    /// specialist's shared memory, returning the new session id. The Grug Swarm
    /// orchestrator (`crates/swarm`) calls this so the child session lives on
    /// the **same** in-process `Memory` the scoped small-Brain agent will use —
    /// otherwise the agent's session cache would miss the row its run creates.
    ///
    /// `parent_session_id` is the Big Brain's session; `wave_index` records
    /// which fan-out wave spawned this child. Both are persisted on the
    /// `sessions` row (see the v19 -> v20 migration). `project_root`, when
    /// supplied, is stamped as `SESSION_PROJECT_ROOT_KEY` so the child agent's
    /// `session_workspace()` resolves to its isolated worktree instead of the
    /// user's working tree.
    pub async fn create_swarm_session(
        &self,
        specialist: &str,
        parent_session_id: &str,
        wave_index: i64,
        title: Option<String>,
        project_root: Option<String>,
        reasoning_effort: Option<shared::ReasoningEffort>,
    ) -> Result<SessionId> {
        let managed = self.managed(specialist)?;
        let session_id = Uuid::new_v4().to_string();
        let memory = managed.memory.as_ref();
        // Inherit the parent's pinned objective so the child works toward the
        // user's actual goal — and nothing else. The todo list is deliberately
        // A child owns its own checklist. Inheriting the planner's items
        // would let the completion gate hold it for work outside its contract.
        let parent_objective = memory
            .get_session_metadata(&parent_session_id.to_string())
            .await
            .map(|m| shared::types::session_objective(&m))
            .unwrap_or_default();
        let mut meta = SessionMetadata::new();
        meta.title = title;
        meta.channel = Some("swarm-task".to_string());
        // Admit the wave tooling through the per-session swarm gate: a child
        // session carries `swarm_channel` in its surface when the catalog has
        // it. (spawn/apply are held out of a child by its `allowed_tools`
        // seat allowlist, so stamping this key cannot hand a child the
        // delegation tools.)
        shared::types::apply_swarm_tools(&mut meta, Some(true));
        meta.parent_session_id = Some(parent_session_id.to_string());
        meta.wave_index = Some(wave_index);
        // Route a later resume back to the specialist that ran the child
        // (round-robin is the fallback when the profile is gone or the row
        // predates the key).
        meta.metadata.insert(
            shared::swarm::SWARM_SPECIALIST_KEY.to_string(),
            serde_json::json!(specialist),
        );
        if let Some(root) = project_root {
            shared::types::apply_project_root(&mut meta, Some(&root));
        }
        if let Some(objective) = parent_objective.as_deref() {
            shared::types::apply_objective(&mut meta, Some(objective));
        }
        // Crew per-worker thinking: the stamp is read live by the child run
        // (`run_to_trajectory_swarm`) and scoped onto the provider copy.
        shared::types::apply_reasoning_effort(&mut meta, reasoning_effort);
        memory.create_session(session_id.clone(), meta).await?;
        Ok(session_id)
    }

    /// Create a child session for a consult (Small-Brain → Big-Brain reach-up).
    /// The inverse-direction sibling of [`create_swarm_session`](Self::create_swarm_session):
    /// that creates a Small-Brain child on the specialist's memory; this creates
    /// a Big-Brain child on the Big Brain's memory. Stamps `parent_session_id`
    /// (the Small Brain that reached up), `channel: "consult"`, and the parent's
    /// project root so the Big Brain reads/writes the same workspace the Small
    /// Brain is working in — no worktree, no isolation, because a consult is a
    /// sub-question inside the Small Brain's turn, not a parallel fan-out.
    pub async fn create_consult_session(
        &self,
        big_brain_profile: &str,
        parent_session_id: &str,
        project_root: Option<String>,
    ) -> Result<SessionId> {
        let managed = self.managed(big_brain_profile)?;
        let session_id = Uuid::new_v4().to_string();
        let memory = managed.memory.as_ref();
        // Inherit the parent (Small Brain) session's objective + todos so the
        // Big Brain answers with full context of the goal and progress so far.
        let (parent_objective, parent_todos) = memory
            .get_session_metadata(&parent_session_id.to_string())
            .await
            .map(|m| {
                (
                    shared::types::session_objective(&m),
                    shared::types::session_todos(&m),
                )
            })
            .unwrap_or_default();
        let mut meta = SessionMetadata::new();
        meta.title = Some(format!("consult: {}", big_brain_profile));
        meta.channel = Some("consult".to_string());
        meta.parent_session_id = Some(parent_session_id.to_string());
        if let Some(root) = project_root {
            shared::types::apply_project_root(&mut meta, Some(&root));
        }
        if let Some(objective) = parent_objective.as_deref() {
            shared::types::apply_objective(&mut meta, Some(objective));
        }
        if !parent_todos.is_empty() {
            shared::types::apply_todos(&mut meta, &parent_todos);
        }
        memory.create_session(session_id.clone(), meta).await?;
        Ok(session_id)
    }

    /// Shared memory store. Exposed so the swarm orchestrator can enrich child
    /// flight receipts with artifact data (diff, ref, integration state) after
    /// the child run completes. All managed agents share the same `Arc`.
    pub fn memory_handle(&self) -> Option<&Arc<Store>> {
        self.agents.values().next().map(|a| &a.memory)
    }

    /// Finalize the durable side of an aborted consult child — the durable
    /// half of F-23. The consult timeout abort drops the Big-Brain child
    /// future before the runner's own terminal persist, so without this
    /// the child's row stays `running` forever and the read-projection shows a
    /// stale status. Writes only rows still `running` (a row the runner
    /// already finalized is never clobbered) and resolves the approvals still
    /// `pending` on the run — the abort kills the broker's poll loop with the
    /// child, so nothing else would ever time them out (live: a deadline
    /// abort left a `process_exec` approval pending forever). Returns the
    /// number of rows updated (run row + approvals). Best-effort by contract:
    /// the caller logs a failure and never fails the Small Brain's turn over
    /// row cleanup.
    pub async fn finalize_aborted_consult_row(
        &self,
        child_session: &str,
        status: &str,
        error: &str,
    ) -> Result<usize> {
        self.finalize_interrupted_child_row(
            child_session,
            child_session,
            status,
            error,
            "consult_deadline",
        )
        .await
    }

    pub async fn finalize_interrupted_child_row(
        &self,
        child_session: &str,
        run_id: &str,
        status: &str,
        error: &str,
        reason: &str,
    ) -> Result<usize> {
        let Some(memory) = self.memory_handle() else {
            return Ok(0);
        };
        let flipped = memory
            .finalize_agent_run_row(child_session, status, Some(error))
            .await?;
        let approvals = memory
            .finalize_pending_approvals_for_run(run_id, reason)
            .await?;
        // A dropped run never reaches `finish_oxloop_run`, the only writer of
        // the session's last-run status. Stamp the same flip so a reload or a
        // reconnect cannot resurrect the dead run's live badge.
        if flipped > 0 {
            let session = child_session.to_string();
            if let Err(error) = memory
                .update_session_metadata(&session, |meta| {
                    shared::types::apply_last_run_status(meta, Some(status));
                })
                .await
            {
                tracing::warn!(
                    session = %session,
                    %error,
                    "failed to stamp an aborted child run's last run status"
                );
            }
        }
        Ok(flipped + approvals)
    }

    /// Resolve the parent session's project root for a swarm child, falling
    /// back to the specialist's configured workspace for plain sessions.
    ///
    /// The parent session is the authority here: provider profiles describe
    /// how a child runs, not which repository the user selected. Reading the
    /// saved root before creating the worktree keeps every child scoped to the
    /// same project as its Big Brain.
    pub async fn session_workspace(
        &self,
        specialist: &str,
        session_id: &SessionId,
    ) -> Result<std::path::PathBuf> {
        let managed = self.managed(specialist)?;
        let selected = {
            let memory = managed.memory.as_ref();
            selected_project_root(memory.get_session_metadata(session_id).await.as_ref())
                .map(std::path::PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        Ok(selected
            .map(|path| path.canonicalize().unwrap_or(path))
            .unwrap_or_else(|| managed.runtime_config.agent.workspace.clone()))
    }

    /// The session's **declared** project root — the absolute
    /// `oxagent.project_root` metadata value, with the same absoluteness
    /// filter [`session_workspace`](Self::session_workspace) applies.
    /// `None` when the session has no declared absolute root, which is
    /// exactly the case where `session_workspace` silently substitutes the
    /// profile's configured workspace. Callers that must be loud about the
    /// fallback (consult — a wrong-repo answer is expensive) compare against
    /// this before relying on the effective workspace.
    pub async fn session_declared_project_root(
        &self,
        specialist: &str,
        session_id: &SessionId,
    ) -> Option<String> {
        let managed = self.managed(specialist).ok()?;
        selected_project_root(
            managed
                .memory
                .get_session_metadata(session_id)
                .await
                .as_ref(),
        )
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_absolute())
        .map(|path| path.to_string_lossy().to_string())
    }
}
