//! Session-state reads and records: history windows and summaries,
//! context checkpoints (with the per-session retention cap), work
//! state, scheduled-run lookup, message counts and summaries, and
//! session deletion.

use super::*;

impl SqliteMemoryStore {
    /// Read-side retention: how many checkpoints per session survive a write.
    /// Only the latest is ever read (`read_latest_context_checkpoint`); the
    /// rest existed solely as append-only growth (13 rows / 1.1 MB on one
    /// live session).
    pub(crate) const MAX_CONTEXT_CHECKPOINTS_PER_SESSION: i64 = 5;

    pub fn read_history_after(
        &self,
        session_id: &SessionId,
        offset: usize,
    ) -> Result<Vec<Message>> {
        let conn = self.conn()?;
        read_history_after(&conn, session_id, offset)
    }

    pub fn read_latest_context_checkpoint(
        &self,
        session_id: &SessionId,
    ) -> Result<Option<ContextCheckpoint>> {
        let conn = self.conn()?;
        read_latest_context_checkpoint(&conn, session_id)
    }

    pub(crate) fn read_history_window(
        &self,
        session_id: &SessionId,
        max_messages: usize,
    ) -> Result<Vec<Message>> {
        let conn = self.conn()?;
        let history = if max_messages == 0 {
            read_messages(&conn, session_id)?
        } else {
            read_recent_messages(&conn, session_id, max_messages.saturating_add(16))?
        };
        Ok(crate::pair_safe_history_window(&history, max_messages))
    }

    pub(crate) fn read_history_summary(
        &self,
        session_id: &SessionId,
        keep_last: usize,
    ) -> Result<String> {
        let conn = self.conn()?;
        let total = count_messages(&conn, Some(session_id))?;
        if total <= keep_last {
            return Ok(String::new());
        }

        let older_count = total - keep_last;
        let mut stmt = conn
            .prepare_cached(&sql("read_history_summary", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![session_id, older_count as i64], |row| {
                Ok((
                    parse_message_role(&row.get::<_, String>(0)?)?,
                    row.get::<_, String>(1)?,
                ))
            })
            .map_err(sqlite_err)?;

        // Collect then delegate to the shared pure fn so the in-memory and
        // SQLite paths produce byte-identical digests from one source of truth.
        let mut entries: Vec<(MessageRole, String)> = Vec::with_capacity(older_count);
        for row in rows {
            let (role, content) = row.map_err(sqlite_err)?;
            entries.push((role, content));
        }
        let pairs = entries
            .iter()
            .map(|(role, content)| (*role, content.as_str()))
            .collect::<Vec<_>>();
        Ok(shared::compaction::format_preview_digest_from(pairs))
    }

    pub fn read_work_state(
        &self,
        session_id: &SessionId,
    ) -> Result<Option<crate::SessionWorkState>> {
        let conn = self.conn()?;
        read_work_state(&conn, session_id)
    }

    /// Pending work count (pending | in_progress checklist items + pending
    /// inbox items) for every session, in a single round-trip. Sessions with
    /// no pending work are absent from the map (callers default to 0). Used by
    /// list views to avoid one full work_state read per session.
    pub fn pending_work_counts_all(&self) -> Result<HashMap<String, usize>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("pending_work_counts_all", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as usize))
            })
            .map_err(sqlite_err)?;
        let mut counts = HashMap::new();
        for row in rows {
            let (session_id, count) = row.map_err(sqlite_err)?;
            counts.insert(session_id, count);
        }
        Ok(counts)
    }

    /// Persist a work-state update together with the session-row refresh it
    /// implies, in a single transaction on a single pooled connection.
    ///
    /// Coalesces two writes that would otherwise each take their own
    /// connection checkout and transaction — `upsert_session_metadata` (to
    /// bump `updated_at`) and `upsert_work_state` (the child-table replace).
    /// Worker ticks and checklist/inbox mutations hit this path frequently,
    /// so folding them into one transaction halves the commits and pool
    /// checkouts.
    pub fn set_work_state(
        &self,
        session_id: &SessionId,
        metadata: &SessionMetadata,
        work_state: &crate::SessionWorkState,
    ) -> Result<()> {
        let mut conn = self.conn()?;
        let tx = conn.transaction().map_err(sqlite_err)?;
        upsert_session(&tx, session_id, metadata)?;
        replace_work_state(&tx, session_id, work_state)?;
        tx.commit().map_err(sqlite_err)
    }

    pub(crate) fn list_work_session_ids(&self) -> Result<Vec<SessionId>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("list_work_session_ids", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)
    }

    /// Earliest upcoming scheduled-task run time across all sessions, strictly
    /// after `earliest`. Backed by `idx_scheduled_tasks_enabled_next_run`, this
    /// avoids the per-tick scan of every session's work state the worker
    /// would otherwise need to compute its next wake delay.
    pub fn next_scheduled_run(&self, earliest: &Timestamp) -> Result<Option<Timestamp>> {
        let conn = self.conn()?;
        let next: Option<String> = conn
            .query_row(
                &sql("next_scheduled_run_after", &[]),
                params![timestamp_string(earliest)],
                |row| row.get(0),
            )
            .optional()
            .map_err(sqlite_err)?;
        next.map(|value| parse_timestamp(&value).map_err(sqlite_err))
            .transpose()
    }

    pub fn delete_session(&self, session_id: &SessionId) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(&sql("delete_session", &[]), params![session_id])
            .map_err(sqlite_err)?;
        Ok(())
    }

    pub fn message_count(&self, session_id: &SessionId) -> Result<usize> {
        let conn = self.conn()?;
        count_messages(&conn, Some(session_id))
    }

    /// Lightweight summary of a session's messages, used by list views to
    /// avoid loading the entire (potentially large) message history just to
    /// derive a count, a title fallback, and a preview. Issues a single query
    /// (`session_message_summary_for`) whose COUNT and LIMIT-1 scalar
    /// subqueries each resolve to a single index seek, instead of three
    /// separate round-trips.
    pub fn session_message_summary(&self, session_id: &SessionId) -> Result<SessionMessageSummary> {
        let conn = self.conn()?;
        let row = conn
            .query_row(
                &sql("session_message_summary_for", &[]),
                params![session_id],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, Option<String>>(5)?,
                    ))
                },
            )
            .map_err(sqlite_err)?;
        build_session_message_summary(row)
    }

    /// Summary for every session in one round-trip, keyed by session id. Used
    /// by list views to collapse the per-session summary loop (N queries -> 1).
    /// Sessions are driven by the `sessions` table, so even message-less
    /// sessions appear (with empty summaries). The per-session column order
    /// matches `session_message_summary_for` (with `session_id` first), so the
    /// summary construction is shared via `build_session_message_summary`.
    pub fn session_message_summaries_all(&self) -> Result<HashMap<String, SessionMessageSummary>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("session_message_summaries_all", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map([], session_summary_row_mapper)
            .map_err(sqlite_err)?;
        let mut out = HashMap::new();
        for row in rows {
            let (session_id, columns) = row.map_err(sqlite_err)?;
            out.insert(session_id, build_session_message_summary(columns)?);
        }
        Ok(out)
    }
}
