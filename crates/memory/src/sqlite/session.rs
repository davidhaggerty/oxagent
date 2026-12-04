//! Session persistence: session rows, metadata upserts, visibility
//! filtering, and existence helpers — plus per-session operator
//! feedback entries and context checkpoints.

use super::*;

impl SqliteMemoryStore {
    /// List every session id, newest-first (`updated_at DESC, id`). Replaces
    /// the removed `session_meta` mirror as the source of `Memory::sessions()`.
    pub fn list_sessions(&self) -> Result<Vec<SessionId>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("list_sessions", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(sqlite_err)?;
        let mut ids = Vec::new();
        for row in rows {
            ids.push(row.map_err(sqlite_err)?);
        }
        Ok(ids)
    }

    /// `list_sessions` restricted to operator-visible sessions — the benchmark
    /// runner marks its bookkeeping sessions with the `oxagent.hidden`
    /// metadata key, and the generated `hidden` column filters them in SQL.
    pub fn list_visible_sessions(&self) -> Result<Vec<SessionId>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("list_visible_sessions", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(sqlite_err)?;
        let mut ids = Vec::new();
        for row in rows {
            ids.push(row.map_err(sqlite_err)?);
        }
        Ok(ids)
    }

    /// The delegation children of one session, oldest first — the ids stamped
    /// with `parent_session_id` at child creation (swarm waves, consults,
    /// `grug_agent` subagents). Empty for a session with no children.
    pub fn list_child_sessions(&self, parent: &SessionId) -> Result<Vec<SessionId>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("list_child_sessions", &[]))
            .map_err(sqlite_err)?;
        let parent = parent.to_string();
        let rows = stmt
            .query_map(params![parent], |row| row.get::<_, String>(0))
            .map_err(sqlite_err)?;
        let mut ids = Vec::new();
        for row in rows {
            ids.push(row.map_err(sqlite_err)?);
        }
        Ok(ids)
    }

    pub fn read_delegation_child_metadata(
        &self,
        parent: &SessionId,
    ) -> Result<Vec<(SessionId, SessionMetadata)>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("read_delegation_child_metadata", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![parent], session_metadata_row_mapper)
            .map_err(sqlite_err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sqlite_err)
    }

    /// Read a single session's metadata by id. Returns `None` if the session
    /// does not exist. Replaces the `session_meta` mirror as the source of
    /// `Memory::get_session_metadata()` (owned, not by reference).
    pub fn read_session_metadata(&self, session_id: &SessionId) -> Result<Option<SessionMetadata>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("read_session_metadata", &[]))
            .map_err(sqlite_err)?;
        let session_id = session_id.to_string();
        let metadata = stmt
            .query_map(params![session_id], session_metadata_row_mapper)
            .map_err(sqlite_err)?
            .next()
            .transpose()
            .map_err(sqlite_err)?
            .map(|(_id, metadata)| metadata);
        Ok(metadata)
    }

    /// Every session's metadata in a single round-trip, keyed by session id.
    /// Backs the session-list handler so it doesn't issue one
    /// `read_session_metadata` query per session (an N+1). Ordered by recency
    /// so callers rendering newest-first get that order without a second pass.
    pub fn read_all_session_metadata(&self) -> Result<HashMap<String, SessionMetadata>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("read_all_session_metadata", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map([], session_metadata_row_mapper)
            .map_err(sqlite_err)?;
        let mut out = HashMap::new();
        for row in rows {
            let (id, metadata) = row.map_err(sqlite_err)?;
            out.insert(id, metadata);
        }
        Ok(out)
    }

    /// Every visible session's metadata in a single round-trip, keyed by
    /// session id — `read_all_session_metadata` with the `hidden = 0` filter
    /// pushed into SQL (the session-list handler was deserializing metadata
    /// for hundreds of benchmark bookkeeping sessions just to discard them).
    pub(crate) fn read_all_visible_session_metadata(
        &self,
    ) -> Result<HashMap<String, SessionMetadata>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("read_visible_session_metadata", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map([], session_metadata_row_mapper)
            .map_err(sqlite_err)?;
        let mut out = HashMap::new();
        for row in rows {
            let (id, metadata) = row.map_err(sqlite_err)?;
            out.insert(id, metadata);
        }
        Ok(out)
    }

    /// Count all sessions. Replaces the `session_meta` mirror's `.len()` as the
    /// source of `Memory::session_count()`.
    pub(crate) fn count_sessions(&self) -> Result<usize> {
        let conn = self.conn()?;
        let count: i64 = conn
            .query_row(&sql("count_sessions", &[]), [], |row| row.get(0))
            .map_err(sqlite_err)?;
        Ok(count as usize)
    }

    /// The session-list read bundle on a single pool checkout: ids, metadata,
    /// message summaries, and pending-work counts for one archive slice.
    /// `include_archived` selects the slice (`false` = live threads, `true` =
    /// the archive); the `archived` virtual generated column applies it in
    /// SQL, so the handler no longer drops rows after building them. The
    /// per-query row shapes match the standalone reads
    /// (`session_metadata_row_mapper`, `build_session_message_summary`), so a
    /// caller mixing snapshot and standalone reads sees identical values.
    pub fn session_list_snapshot(
        &self,
        include_archived: bool,
    ) -> Result<crate::SessionListSnapshot> {
        let conn = self.conn()?;
        let archived: i64 = if include_archived { 1 } else { 0 };

        let ids = {
            let mut stmt = conn
                .prepare_cached(&sql("list_sessions_archive_view", &[]))
                .map_err(sqlite_err)?;
            let rows = stmt
                .query_map(params![archived], |row| row.get::<_, String>(0))
                .map_err(sqlite_err)?;
            rows.collect::<std::result::Result<Vec<_>, _>>()
                .map_err(sqlite_err)?
        };

        let metadata = {
            let mut stmt = conn
                .prepare_cached(&sql("read_session_metadata_archive_view", &[]))
                .map_err(sqlite_err)?;
            let rows = stmt
                .query_map(params![archived], session_metadata_row_mapper)
                .map_err(sqlite_err)?;
            let mut out = HashMap::new();
            for row in rows {
                let (id, metadata) = row.map_err(sqlite_err)?;
                out.insert(id, metadata);
            }
            out
        };

        let summaries = {
            let mut stmt = conn
                .prepare_cached(&sql("session_message_summaries_archive_view", &[]))
                .map_err(sqlite_err)?;
            let rows = stmt
                .query_map(params![archived], session_summary_row_mapper)
                .map_err(sqlite_err)?;
            let mut out = HashMap::new();
            for row in rows {
                let (session_id, columns) = row.map_err(sqlite_err)?;
                out.insert(session_id, build_session_message_summary(columns)?);
            }
            out
        };

        let pending_counts = {
            let mut stmt = conn
                .prepare_cached(&sql("pending_work_counts_archive_view", &[]))
                .map_err(sqlite_err)?;
            let rows = stmt
                .query_map(params![archived], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as usize))
                })
                .map_err(sqlite_err)?;
            let mut counts = HashMap::new();
            for row in rows {
                let (session_id, count) = row.map_err(sqlite_err)?;
                counts.insert(session_id, count);
            }
            counts
        };

        Ok(crate::SessionListSnapshot {
            ids,
            metadata,
            summaries,
            pending_counts,
        })
    }

    /// Titles for a batch of session ids (analytics recent-run attribution).
    /// A missing session or a NULL title maps to `None` rather than an error —
    /// runs can outlive their sessions (session delete keeps run rows).
    pub(crate) fn read_session_titles(
        &self,
        session_ids: &[SessionId],
    ) -> Result<HashMap<String, Option<String>>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("read_session_title", &[]))
            .map_err(sqlite_err)?;
        let mut out = HashMap::with_capacity(session_ids.len());
        for id in session_ids {
            if out.contains_key(id) {
                continue;
            }
            // The inner get must be annotated Option<String> (catalog.rs's
            // nullable-read idiom): left to inference the closure reads the
            // column as String, and rusqlite turns a NULL title into
            // InvalidColumnType — erroring the whole batch and shipping every
            // analytics row without thread names whenever one benchmark
            // bookkeeping session (title-less by construction) is in the
            // window. `.optional()` handles the no-row case; the inner Option
            // collapses the NULL column value.
            let title: Option<String> = stmt
                .query_row(params![id], |row| row.get::<_, Option<String>>(0))
                .optional()
                .map_err(sqlite_err)?
                .flatten();
            out.insert(id.clone(), title);
        }
        Ok(out)
    }

    pub fn session_exists(&self, session_id: &SessionId) -> Result<bool> {
        let conn = self.conn()?;
        let exists: Option<i64> = conn
            .query_row(&sql("session_exists", &[]), params![session_id], |row| {
                row.get(0)
            })
            .optional()
            .map_err(sqlite_err)?;
        Ok(exists.is_some())
    }

    /// Create a session row only when it does not already exist. This is used
    /// by message/run persistence paths that must not overwrite metadata
    /// created by the caller.
    pub fn ensure_session(&self, session_id: &SessionId, created_at: &Timestamp) -> Result<()> {
        let mut conn = self.conn()?;
        let tx = conn.transaction().map_err(sqlite_err)?;
        ensure_session_exists(&tx, session_id, created_at)?;
        tx.commit().map_err(sqlite_err)
    }

    pub fn upsert_session_metadata(
        &self,
        session_id: &SessionId,
        metadata: &SessionMetadata,
    ) -> Result<()> {
        let mut conn = self.conn()?;
        let tx = conn.transaction().map_err(sqlite_err)?;
        upsert_session(&tx, session_id, metadata)?;
        if let Some(work_state_value) = metadata.metadata.get(WORK_STATE_KEY) {
            if let Ok(work_state) =
                serde_json::from_value::<crate::SessionWorkState>(work_state_value.clone())
            {
                replace_work_state(&tx, session_id, &work_state)?;
            }
        }
        tx.commit().map_err(sqlite_err)
    }

    /// Create a session and seed its message history atomically (the fork
    /// path ). The session row and every
    /// copied message commit together, so a fork can never leave a session
    /// with a partial transcript. Returns the number of messages inserted.
    pub fn create_session_with_messages(
        &self,
        session_id: &SessionId,
        metadata: &SessionMetadata,
        messages: &[Message],
    ) -> Result<usize> {
        let mut conn = self.conn()?;
        let tx = conn.transaction().map_err(sqlite_err)?;
        ensure_session_exists(&tx, session_id, &metadata.created_at)?;
        upsert_session(&tx, session_id, metadata)?;
        for message in messages {
            insert_message(&tx, session_id, message)?;
        }
        tx.execute(
            &sql("touch_session", &[]),
            params![timestamp_string(&metadata.updated_at), session_id],
        )
        .map_err(sqlite_err)?;
        tx.commit().map_err(sqlite_err)?;
        Ok(messages.len())
    }
}

impl SqliteMemoryStore {
    pub fn insert_context_checkpoint(&self, checkpoint: &ContextCheckpoint) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            &sql("insert_context_checkpoint", &[]),
            params![
                &checkpoint.checkpoint_id,
                &checkpoint.session_id,
                checkpoint.source_message_count as i64,
                &checkpoint.summary,
                json_string(&checkpoint.retained_tail)?,
                json_string(&checkpoint.details)?,
                checkpoint.tokens_before as i64,
                checkpoint.model_context_window as i64,
                timestamp_string(&checkpoint.created_at),
            ],
        )
        .map_err(sqlite_err)?;
        // Same connection, immediately after the insert: drop everything past
        // the retention window. Not transactional with the insert — the worst
        // case is one stale row surviving a crash between the two statements.
        conn.execute(
            &sql("prune_context_checkpoints", &[]),
            params![
                &checkpoint.session_id,
                Self::MAX_CONTEXT_CHECKPOINTS_PER_SESSION
            ],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    /// Record one session-level feedback entry (written by `/feedback`,
    /// never by the model).
    pub fn insert_session_feedback(
        &self,
        session_id: &SessionId,
        feedback: &SessionFeedback,
    ) -> Result<()> {
        let mut conn = self.conn()?;
        let tx = conn.transaction().map_err(sqlite_err)?;
        insert_session_feedback(&tx, session_id, feedback)?;
        tx.commit().map_err(sqlite_err)
    }

    /// List the session's feedback entries, newest first.
    pub fn read_session_feedback(&self, session_id: &SessionId) -> Result<Vec<SessionFeedback>> {
        let conn = self.conn()?;
        read_session_feedback(&conn, session_id)
    }

    /// Remove one entry; absent rows are a no-op.
    pub fn delete_session_feedback(&self, session_id: &SessionId, feedback_id: &str) -> Result<()> {
        let mut conn = self.conn()?;
        let tx = conn.transaction().map_err(sqlite_err)?;
        delete_session_feedback(&tx, session_id, feedback_id)?;
        tx.commit().map_err(sqlite_err)
    }
}
