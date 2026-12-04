//! Agent-run persistence: run records, events, command approvals,
//! interruption recovery, and compressed-summary history.

use super::*;
use crate::RunLoopHygiene;

/// The longest run of consecutive identical (name, serialized-arguments)
/// tool calls, with that call's name. A single call is a chain of 1; an
/// empty transcript is `(0, None)`. The per-run baseline metric.
fn longest_identical_chain(calls: &[(String, String)]) -> (usize, Option<String>) {
    let mut best = (0usize, None);
    let mut run_len = 0usize;
    let mut current: Option<&(String, String)> = None;
    for call in calls {
        if current.is_some_and(|previous| previous == call) {
            run_len += 1;
        } else {
            run_len = 1;
            current = Some(call);
        }
        if run_len > best.0 {
            best = (run_len, Some(call.0.clone()));
        }
    }
    best
}

impl SqliteMemoryStore {
    pub fn record_agent_run(&self, run: &AgentRunRecord) -> Result<()> {
        // Rows are telemetry, not a second transcript — persist the compacted
        // shape (`memory::storage_compaction`), never the duplicated payloads.
        let mut compacted = run.clone();
        crate::storage_compaction::compact_run_for_storage(&mut compacted);
        // Defense in depth for the terminal transaction: `agent_run_steps` is
        // UNIQUE on (run_id, iteration), and a record carrying duplicate
        // iteration numbers would abort the whole transaction — taking the
        // run row's terminal status down with it. Last-wins dedupe keeps the
        // freshest observation of each iteration and lets the write land.
        {
            let mut seen_iterations = std::collections::HashSet::new();
            compacted
                .steps
                .retain(|step| seen_iterations.insert(step.iteration));
        }
        let full_write = self.record_agent_run_full(&compacted, run);
        if full_write.is_ok() {
            return Ok(());
        }
        // Finalization must never be hostage to the audit children: retry as
        // the run row alone so the terminal status, timestamps, and token
        // counts land even when a child write (steps) is what failed. The
        // error still propagates — the audit IS degraded — but the row reads
        // terminal, the single-active-run guard stays honest, and the reaper
        // never mislabels a finished run.
        let mut conn = self.conn()?;
        let tx = conn.transaction().map_err(sqlite_err)?;
        ensure_session_exists(&tx, &run.session_id, &run.started_at)?;
        execute_record_agent_run(&tx, &compacted)?;
        tx.commit().map_err(sqlite_err)?;
        full_write
    }

    fn record_agent_run_full(
        &self,
        compacted: &AgentRunRecord,
        run: &AgentRunRecord,
    ) -> Result<()> {
        let mut conn = self.conn()?;
        let tx = conn.transaction().map_err(sqlite_err)?;
        ensure_session_exists(&tx, &run.session_id, &run.started_at)?;
        execute_record_agent_run(&tx, compacted)?;
        tx.execute(&sql("delete_agent_run_steps", &[]), params![&run.run_id])
            .map_err(sqlite_err)?;
        // Prepare once, rebind per step. See `insert_agent_run_step` for the
        // rationale (avoids rusqlite's per-call re-parse on the uncached
        // `execute` path).
        {
            let mut stmt = tx
                .prepare(&sql("insert_agent_run_step", &[]))
                .map_err(sqlite_err)?;
            for step in &compacted.steps {
                insert_agent_run_step(&mut stmt, &run.run_id, step)?;
            }
        }
        tx.commit().map_err(sqlite_err)?;
        Ok(())
    }

    /// Mid-run audit checkpoint (F-DP-18): upsert the run row and every step
    /// past the store's persisted-iteration cursor — no delete-all sweep. The
    /// cursor read and the writes share one transaction, so a crash mid-
    /// checkpoint cannot double-apply. The terminal `record_agent_run`
    /// remains the end-state authority: a checkpoint never deletes, so its
    /// rows converge with the terminal replace's at finalize.
    pub fn checkpoint_agent_run(&self, run: &AgentRunRecord) -> Result<()> {
        // Rows are telemetry, not a second transcript — persist the compacted
        // shape (`memory::storage_compaction`), never the duplicated payloads.
        // Only the run-level fields ride this clone: steps are stripped before
        // compaction and each written step is compacted individually, so a
        // late-run checkpoint never re-walks every step.
        let mut compacted = run.clone();
        compacted.steps = Vec::new();
        crate::storage_compaction::compact_run_for_storage(&mut compacted);
        let mut conn = self.conn()?;
        let tx = conn.transaction().map_err(sqlite_err)?;
        ensure_session_exists(&tx, &run.session_id, &run.started_at)?;
        execute_record_agent_run(&tx, &compacted)?;
        let persisted_through: i64 = tx
            .query_row(
                &sql("max_agent_run_step_iteration", &[]),
                params![&run.run_id],
                |row| row.get(0),
            )
            .map_err(sqlite_err)?;
        {
            let mut stmt = tx
                .prepare(&sql("upsert_agent_run_step", &[]))
                .map_err(sqlite_err)?;
            for step in run
                .steps
                .iter()
                .filter(|step| step.iteration as i64 > persisted_through)
            {
                insert_agent_run_step(
                    &mut stmt,
                    &run.run_id,
                    &crate::storage_compaction::compact_step_for_storage(step),
                )?;
            }
        }
        tx.commit().map_err(sqlite_err)?;
        Ok(())
    }

    /// The per-iteration audit checkpoint for BOTH audit halves — run row +
    /// steps AND flight receipt + children — in ONE transaction. The runner
    /// checkpoints once per iteration and the pair is always written
    /// together, so the second transaction was a pure extra commit. Same
    /// write shapes as the separate checkpoints, composed; each half's
    /// doc comment still describes its piece.
    pub fn checkpoint_agent_audit(
        &self,
        run: &AgentRunRecord,
        receipt: &FlightReceipt,
    ) -> Result<()> {
        use super::flight::{checkpoint_flight_receipt_children, write_flight_receipt_row};
        // Rows are telemetry, not a second transcript — persist the compacted
        // shape (`memory::storage_compaction`), never the duplicated payloads.
        // Only the run-level fields ride this clone: steps are stripped before
        // compaction and each written step is compacted individually, so a
        // late-run checkpoint never re-walks every step.
        let mut compacted = run.clone();
        compacted.steps = Vec::new();
        crate::storage_compaction::compact_run_for_storage(&mut compacted);
        let mut conn = self.conn()?;
        let tx = conn.transaction().map_err(sqlite_err)?;
        ensure_session_exists(&tx, &run.session_id, &run.started_at)?;
        execute_record_agent_run(&tx, &compacted)?;
        let persisted_through: i64 = tx
            .query_row(
                &sql("max_agent_run_step_iteration", &[]),
                params![&run.run_id],
                |row| row.get(0),
            )
            .map_err(sqlite_err)?;
        {
            let mut stmt = tx
                .prepare(&sql("upsert_agent_run_step", &[]))
                .map_err(sqlite_err)?;
            for step in run
                .steps
                .iter()
                .filter(|step| step.iteration as i64 > persisted_through)
            {
                insert_agent_run_step(
                    &mut stmt,
                    &run.run_id,
                    &crate::storage_compaction::compact_step_for_storage(step),
                )?;
            }
        }
        ensure_session_exists(&tx, &receipt.session_id, &receipt.created_at)?;
        write_flight_receipt_row(&tx, receipt)?;
        checkpoint_flight_receipt_children(&tx, receipt)?;
        tx.commit().map_err(sqlite_err)?;
        Ok(())
    }

    pub fn list_agent_runs(
        &self,
        session_id: &SessionId,
        limit: usize,
        include_detail: bool,
    ) -> Result<Vec<AgentRunRecord>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("list_agent_runs", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![session_id, limit as i64], agent_run_row_mapper)
            .map_err(sqlite_err)?;
        let mut runs = rows
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)?;
        if include_detail {
            // One round-trip per child table for all runs (grouped reads),
            // replacing the prior per-run 3-query fan-out (3N). See
            // `populate_agent_run_children_grouped` for ordering.
            populate_agent_run_children_grouped(&conn, &mut runs)?;
        }
        Ok(runs)
    }

    /// OxLoop iteration count per run for one session (run_id -> steps),
    /// without loading the step rows themselves. The swarm parallelism
    /// rollup sums the launch-window runs' counts for the planner-side step
    /// figure.
    pub fn agent_run_step_counts_by_session(
        &self,
        session_id: &SessionId,
    ) -> Result<std::collections::HashMap<String, i64>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("agent_run_step_counts_by_session", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![session_id], |row| {
                Ok((row.get::<_, String>("run_id")?, row.get::<_, i64>("steps")?))
            })
            .map_err(sqlite_err)?;
        let mut out = std::collections::HashMap::new();
        for row in rows {
            let (run_id, steps) = row.map_err(sqlite_err)?;
            out.insert(run_id, steps);
        }
        Ok(out)
    }

    /// List recent agent runs across every session. Analytics uses the same
    /// grouped child reads as the session-scoped path so event and step
    /// telemetry is loaded without an N+1 query pattern.
    pub fn list_all_agent_runs(
        &self,
        limit: usize,
        include_detail: bool,
    ) -> Result<Vec<AgentRunRecord>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("list_all_agent_runs", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![limit as i64], agent_run_row_mapper)
            .map_err(sqlite_err)?;
        let mut runs = rows
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)?;
        if include_detail {
            populate_agent_run_children_grouped(&conn, &mut runs)?;
        }
        Ok(runs)
    }

    /// Fetch one agent run's own row, without its step, event, or approval
    /// children. The analytics drill-down reads a run's identity and token
    /// totals beside the usage frames it folds; materializing the event
    /// payloads for a dashboard read is the cost this avoids.
    pub fn agent_run_row(&self, run_id: &str) -> Result<Option<AgentRunRecord>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("select_agent_run", &[]))
            .map_err(sqlite_err)?;
        let mut rows = stmt
            .query_map(params![run_id], agent_run_row_mapper)
            .map_err(sqlite_err)?;
        rows.next().transpose().map_err(sqlite_err)
    }

    /// Recently ended runs across every session — terminal rows finished at
    /// or after `finished_after`, newest finish first, no child-table detail
    /// (the Command Center's "Recently ended" tail needs status + timing,
    /// never steps/events). The cutoff is an RFC3339 UTC instant; stamps
    /// compare lexicographically in SQL (see the query block).
    pub fn list_recently_finished_agent_runs(
        &self,
        finished_after: Timestamp,
        limit: usize,
    ) -> Result<Vec<AgentRunRecord>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("list_recently_finished_agent_runs", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(
                params![timestamp_string(&finished_after), limit as i64],
                agent_run_row_mapper,
            )
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)
    }

    /// Per-run event-name counts (`run_id → [(name, count)]`) for the given
    /// runs — the analytics aggregate's only event need. Grouped SQL-side so
    /// the dashboard never materializes full event rows (payload/message text
    /// dominates their size and is never read there).
    pub fn agent_event_name_counts_grouped(
        &self,
        run_ids: &[String],
    ) -> Result<HashMap<String, Vec<(String, i64)>>> {
        if run_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let conn = self.conn()?;
        let query = grouped_query("read_agent_event_name_counts_for_runs", run_ids)?;
        let mut stmt = conn.prepare_cached(&query).map_err(sqlite_err)?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(run_ids.iter()), |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })
            .map_err(sqlite_err)?;
        let mut grouped: HashMap<String, Vec<(String, i64)>> = HashMap::new();
        for row in rows {
            let (run_id, name, count) = row.map_err(sqlite_err)?;
            grouped.entry(run_id).or_default().push((name, count));
        }
        Ok(grouped)
    }

    /// Per-step provider response timings (stream open / first token / decode
    /// window) for the given runs, bucketed by run. The analytics aggregate's
    /// only step need: a lean column read grouped SQL-side so latency
    /// percentiles never pull `llm_content` or tool text (F-DP-33).
    pub fn agent_step_stream_timings_for_runs(
        &self,
        run_ids: &[String],
    ) -> Result<HashMap<String, Vec<AgentStepStreamTiming>>> {
        if run_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let conn = self.conn()?;
        let query = grouped_query("read_agent_step_stream_timings_for_runs", run_ids)?;
        let mut stmt = conn.prepare_cached(&query).map_err(sqlite_err)?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(run_ids.iter()), |row| {
                Ok(AgentStepStreamTiming {
                    run_id: row.get(0)?,
                    stream_open_ms: row.get::<_, Option<i64>>(1)?.map(|value| value as u64),
                    first_token_ms: row.get::<_, Option<i64>>(2)?.map(|value| value as u64),
                    stream_decode_ms: row.get::<_, Option<i64>>(3)?.map(|value| value as u64),
                    reasoning_decode_ms: row.get::<_, Option<i64>>(4)?.map(|value| value as u64),
                    content_decode_ms: row.get::<_, Option<i64>>(5)?.map(|value| value as u64),
                    completion_tokens: row.get::<_, i64>(6)?.max(0) as usize,
                    reasoning_tokens: row.get::<_, i64>(7)?.max(0) as usize,
                    usage_source: row.get::<_, String>(8)?,
                })
            })
            .map_err(sqlite_err)?;
        let mut grouped: HashMap<String, Vec<AgentStepStreamTiming>> = HashMap::new();
        for row in rows {
            let timing = row.map_err(sqlite_err)?;
            grouped
                .entry(timing.run_id.clone())
                .or_default()
                .push(timing);
        }
        Ok(grouped)
    }

    /// The run's per-call provider-usage frames, bucketed by run — the
    /// durable run-cost line's only event need: the per-call windows and
    /// tokens its rates are measured over. A lean column read (the event
    /// payload's own fields, no content) so naming the line's cohort never
    /// materializes event text.
    pub fn agent_usage_capture_frames_for_runs(
        &self,
        run_ids: &[String],
    ) -> Result<HashMap<String, Vec<AgentUsageCaptureFrame>>> {
        if run_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let conn = self.conn()?;
        read_usage_capture_frames(&conn, run_ids)
    }

    /// SQL-side usage aggregates for one session (F-DP-33): per-model sums,
    /// per-status counts, and the consult bill as three integers. The stats
    /// and Context float surfaces read these; row materialization stays
    /// bounded by group count, not by the session's run count.
    pub fn session_run_usage_by_model(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<SessionModelUsageRow>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("session_run_usage_by_model", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map([session_id.as_str()], |row| {
                Ok(SessionModelUsageRow {
                    model: row.get(0)?,
                    runs: row.get(1)?,
                    prompt_tokens: row.get(2)?,
                    completion_tokens: row.get(3)?,
                    total_tokens: row.get(4)?,
                    cached_input_tokens: row.get(5)?,
                    cache_write_tokens: row.get(6)?,
                    cache_miss_tokens: row.get(7)?,
                    cache_breakdown_calls: row.get(8)?,
                    tool_calls: row.get(9)?,
                })
            })
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)
    }

    /// The session's measured decode window, the completion tokens measured
    /// against it, and the coverage counts behind both — one row from the
    /// `session_decode_totals` aggregate, so the /stats rate costs a single
    /// indexed walk of the session's steps rather than a row materialization.
    pub fn session_decode_totals(&self, session_id: &SessionId) -> Result<SessionDecodeTotalsRow> {
        let conn = self.conn()?;
        conn.query_row(
            &sql("session_decode_totals", &[]),
            [session_id.as_str()],
            |row| {
                Ok(SessionDecodeTotalsRow {
                    steps: row.get(0)?,
                    decode_steps: row.get(1)?,
                    decode_ms: row.get(2)?,
                    decode_tokens: row.get(3)?,
                    usage_less_steps: row.get(4)?,
                })
            },
        )
        .map_err(sqlite_err)
    }

    pub fn session_run_counts_by_status(
        &self,
        session_id: &SessionId,
    ) -> Result<Vec<(String, i64)>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("session_run_counts_by_status", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map([session_id.as_str()], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)
    }

    /// The consult bill as `(consults, prompt_tokens, completion_tokens)` —
    /// the same projection as `list_consult_runs` without the rows.
    pub fn session_consult_token_sums(&self, session_id: &SessionId) -> Result<(i64, i64, i64)> {
        let conn = self.conn()?;
        let (consults, prompt, completion) = conn
            .query_row(
                &sql("session_consult_token_sums", &[]),
                [session_id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .map_err(sqlite_err)?;
        Ok((consults, prompt, completion))
    }

    /// Fetch a single agent run by `run_id`, including its steps, events, and
    /// command approvals. Used by the flight-receipt endpoint to avoid loading
    /// a full `list_agent_runs` page just to locate one run.
    pub fn get_agent_run(&self, run_id: &str) -> Result<Option<AgentRunRecord>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("select_agent_run", &[]))
            .map_err(sqlite_err)?;
        let mut rows = stmt
            .query_map(params![run_id], agent_run_row_mapper)
            .map_err(sqlite_err)?;
        let Some(mut run) = rows.next().transpose().map_err(sqlite_err)? else {
            return Ok(None);
        };
        run.steps = read_agent_run_steps(&conn, &run.run_id)?;
        run.events = read_agent_run_events(&conn, &run.run_id)?;
        run.command_approvals = read_agent_command_approvals(&conn, &run.run_id)?;
        Ok(Some(run))
    }

    /// Finalize the transient rows a sweep can read as orphaned: every
    /// `blocked` row, plus `running` rows with no event newer than
    /// `liveness_cutoff` (the runner emits an event at every iteration
    /// boundary, so a fresh trail means another process is driving that run —
    /// and this sweep runs in every process that opens the database). Rows with
    /// a fresh trail stay untouched and read as live to run-count queries and
    /// the UI, which is the truth while their owner keeps emitting. Returns the
    /// number of runs finalized. Called once on gateway startup.
    pub fn recover_interrupted_agent_runs(
        &self,
        now: &chrono::DateTime<chrono::Utc>,
        liveness_cutoff: &chrono::DateTime<chrono::Utc>,
    ) -> Result<usize> {
        let conn = self.conn()?;
        conn.execute(
            &sql("recover_interrupted_agent_runs", &[]),
            params![now, timestamp_string(liveness_cutoff)],
        )
        .map_err(sqlite_err)
    }

    /// The interrupt sweep's event companions: the runs the next
    /// [`Self::recover_interrupted_agent_runs`] pass will finalize, listed
    /// BEFORE the bulk update so each can also receive its terminal
    /// `oxloop.finished` timeline event. Shares that pass's liveness test, so
    /// both agree on the same set.
    pub(crate) fn list_transient_agent_run_ids(
        &self,
        liveness_cutoff: &chrono::DateTime<chrono::Utc>,
    ) -> Result<Vec<(String, String)>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare(&sql("list_transient_agent_run_ids", &[]))
            .map_err(sqlite_err)?;
        // Compare as the exact string format the event rows store
        // (timestamp_string), so the lexicographic >= is well-defined.
        let rows = stmt
            .query_map(params![timestamp_string(liveness_cutoff)], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)
    }

    /// Zombie candidates: `running` rows whose newest `agent_run_events`
    /// timestamp is older than the cutoff (or with no events at all). The
    /// runner emits events at every iteration boundary and tool completion, so
    /// a live run has fresh events; the caller still checks the supervisor's
    /// live registry before finalizing (paused runs hold their last event for
    /// as long as an operator leaves them). Called by the periodic reaper —
    /// the boot-time sweep is [`Self::recover_interrupted_agent_runs`].
    pub fn list_stale_running_agent_run_ids(
        &self,
        cutoff: &chrono::DateTime<chrono::Utc>,
    ) -> Result<Vec<(String, String)>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare(&sql("list_stale_running_agent_run_ids", &[]))
            .map_err(sqlite_err)?;
        // Compare as the exact string format the event rows store
        // (timestamp_string), so the lexicographic >= is well-defined.
        let rows = stmt
            .query_map(params![timestamp_string(cutoff)], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)
    }

    /// Finalize ONE zombie candidate to `interrupted`, still only if the row
    /// is `running` — a run that finalized between the candidate query and
    /// this write is never clobbered. Returns the number of rows updated.
    pub fn finalize_stale_agent_run(
        &self,
        run_id: &str,
        error: &str,
        now: &chrono::DateTime<chrono::Utc>,
    ) -> Result<usize> {
        let conn = self.conn()?;
        conn.execute(
            &sql("finalize_stale_agent_run", &[]),
            params![run_id, now, error],
        )
        .map_err(sqlite_err)
    }

    /// Finalize ONE zombie candidate AND persist its terminal event in the
    /// SAME transaction. An observer that finds the `interrupted` row must also
    /// find the terminal event on the timeline: as two separate writes there was
    /// a window where the durable row said interrupted and the timeline had no
    /// ending at all (the flake in
    /// `dropped_guard_persists_the_durable_interrupted_truth`). Returns the
    /// number of rows finalized — `0` means the row was already terminal, so no
    /// event is fabricated for it.
    pub fn finalize_stale_agent_run_with_event(
        &self,
        run_id: &str,
        error: &str,
        now: &chrono::DateTime<chrono::Utc>,
        event: &AgentRunEventRecord,
    ) -> Result<usize> {
        let mut conn = self.conn()?;
        let tx = conn.transaction().map_err(sqlite_err)?;
        let updated = tx
            .execute(
                &sql("finalize_stale_agent_run", &[]),
                params![run_id, now, error],
            )
            .map_err(sqlite_err)?;
        if updated == 0 {
            return Ok(0);
        }
        tx.execute(
            &sql("record_agent_run_event", &[]),
            params![
                &event.event_id,
                &event.run_id,
                &event.session_id,
                &event.name,
                event.iteration.map(|value| value as i64),
                &event.message,
                json_string(&event.payload)?,
                timestamp_string(&event.created_at),
            ],
        )
        .map_err(sqlite_err)?;
        tx.commit().map_err(sqlite_err)?;
        Ok(updated)
    }

    /// Heal flight receipts whose runner died before the terminal write: any
    /// receipt still `running` whose `agent_runs` row is terminal copies the
    /// row's status, error, and end time ('interrupted' renders `failed` —
    /// the receipt CHECK excludes it). Returns the number of receipts healed.
    pub fn finalize_orphaned_flight_receipts(
        &self,
        now: &chrono::DateTime<chrono::Utc>,
    ) -> Result<usize> {
        let conn = self.conn()?;
        conn.execute(&sql("finalize_orphaned_flight_receipts", &[]), params![now])
            .map_err(sqlite_err)
    }

    /// Repair `agent_runs.cached_input_tokens` to the per-call ground truth
    /// recorded in the run's `oxloop.usage.captured` events, over the call set
    /// the row's own prompt total counts (see the SQL block for the segment +
    /// prefix bounds). Early binaries stored the provider's cache breakdown
    /// only in the event payload, so those runs under-report cache hits on
    /// every durable surface (stats, the desktop usage table); a repair that
    /// summed the whole event history instead over-reported them past the
    /// run's prompt total, an impossible state (a cache hit is a subset of the
    /// prompt) that rendered as a 100% hit rate above the total.
    ///
    /// A row already inside the bound is never lowered (its events may have
    /// been pruned since, so the event truth is a floor, not a measurement);
    /// only rows violating the subset bound are pulled back inside it, and a
    /// row that cannot be reconciled at all (no attributable event truth) has
    /// its whole cache quad cleared so it reads as an absent measurement
    /// rather than a fabricated rate. Both passes converge, so the sweep is
    /// idempotent and a no-op on databases that never had the gap. Returns the
    /// number of runs repaired. Called once on startup, after
    /// `recover_interrupted_agent_runs`.
    pub fn backfill_agent_run_cache_tokens(&self) -> Result<usize> {
        let conn = self.conn()?;
        let raised = conn
            .execute(&sql("backfill_agent_run_cache_tokens", &[]), params![])
            .map_err(sqlite_err)?;
        let dropped = conn
            .execute(
                &sql("drop_unattributable_agent_run_cache_tokens", &[]),
                params![],
            )
            .map_err(sqlite_err)?;
        Ok(raised + dropped)
    }

    /// Repair the run rows whose usage columns disagree with the sum of the
    /// run's own usage frames — the historical rows the write path's change
    /// did not rewrite.
    ///
    /// The frames are the per-call ground truth: a run row is written per
    /// execution, so a run executed more than once (a re-issued send) kept
    /// only its last execution's slice, and every surface reading the
    /// durable bill read light against the store's own record. The repair
    /// re-derives the row's usage columns from the frames with the SAME
    /// derivation the write path uses, so a repaired row reads exactly like
    /// a row written now.
    ///
    /// A durable total is never LOWERED: the frames age out with the
    /// retention sweep, so the frames' sum is a floor, not a ceiling, and a
    /// bill that shrinks on its own is a worse bill than one that holds. A
    /// row the store holds no frames for keeps its own totals.
    ///
    /// Idempotent (a second pass repairs nothing) and a no-op on a database
    /// that never had the gap. Returns the number of runs repaired. Called
    /// once on startup, with the other run-table repairs.
    pub fn backfill_agent_run_usage_totals(&self) -> Result<usize> {
        let conn = self.conn()?;
        let candidates = read_usage_disagreeing_runs(&conn)?;
        if candidates.is_empty() {
            return Ok(0);
        }
        let mut repaired = 0usize;
        for batch in candidates.chunks(USAGE_SWEEP_BATCH) {
            let run_ids: Vec<String> = batch.iter().map(|row| row.run_id.clone()).collect();
            let frames = read_usage_capture_frames(&conn, &run_ids)?;
            for row in batch {
                let Some(totals) = frames
                    .get(&row.run_id)
                    .and_then(|frames| RunUsageTotals::from_frames(frames))
                else {
                    continue;
                };
                let Some(fixed) = row.repaired_by(&totals) else {
                    continue;
                };
                if fixed == *row {
                    continue;
                }
                conn.execute(
                    &sql("update_agent_run_usage_totals", &[]),
                    params![
                        &fixed.run_id,
                        fixed.prompt_tokens,
                        fixed.completion_tokens,
                        fixed.total_tokens,
                        fixed.reported_reasoning_tokens,
                        fixed.reasoning_tokens_complete,
                        fixed.estimated_reasoning_tokens,
                        &fixed.usage_source,
                        fixed.provider_attempts,
                        fixed.provider_retry_count,
                        fixed.provider_attempts_complete,
                        fixed.cached_input_tokens,
                        fixed.cache_write_tokens,
                        fixed.cache_miss_tokens,
                        fixed.cache_breakdown_calls,
                    ],
                )
                .map_err(sqlite_err)?;
                repaired += 1;
            }
        }
        Ok(repaired)
    }

    /// Finalize ONE agent run's row to a terminal status. The consult timeout
    /// abort drops the Big-Brain child future before the runner's own terminal
    /// persist, so the child's durable row would otherwise stay `running`
    /// forever (the read-projection's stale status — the durable half of
    /// F-23). Keyed by session id; only touches rows still `running`, so a
    /// row the runner already finalized is never clobbered. Returns the
    /// number of rows updated — 0 = already terminal or unknown.
    pub fn finalize_agent_run_row(
        &self,
        session_id: &str,
        status: &str,
        error: Option<&str>,
        now: &chrono::DateTime<chrono::Utc>,
    ) -> Result<usize> {
        let conn = self.conn()?;
        conn.execute(
            &sql("finalize_agent_run_row", &[]),
            params![session_id, normalize_stored_status(status), now, error],
        )
        .map_err(sqlite_err)
    }

    /// Record one run event and return its rowid — the per-session monotonic
    /// replay cursor the SSE surfaces stamp onto `oxloop.event` frames (rows
    /// insert in emit order, so rowid order is stream order). The value is
    /// only meaningful within this database file; callers treat it as opaque.
    pub fn record_agent_run_event(&self, event: &AgentRunEventRecord) -> Result<i64> {
        let conn = self.conn()?;
        conn.execute(
            &sql("record_agent_run_event", &[]),
            params![
                &event.event_id,
                &event.run_id,
                &event.session_id,
                &event.name,
                event.iteration.map(|value| value as i64),
                &event.message,
                json_string(&event.payload)?,
                timestamp_string(&event.created_at),
            ],
        )
        .map_err(sqlite_err)?;
        Ok(conn.last_insert_rowid())
    }

    /// The replay window: this session's events past `after_rowid`, in rowid
    /// (stream) order, capped at `limit` rows. Callers pass window+1 to
    /// detect overflow — a `len() > window` result means the gap cannot be
    /// filled and the client must resync instead of replay.
    pub fn read_agent_run_events_after(
        &self,
        session_id: &str,
        after_rowid: i64,
        limit: usize,
    ) -> Result<Vec<AgentRunEventRow>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("read_agent_run_events_after", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![session_id, after_rowid, limit as i64], |row| {
                Ok(AgentRunEventRow {
                    rowid: row.get(0)?,
                    event_id: row.get(1)?,
                    run_id: row.get(2)?,
                    session_id: row.get(3)?,
                    name: row.get(4)?,
                    iteration: row.get::<_, Option<i64>>(5)?.map(|value| value as usize),
                    message: row.get(6)?,
                    payload: row
                        .get::<_, String>(7)
                        .ok()
                        .and_then(|value| serde_json::from_str(&value).ok())
                        .unwrap_or_else(|| serde_json::json!({})),
                    created_at: row.get(8)?,
                })
            })
            .map_err(sqlite_err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sqlite_err)
    }

    /// Recover lost finalizations: `running` rows whose newest
    /// `oxloop.finished` event names a terminal status get exactly that
    /// status (finished_at from the event, error cleared — the run finished;
    /// only its row write failed). Called by the runtime's boot sweep and
    /// zombie reaper BEFORE the interrupt/failed labeling so a finished run
    /// is never mislabeled. Returns the number of rows recovered.
    pub fn recover_finished_agent_runs_from_events(&self) -> Result<usize> {
        let conn = self.conn()?;
        let rows = {
            let mut stmt = conn
                .prepare(&sql("list_running_runs_with_finished_event", &[]))
                .map_err(sqlite_err)?;
            let mapped = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        // Payload is NULL for events recorded before it
                        // carried a status — the message fallback covers them.
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                    ))
                })
                .map_err(sqlite_err)?;
            mapped
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(sqlite_err)?
        };
        // Keep only each run's newest finished event (the query orders by
        // run_id, created_at) and parse its status.
        let mut newest: std::collections::HashMap<String, (Option<String>, String, String)> =
            std::collections::HashMap::new();
        for (run_id, payload, message, created_at) in rows {
            newest.insert(run_id, (payload, message, created_at));
        }
        let mut recovered = 0;
        for (run_id, (payload, message, created_at)) in newest {
            let Some(status) = finished_status_from_event(payload.as_deref(), &message) else {
                continue;
            };
            let status = normalize_stored_status(&status).to_string();
            if TERMINAL_RUN_STATUSES.contains(&status.as_str()) {
                let updated = conn
                    .execute(
                        &sql("finalize_agent_run_from_event", &[]),
                        params![run_id, status, created_at],
                    )
                    .map_err(sqlite_err)?;
                recovered += updated;
            }
        }
        Ok(recovered)
    }

    /// Every event of one name across sessions, newest first (the
    /// `decisions audit` shadow read).
    pub fn read_agent_run_events_by_name(
        &self,
        name: &str,
        limit: usize,
    ) -> Result<Vec<AgentRunEventRecord>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("read_agent_run_events_by_name", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![name, limit as i64], |row| {
                let iteration: Option<i64> = row.get(4)?;
                Ok(AgentRunEventRecord {
                    event_id: row.get(0)?,
                    run_id: row.get(1)?,
                    session_id: row.get(2)?,
                    name: row.get(3)?,
                    iteration: iteration.map(|value| value as usize),
                    message: row.get(5)?,
                    payload: row.get(6)?,
                    created_at: parse_timestamp(&row.get::<_, String>(7)?)?,
                })
            })
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)
    }

    /// One run's durable oxloop events in emit order — the run-inspector read.
    pub(crate) fn read_agent_run_events_for_run(
        &self,
        run_id: &str,
    ) -> Result<Vec<AgentRunEventRecord>> {
        let conn = self.conn()?;
        read_agent_run_events(&conn, run_id)
    }

    pub fn read_latest_session_event_by_name(
        &self,
        session_id: &str,
        name: &str,
        exclude_run_id: &str,
    ) -> Result<Option<AgentRunEventRecord>> {
        let conn = self.conn()?;
        read_latest_session_event_by_name(&conn, session_id, name, exclude_run_id)
    }

    /// Loop-hygiene baselines: per completed run (newest first), the
    /// persisted iteration spread plus the transcript-side longest
    /// identical-repeat chain. The chain walks the session's assistant
    /// tool-call rows in id order; "identical" is name + serialized
    /// arguments equality on adjacent calls. Sessions shared by several
    /// completed runs reuse one chain computation.
    pub fn read_loop_hygiene_baselines(&self, limit: usize) -> Result<Vec<RunLoopHygiene>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("read_loop_hygiene_baselines", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![limit as i64], |row| {
                let iterations: i64 = row.get(3)?;
                let max_iteration: Option<i64> = row.get(4)?;
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    iterations as usize,
                    max_iteration.map(|value| value as usize),
                ))
            })
            .map_err(sqlite_err)?;
        let runs = rows
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)?;

        let mut chain_cache: std::collections::HashMap<String, (usize, Option<String>)> =
            std::collections::HashMap::new();
        let mut hygiene = Vec::with_capacity(runs.len());
        for (run_id, session_id, status, iterations, max_iteration) in runs {
            let (longest_repeat_chain, chain_tool_name) =
                if let Some(cached) = chain_cache.get(&session_id) {
                    cached.clone()
                } else {
                    let computed = self.session_repeat_chain(&session_id)?;
                    chain_cache.insert(session_id.clone(), computed.clone());
                    computed
                };
            hygiene.push(RunLoopHygiene {
                run_id,
                session_id,
                status,
                iterations,
                max_iteration,
                longest_repeat_chain,
                chain_tool_name,
            });
        }
        Ok(hygiene)
    }

    /// Longest run of consecutive identical tool calls in one session's
    /// transcript (see [`longest_identical_chain`]).
    fn session_repeat_chain(&self, session_id: &str) -> Result<(usize, Option<String>)> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("read_session_tool_call_sequence", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![session_id], |row| row.get::<_, String>(1))
            .map_err(sqlite_err)?;
        let mut calls = Vec::new();
        for row in rows {
            let json = row.map_err(sqlite_err)?;
            let parsed: Vec<shared::types::ToolCall> =
                serde_json::from_str(&json).unwrap_or_default();
            for call in parsed {
                calls.push((call.name, call.arguments.to_string()));
            }
        }
        Ok(longest_identical_chain(&calls))
    }

    /// The cache quad of the newest run in a session, or `None` when the
    /// session has no run row (the benchmark cell's efficiency stamp leaves
    /// its quad at the cache-unknown defaults in that case).
    pub fn read_run_cache_quad(&self, session_id: &str) -> Result<Option<RunCacheQuad>> {
        let conn = self.conn()?;
        conn.query_row(
            &sql("get_run_cache_quad_by_session", &[]),
            params![session_id],
            |row| {
                Ok(RunCacheQuad {
                    cached_input_tokens: row.get::<_, i64>(0)? as usize,
                    cache_write_tokens: row.get::<_, i64>(1)? as usize,
                    cache_miss_tokens: row.get::<_, i64>(2)? as usize,
                    cache_breakdown_calls: row.get::<_, i64>(3)? as usize,
                })
            },
        )
        .optional()
        .map_err(sqlite_err)
    }

    /// Record (or find) one content-addressed harness snapshot; returns the
    /// row id the run row should reference. Identical configs dedupe to the
    /// same id.
    pub fn upsert_harness_snapshot(
        &self,
        config_hash: &str,
        config_json: &str,
        oxagent_version: &str,
        code_revision: Option<&str>,
    ) -> Result<i64> {
        let conn = self.conn()?;
        conn.execute(
            &sql("upsert_harness_snapshot", &[]),
            params![
                config_hash,
                config_json,
                oxagent_version,
                code_revision,
                timestamp_string(&chrono::Utc::now()),
            ],
        )
        .map_err(sqlite_err)?;
        conn.query_row(
            &sql("get_harness_snapshot_id", &[]),
            params![config_hash],
            |row| row.get(0),
        )
        .map_err(sqlite_err)
    }

    pub fn upsert_agent_command_approval(&self, approval: &AgentCommandApproval) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            &sql("upsert_agent_command_approval", &[]),
            params![
                &approval.id,
                &approval.session_id,
                &approval.run_id,
                &approval.tool_call_id,
                &approval.tool_name,
                &approval.command,
                &approval.reason,
                agent_command_approval_status(approval.status),
                timestamp_string(&approval.requested_at),
                approval.resolved_at.as_ref().map(timestamp_string),
                approval.resolved_by.as_deref(),
                approval.arguments_json.as_deref(),
            ],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    /// Read a single command-approval row by `(session_id, approval_id)`.
    /// Returns `Ok(None)` when the row does not exist. Used by
    /// runtime approval services to validate an approved prefix against the
    /// approval's command without holding any in-process run state, so the
    /// check works from any process that shares the database.
    pub fn read_agent_command_approval(
        &self,
        session_id: &SessionId,
        approval_id: &str,
    ) -> Result<Option<AgentCommandApproval>> {
        let conn = self.conn()?;
        read_agent_command_approval(&conn, session_id, approval_id)
    }

    pub fn resolve_agent_command_approval(
        &self,
        session_id: &SessionId,
        approval_id: &str,
        status: AgentCommandApprovalStatus,
        resolved_by: Option<String>,
    ) -> Result<Option<AgentCommandApproval>> {
        let conn = self.conn()?;
        let resolved_at = chrono::Utc::now();
        let updated = conn
            .execute(
                &sql("resolve_agent_command_approval", &[]),
                params![
                    agent_command_approval_status(status),
                    timestamp_string(&resolved_at),
                    resolved_by.as_deref(),
                    session_id,
                    approval_id,
                ],
            )
            .map_err(sqlite_err)?;
        if updated == 0 {
            return Ok(None);
        }
        read_agent_command_approval(&conn, session_id, approval_id)
    }

    /// Finalize every `pending` approval whose owning run is no longer
    /// `running`, returning the number of rows finalized. Startup recovery
    /// calls this after `recover_interrupted_agent_runs`: the broker poll that
    /// would time a pending approval out is process-local, so rows surviving a
    /// restart are unresolvable without this sweep.
    pub fn finalize_orphaned_pending_approvals(&self) -> Result<usize> {
        let conn = self.conn()?;
        let resolved_at = timestamp_string(&chrono::Utc::now());
        conn.execute(
            &sql("finalize_orphaned_pending_approvals", &[]),
            params![resolved_at],
        )
        .map_err(sqlite_err)
    }

    /// Resolve the approval rows still `pending` on one run (see
    /// [`Self::finalize_orphaned_pending_approvals`] for the sweep-wide
    /// variant). Called by the owner of a run known to be dead — the consult
    /// deadline abort — whose broker poll died with it. Returns the number of
    /// rows finalized; a concurrent resolution wins the `status = 'pending'`
    /// race and this becomes a no-op.
    pub fn finalize_pending_approvals_for_run(
        &self,
        run_id: &str,
        resolved_by: &str,
    ) -> Result<usize> {
        let conn = self.conn()?;
        let resolved_at = timestamp_string(&chrono::Utc::now());
        conn.execute(
            &sql("finalize_pending_approvals_for_run", &[]),
            params![resolved_at, resolved_by, run_id],
        )
        .map_err(sqlite_err)
    }

    /// Mid-boot safety net for the "no pending approval outlives its run"
    /// invariant: finalize approvals whose owning run row is already terminal
    /// (`running`/`blocked` are spared — a live run's broker poll is the
    /// authority there). Returns the number of rows finalized.
    pub fn finalize_orphaned_pending_approvals_of_terminal_runs(&self) -> Result<usize> {
        let conn = self.conn()?;
        let resolved_at = timestamp_string(&chrono::Utc::now());
        conn.execute(
            &sql("finalize_orphaned_pending_approvals_of_terminal_runs", &[]),
            params![resolved_at],
        )
        .map_err(sqlite_err)
    }

    /// Read-side retention for compaction audit rows: `/status` shows the
    /// last 3; a little more history is kept for ad-hoc analytics. Before this
    /// cap the table grew without bound (45 rows on the live DB, newest-first
    /// readers only).
    pub(crate) const MAX_COMPRESSED_SUMMARIES_PER_SESSION: i64 = 10;

    pub fn insert_agent_compressed_summary(
        &self,
        summary: &AgentCompressedSummaryRecord,
    ) -> Result<()> {
        let conn = self.conn()?;
        conn.execute(
            &sql("insert_agent_compressed_summary", &[]),
            params![
                &summary.summary_id,
                &summary.session_id,
                summary.original_message_count as i64,
                summary.protected_message_count as i64,
                &summary.summary,
                timestamp_string(&summary.created_at),
                summary.reason.as_str(),
            ],
        )
        .map_err(sqlite_err)?;
        conn.execute(
            &sql("prune_agent_compressed_summaries", &[]),
            params![
                &summary.session_id,
                Self::MAX_COMPRESSED_SUMMARIES_PER_SESSION
            ],
        )
        .map_err(sqlite_err)?;
        Ok(())
    }

    /// Most-recent compressed-summary audit rows for a session, newest first.
    /// Used by the compaction-analytics surface and tests.
    pub fn read_agent_compressed_summaries(
        &self,
        session_id: &str,
        limit: usize,
    ) -> Result<Vec<AgentCompressedSummaryRecord>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("read_agent_compressed_summaries", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![session_id, limit as i64], |row| {
                let reason: String = row.get(6)?;
                Ok(AgentCompressedSummaryRecord {
                    summary_id: row.get(0)?,
                    session_id: row.get(1)?,
                    original_message_count: row.get::<_, i64>(2)? as usize,
                    protected_message_count: row.get::<_, i64>(3)? as usize,
                    summary: row.get(4)?,
                    created_at: parse_timestamp(&row.get::<_, String>(5)?)
                        .unwrap_or_else(|_| chrono::Utc::now()),
                    reason: CompactionReason::from_db(&reason),
                })
            })
            .map_err(sqlite_err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sqlite_err)
    }
}

/// The run's per-call provider-usage frames, read on the given connection.
/// The run row's own totals are summed from the same frames, so the durable
/// bill and the live run-cost line read one set of calls.
fn read_usage_capture_frames(
    conn: &rusqlite::Connection,
    run_ids: &[String],
) -> Result<HashMap<String, Vec<AgentUsageCaptureFrame>>> {
    if run_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let query = grouped_query("read_agent_usage_capture_frames_for_runs", run_ids)?;
    let mut stmt = conn.prepare_cached(&query).map_err(sqlite_err)?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(run_ids.iter()), |row| {
            Ok(AgentUsageCaptureFrame {
                run_id: row.get(0)?,
                prompt_tokens: row.get::<_, i64>(1)?.max(0) as usize,
                total_tokens: row.get::<_, i64>(2)?.max(0) as usize,
                completion_tokens: row.get::<_, i64>(3)?.max(0) as usize,
                reasoning_tokens: row.get::<_, i64>(4)?.max(0) as usize,
                cached_input_tokens: row.get::<_, i64>(5)?.max(0) as usize,
                cache_write_tokens: row.get::<_, i64>(6)?.max(0) as usize,
                provider_retry_count: row.get::<_, i64>(7)?.max(0) as usize,
                usage_source: row.get::<_, String>(8)?,
                stream_open_ms: row.get::<_, Option<i64>>(9)?.map(|value| value as u64),
                first_token_ms: row.get::<_, Option<i64>>(10)?.map(|value| value as u64),
                stream_decode_ms: row.get::<_, Option<i64>>(11)?.map(|value| value as u64),
                reasoning_decode_ms: row.get::<_, Option<i64>>(12)?.map(|value| value as u64),
                content_decode_ms: row.get::<_, Option<i64>>(13)?.map(|value| value as u64),
                provider_attempts: row.get::<_, Option<i64>>(14)?.map(|value| value as u64),
                cache_miss_tokens: row.get::<_, i64>(15)?.max(0) as usize,
                visible_reasoning_tokens_estimate: row.get::<_, i64>(16)?.max(0) as usize,
                reasoning_reported: row.get::<_, i64>(17)? != 0,
                cache_breakdown_reported: row.get::<_, i64>(18)? != 0,
            })
        })
        .map_err(sqlite_err)?;
    let mut grouped: HashMap<String, Vec<AgentUsageCaptureFrame>> = HashMap::new();
    for row in rows {
        let frame = row.map_err(sqlite_err)?;
        grouped.entry(frame.run_id.clone()).or_default().push(frame);
    }
    Ok(grouped)
}

/// The run row's usage columns, taken from one set of calls.
///
/// A run row is written per execution, so a run executed more than once
/// kept only its last execution's slice: the durable bill read light while
/// the live line — folding the same usage frames — read whole. The frames
/// are the one definition of a run's usage, and the row carries their sum.
struct RunUsageTotals {
    prompt_tokens: i64,
    completion_tokens: i64,
    total_tokens: i64,
    reported_reasoning_tokens: i64,
    reasoning_tokens_complete: i64,
    estimated_reasoning_tokens: i64,
    usage_source: String,
    provider_attempts: Option<i64>,
    provider_retry_count: Option<i64>,
    provider_attempts_complete: i64,
    cached_input_tokens: i64,
    cache_write_tokens: i64,
    cache_miss_tokens: i64,
    cache_breakdown_calls: i64,
}

impl RunUsageTotals {
    /// The totals the run's own trajectory reported — the fallback for a run
    /// the store holds no usage frames for.
    fn from_record(record: &AgentRunRecord) -> Self {
        Self {
            prompt_tokens: record.prompt_tokens as i64,
            completion_tokens: record.completion_tokens as i64,
            total_tokens: record.total_tokens as i64,
            reported_reasoning_tokens: record.reported_reasoning_tokens as i64,
            reasoning_tokens_complete: i64::from(record.reasoning_tokens_complete),
            estimated_reasoning_tokens: record.estimated_reasoning_tokens as i64,
            usage_source: record.usage_source.clone(),
            provider_attempts: record.provider_attempts.map(|value| value as i64),
            provider_retry_count: record.provider_retry_count.map(|value| value as i64),
            provider_attempts_complete: i64::from(record.provider_attempts_complete),
            cached_input_tokens: record.cached_input_tokens as i64,
            cache_write_tokens: record.cache_write_tokens as i64,
            cache_miss_tokens: record.cache_miss_tokens as i64,
            cache_breakdown_calls: record.cache_breakdown_calls as i64,
        }
    }

    /// The totals summed from the run's usage frames, with the coverage
    /// flags the same calls carry: the reasoning count is complete when
    /// every call reported one, the attempt count is unknown when any call
    /// did not, and a breakdown is counted only for the calls that reported
    /// one.
    fn from_frames(frames: &[AgentUsageCaptureFrame]) -> Option<Self> {
        let first = frames.first()?;
        let attempts_reported = frames.iter().all(|frame| frame.provider_attempts.is_some());
        Some(Self {
            prompt_tokens: frames.iter().map(|frame| frame.prompt_tokens as i64).sum(),
            completion_tokens: frames
                .iter()
                .map(|frame| frame.completion_tokens as i64)
                .sum(),
            total_tokens: frames.iter().map(|frame| frame.total_tokens as i64).sum(),
            reported_reasoning_tokens: frames
                .iter()
                .map(|frame| frame.reasoning_tokens as i64)
                .sum(),
            reasoning_tokens_complete: i64::from(
                frames.iter().all(|frame| frame.reasoning_reported),
            ),
            estimated_reasoning_tokens: frames
                .iter()
                .map(|frame| frame.visible_reasoning_tokens_estimate as i64)
                .sum(),
            usage_source: frames
                .iter()
                .fold(first.usage_source.clone(), |source, frame| {
                    if source == frame.usage_source {
                        source
                    } else {
                        "mixed".to_string()
                    }
                }),
            provider_attempts: attempts_reported.then(|| {
                frames
                    .iter()
                    .map(|frame| frame.provider_attempts.unwrap_or(0) as i64)
                    .sum()
            }),
            provider_retry_count: attempts_reported.then(|| {
                frames
                    .iter()
                    .map(|frame| frame.provider_retry_count as i64)
                    .sum()
            }),
            provider_attempts_complete: i64::from(attempts_reported),
            cached_input_tokens: frames
                .iter()
                .map(|frame| frame.cached_input_tokens as i64)
                .sum(),
            cache_write_tokens: frames
                .iter()
                .map(|frame| frame.cache_write_tokens as i64)
                .sum(),
            cache_miss_tokens: frames
                .iter()
                .filter(|frame| frame.cache_breakdown_reported)
                .map(|frame| frame.cache_miss_tokens as i64)
                .sum(),
            cache_breakdown_calls: frames
                .iter()
                .filter(|frame| frame.cache_breakdown_reported)
                .count() as i64,
        })
    }
}

/// The run's usage totals, summed from the run's usage frames.
fn run_usage_totals_from_frames(
    tx: &rusqlite::Transaction<'_>,
    run_id: &str,
) -> Result<Option<RunUsageTotals>> {
    let run_ids = vec![run_id.to_string()];
    let frames = read_usage_capture_frames(tx, &run_ids)?;
    Ok(RunUsageTotals::from_frames(
        frames.get(run_id).map(Vec::as_slice).unwrap_or_default(),
    ))
}

/// How many run rows the usage sweep reads in one grouped frames read. The
/// grouped read binds one placeholder per run id, so the batch keeps the
/// statement inside SQLite's parameter limit.
const USAGE_SWEEP_BATCH: usize = 500;

/// One run row's usage columns, as the store holds them.
#[derive(Debug, Clone, PartialEq)]
struct RunUsageColumns {
    run_id: String,
    prompt_tokens: i64,
    completion_tokens: i64,
    total_tokens: i64,
    reported_reasoning_tokens: i64,
    reasoning_tokens_complete: i64,
    estimated_reasoning_tokens: i64,
    usage_source: String,
    provider_attempts: Option<i64>,
    provider_retry_count: Option<i64>,
    provider_attempts_complete: i64,
    cached_input_tokens: i64,
    cache_write_tokens: i64,
    cache_miss_tokens: i64,
    cache_breakdown_calls: i64,
}

impl RunUsageColumns {
    /// The row's usage columns after the repair, or `None` when the row
    /// must be left alone.
    ///
    /// A row whose totals already meet or exceed the frames' sum is left
    /// alone: the frames are then a PARTIAL record of the run (a call whose
    /// frame never landed, or frames the retention sweep has pruned), and
    /// moving its flags to the frames while its totals stay would leave the
    /// row describing two sets of calls.
    ///
    /// A durable total is never lowered either: the frames age out with the
    /// retention sweep, so the frames' sum is a floor, not a ceiling, and a
    /// bill that shrinks on its own is a worse bill than one that holds.
    /// The flags, the provenance and the attempt counts are the frames'
    /// own — a row's totals and the flags that describe them must never
    /// straddle two sets of calls.
    fn repaired_by(&self, totals: &RunUsageTotals) -> Option<Self> {
        if totals.prompt_tokens < self.prompt_tokens
            || totals.completion_tokens < self.completion_tokens
            || totals.total_tokens < self.total_tokens
        {
            return None;
        }
        Some(Self {
            run_id: self.run_id.clone(),
            prompt_tokens: self.prompt_tokens.max(totals.prompt_tokens),
            completion_tokens: self.completion_tokens.max(totals.completion_tokens),
            total_tokens: self.total_tokens.max(totals.total_tokens),
            reported_reasoning_tokens: self
                .reported_reasoning_tokens
                .max(totals.reported_reasoning_tokens),
            reasoning_tokens_complete: totals.reasoning_tokens_complete,
            estimated_reasoning_tokens: self
                .estimated_reasoning_tokens
                .max(totals.estimated_reasoning_tokens),
            usage_source: totals.usage_source.clone(),
            provider_attempts: totals.provider_attempts,
            provider_retry_count: totals.provider_retry_count,
            provider_attempts_complete: totals.provider_attempts_complete,
            cached_input_tokens: self.cached_input_tokens.max(totals.cached_input_tokens),
            cache_write_tokens: self.cache_write_tokens.max(totals.cache_write_tokens),
            cache_miss_tokens: self.cache_miss_tokens.max(totals.cache_miss_tokens),
            cache_breakdown_calls: totals.cache_breakdown_calls,
        })
    }
}

/// The run rows whose usage columns disagree with the sum of the run's own
/// usage frames — the candidates the usage sweep repairs.
fn read_usage_disagreeing_runs(conn: &rusqlite::Connection) -> Result<Vec<RunUsageColumns>> {
    let mut stmt = conn
        .prepare_cached(&sql("list_agent_runs_disagreeing_with_usage_frames", &[]))
        .map_err(sqlite_err)?;
    let rows = stmt
        .query_map(params![], |row| {
            Ok(RunUsageColumns {
                run_id: row.get(0)?,
                prompt_tokens: row.get(1)?,
                completion_tokens: row.get(2)?,
                total_tokens: row.get(3)?,
                reported_reasoning_tokens: row.get(4)?,
                reasoning_tokens_complete: row.get(5)?,
                estimated_reasoning_tokens: row.get(6)?,
                usage_source: row.get(7)?,
                provider_attempts: row.get(8)?,
                provider_retry_count: row.get(9)?,
                provider_attempts_complete: row.get(10)?,
                cached_input_tokens: row.get(11)?,
                cache_write_tokens: row.get(12)?,
                cache_miss_tokens: row.get(13)?,
                cache_breakdown_calls: row.get(14)?,
            })
        })
        .map_err(sqlite_err)?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(sqlite_err)
}

/// The `record_agent_run` row write, shared by the full terminal transaction
/// and the row-only finalization fallback so the two can never drift.
/// `record` is the compacted clone (only `final_reasoning` differs from the
/// raw run).
fn execute_record_agent_run(tx: &rusqlite::Transaction<'_>, record: &AgentRunRecord) -> Result<()> {
    // The row's usage columns ride the run's usage frames — the per-call
    // ground truth the live run-cost line folds. A run row is written per
    // execution, so a run executed more than once would otherwise keep
    // only its last execution's slice: the bill would read light while the
    // line the operator watched read whole. A run the store holds no frames
    // for keeps the totals its own trajectory reported.
    let usage = match run_usage_totals_from_frames(tx, &record.run_id)? {
        Some(totals) => totals,
        None => RunUsageTotals::from_record(record),
    };
    tx.execute(
        &sql("record_agent_run", &[]),
        params![
            &record.run_id,
            &record.session_id,
            &record.channel,
            record.user_id.as_deref(),
            &record.model,
            &record.thread_id,
            record.route_mode.as_deref(),
            record.requested_agent.as_deref(),
            record.selected_agent.as_deref(),
            normalize_stored_status(&record.status),
            timestamp_string(&record.started_at),
            record.finished_at.as_ref().map(timestamp_string),
            record.final_response.as_deref(),
            record.final_reasoning.as_deref(),
            record.error.as_deref(),
            record.total_tool_calls as i64,
            usage.prompt_tokens,
            usage.completion_tokens,
            usage.total_tokens,
            usage.reported_reasoning_tokens,
            usage.reasoning_tokens_complete,
            usage.estimated_reasoning_tokens,
            &usage.usage_source,
            usage.provider_attempts,
            usage.provider_retry_count,
            usage.provider_attempts_complete,
            usage.cached_input_tokens,
            usage.cache_write_tokens,
            usage.cache_miss_tokens,
            usage.cache_breakdown_calls,
            serde_json::to_string(&record.prompt_section_sizes)
                .map_err(|error| Error::Memory(format!("section sizes serialize: {error}")))?,
            record.tool_surface_bytes.map(|value| value as i64),
            record.reasoning_effort.as_deref(),
            record.thinking_style.as_deref(),
            record.harness_snapshot_id,
            record.final_message_id,
        ],
    )
    .map_err(sqlite_err)?;
    Ok(())
}

/// The terminal run statuses (mirrors the runner's `RunStatus` terminal set —
/// memory cannot depend on the agent crate, so the set is pinned here and
/// asserted against the agent crate's serialization in integration shape).
const TERMINAL_RUN_STATUSES: &[&str] = &[
    "completed",
    "failed",
    "llm_error",
    "max_iterations",
    "tool_error",
    "canceled",
    "cancelled",
];

/// The status an `oxloop.finished` event recorded: the JSON payload's
/// `status` field when present, else the pre-payload message format
/// ("OxLoop run finished with status <status>"). `None` when neither parses —
/// the caller leaves the row for the normal interrupt sweep.
fn finished_status_from_event(payload: Option<&str>, message: &str) -> Option<String> {
    if let Some(payload) = payload {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(payload) {
            if let Some(status) = value.get("status").and_then(|s| s.as_str()) {
                return Some(status.to_string());
            }
        }
    }
    message
        .strip_prefix("OxLoop run finished with status ")
        .map(|rest| rest.trim().to_string())
}
