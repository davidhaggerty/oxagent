//! Message persistence: appends, history reads, per-message feedback,
//! FTS search, and truncation.

use super::*;

impl SqliteMemoryStore {
    /// Tool-result success tally for one session (see the
    /// `session_tool_success_stats` query). `(total, errors)` — a result is
    /// errored when any `tool_results` entry carries a non-null `error`.
    pub(crate) fn session_tool_success_stats(&self, session_id: &SessionId) -> Result<(i64, i64)> {
        let conn = self.conn()?;
        let (total, errors) = conn
            .query_row(
                &sql("session_tool_success_stats", &[]),
                [session_id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(sqlite_err)?;
        Ok((total, errors))
    }

    /// The hold-corpus index: (session, message) ids of every held turn,
    /// newest first (`decisions audit` replay).
    pub fn read_held_message_refs(&self, limit: usize) -> Result<Vec<(String, i64)>> {
        let conn = self.conn()?;
        read_held_message_refs(&conn, limit)
    }

    pub fn append_message(&self, session_id: &SessionId, message: &Message) -> Result<i64> {
        let mut conn = self.conn()?;
        let tx = conn.transaction().map_err(sqlite_err)?;
        ensure_session_exists(&tx, session_id, &message.timestamp)?;
        insert_message(&tx, session_id, message)?;
        let id = tx.last_insert_rowid();
        // Bump the session's `updated_at` in the same transaction so list views
        // reorder without a second commit. Folding this in halves the write
        // count on the hottest path (every message append in the agent loop).
        tx.prepare_cached(&sql("touch_session", &[]))
            .map_err(sqlite_err)?
            .execute(params![timestamp_string(&message.timestamp), session_id])
            .map_err(sqlite_err)?;
        tx.commit().map_err(sqlite_err)?;
        Ok(id)
    }

    /// The per-iteration batch: every tool-result row of one iteration in a
    /// single transaction — `ensure_session_exists` once, one insert per
    /// message, one `touch_session`, one commit. Row-for-row this is
    /// `append_message`'s shape; batching them is what bounds the commit
    /// count by the iteration, not by the tool-call count, so the WAL stops
    /// rewriting the same pages once per tiny transaction.
    pub fn append_messages(
        &self,
        session_id: &SessionId,
        messages: &[Message],
    ) -> Result<Vec<i64>> {
        let Some(first) = messages.first() else {
            return Ok(Vec::new());
        };
        let mut conn = self.conn()?;
        let tx = conn.transaction().map_err(sqlite_err)?;
        ensure_session_exists(&tx, session_id, &first.timestamp)?;
        let mut ids = Vec::with_capacity(messages.len());
        for message in messages {
            insert_message(&tx, session_id, message)?;
            ids.push(tx.last_insert_rowid());
        }
        // List views order by the newest row, so the batch touches with the
        // last message's timestamp — the same value the per-row path leaves.
        tx.prepare_cached(&sql("touch_session", &[]))
            .map_err(sqlite_err)?
            .execute(params![
                timestamp_string(&messages[messages.len() - 1].timestamp),
                session_id
            ])
            .map_err(sqlite_err)?;
        tx.commit().map_err(sqlite_err)?;
        Ok(ids)
    }

    pub fn read_messages(&self, session_id: &SessionId) -> Result<Vec<Message>> {
        let conn = self.conn()?;
        read_messages(&conn, session_id)
    }

    /// The id of the newest assistant row in the session, or `None` when the
    /// session has none yet. Read by a run's own terminal transaction, where
    /// the loop has just written that run's answer: one live turn per session
    /// means the newest assistant row IS this run's answer, so the run row can
    /// carry a durable link to it instead of a reader guessing the pair later.
    pub fn latest_assistant_message_id(&self, session_id: &SessionId) -> Result<Option<i64>> {
        let conn = self.conn()?;
        conn.query_row(
            &sql("latest_assistant_message_id", &[]),
            [session_id.as_str()],
            |row| row.get::<_, Option<i64>>(0),
        )
        .map_err(sqlite_err)
    }

    /// One page of a session's transcript, oldest first: the newest `limit`
    /// messages older than `before_id` (`None` = from the end), plus how many
    /// messages precede the page. `limit: None` returns everything from
    /// `before_id` on — the windowed read is additive, and callers that pass
    /// neither bound keep reading the full history. Both reads share one pool
    /// checkout.
    pub(crate) fn read_message_page(
        &self,
        session_id: &SessionId,
        limit: Option<usize>,
        before_id: Option<i64>,
        after_id: Option<i64>,
        oldest_first: bool,
    ) -> Result<(Vec<Message>, usize)> {
        let conn = self.conn()?;
        let messages =
            read_message_page(&conn, session_id, limit, before_id, after_id, oldest_first)?;
        let offset = if oldest_first {
            let cursor = messages.last().and_then(|message| message.id);
            count_messages_after(&conn, session_id, cursor)?
        } else {
            let cursor = messages
                .first()
                .and_then(|message| message.id)
                .or(before_id);
            count_messages_before(&conn, session_id, cursor)?
        };
        Ok((messages, offset))
    }

    /// Every feedback row for a session, oldest first.
    pub fn read_message_feedback(&self, session_id: &SessionId) -> Result<Vec<MessageFeedback>> {
        let conn = self.conn()?;
        read_message_feedback(&conn, session_id)
    }

    /// `put` — upsert a rating + optional note for one assistant message.
    /// `created_at` survives re-rating; the row is returned
    /// as stored so the caller never has to re-read to know what won.
    pub fn put_message_feedback(
        &self,
        session_id: &SessionId,
        message_id: i64,
        rating: FeedbackRating,
        note: Option<&str>,
    ) -> Result<MessageFeedback> {
        let mut conn = self.conn()?;
        let tx = conn.transaction().map_err(sqlite_err)?;
        let now = chrono::Utc::now();
        upsert_message_feedback(&tx, session_id, message_id, rating, note, &now)?;
        tx.commit().map_err(sqlite_err)?;
        get_message_feedback(&conn, session_id, message_id)?.ok_or_else(|| {
            Error::Memory(format!(
                "feedback row vanished after write (session {session_id}, message {message_id})"
            ))
        })
    }

    /// `delete` — remove the row; absent postcondition (no error on no-op).
    pub fn delete_message_feedback(&self, session_id: &SessionId, message_id: i64) -> Result<()> {
        let mut conn = self.conn()?;
        let tx = conn.transaction().map_err(sqlite_err)?;
        delete_message_feedback(&tx, session_id, message_id)?;
        tx.commit().map_err(sqlite_err)
    }

    /// Target validation for `put` (the "append-origin assistant message
    /// only"): the message must exist and be an assistant turn.
    pub fn message_is_assistant(&self, session_id: &SessionId, message_id: i64) -> Result<bool> {
        let conn = self.conn()?;
        message_role_is_assistant(&conn, session_id, message_id)
    }

    /// Search user/assistant message content across sessions, newest first,
    /// one hit per session (see [`search_messages`]).
    pub fn search_messages(&self, term: &str, limit: usize) -> Result<Vec<MessageSearchHit>> {
        let conn = self.conn()?;
        search_messages(&conn, term, limit)
    }

    /// FTS5 relevance-ranked search without the per-session dedup — the
    /// `recall_sessions` tool's backend.
    pub fn search_messages_ranked(
        &self,
        term: &str,
        limit: usize,
    ) -> Result<Vec<MessageSearchHit>> {
        let conn = self.conn()?;
        search_messages_ranked(&conn, term, limit)
    }

    /// Remove a user message and every later history row, addressed by its
    /// zero-based persisted-history index. Editing a turn must remove the
    /// assistant/tool rows that followed it or the replacement would be sent
    /// alongside stale responses. The role check keeps this boundary from
    /// deleting an arbitrary assistant/tool row through the HTTP API.
    pub fn truncate_messages_from_index(
        &self,
        session_id: &SessionId,
        message_index: usize,
    ) -> Result<usize> {
        let mut conn = self.conn()?;
        // Immediate: this write transaction reads a role before its first
        // write. A deferred tx would pin a WAL read snapshot, and a concurrent
        // writer between the SELECT and the first write would fail with
        // `SQLITE_BUSY_SNAPSHOT` — which `busy_timeout` does not retry.
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sqlite_err)?;
        let role: Option<String> = tx
            .query_row(
                &sql("read_message_role_at_index", &[]),
                params![session_id, message_index as i64],
                |row| row.get(0),
            )
            .optional()
            .map_err(sqlite_err)?;
        if role.as_deref() != Some("user") {
            return Err(Error::Memory(format!(
                "Message index {message_index} is not an editable user message"
            )));
        }
        let deleted = tx
            .execute(
                &sql("truncate_messages_from_index", &[]),
                params![session_id, message_index as i64],
            )
            .map_err(sqlite_err)?;
        // Keep the denormalized counter in step with the rows just dropped —
        // the same transaction, so an edit-and-resend can't leave the list
        // view reporting a count the transcript doesn't have.
        tx.execute(
            &sql("decrement_session_message_count", &[]),
            params![session_id, deleted as i64],
        )
        .map_err(sqlite_err)?;
        tx.execute(
            &sql("touch_session", &[]),
            params![timestamp_string(&chrono::Utc::now()), session_id],
        )
        .map_err(sqlite_err)?;
        tx.commit().map_err(sqlite_err)?;
        Ok(deleted)
    }
}
