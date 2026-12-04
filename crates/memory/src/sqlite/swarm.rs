//! Swarm persistence: swarm runs, child runs, and per-session wave-note
//! trails (the durable board kept at wave drain).

use super::*;

impl SqliteMemoryStore {
    /// Insert or update a swarm run row.
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_swarm_run(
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
        let conn = self.conn()?;
        conn.execute(
            &sql("upsert_swarm_run", &[]),
            params![
                run_id,
                session_id,
                goal,
                status,
                worker_count as i64,
                approval_policy,
                timestamp_string(started_at),
                opt_timestamp_string(finished_at),
                result_json,
                error,
            ],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    /// Targeted status transition — touches only mutable columns, preserving
    /// the launch fields (goal/worker_count/approval_policy/started_at) so a
    /// finalized run is never corrupted by replaying a stale or evicted
    /// in-memory handle. See AUDIT_REPORT.md [P1] finalize_swarm_run corruption.
    pub fn update_swarm_run_status(
        &self,
        run_id: &str,
        status: &str,
        finished_at: Option<&Timestamp>,
        result_json: Option<&str>,
        error: Option<&str>,
    ) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            &sql("update_swarm_run_status", &[]),
            params![
                status,
                opt_timestamp_string(finished_at),
                result_json,
                error,
                run_id,
            ],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    /// Stamp who owns this row's terminal transition. Set once, right after the
    /// orchestrator creates a row for a run that delegated without a launch —
    /// `launch` rows keep the column's default and stay owned by
    /// `finalize_swarm_run`.
    pub fn set_swarm_run_origin(&self, run_id: &str, origin: &str) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(&sql("set_swarm_run_origin", &[]), params![origin, run_id])
            .map_err(sqlite_err)?;
        Ok(())
    }

    /// Terminal settle for a `delegated` row — the chat-path wave (or benchmark
    /// cell) whose only writer is the run that created it. Never touches
    /// `result_json` and never moves a `launch` row, whose `finalize_swarm_run`
    /// owns both. Returns rows updated (`0` = not a delegated row, or already
    /// terminal).
    pub fn settle_delegated_swarm_run(
        &self,
        run_id: &str,
        status: &str,
        finished_at: &Timestamp,
        error: Option<&str>,
    ) -> Result<usize> {
        let conn = self.conn()?;
        conn.execute(
            &sql("settle_delegated_swarm_run", &[]),
            params![
                status,
                opt_timestamp_string(Some(finished_at)),
                error,
                run_id,
            ],
        )
        .map_err(sqlite_err)
    }

    /// Read a single swarm run by id. Returns the raw column values.
    pub fn get_swarm_run(&self, run_id: &str) -> Result<Option<SwarmRunRow>> {
        let conn = self.conn()?;
        let row = conn
            .query_row(&sql("get_swarm_run", &[]), params![run_id], |row| {
                Ok(SwarmRunRow {
                    run_id: row.get("run_id")?,
                    session_id: row.get("session_id")?,
                    goal: row.get("goal")?,
                    status: row.get("status")?,
                    worker_count: row.get("worker_count")?,
                    approval_policy: row.get("approval_policy")?,
                    origin: row.get("origin")?,
                    started_at: row.get("started_at")?,
                    finished_at: row.get("finished_at")?,
                    result_json: row.get("result_json")?,
                    error: row.get("error")?,
                })
            })
            .optional()
            .map_err(sqlite_err)?;
        Ok(row)
    }

    /// List swarm runs for a session, most-recent first.
    pub fn list_swarm_runs_for_session(
        &self,
        session_id: &str,
        limit: i64,
    ) -> Result<Vec<SwarmRunRow>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare(&sql("list_swarm_runs_for_session", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![session_id, limit], |row| {
                Ok(SwarmRunRow {
                    run_id: row.get("run_id")?,
                    session_id: row.get("session_id")?,
                    goal: row.get("goal")?,
                    status: row.get("status")?,
                    worker_count: row.get("worker_count")?,
                    approval_policy: row.get("approval_policy")?,
                    origin: row.get("origin")?,
                    started_at: row.get("started_at")?,
                    finished_at: row.get("finished_at")?,
                    // The list query excludes result_json (P3-f over-fetch fix);
                    // the list view only renders summary fields.
                    result_json: None,
                    error: row.get("error")?,
                })
            })
            .map_err(sqlite_err)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(sqlite_err)?);
        }
        Ok(out)
    }

    /// Finished swarm runs across every session, newest finish first, with
    /// `result_json` (the Command Center's swarm-uptake trend parses the
    /// terminal rollup out of it). Terminal rows only — a queued/running row
    /// has no rollup yet.
    pub fn list_recent_swarm_runs(
        &self,
        finished_after: Timestamp,
        limit: i64,
    ) -> Result<Vec<SwarmRunRow>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare(&sql("list_recent_swarm_runs", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![finished_after.to_rfc3339(), limit], |row| {
                Ok(SwarmRunRow {
                    run_id: row.get("run_id")?,
                    session_id: row.get("session_id")?,
                    goal: row.get("goal")?,
                    status: row.get("status")?,
                    worker_count: row.get("worker_count")?,
                    approval_policy: row.get("approval_policy")?,
                    origin: row.get("origin")?,
                    started_at: row.get("started_at")?,
                    finished_at: row.get("finished_at")?,
                    result_json: row.get("result_json")?,
                    error: row.get("error")?,
                })
            })
            .map_err(sqlite_err)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(sqlite_err)?);
        }
        Ok(out)
    }

    /// Replace one wave's durable notes (delete-then-insert in one
    /// transaction) — the drain-time persist is idempotent: a replayed drain
    /// replaces rather than duplicates. Empty note lists just clear the wave.
    pub fn replace_swarm_wave_notes(
        &self,
        session_id: &str,
        wave: i64,
        notes: &[SwarmWaveNoteInput],
    ) -> Result<()> {
        let mut conn = self.conn()?;
        let tx = conn.transaction().map_err(sqlite_err)?;
        tx.execute(
            &sql("delete_swarm_wave_notes", &[]),
            params![session_id, wave],
        )
        .map_err(sqlite_err)?;
        for note in notes {
            tx.execute(
                &sql("insert_swarm_wave_note", &[]),
                params![
                    session_id,
                    wave,
                    note.seq as i64,
                    note.author,
                    note.message,
                    timestamp_string(&note.at),
                ],
            )
            .map_err(sqlite_err)?;
        }
        tx.commit().map_err(sqlite_err)?;
        Ok(())
    }

    /// Every durable wave note for a session, wave-major then post order —
    /// the historical trail the board read serves when no wave is live.
    pub fn list_swarm_wave_notes(&self, session_id: &str) -> Result<Vec<SwarmWaveNoteRow>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("list_swarm_wave_notes", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![session_id], |row| {
                Ok(SwarmWaveNoteRow {
                    wave: row.get("wave")?,
                    seq: row.get("seq")?,
                    author: row.get("author")?,
                    message: row.get("message")?,
                    created_at: row.get("created_at")?,
                })
            })
            .map_err(sqlite_err)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(sqlite_err)?);
        }
        Ok(out)
    }

    /// Bound the durable wave-note trail: keep the newest `keep` waves' notes
    /// for one session, deleting older waves' notes (`[swarm] wave_retention`).
    /// Returns the number of deleted rows.
    pub fn prune_swarm_wave_notes(&self, session_id: &str, keep: usize) -> Result<usize> {
        let conn = self.conn()?;
        let deleted = conn
            .execute(
                &sql("prune_swarm_wave_notes", &[]),
                params![session_id, keep as i64],
            )
            .map_err(sqlite_err)?;
        Ok(deleted)
    }

    /// All non-terminal swarm runs — used by startup recovery.
    pub fn list_active_swarm_runs(&self) -> Result<Vec<SwarmRunRow>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare(&sql("list_active_swarm_runs", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt.query_map([], |row| {
            Ok(SwarmRunRow {
                run_id: row.get("run_id")?,
                session_id: row.get("session_id")?,
                goal: row.get("goal")?,
                status: row.get("status")?,
                worker_count: row.get("worker_count")?,
                approval_policy: row.get("approval_policy")?,
                origin: row.get("origin")?,
                started_at: row.get("started_at")?,
                finished_at: row.get("finished_at")?,
                result_json: row.get("result_json")?,
                error: row.get("error")?,
            })
        });
        let mut out = Vec::new();
        for row in rows.map_err(sqlite_err)? {
            out.push(row.map_err(sqlite_err)?);
        }
        Ok(out)
    }

    /// Insert or update a child row within a run.
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_swarm_child(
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
        let conn = self.conn()?;
        conn.execute(
            &sql("upsert_swarm_child", &[]),
            params![
                run_id,
                child_session_id,
                wave_index,
                child_index as i64,
                specialist,
                task,
                status,
                artifact_ref,
                artifact_commit,
                integration_state,
                steps,
            ],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    /// Settle every child seat a restart left `started`, so the persisted wave
    /// grid stops rendering orphaned seats as in-flight beside an interrupted
    /// run. Returns the number of children settled.
    pub fn settle_swarm_children_for_run(&self, run_id: &str) -> Result<usize> {
        let conn = self.conn()?;
        conn.execute(&sql("settle_swarm_children_for_run", &[]), params![run_id])
            .map_err(sqlite_err)
    }

    /// Settle ONE seat a read path found abandoned: the wave grid reconciles a
    /// `started` row against live child runs before serving, so a card cannot
    /// outlive the run behind it. Only a `started` row moves; returns the
    /// number of rows settled (`0` when the seat already had a terminal
    /// status).
    pub fn settle_swarm_child(
        &self,
        run_id: &str,
        child_index: i64,
        status: &str,
    ) -> Result<usize> {
        let conn = self.conn()?;
        conn.execute(
            &sql("settle_swarm_child", &[]),
            params![status, run_id, child_index],
        )
        .map_err(sqlite_err)
    }

    /// List all children for a run, ordered by child_index.
    pub fn list_swarm_children(&self, run_id: &str) -> Result<Vec<SwarmChildRow>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare(&sql("list_swarm_children", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt.query_map(params![run_id], |row| {
            Ok(SwarmChildRow {
                run_id: row.get("run_id")?,
                child_session_id: row.get("child_session_id")?,
                wave_index: row.get("wave_index")?,
                child_index: row.get("child_index")?,
                specialist: row.get("specialist")?,
                task: row.get("task")?,
                status: row.get("status")?,
                artifact_ref: row.get("artifact_ref")?,
                artifact_commit: row.get("artifact_commit")?,
                integration_state: row.get("integration_state")?,
                tool_timeline_json: row.get("tool_timeline_json")?,
                pending_approval_json: row.get("pending_approval_json")?,
                steps: row.get("steps")?,
            })
        });
        let mut out = Vec::new();
        for row in rows.map_err(sqlite_err)? {
            out.push(row.map_err(sqlite_err)?);
        }
        Ok(out)
    }

    /// Persist per-child live activity (tool timeline + pending approval card).
    /// Used by the activity endpoint so the desktop survives a reload mid-run.
    /// Either JSON argument may be `None` to clear the field.
    pub fn update_swarm_child_activity(
        &self,
        run_id: &str,
        child_index: i64,
        tool_timeline_json: Option<&str>,
        pending_approval_json: Option<&str>,
    ) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            &sql("update_swarm_child_activity", &[]),
            params![
                tool_timeline_json,
                pending_approval_json,
                run_id,
                child_index
            ],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    /// Flip a child's artifact integration state (`applied` / `conflict` /
    /// `discarded`). The apply/discard endpoints update the flight receipt as
    /// their primary record; this keeps the `swarm_children` row — the read
    /// projection behind the run snapshot and the desktop wave grid — in
    /// agreement, so a child no longer reads `pending_review` after the
    /// operator already integrated its work.
    pub fn update_swarm_child_integration_state(
        &self,
        run_id: &str,
        child_index: i64,
        integration_state: &str,
    ) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            &sql("update_swarm_child_integration_state", &[]),
            params![integration_state, run_id, child_index],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }
}
