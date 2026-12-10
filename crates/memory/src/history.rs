//! Message-history and session-record facade: history windows and
//! summaries, per-message and session feedback, prompt drafts,
//! message search, context checkpoints, and truncation — all as
//! seen through the `Memory` API.

use super::*;

impl Memory {
    /// Tool-result success tally for one session — `Some((total, errors))`
    /// on the SQLite backend, `None` where there is no store. The /stats +
    /// Activity success-rate surface reads through this.
    pub async fn tool_success_stats(&self, session_id: &SessionId) -> Option<(i64, i64)> {
        let store = self.sqlite_store()?;
        let session_id = session_id.clone();
        spawn_blocking(
            move || match store.session_tool_success_stats(&session_id) {
                Ok(stats) => Some(stats),
                Err(error) => {
                    warn!(?session_id, ?error, "Failed to read tool success stats");
                    None
                }
            },
        )
        .await
        .unwrap_or(None)
    }

    pub async fn get_history(&self, session_id: &SessionId) -> Vec<Message> {
        let Some(store) = self.sqlite_store() else {
            return Vec::new();
        };
        let session_id = session_id.clone();
        spawn_blocking(move || match store.read_messages(&session_id) {
            Ok(messages) => messages,
            Err(error) => {
                warn!(?session_id, ?error, "Failed to read session history");
                Vec::new()
            }
        })
        .await
        .unwrap_or_default()
    }

    /// One page of a session's transcript, oldest first — the newest `limit`
    /// messages older than `before_id` (`None` = from the end, `limit: None` =
    /// no cap) — plus how many messages precede it. Additive over
    /// [`Memory::get_history`]: first paint can carry the tail of a long thread
    /// while the client backfills the rest, and the offset tells it what is
    /// still missing. Not to be confused with [`Memory::get_history_window`],
    /// which is the pair-safe LLM context window.
    pub async fn get_history_page(
        &self,
        session_id: &SessionId,
        limit: Option<usize>,
        before_id: Option<i64>,
        after_id: Option<i64>,
        oldest_first: bool,
    ) -> (Vec<Message>, usize) {
        let Some(store) = self.sqlite_store() else {
            return (Vec::new(), 0);
        };
        let session_id = session_id.clone();
        spawn_blocking(move || {
            match store.read_message_page(&session_id, limit, before_id, after_id, oldest_first) {
                Ok(page) => page,
                Err(error) => {
                    warn!(?session_id, ?error, "Failed to read session history page");
                    (Vec::new(), 0)
                }
            }
        })
        .await
        .unwrap_or_default()
    }

    pub async fn get_history_after(&self, session_id: &SessionId, offset: usize) -> Vec<Message> {
        let Some(store) = self.sqlite_store() else {
            return Vec::new();
        };
        let session_id = session_id.clone();
        spawn_blocking(
            move || match store.read_history_after(&session_id, offset) {
                Ok(messages) => messages,
                Err(error) => {
                    warn!(?session_id, ?error, "Failed to read session history delta");
                    Vec::new()
                }
            },
        )
        .await
        .unwrap_or_default()
    }

    /// Search user/assistant message content across sessions (title/metadata
    /// search doesn't find what was *said*). Returns up to `limit` sessions,
    /// newest first, one hit per session. Empty term → empty result.
    /// List the session's message-feedback rows, oldest first.
    pub async fn list_message_feedback(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<MessageFeedback>> {
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        let session_id = session_id.clone();
        spawn_blocking(move || store.read_message_feedback(&session_id))
            .await
            .map_err(|error| Error::Memory(format!("feedback list join failed: {error}")))?
    }

    /// Upsert a rating + optional note for one assistant message, returning
    /// the row as stored (created_at preserved on re-rating). Refuses a
    /// missing or non-assistant target (race guard — the route pre-checks
    /// via [`Store::message_is_assistant`] for the 404, this re-checks in
    /// the same database transaction as the write).
    pub async fn put_message_feedback(
        &self,
        session_id: &SessionId,
        message_id: i64,
        rating: FeedbackRating,
        note: Option<String>,
    ) -> Result<MessageFeedback> {
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        let session_id = session_id.clone();
        let note = note.map(|note| note.trim().to_string());
        let note = note.filter(|note| !note.is_empty());
        spawn_blocking(move || {
            if !store.message_is_assistant(&session_id, message_id)? {
                return Err(Error::Memory(format!(
                    "message {message_id} is not an assistant message"
                )));
            }
            store.put_message_feedback(&session_id, message_id, rating, note.as_deref())
        })
        .await
        .map_err(|error| Error::Memory(format!("feedback put join failed: {error}")))?
    }

    /// Record one session-level feedback entry. The text is edge-trimmed only
    /// — never parsed, truncated, or
    /// folded — and never enters the model's context.
    pub async fn add_session_feedback(
        &self,
        session_id: &SessionId,
        text: impl Into<String>,
    ) -> Result<SessionFeedback> {
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        let session_id = session_id.clone();
        let text = text.into().trim().to_string();
        let feedback = SessionFeedback {
            id: uuid::Uuid::new_v4().to_string(),
            session_id: session_id.clone(),
            text,
            created_at: chrono::Utc::now(),
        };
        let store_check = store.clone();
        let feedback_check = feedback.clone();
        spawn_blocking(move || store_check.insert_session_feedback(&session_id, &feedback_check))
            .await
            .map_err(|error| Error::Memory(format!("feedback insert join failed: {error}")))??;
        Ok(feedback)
    }

    /// List the session's feedback entries, newest first.
    pub async fn list_session_feedback(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<SessionFeedback>> {
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        let session_id = session_id.clone();
        spawn_blocking(move || store.read_session_feedback(&session_id))
            .await
            .map_err(|error| Error::Memory(format!("feedback list join failed: {error}")))?
    }

    /// Remove one session-feedback entry; absent rows are a no-op.
    pub async fn delete_session_feedback(
        &self,
        session_id: &SessionId,
        feedback_id: &str,
    ) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        let session_id = session_id.clone();
        let feedback_id = feedback_id.to_string();
        spawn_blocking(move || store.delete_session_feedback(&session_id, &feedback_id))
            .await
            .map_err(|error| Error::Memory(format!("feedback delete join failed: {error}")))?
    }

    /// Every prompt draft, newest first; `query` filters on title, body, and
    /// tags case-insensitively. Global — no session scoping.
    pub async fn list_prompt_drafts(&self, query: Option<String>) -> Result<Vec<PromptDraft>> {
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        spawn_blocking(move || store.list_prompt_drafts(query.as_deref()))
            .await
            .map_err(|error| Error::Memory(format!("prompt draft list join failed: {error}")))?
    }

    /// One prompt draft by id, or `None` for an unknown id.
    pub async fn get_prompt_draft(&self, id: &str) -> Result<Option<PromptDraft>> {
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        let id = id.to_string();
        spawn_blocking(move || store.get_prompt_draft(&id))
            .await
            .map_err(|error| Error::Memory(format!("prompt draft get join failed: {error}")))?
    }

    /// Create a prompt draft from raw input — validation, id, and timestamps
    /// happen at this boundary (`PromptDraft::from_input`) so every write
    /// surface stores the same shape. Returns the stored row.
    pub async fn create_prompt_draft(&self, input: PromptDraftInput) -> Result<PromptDraft> {
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        let draft = PromptDraft::from_input(input)?;
        let draft_check = draft.clone();
        spawn_blocking(move || store.insert_prompt_draft(&draft_check))
            .await
            .map_err(|error| {
                Error::Memory(format!("prompt draft insert join failed: {error}"))
            })??;
        Ok(draft)
    }

    /// Replace a prompt draft's content from raw input (validated here):
    /// `id` and `created_at` survive, `updated_at` bumps. `Ok(None)` when the
    /// id is unknown — the caller maps that to its not-found response.
    pub async fn update_prompt_draft(
        &self,
        id: &str,
        input: PromptDraftInput,
    ) -> Result<Option<PromptDraft>> {
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        let id = id.to_string();
        spawn_blocking(move || {
            let existing = match store.get_prompt_draft(&id)? {
                Some(existing) => existing,
                None => return Ok(None),
            };
            let updated = existing.updated_with(input)?;
            store.update_prompt_draft(&updated)
        })
        .await
        .map_err(|error| Error::Memory(format!("prompt draft update join failed: {error}")))?
    }

    /// Remove a prompt draft; absent rows are a no-op.
    pub async fn delete_prompt_draft(&self, id: &str) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        let id = id.to_string();
        spawn_blocking(move || store.delete_prompt_draft(&id))
            .await
            .map_err(|error| Error::Memory(format!("prompt draft delete join failed: {error}")))?
    }

    /// Whether the message exists and is an assistant turn — the route-level
    /// target check that maps to 404 before a `put` can touch storage.
    pub async fn message_is_assistant(&self, session_id: &SessionId, message_id: i64) -> bool {
        let Some(store) = self.sqlite_store() else {
            return false;
        };
        let session_id = session_id.clone();
        spawn_blocking(move || {
            store
                .message_is_assistant(&session_id, message_id)
                .unwrap_or(false)
        })
        .await
        .unwrap_or(false)
    }

    /// Remove one feedback row; absent rows are a no-op.
    pub async fn delete_message_feedback(
        &self,
        session_id: &SessionId,
        message_id: i64,
    ) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("sqlite store unavailable".into()));
        };
        let session_id = session_id.clone();
        spawn_blocking(move || store.delete_message_feedback(&session_id, message_id))
            .await
            .map_err(|error| Error::Memory(format!("feedback delete join failed: {error}")))?
    }

    pub async fn search_messages(&self, query: &str, limit: usize) -> Vec<MessageSearchHit> {
        let Some(store) = self.sqlite_store() else {
            return Vec::new();
        };
        let query = query.trim();
        if query.is_empty() || limit == 0 {
            return Vec::new();
        }
        let query = query.to_string();
        spawn_blocking(move || match store.search_messages(&query, limit) {
            Ok(hits) => hits,
            Err(error) => {
                warn!(query = %query, ?error, "Failed to search session messages");
                Vec::new()
            }
        })
        .await
        .unwrap_or_default()
    }

    /// Relevance-ranked (bm25) message-content search without the per-session
    /// dedup — the `recall_sessions` tool's backend. Up to `limit` hits, best
    /// matches first. Empty term → empty result.
    pub async fn search_messages_ranked(&self, query: &str, limit: usize) -> Vec<MessageSearchHit> {
        let Some(store) = self.sqlite_store() else {
            return Vec::new();
        };
        let query = query.trim();
        if query.is_empty() || limit == 0 {
            return Vec::new();
        }
        let query = query.to_string();
        spawn_blocking(move || match store.search_messages_ranked(&query, limit) {
            Ok(hits) => hits,
            Err(error) => {
                warn!(query = %query, ?error, "Failed to ranked-search session messages");
                Vec::new()
            }
        })
        .await
        .unwrap_or_default()
    }

    pub async fn latest_context_checkpoint(
        &self,
        session_id: &SessionId,
    ) -> Result<Option<ContextCheckpoint>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(None);
        };
        let session_id = session_id.clone();
        spawn_blocking(move || store.read_latest_context_checkpoint(&session_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Lightweight message summary for list views: a count plus the first user
    /// message and last visible message, without loading the full history or
    /// parsing the heavy JSON columns.
    pub async fn session_message_summary(&self, session_id: &SessionId) -> SessionMessageSummary {
        let Some(store) = self.sqlite_store() else {
            return SessionMessageSummary::default();
        };
        let session_id = session_id.clone();
        spawn_blocking(move || match store.session_message_summary(&session_id) {
            Ok(summary) => summary,
            Err(error) => {
                warn!(
                    ?session_id,
                    ?error,
                    "Failed to read session message summary"
                );
                SessionMessageSummary::default()
            }
        })
        .await
        .unwrap_or_default()
    }

    /// Batched equivalent of [`session_message_summary`](Self::session_message_summary)
    /// for every session, keyed by session id. A single round-trip (one row per
    /// session) so list views scale as O(1) DB calls rather than O(sessions).
    pub async fn session_message_summaries_all(&self) -> HashMap<String, SessionMessageSummary> {
        let Some(store) = self.sqlite_store() else {
            return HashMap::new();
        };
        spawn_blocking(move || match store.session_message_summaries_all() {
            Ok(summaries) => summaries,
            Err(error) => {
                warn!(?error, "Failed to read all session message summaries");
                HashMap::new()
            }
        })
        .await
        .unwrap_or_default()
    }

    /// Get the last N messages for a session (context window for LLM).
    /// Returns a compact slice of recent history, preserving tool call pairs.
    pub async fn get_history_window(
        &self,
        session_id: &SessionId,
        max_messages: usize,
    ) -> Vec<Message> {
        let Some(store) = self.sqlite_store() else {
            return Vec::new();
        };
        let session_id = session_id.clone();
        spawn_blocking(
            move || match store.read_history_window(&session_id, max_messages) {
                Ok(messages) => messages,
                Err(error) => {
                    warn!(?session_id, ?error, "Failed to read session history window");
                    Vec::new()
                }
            },
        )
        .await
        .unwrap_or_default()
    }

    /// Get a compact summary of older history beyond the window.
    /// Returns one-line summaries of messages that fell outside the window.
    pub async fn get_history_summary(&self, session_id: &SessionId, keep_last: usize) -> String {
        let Some(store) = self.sqlite_store() else {
            return String::new();
        };
        let session_id = session_id.clone();
        spawn_blocking(
            move || match store.read_history_summary(&session_id, keep_last) {
                Ok(summary) => summary,
                Err(error) => {
                    warn!(
                        ?session_id,
                        ?error,
                        "Failed to read session history summary"
                    );
                    String::new()
                }
            },
        )
        .await
        .unwrap_or_default()
    }

    /// One session's messages in id order — the audit replay's neighbor
    /// reader (label: did a tool-carrying follow-up turn come after the hold?).
    pub async fn read_messages(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<shared::types::Message>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        let session_id = session_id.clone();
        spawn_blocking(move || store.read_messages(&session_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// The hold-corpus index: (session, message) ids of every held turn,
    /// newest first (`decisions audit` replay).
    pub async fn read_held_message_refs(&self, limit: usize) -> Result<Vec<(String, i64)>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        spawn_blocking(move || store.read_held_message_refs(limit))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Append one transcript row and return its ID only after commit.
    pub async fn append_message(&self, session_id: &SessionId, message: Message) -> Option<i64> {
        let store = self.sqlite_store()?;
        self.ensure_session(session_id).await;
        let session_id = session_id.clone();
        spawn_blocking(move || match store.append_message(&session_id, &message) {
            Ok(id) => Some(id),
            Err(error) => {
                tracing::warn!("Failed to append message: {error}");
                None
            }
        })
        .await
        .ok()
        .flatten()
    }

    /// Atomically append an iteration's tool rows, returning committed IDs in input order.
    pub async fn append_messages(
        &self,
        session_id: &SessionId,
        messages: Vec<Message>,
    ) -> Vec<i64> {
        if messages.is_empty() {
            return Vec::new();
        }
        let Some(store) = self.sqlite_store() else {
            return Vec::new();
        };
        self.ensure_session(session_id).await;
        let session_id = session_id.clone();
        spawn_blocking(
            move || match store.append_messages(&session_id, &messages) {
                Ok(ids) => ids,
                Err(error) => {
                    tracing::warn!("Failed to append message batch: {error}");
                    Vec::new()
                }
            },
        )
        .await
        .unwrap_or_default()
    }

    /// The newest assistant row's id in the session, or `None` when there is
    /// none. Called from a run's terminal audit write to stamp the run's own
    /// answer row — the loop has already appended it, and one live turn per
    /// session means "newest assistant row" is that answer, not a neighbour's.
    pub async fn latest_assistant_message_id(&self, session_id: &SessionId) -> Result<Option<i64>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(None);
        };
        let session_id = session_id.clone();
        spawn_blocking(move || store.latest_assistant_message_id(&session_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }
    pub async fn truncate_messages_from_index(
        &self,
        session_id: &SessionId,
        message_index: usize,
    ) -> Result<usize> {
        let store = self
            .sqlite_store()
            .ok_or_else(|| Error::Memory("sqlite store unavailable".into()))?;
        let session_id = session_id.clone();
        spawn_blocking(move || store.truncate_messages_from_index(&session_id, message_index))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {e}")))?
    }

    pub async fn clear_history(&self, session_id: &SessionId) {
        let Some(store) = self.sqlite_store() else {
            return;
        };
        let session_id = session_id.clone();
        spawn_blocking(move || {
            if let Err(error) = store.delete_session(&session_id) {
                warn!("Failed to delete session history: {error}");
            }
        })
        .await
        .ok();
    }
}
