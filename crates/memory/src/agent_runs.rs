//! Agent-run bookkeeping facade: run records and events, consult
//! runs, worker-state reset, flight receipts, command approvals,
//! and compressed summaries — the `Memory` view over the SQLite
//! backend's agent-flight tables.

use super::*;

impl Memory {
    pub async fn record_agent_run(&self, run: AgentRunRecord) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        spawn_blocking(move || store.record_agent_run(&run))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn list_agent_runs(
        &self,
        session_id: &SessionId,
        limit: usize,
        include_detail: bool,
    ) -> Result<Vec<AgentRunRecord>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        let session_id = session_id.clone();
        spawn_blocking(move || store.list_agent_runs(&session_id, limit, include_detail))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// OxLoop iteration count per run for one session (run_id -> steps),
    /// without loading the step rows. The swarm parallelism rollup's
    /// planner-side input.
    pub async fn agent_run_step_counts_by_session(
        &self,
        session_id: &SessionId,
    ) -> Result<std::collections::HashMap<String, i64>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(std::collections::HashMap::new());
        };
        let session_id = session_id.clone();
        spawn_blocking(move || store.agent_run_step_counts_by_session(&session_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// List consult runs for a Small Brain's (parent) session — every
    /// Big-Brain run with `channel = 'consult'` on a child session linked
    /// through `sessions.parent_session_id`. Newest first, capped by `limit`.
    /// Empty when the store is not SQLite (consult persistence is SQLite-only).
    pub async fn list_consult_runs(
        &self,
        parent_session_id: &SessionId,
        limit: usize,
    ) -> Result<Vec<AgentRunRecord>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        let parent_session_id = parent_session_id.clone();
        spawn_blocking(move || store.list_consult_runs(&parent_session_id, limit))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// List recent agent runs across all sessions, including optional child
    /// telemetry used by the analytics dashboard.
    pub async fn list_all_agent_runs(
        &self,
        limit: usize,
        include_detail: bool,
    ) -> Result<Vec<AgentRunRecord>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        spawn_blocking(move || store.list_all_agent_runs(limit, include_detail))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Recently ended runs across all sessions — terminal rows finished at or
    /// after `finished_after`, newest finish first, no child telemetry. The
    /// gateway's command-center snapshot serves these as the "Recently
    /// ended" tail; the SQLite store stays authoritative for finished runs.
    pub async fn list_recently_finished_agent_runs(
        &self,
        finished_after: Timestamp,
        limit: usize,
    ) -> Result<Vec<AgentRunRecord>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        spawn_blocking(move || store.list_recently_finished_agent_runs(finished_after, limit))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Stamp `oxagent.last_run_status` on sessions whose latest finished run
    /// never recorded one. The runner settles forward-only on its own terminal
    /// path and the boot sweep covers runs that die mid-flight, so a session
    /// whose run ended before either existed reads blank forever — and the
    /// desktop's nested child row renders exactly this field (Done / Failed /
    /// Out of turns / Stopped).
    ///
    /// Latest-run-wins: [`Self::list_recently_finished_agent_runs`] orders
    /// newest finish first, so the first row seen for a session is the run that
    /// settles it. Idempotent: a session already carrying a status is skipped.
    pub async fn backfill_session_last_run_status(&self) -> Result<usize> {
        if self.sqlite_store().is_none() {
            return Ok(0);
        }
        const LOOKBACK_DAYS: i64 = 365;
        const SESSION_LIMIT: usize = 2_000;
        let finished = self
            .list_recently_finished_agent_runs(
                chrono::Utc::now() - chrono::Duration::days(LOOKBACK_DAYS),
                SESSION_LIMIT,
            )
            .await?;
        if finished.is_empty() {
            return Ok(0);
        }
        let metadata = self.all_session_metadata().await?;
        let mut settled = std::collections::HashSet::new();
        let mut stamped = 0;
        for run in finished {
            if !settled.insert(run.session_id.clone()) {
                continue;
            }
            let unstamped = metadata
                .get(&run.session_id)
                .is_some_and(|meta| shared::types::last_run_status(meta).is_none());
            if !unstamped {
                continue;
            }
            let status = run.status.clone();
            self.update_session_metadata(&run.session_id, |meta| {
                shared::types::apply_last_run_status(meta, Some(status.as_str()));
            })
            .await?;
            stamped += 1;
        }
        Ok(stamped)
    }

    /// Per-run event-name counts for the given runs — the analytics
    /// aggregate's only event need, grouped SQL-side.
    pub async fn agent_event_name_counts_grouped(
        &self,
        run_ids: Vec<String>,
    ) -> Result<HashMap<String, Vec<(String, i64)>>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(HashMap::new());
        };
        spawn_blocking(move || store.agent_event_name_counts_grouped(&run_ids))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Per-step provider response timings for the given runs — the analytics
    /// aggregate's only step need (stream open / first token / decode window),
    /// grouped SQL-side so latency percentiles never materialize step content.
    pub async fn agent_step_stream_timings_for_runs(
        &self,
        run_ids: Vec<String>,
    ) -> Result<HashMap<String, Vec<AgentStepStreamTiming>>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(HashMap::new());
        };
        spawn_blocking(move || store.agent_step_stream_timings_for_runs(&run_ids))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// The run's per-call provider-usage frames for the given runs — the
    /// durable run-cost line's only event need: the per-call windows and
    /// tokens its rates are measured over, grouped SQL-side so the line can
    /// name its cohort without materializing event payloads.
    pub async fn agent_usage_capture_frames_for_runs(
        &self,
        run_ids: Vec<String>,
    ) -> Result<HashMap<String, Vec<AgentUsageCaptureFrame>>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(HashMap::new());
        };
        spawn_blocking(move || store.agent_usage_capture_frames_for_runs(&run_ids))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// SQL-side usage aggregates for one session — per-model sums.
    pub async fn session_run_usage_by_model(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<SessionModelUsageRow>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        let session_id = session_id.clone();
        spawn_blocking(move || store.session_run_usage_by_model(&session_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// The session's measured decode totals (window, tokens, coverage) — the
    /// one-row aggregate behind the /stats throughput figure.
    pub async fn session_decode_totals(
        &self,
        session_id: &SessionId,
    ) -> Result<SessionDecodeTotalsRow> {
        let Some(store) = self.sqlite_store() else {
            return Ok(SessionDecodeTotalsRow::default());
        };
        let session_id = session_id.clone();
        spawn_blocking(move || store.session_decode_totals(&session_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// SQL-side usage aggregates for one session — per-status counts.
    pub async fn session_run_counts_by_status(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<(String, i64)>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        let session_id = session_id.clone();
        spawn_blocking(move || store.session_run_counts_by_status(&session_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// SQL-side usage aggregates for one session — the consult bill as
    /// `(consults, prompt_tokens, completion_tokens)`.
    pub async fn session_consult_token_sums(
        &self,
        session_id: &SessionId,
    ) -> Result<(i64, i64, i64)> {
        let Some(store) = self.sqlite_store() else {
            return Ok((0, 0, 0));
        };
        let session_id = session_id.clone();
        spawn_blocking(move || store.session_consult_token_sums(&session_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Fetch a single agent run by `run_id`, including its child records.
    pub async fn get_agent_run(&self, run_id: &str) -> Result<Option<AgentRunRecord>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(None);
        };
        let run_id = run_id.to_string();
        spawn_blocking(move || store.get_agent_run(&run_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Fetch one agent run's own row by `run_id`, without its child records —
    /// the analytics drill-down's identity read.
    pub async fn agent_run_row(&self, run_id: &str) -> Result<Option<AgentRunRecord>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(None);
        };
        let run_id = run_id.to_string();
        spawn_blocking(move || store.agent_run_row(&run_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Finalize the transient rows a boot sweep reads as orphaned: every
    /// `blocked` row, plus `running` rows whose newest event predates
    /// `liveness_cutoff`. A `running` row with a fresher event belongs to a
    /// live process in this shared database and is left alone. Returns the
    /// number of runs finalized. See
    /// [`SqliteMemoryStore::recover_interrupted_agent_runs`].
    ///
    /// [`SqliteMemoryStore::recover_interrupted_agent_runs`]: crate::SqliteMemoryStore::recover_interrupted_agent_runs
    pub async fn recover_interrupted_agent_runs(
        &self,
        liveness_cutoff: chrono::DateTime<chrono::Utc>,
    ) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        let now = chrono::Utc::now();
        spawn_blocking(move || store.recover_interrupted_agent_runs(&now, &liveness_cutoff))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// The interrupt sweep with its timeline companions: same bulk
    /// finalization as [`Self::recover_interrupted_agent_runs`], plus one
    /// terminal `oxloop.finished` event per finalized run, so the event
    /// stream never shows a run that started and vanished (45 runs in a
    /// 14-day live window read exactly that way). Events are best-effort —
    /// the row write is the source of truth — and each names the `status:
    /// "interrupted"` the sweep assigned, the same payload shape the
    /// runner's own terminal path writes.
    pub async fn recover_interrupted_agent_runs_with_events(
        &self,
        liveness_cutoff: chrono::DateTime<chrono::Utc>,
    ) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        let (recovered, interrupted_sessions) = spawn_blocking(move || {
            let companions = store
                .list_transient_agent_run_ids(&liveness_cutoff)
                .unwrap_or_default();
            let now = chrono::Utc::now();
            let recovered = store.recover_interrupted_agent_runs(&now, &liveness_cutoff)?;
            for (run_id, session_id) in &companions {
                let event = AgentRunEventRecord {
                    event_id: uuid::Uuid::new_v4().to_string(),
                    run_id: run_id.clone(),
                    session_id: session_id.clone(),
                    name: "oxloop.finished".to_string(),
                    iteration: None,
                    message: "OxLoop run finished with status interrupted".to_string(),
                    payload: serde_json::json!({ "status": "interrupted" }),
                    created_at: chrono::Utc::now(),
                };
                if let Err(error) = store.record_agent_run_event(&event) {
                    tracing::warn!(%run_id, %error, "Failed to persist the interrupt sweep's terminal event");
                }
            }
            let sessions = companions
                .into_iter()
                .map(|(_, session_id)| session_id)
                .collect::<Vec<_>>();
            Ok::<_, Error>((recovered, sessions))
        })
        .await
        .map_err(|e| Error::Memory(format!("Task join error: {}", e)))??;
        // A session row carries its latest terminal status (`oxagent.
        // last_run_status`), and the sidebar's child rows read that field: the
        // runner stamps it on its own terminal path, which a run that died with
        // the process never reached — leaving the row blank while its run reads
        // `interrupted`. Stamp the recovered truth here, only where no status is
        // recorded yet: a later run's own settle is the newer truth.
        for session_id in interrupted_sessions {
            let stamped = self
                .update_session_metadata(&session_id, |meta| {
                    if shared::types::last_run_status(meta).is_none() {
                        shared::types::apply_last_run_status(meta, Some("interrupted"));
                    }
                })
                .await;
            if let Err(error) = stamped {
                tracing::warn!(
                    %session_id,
                    %error,
                    "Failed to stamp the interrupt sweep's session status"
                );
            }
        }
        Ok(recovered)
    }

    /// Recover lost finalizations: `running` rows whose own event stream
    /// carries an `oxloop.finished` event get the status that event recorded
    /// (payload `status`, falling back to the pre-payload message format).
    /// Events persist incrementally and best-effort, so the terminal event can
    /// outlive a failed terminal row write — without this sweep the boot-time
    /// interrupt pass and the zombie reaper mislabel those runs
    /// `interrupted`/`failed` when they actually finished.
    /// Runs BEFORE [`Self::recover_interrupted_agent_runs`] and the
    /// reaper so a finished run is recovered, never mislabeled. Returns the
    /// number of rows recovered.
    pub async fn recover_finished_agent_runs_from_events(&self) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        spawn_blocking(move || store.recover_finished_agent_runs_from_events())
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Zombie candidates: `running` rows whose newest persisted event is older
    /// than `event_cutoff` (RFC3339) — or that never emitted an event. The
    /// caller (the runtime's periodic reaper) applies the live-supervisor
    /// filter before finalizing. See
    /// [`SqliteMemoryStore::list_stale_running_agent_run_ids`].
    pub async fn list_stale_running_agent_run_ids(
        &self,
        event_cutoff: &chrono::DateTime<chrono::Utc>,
    ) -> Result<Vec<(String, String)>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        let cutoff = *event_cutoff;
        spawn_blocking(move || store.list_stale_running_agent_run_ids(&cutoff))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Heal flight receipts whose runner died before the terminal write: a
    /// receipt still `running` under a terminal run copies the run row's
    /// status/error/end. Returns the number of receipts healed. See
    /// [`SqliteMemoryStore::finalize_orphaned_flight_receipts`].
    pub async fn finalize_orphaned_flight_receipts(&self) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        spawn_blocking(move || store.finalize_orphaned_flight_receipts(&chrono::Utc::now()))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Finalize one zombie candidate AND write its terminal event atomically —
    /// see [`SqliteMemoryStore::finalize_stale_agent_run_with_event`]. A guard
    /// whose run future was dropped uses this so an `interrupted` row and its
    /// `oxloop.finished` event can never be observed apart.
    pub async fn finalize_stale_agent_run_with_event(
        &self,
        run_id: &str,
        error: &str,
        event: AgentRunEventRecord,
    ) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        let run_id = run_id.to_string();
        let error = error.to_string();
        let now = chrono::Utc::now();
        spawn_blocking(move || {
            store.finalize_stale_agent_run_with_event(&run_id, &error, &now, &event)
        })
        .await
        .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Finalize ONE zombie candidate (only if still `running`). Returns the
    /// number of rows updated. See
    /// [`SqliteMemoryStore::finalize_stale_agent_run`].
    pub async fn finalize_stale_agent_run(&self, run_id: &str, error: &str) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        let run_id = run_id.to_string();
        let error = error.to_string();
        let now = chrono::Utc::now();
        spawn_blocking(move || store.finalize_stale_agent_run(&run_id, &error, &now))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Finalize ONE agent run's row to a terminal status — the durable half
    /// of F-23. The consult timeout abort drops the Big-Brain child future
    /// before the runner's own terminal persist, so the consult's `agent_runs`
    /// row would otherwise stay `running` forever (the read-projection shows
    /// a stale status). Keyed by session id; only touches rows still
    /// `running`. Returns the number of rows updated (0 = already terminal or
    /// unknown). See [`SqliteMemoryStore::finalize_agent_run_row`].
    ///
    /// [`SqliteMemoryStore::finalize_agent_run_row`]: crate::SqliteMemoryStore::finalize_agent_run_row
    pub async fn finalize_agent_run_row(
        &self,
        session_id: &str,
        status: &str,
        error: Option<&str>,
    ) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        let session_id = session_id.to_string();
        let status = status.to_string();
        let error = error.map(str::to_string);
        let now = chrono::Utc::now();
        spawn_blocking(move || {
            store.finalize_agent_run_row(&session_id, &status, error.as_deref(), &now)
        })
        .await
        .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Reset always-on workers wedged in a transient state (`running` /
    /// `planning`) by a gateway crash back to `idle`. See
    /// [`SqliteMemoryStore::reset_running_worker_state`].
    ///
    /// [`SqliteMemoryStore::reset_running_worker_state`]: crate::SqliteMemoryStore::reset_running_worker_state
    pub async fn reset_running_worker_state(&self) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        spawn_blocking(move || store.reset_running_worker_state())
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Repair `agent_runs.cached_input_tokens` against the per-call cache
    /// truth stored in the run's `oxloop.usage.captured` events, bounded by
    /// the run row's own prompt total (see
    /// [`SqliteMemoryStore::backfill_agent_run_cache_tokens`]). Idempotent;
    /// returns the number of runs repaired.
    ///
    /// [`SqliteMemoryStore::backfill_agent_run_cache_tokens`]: crate::SqliteMemoryStore::backfill_agent_run_cache_tokens
    pub async fn backfill_agent_run_cache_tokens(&self) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        spawn_blocking(move || store.backfill_agent_run_cache_tokens())
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Repair the run rows whose usage columns disagree with the sum of the
    /// run's own usage frames (see
    /// [`SqliteMemoryStore::backfill_agent_run_usage_totals`]). Idempotent;
    /// returns the number of runs repaired.
    ///
    /// [`SqliteMemoryStore::backfill_agent_run_usage_totals`]: crate::SqliteMemoryStore::backfill_agent_run_usage_totals
    pub async fn backfill_agent_run_usage_totals(&self) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        spawn_blocking(move || store.backfill_agent_run_usage_totals())
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Record one run event; returns the SQLite rowid serving as the
    /// session's replay cursor (0 on a non-SQLite store — no cursor).
    pub async fn record_agent_run_event(&self, event: AgentRunEventRecord) -> Result<i64> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        spawn_blocking(move || store.record_agent_run_event(&event))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// The replay window: this session's events past a rowid cursor, in
    /// stream order, capped at `limit`. Empty on a non-SQLite store. Callers
    /// pass `window + 1` and read a full page as "resync, don't replay".
    pub async fn read_agent_run_events_after(
        &self,
        session_id: &str,
        after_rowid: i64,
        limit: usize,
    ) -> Result<Vec<AgentRunEventRow>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        let session_id = session_id.to_string();
        spawn_blocking(move || store.read_agent_run_events_after(&session_id, after_rowid, limit))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Every event of one name across sessions, newest first (audit reads).
    pub async fn read_agent_run_events_by_name(
        &self,
        name: String,
        limit: usize,
    ) -> Result<Vec<AgentRunEventRecord>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        spawn_blocking(move || store.read_agent_run_events_by_name(&name, limit))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// One run's durable oxloop events in emit order — the run-inspector
    /// read (CLI `sessions inspect`), no gateway in the path.
    pub async fn read_agent_run_events(&self, run_id: String) -> Result<Vec<AgentRunEventRecord>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        spawn_blocking(move || store.read_agent_run_events_for_run(&run_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Loop-hygiene baselines: iterations and the longest
    /// identical-repeat chain per completed run, newest first. Read-only.
    pub async fn read_loop_hygiene_baselines(&self, limit: usize) -> Result<Vec<RunLoopHygiene>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        spawn_blocking(move || store.read_loop_hygiene_baselines(limit))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// The newest persisted event of one name for one session, excluding one
    /// run — the runner's cross-run prefix check reads the previous run's
    /// `oxloop.prefix.start` payload through this. `None` on a non-SQLite
    /// store or when no matching event exists.
    pub async fn latest_session_event_by_name(
        &self,
        session_id: &str,
        name: &str,
        exclude_run_id: &str,
    ) -> Result<Option<AgentRunEventRecord>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(None);
        };
        let session_id = session_id.to_string();
        let name = name.to_string();
        let exclude_run_id = exclude_run_id.to_string();
        spawn_blocking(move || {
            store.read_latest_session_event_by_name(&session_id, &name, &exclude_run_id)
        })
        .await
        .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn upsert_flight_receipt(&self, receipt: FlightReceipt) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        spawn_blocking(move || store.upsert_flight_receipt(&receipt))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Mid-run audit checkpoint (F-DP-18): the receipt row plus only the
    /// child rows past the store's per-table high-water marks — the
    /// checkpoint counterpart of `upsert_flight_receipt`'s replace-all.
    pub async fn checkpoint_flight_receipt(&self, receipt: FlightReceipt) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        spawn_blocking(move || store.checkpoint_flight_receipt(&receipt))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Mid-run audit checkpoint for the run row + steps (F-DP-18): upserts
    /// only steps past the store's persisted-iteration cursor. See
    /// `SqliteMemoryStore::checkpoint_agent_run`.
    pub async fn checkpoint_agent_run(&self, run: AgentRunRecord) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        spawn_blocking(move || store.checkpoint_agent_run(&run))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// The per-iteration audit checkpoint for both halves — run row + steps
    /// AND flight receipt + children — in one transaction. See
    /// `SqliteMemoryStore::checkpoint_agent_audit`.
    pub async fn checkpoint_agent_audit(
        &self,
        run: AgentRunRecord,
        receipt: FlightReceipt,
    ) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        spawn_blocking(move || store.checkpoint_agent_audit(&run, &receipt))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Keep the newest `keep` flight receipts for one session (retention cap;
    /// children cascade). No-op on a non-SQLite store.
    pub async fn prune_flight_receipts(&self, session_id: &str, keep: usize) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        let session_id = session_id.to_string();
        spawn_blocking(move || store.prune_flight_receipts(&session_id, keep))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn get_flight_receipt(&self, receipt_id: &str) -> Result<Option<FlightReceipt>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(None);
        };
        let receipt_id = receipt_id.to_string();
        spawn_blocking(move || store.get_flight_receipt(&receipt_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn list_flight_receipts(
        &self,
        query: FlightReceiptQuery,
    ) -> Result<Vec<FlightReceipt>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        spawn_blocking(move || store.list_flight_receipts(&query))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// The cache quad of the newest run in a session — the benchmark cell's
    /// efficiency-stamp read. `None` when the session has no run row.
    pub async fn read_run_cache_quad(
        &self,
        session_id: &SessionId,
    ) -> Result<Option<RunCacheQuad>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(None);
        };
        let session_id = session_id.clone();
        spawn_blocking(move || store.read_run_cache_quad(&session_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Content-addressed harness snapshot upsert (dedupes by hash); returns
    /// the row id for the run's `harness_snapshot_id`.
    pub async fn upsert_harness_snapshot(
        &self,
        config_hash: String,
        config_json: String,
        oxagent_version: String,
        code_revision: Option<String>,
    ) -> Result<i64> {
        let Some(store) = self.sqlite_store() else {
            return Err(Error::Memory("no sqlite store".to_string()));
        };
        spawn_blocking(move || {
            store.upsert_harness_snapshot(
                &config_hash,
                &config_json,
                &oxagent_version,
                code_revision.as_deref(),
            )
        })
        .await
        .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn upsert_agent_command_approval(
        &self,
        approval: AgentCommandApproval,
    ) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        spawn_blocking(move || store.upsert_agent_command_approval(&approval))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Pending (unresolved) command-approval rows for a session, oldest
    /// first. Used by tests and any operator surface that lists approvals
    /// waiting on a decision.
    pub async fn list_pending_command_approvals(
        &self,
        session_id: &SessionId,
    ) -> Vec<AgentCommandApproval> {
        let Some(store) = self.sqlite_store() else {
            return Vec::new();
        };
        let session_id = session_id.clone();
        spawn_blocking(move || store.list_pending_command_approvals(&session_id))
            .await
            .ok()
            .map(|result| result.unwrap_or_default())
            .unwrap_or_default()
    }

    pub async fn resolve_agent_command_approval(
        &self,
        session_id: &SessionId,
        approval_id: &str,
        status: AgentCommandApprovalStatus,
        resolved_by: Option<String>,
    ) -> Result<Option<AgentCommandApproval>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(None);
        };
        let session_id = session_id.clone();
        let approval_id = approval_id.to_string();
        spawn_blocking(move || {
            store.resolve_agent_command_approval(&session_id, &approval_id, status, resolved_by)
        })
        .await
        .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Startup-recovery sweep: finalize `pending` approvals whose owning run
    /// is no longer `running` (see
    /// [`SqliteMemoryStore::finalize_orphaned_pending_approvals`]). Returns
    /// the number of rows finalized.
    pub async fn finalize_orphaned_pending_approvals(&self) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        spawn_blocking(move || store.finalize_orphaned_pending_approvals())
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Resolve the approval rows still `pending` on one run — the targeted
    /// variant of [`Self::finalize_orphaned_pending_approvals`], called by the
    /// owner of a run known to be dead (the consult deadline abort kills the
    /// broker's poll loop with the child). Returns the number of rows
    /// finalized.
    pub async fn finalize_pending_approvals_for_run(
        &self,
        run_id: &str,
        resolved_by: &str,
    ) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        let run_id = run_id.to_string();
        let resolved_by = resolved_by.to_string();
        spawn_blocking(move || store.finalize_pending_approvals_for_run(&run_id, &resolved_by))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Mid-boot safety net for the "no pending approval outlives its run"
    /// invariant: finalize approvals whose owning run row is already terminal
    /// (spare `running`/`blocked` — a live run's broker poll is the authority
    /// there). Returns the number of rows finalized.
    pub async fn finalize_orphaned_pending_approvals_of_terminal_runs(&self) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        spawn_blocking(move || store.finalize_orphaned_pending_approvals_of_terminal_runs())
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Read a single command-approval row. Returns `Ok(None)` when the row
    /// does not exist. See [`Self::resolve_agent_command_approval`].
    pub async fn read_agent_command_approval(
        &self,
        session_id: &SessionId,
        approval_id: &str,
    ) -> Result<Option<AgentCommandApproval>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(None);
        };
        let session_id = session_id.clone();
        let approval_id = approval_id.to_string();
        spawn_blocking(move || store.read_agent_command_approval(&session_id, &approval_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn record_agent_compressed_summary(
        &self,
        summary: AgentCompressedSummaryRecord,
    ) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        spawn_blocking(move || store.insert_agent_compressed_summary(&summary))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Most-recent compressed-summary audit rows for a session, newest first.
    pub async fn get_agent_compressed_summaries(
        &self,
        session_id: &SessionId,
        limit: usize,
    ) -> Vec<AgentCompressedSummaryRecord> {
        let Some(store) = self.sqlite_store() else {
            return Vec::new();
        };
        let session_id = session_id.clone();
        spawn_blocking(move || store.read_agent_compressed_summaries(&session_id, limit))
            .await
            .ok()
            .map(|result| result.unwrap_or_default())
            .unwrap_or_default()
    }
}
