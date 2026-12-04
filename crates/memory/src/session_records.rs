//! Session records facade: session listing/metadata/count, work
//! state, inbox items, scheduled-run lookup, and deletion — the
//! `Memory` view over the SQLite backend's session tables.

use super::*;

impl Memory {
    // Session management
    pub async fn sessions(&self) -> Vec<SessionId> {
        self.list_sessions_store().await.unwrap_or_default()
    }

    /// Store-backed session list — the SQL `sessions` table, newest-first.
    pub(crate) async fn list_sessions_store(&self) -> Result<Vec<SessionId>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        spawn_blocking(move || store.list_sessions())
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Store-backed session list restricted to sessions the operator should
    /// see — the SQL-side `hidden = 0` filter (benchmark harness sessions set
    /// `oxagent.hidden` and never belong in a list view). Newest-first.
    pub async fn visible_sessions_store(&self) -> Result<Vec<SessionId>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        spawn_blocking(move || store.list_visible_sessions())
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// The delegation children of one session (swarm waves, consults,
    /// `grug_agent` subagents), oldest first. A session with no children
    /// returns empty; a missing store degrades to empty (readers aggregate
    /// over it, so there is nothing better to return).
    pub async fn child_sessions(&self, parent: &SessionId) -> Vec<SessionId> {
        let Some(store) = self.sqlite_store() else {
            return Vec::new();
        };
        let store = store.clone();
        let parent = parent.clone();
        spawn_blocking(move || store.list_child_sessions(&parent))
            .await
            .map(|result| result.unwrap_or_default())
            .unwrap_or_default()
    }

    /// Every session's metadata in one round-trip, keyed by session id. Used by
    /// the session-list handler to avoid an N+1 of per-session metadata reads.
    /// On a store error returns an empty map with a warning (the list view
    /// degrades to id-only rather than failing the whole endpoint).
    /// Every session's metadata in one round-trip. Errors propagate: a store
    /// failure must fail the caller (the session list 500s), never render as
    /// "no sessions" — the R35 empty-read blindness (a stale gateway answered
    /// `{"sessions":[]}` over a 380-row DB).
    pub async fn all_session_metadata(&self) -> Result<HashMap<String, SessionMetadata>> {
        let store = self
            .sqlite_store()
            .ok_or_else(|| Error::Memory("sqlite store unavailable".into()))?;
        spawn_blocking(move || store.read_all_session_metadata())
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Every visible session's metadata in one round-trip — same shape as
    /// [`all_session_metadata`](Self::all_session_metadata) but filtered
    /// SQL-side on the `hidden` generated column, so list views never
    /// materialize benchmark harness sessions at all.
    pub async fn all_visible_session_metadata(&self) -> Result<HashMap<String, SessionMetadata>> {
        let store = self
            .sqlite_store()
            .ok_or_else(|| Error::Memory("sqlite store unavailable".into()))?;
        spawn_blocking(move || store.read_all_visible_session_metadata())
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// The session-list read bundle (ids + metadata + message summaries +
    /// pending-work counts) on a single pool checkout, scoped to the archive
    /// slice `include_archived` selects — see
    /// [`SessionListSnapshot`](crate::SessionListSnapshot). Errors propagate
    /// (the session list 500s rather than showing empty).
    pub async fn session_list_snapshot(
        &self,
        include_archived: bool,
    ) -> Result<SessionListSnapshot> {
        let store = self
            .sqlite_store()
            .ok_or_else(|| Error::Memory("sqlite store unavailable".into()))?;
        spawn_blocking(move || store.session_list_snapshot(include_archived))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Read visible delegation children in spawn order using the parent index.
    pub async fn delegation_child_metadata(
        &self,
        parent: &SessionId,
    ) -> Result<Option<Vec<(SessionId, SessionMetadata)>>> {
        let store = self
            .sqlite_store()
            .ok_or_else(|| Error::Memory("sqlite store unavailable".into()))?;
        let parent = parent.clone();
        spawn_blocking(move || {
            if store.read_session_metadata(&parent)?.is_none() {
                return Ok(None);
            }
            store.read_delegation_child_metadata(&parent).map(Some)
        })
        .await
        .map_err(|e| Error::Memory(format!("Task join error: {e}")))?
    }

    /// Store-backed single-session metadata read — owned, not by reference.
    /// Returns `None` if the session does not exist.
    pub async fn get_session_metadata_store(
        &self,
        session_id: &SessionId,
    ) -> Result<Option<SessionMetadata>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(None);
        };
        let store = store.clone();
        let session_id = session_id.clone();
        spawn_blocking(move || store.read_session_metadata(&session_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Store-backed session count.
    pub(crate) async fn session_count_store(&self) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        spawn_blocking(move || store.count_sessions())
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Titles for a batch of session ids — analytics recent-run attribution.
    /// A missing session or a NULL title maps to `None`; duplicates are
    /// collapsed. Without SQLite (embedded store) every id maps to `None`.
    pub async fn session_titles_store(
        &self,
        session_ids: Vec<SessionId>,
    ) -> Result<HashMap<String, Option<String>>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(session_ids.into_iter().map(|id| (id, None)).collect());
        };
        spawn_blocking(move || store.read_session_titles(&session_ids))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn work_sessions(&self) -> Result<Vec<SessionId>> {
        let store = self
            .sqlite_store()
            .ok_or_else(|| Error::Memory("sqlite store unavailable".into()))?;
        spawn_blocking(move || store.list_work_session_ids())
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Earliest upcoming scheduled-task run time strictly after `earliest`,
    /// across all sessions. Used by the background worker to compute its next
    /// wake delay in a single indexed query instead of re-scanning every
    /// session's work state on each tick.
    pub async fn next_scheduled_run(&self, earliest: &Timestamp) -> Result<Option<Timestamp>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(None);
        };
        let earliest = *earliest;
        spawn_blocking(move || store.next_scheduled_run(&earliest))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Create a session row. Unlike the best-effort `ensure_session` (which
    /// only guarantees a row exists before another write), this is the
    /// operator-facing create: a failed persist must surface, not vanish
    /// behind a WARN while the caller answers 200 (a stale gateway answers
    /// `created: true` for sessions that never landed).
    pub async fn create_session(
        &self,
        session_id: SessionId,
        metadata: SessionMetadata,
    ) -> Result<()> {
        let store = self
            .sqlite_store()
            .ok_or_else(|| Error::Memory("No SQLite store available for session create".into()))?;
        spawn_blocking(move || store.upsert_session_metadata(&session_id, &metadata))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Create a session and seed its message history in one transaction (the
    /// fork path ). Errors when no
    /// SQLite store is available: a fork is a hard operation, not a
    /// best-effort append.
    pub async fn create_session_with_messages(
        &self,
        session_id: SessionId,
        metadata: SessionMetadata,
        messages: Vec<Message>,
    ) -> Result<usize> {
        let store = self
            .sqlite_store()
            .ok_or_else(|| Error::Memory("No SQLite store available for session fork".into()))?;
        spawn_blocking(move || {
            store.create_session_with_messages(&session_id, &metadata, &messages)
        })
        .await
        .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Store-backed single-session metadata read, flattened to `None`.
    ///
    /// A genuine read *error* (lock contention, IO) must not be silent: every
    /// session-override consumer (`swarm_tools`, plan mode, temperature, …)
    /// resolves `None` to the built-in default, so a swallowed error flips
    /// behavior with no trace — observed live as a stamped swarm session
    /// losing its `swarm_spawn`/`swarm_apply` surface on the follow-up turn.
    /// One bounded retry covers a transient WAL-busy window; a persistent
    /// failure warns and still returns `None` (the run proceeds on defaults).
    pub async fn get_session_metadata(&self, session_id: &SessionId) -> Option<SessionMetadata> {
        match self.get_session_metadata_store(session_id).await {
            Ok(meta) => meta,
            Err(first) => {
                tracing::warn!(
                    session = %session_id,
                    error = %first,
                    "session metadata read failed; retrying once"
                );
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                match self.get_session_metadata_store(session_id).await {
                    Ok(meta) => meta,
                    Err(error) => {
                        tracing::warn!(
                            session = %session_id,
                            error = %error,
                            "session metadata read failed twice; resolving overrides to defaults"
                        );
                        None
                    }
                }
            }
        }
    }

    pub async fn update_session_metadata<F>(&self, session_id: &SessionId, updater: F) -> Result<()>
    where
        F: FnOnce(&mut SessionMetadata),
    {
        // Per-session: another session's metadata write never queues here (see
        // `Memory::lock_session_metadata`).
        let _metadata_update_guard = self.lock_session_metadata(session_id).await;
        // Read-modify-write: fetch on a blocking task, apply the (non-Send)
        // updater on the async side, persist on a second blocking task. Split
        // across two store round-trips so the updater closure never has to
        // cross the thread boundary.
        let mut meta = self
            .get_session_metadata_store(session_id)
            .await?
            .ok_or_else(|| Error::Memory(format!("Session {} not found", session_id)))?;
        updater(&mut meta);
        // Recency is conversation activity, not bookkeeping: `updated_at` is the
        // newest message's time and the key the thread rail sorts on, so a
        // metadata write must leave it alone. The startup `last_run_status`
        // backfill writes metadata for every historical session at once, and
        // stamping there puts the whole rail on the boot clock with its recency
        // order lost. Only `insert_message` and the truncation path move it.
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        let session_id = session_id.clone();
        spawn_blocking(move || store.upsert_session_metadata(&session_id, &meta))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn ensure_session(&self, session_id: &SessionId) {
        let Some(store) = self.sqlite_store() else {
            return;
        };
        let session_id = session_id.clone();
        let created_at = chrono::Utc::now();
        spawn_blocking(move || {
            if let Err(error) = store.ensure_session(&session_id, &created_at) {
                tracing::warn!("Failed to upsert session metadata: {error}");
            }
        })
        .await
        .ok();
    }

    pub async fn get_work_state(&self, session_id: &SessionId) -> Option<SessionWorkState> {
        let store = self.sqlite_store()?;
        let session_id = session_id.clone();
        match spawn_blocking(move || store.read_work_state(&session_id)).await {
            Ok(Ok(state)) => state,
            Ok(Err(error)) => {
                tracing::warn!("Failed to read work state: {error}");
                None
            }
            Err(error) => {
                tracing::warn!("Failed to read work state: {error}");
                None
            }
        }
    }

    /// Pending work count for every session, in a single round-trip, keyed by
    /// session id. Sessions with no pending work are absent (callers default to
    /// 0). Used by list views to avoid one full work_state read per session.
    /// Errors propagate (the session list 500s rather than showing empty).
    pub async fn pending_work_counts_all(&self) -> Result<HashMap<String, usize>> {
        let store = self
            .sqlite_store()
            .ok_or_else(|| Error::Memory("sqlite store unavailable".into()))?;
        spawn_blocking(move || store.pending_work_counts_all())
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn set_work_state(
        &self,
        session_id: &SessionId,
        work_state: SessionWorkState,
    ) -> Result<()> {
        self.ensure_session(session_id).await;
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        // Hold this session's metadata lock across the read-modify-write.
        // `set_work_state`
        // re-writes the full session row (it restates the stored `updated_at`
        // and clears the work-state metadata key), so without this guard a
        // concurrent `update_session_metadata` call on the same session could be
        // clobbered — the same lost-update the lock already prevents for the
        // metadata RMW path. `update_work_state` routes through here, so it is
        // covered transitively.
        let _metadata_update_guard = self.lock_session_metadata(session_id).await;
        // Read the current metadata so the rewrite restates the session's own
        // recency and persists the session row + work-state children in one
        // transaction. Worker/checklist/inbox state is bookkeeping: it never
        // moves the thread's place in the rail.
        let meta = self.get_session_metadata(session_id).await;
        let mut updated = meta.unwrap_or_default();
        updated.metadata.remove(WORK_STATE_KEY);
        let session_id = session_id.clone();
        spawn_blocking(move || store.set_work_state(&session_id, &updated, &work_state))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn update_work_state<F>(
        &self,
        session_id: &SessionId,
        updater: F,
    ) -> Result<SessionWorkState>
    where
        F: FnOnce(&mut SessionWorkState),
    {
        self.ensure_session(session_id).await;
        let mut state = self.get_work_state(session_id).await.unwrap_or_default();
        updater(&mut state);
        self.set_work_state(session_id, state.clone()).await?;
        Ok(state)
    }

    pub async fn add_inbox_item(
        &self,
        session_id: &SessionId,
        message: impl Into<String>,
        source: Option<impl Into<String>>,
    ) -> Result<InboxItem> {
        self.add_inbox_item_with_channel(session_id, message, source, None)
            .await
    }

    /// Queue an inbox item carrying the sending client's channel, so the
    /// followup waiter's spawned run is attributed (and rendered) as that
    /// client's own rather than falling back to the REST channel.
    pub async fn add_inbox_item_with_channel(
        &self,
        session_id: &SessionId,
        message: impl Into<String>,
        source: Option<impl Into<String>>,
        channel: Option<String>,
    ) -> Result<InboxItem> {
        let mut inbox_item = InboxItem::pending(message, source);
        inbox_item.channel = channel;
        self.update_work_state(session_id, |state| {
            state.inbox.push(inbox_item.clone());
        })
        .await?;
        Ok(inbox_item)
    }

    /// Whether the session exists. The canonical predicate the gateway and CLI
    /// both need.
    ///
    /// One session-row read. The predicate needs no history-length probe and no
    /// work-state read (worker row + checklist + inbox + guidance + scheduled
    /// tasks): every one of those is derived from, and FK-bound to, the session
    /// row, so the metadata read already answers them — `messages`,
    /// `session_worker_state`, `checklist_items`, `inbox_items`,
    /// `session_guidance`, and `scheduled_tasks` all carry
    /// `REFERENCES sessions(id) ON DELETE CASCADE`, and every message append
    /// creates the session row first. The extra probes cost a pool checkout
    /// each on paths that only ask whether the session is there (route guards,
    /// send checks).
    pub async fn session_exists(&self, session_id: &SessionId) -> bool {
        self.get_session_metadata(session_id).await.is_some()
    }

    pub async fn delete_session(&self, session_id: &SessionId) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        let session_id_check = session_id.clone();
        let store_check = store.clone();
        let existed = spawn_blocking(move || store_check.session_exists(&session_id_check))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))??;
        let session_id_del = session_id.clone();
        spawn_blocking(move || store.delete_session(&session_id_del))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))??;
        if !existed {
            return Err(Error::Memory(format!("Session {} not found", session_id)));
        }
        Ok(())
    }
}
