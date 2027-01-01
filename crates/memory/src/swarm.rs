//! Swarm persistence facade: the `Memory` view over swarm runs,
//! child runs, and wave-note trails stored by the SQLite backend.

use super::*;

/// A child row whose run has ended: `swarm_children.status` carries no live
/// value left to wait for. `started` (and anything unrecognized) means the
/// child is still working, so its wave row must stay open.
fn child_status_is_terminal(status: &str) -> bool {
    matches!(
        status,
        "completed" | "failed" | "cancelled" | "canceled" | "max_iterations"
    )
}

impl Memory {
    /// Persist or update a swarm run row.
    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_swarm_run(
        &self,
        run_id: &str,
        session_id: &str,
        goal: &str,
        status: &str,
        worker_count: usize,
        approval_policy: &str,
        started_at: &Timestamp,
        finished_at: Option<&Timestamp>,
        result_json: Option<&str>,
        error: Option<&str>,
    ) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        let run_id = run_id.to_string();
        let session_id = session_id.to_string();
        let goal = goal.to_string();
        let status = status.to_string();
        let approval_policy = approval_policy.to_string();
        let started_at = *started_at;
        let finished_at = finished_at.copied();
        let result_json = result_json.map(String::from);
        let error = error.map(String::from);
        spawn_blocking(move || {
            store.upsert_swarm_run(
                &run_id,
                &session_id,
                &goal,
                &status,
                worker_count,
                &approval_policy,
                &started_at,
                finished_at.as_ref(),
                result_json.as_deref(),
                error.as_deref(),
            )
        })
        .await
        .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Targeted status transition — preserves launch fields. See
    /// [`SqliteMemoryStore::update_swarm_run_status`].
    pub async fn update_swarm_run_status(
        &self,
        run_id: &str,
        status: &str,
        finished_at: Option<&Timestamp>,
        result_json: Option<&str>,
        error: Option<&str>,
    ) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        let run_id = run_id.to_string();
        let status = status.to_string();
        let finished_at = finished_at.copied();
        let result_json = result_json.map(String::from);
        let error = error.map(String::from);
        spawn_blocking(move || {
            store.update_swarm_run_status(
                &run_id,
                &status,
                finished_at.as_ref(),
                result_json.as_deref(),
                error.as_deref(),
            )
        })
        .await
        .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Stamp a delegated row's origin — see
    /// [`SqliteMemoryStore::set_swarm_run_origin`]. Called once, when the
    /// orchestrator creates the row for a run that delegated without a launch.
    pub async fn set_swarm_run_origin(&self, run_id: &str, origin: &str) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        let run_id = run_id.to_string();
        let origin = origin.to_string();
        spawn_blocking(move || store.set_swarm_run_origin(&run_id, &origin))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Terminal settle for a `delegated` row — see
    /// [`SqliteMemoryStore::settle_delegated_swarm_run`]. Returns rows updated
    /// (`0` = not ours, or already terminal).
    pub async fn settle_delegated_swarm_run(
        &self,
        run_id: &str,
        status: &str,
        finished_at: &Timestamp,
        error: Option<&str>,
    ) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        let run_id = run_id.to_string();
        let status = status.to_string();
        let finished_at = *finished_at;
        let error = error.map(String::from);
        spawn_blocking(move || {
            store.settle_delegated_swarm_run(&run_id, &status, &finished_at, error.as_deref())
        })
        .await
        .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Settle a `delegated` wave row once every child of the run is terminal —
    /// the gate both settle sites share: the delegating run's own finalize, and
    /// the last child finishing after that turn already ended (a child's
    /// lifetime belongs to the wave, so the turn can be gone first). Returns
    /// rows updated (`0` = a child is still working, not ours, or already
    /// terminal).
    pub async fn settle_delegated_wave_if_finished(
        &self,
        run_id: &str,
        status: &str,
        error: Option<&str>,
    ) -> Result<usize> {
        let children = self.list_swarm_children(run_id).await?;
        if children
            .iter()
            .any(|child| !child_status_is_terminal(&child.status))
        {
            return Ok(0);
        }
        self.settle_delegated_swarm_run(run_id, status, &chrono::Utc::now(), error)
            .await
    }

    /// Read a single swarm run.
    pub async fn get_swarm_run(&self, run_id: &str) -> Result<Option<sqlite::SwarmRunRow>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(None);
        };
        let run_id = run_id.to_string();
        spawn_blocking(move || store.get_swarm_run(&run_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// List swarm runs for a session.
    pub async fn list_swarm_runs_for_session(
        &self,
        session_id: &str,
        limit: i64,
    ) -> Result<Vec<sqlite::SwarmRunRow>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        let session_id = session_id.to_string();
        spawn_blocking(move || store.list_swarm_runs_for_session(&session_id, limit))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Finished swarm runs across every session, newest finish first, with
    /// `result_json` — the Command Center's swarm-uptake trend section parses
    /// the terminal rollup out of it.
    pub async fn list_recent_swarm_runs(
        &self,
        finished_after: Timestamp,
        limit: i64,
    ) -> Result<Vec<sqlite::SwarmRunRow>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        spawn_blocking(move || store.list_recent_swarm_runs(finished_after, limit))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// All non-terminal runs — for startup recovery.
    pub async fn list_active_swarm_runs(&self) -> Result<Vec<sqlite::SwarmRunRow>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        spawn_blocking(move || store.list_active_swarm_runs())
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Replace one wave's durable notes — the drain-time persist (idempotent:
    /// a replayed drain replaces rather than duplicates). Best-effort by
    /// contract: the caller logs a failure and never fails the wave over it.
    pub async fn replace_swarm_wave_notes(
        &self,
        session_id: &str,
        wave: i64,
        notes: Vec<sqlite::SwarmWaveNoteInput>,
    ) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        let session_id = session_id.to_string();
        spawn_blocking(move || store.replace_swarm_wave_notes(&session_id, wave, &notes))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Bound the durable wave-note trail: keep the newest `keep` waves' notes
    /// for one session (retention cap; `[swarm] wave_retention`). No-op on a
    /// non-SQLite store.
    pub async fn prune_swarm_wave_notes(&self, session_id: &str, keep: usize) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        let session_id = session_id.to_string();
        spawn_blocking(move || store.prune_swarm_wave_notes(&session_id, keep))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Every durable wave note for a session, wave-major then post order —
    /// the historical trail the board read serves when no wave is live.
    pub async fn list_swarm_wave_notes(
        &self,
        session_id: &str,
    ) -> Result<Vec<sqlite::SwarmWaveNoteRow>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        let session_id = session_id.to_string();
        spawn_blocking(move || store.list_swarm_wave_notes(&session_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Persist or update a child row within a run. `steps` is the child's
    /// final OxLoop iteration count (`None` on the non-terminal `started`
    /// upsert).
    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_swarm_child(
        &self,
        run_id: &str,
        child_session_id: &str,
        wave_index: i64,
        child_index: usize,
        specialist: &str,
        task: &str,
        status: &str,
        artifact_ref: Option<&str>,
        artifact_commit: Option<&str>,
        integration_state: &str,
        steps: Option<i64>,
    ) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        let run_id = run_id.to_string();
        let child_session_id = child_session_id.to_string();
        let specialist = specialist.to_string();
        let task = task.to_string();
        let status = status.to_string();
        let artifact_ref = artifact_ref.map(String::from);
        let artifact_commit = artifact_commit.map(String::from);
        let integration_state = integration_state.to_string();
        spawn_blocking(move || {
            store.upsert_swarm_child(
                &run_id,
                &child_session_id,
                wave_index,
                child_index,
                &specialist,
                &task,
                &status,
                artifact_ref.as_deref(),
                artifact_commit.as_deref(),
                &integration_state,
                steps,
            )
        })
        .await
        .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// List all children for a run.
    pub async fn list_swarm_children(&self, run_id: &str) -> Result<Vec<sqlite::SwarmChildRow>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        let run_id = run_id.to_string();
        spawn_blocking(move || store.list_swarm_children(&run_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Settle every child seat a restart left `started`. Startup recovery calls
    /// this beside the run-level interrupt so an interrupted run and its wave
    /// grid agree; returns the number of children settled.
    pub async fn settle_swarm_children_for_run(&self, run_id: &str) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        let run_id = run_id.to_string();
        spawn_blocking(move || store.settle_swarm_children_for_run(&run_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Settle ONE seat a read path found abandoned (see
    /// [`SqliteStore::settle_swarm_child`](crate::sqlite::SqliteStore::settle_swarm_child)).
    pub async fn settle_swarm_child(
        &self,
        run_id: &str,
        child_index: i64,
        status: &str,
    ) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        let run_id = run_id.to_string();
        let status = status.to_string();
        spawn_blocking(move || store.settle_swarm_child(&run_id, child_index, &status))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }
}
