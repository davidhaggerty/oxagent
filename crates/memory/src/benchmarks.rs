//! Benchmark persistence facade: definitions, runs, cross-process
//! run leases, and scorecards as seen through the `Memory` API.

use super::*;

impl Memory {
    pub async fn upsert_benchmark(
        &self,
        benchmark: BenchmarkDefinition,
    ) -> Result<BenchmarkDefinition> {
        let Some(store) = self.sqlite_store() else {
            return Ok(benchmark);
        };
        spawn_blocking(move || store.upsert_benchmark(&benchmark))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn list_benchmarks(&self) -> Result<Vec<BenchmarkDefinition>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        spawn_blocking(move || store.list_benchmarks())
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Every benchmark_id that has at least one run — the exact, window-
    /// independent basis for the UI's "locked" state. See
    /// [`SqliteMemoryStore::benchmark_ids_with_runs`].
    pub async fn benchmark_ids_with_runs(&self) -> Result<std::collections::HashSet<String>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(std::collections::HashSet::new());
        };
        spawn_blocking(move || store.benchmark_ids_with_runs())
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn get_benchmark(&self, benchmark_id: &str) -> Result<Option<BenchmarkDefinition>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(None);
        };
        let benchmark_id = benchmark_id.to_string();
        spawn_blocking(move || store.get_benchmark(&benchmark_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Whether this profile has already installed a shipped template. A
    /// facade with no SQLite backend answers `true`: there is no catalog to
    /// install into.
    pub async fn benchmark_template_installed(&self, template_id: &str) -> Result<bool> {
        let Some(store) = self.sqlite_store() else {
            return Ok(true);
        };
        let template_id = template_id.to_string();
        spawn_blocking(move || store.benchmark_template_installed(&template_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn mark_benchmark_template_installed(&self, template_id: &str) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        let template_id = template_id.to_string();
        spawn_blocking(move || store.mark_benchmark_template_installed(&template_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Whether a run's definition still exists — the probe a run owner makes
    /// before persisting terminal state. A facade with no SQLite backend
    /// persists nothing (`upsert_benchmark_run` is a no-op there), so it answers
    /// `true`: there is no foreign key to violate.
    pub async fn benchmark_definition_exists(&self, benchmark_id: &str) -> Result<bool> {
        let Some(store) = self.sqlite_store() else {
            return Ok(true);
        };
        let benchmark_id = benchmark_id.to_string();
        spawn_blocking(move || store.benchmark_exists(&benchmark_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn delete_benchmark(&self, benchmark_id: &str) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        let benchmark_id = benchmark_id.to_string();
        spawn_blocking(move || store.delete_benchmark(&benchmark_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn upsert_benchmark_run(&self, run: BenchmarkRun) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        spawn_blocking(move || store.upsert_benchmark_run(&run))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn link_benchmark_run_ablation(
        &self,
        run_id: String,
        group_id: String,
        arm_name: String,
    ) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        spawn_blocking(move || store.link_benchmark_run_ablation(&run_id, &group_id, &arm_name))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn list_benchmark_runs_in_ablation_group(
        &self,
        group_id: String,
    ) -> Result<Vec<(String, Option<String>)>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        spawn_blocking(move || store.list_benchmark_runs_in_ablation_group(&group_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn get_benchmark_run(&self, run_id: &str) -> Result<Option<BenchmarkRun>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(None);
        };
        let run_id = run_id.to_string();
        spawn_blocking(move || store.get_benchmark_run(&run_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn list_benchmark_runs(&self, query: BenchmarkRunQuery) -> Result<Vec<BenchmarkRun>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        spawn_blocking(move || store.list_benchmark_runs(&query))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn delete_benchmark_run(&self, run_id: &str) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        let run_id = run_id.to_string();
        spawn_blocking(move || store.delete_benchmark_run(&run_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Delete every run of one benchmark (task runs, scorecards, and hidden
    /// sessions ride along) and report how many runs went. No-op (0) on a
    /// non-SQLite store. See [`SqliteMemoryStore::delete_benchmark_runs`].
    pub async fn delete_benchmark_runs(&self, benchmark_id: &str) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        let benchmark_id = benchmark_id.to_string();
        spawn_blocking(move || store.delete_benchmark_runs(&benchmark_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Terminal benchmark runs whose `updated_at` precedes the RFC3339
    /// cutoff, oldest first — the bulk-purge candidate list. No-op (empty)
    /// on a non-SQLite store.
    pub async fn terminal_benchmark_runs_before(
        &self,
        cutoff: &str,
    ) -> Result<Vec<sqlite::PurgeCandidateRow>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        let cutoff = cutoff.to_string();
        spawn_blocking(move || store.terminal_benchmark_runs_before(&cutoff))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Terminal benchmark runs beyond each benchmark's `keep` newest, oldest
    /// first — the count-based retention window's purge candidate list. No-op
    /// (empty) on a non-SQLite store.
    pub async fn terminal_benchmark_runs_beyond_keep(
        &self,
        keep: usize,
    ) -> Result<Vec<sqlite::PurgeCandidateRow>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        spawn_blocking(move || store.terminal_benchmark_runs_beyond_keep(keep))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    // ----- benchmark run leases (cross-process concurrency coordination) -----

    /// Atomically claim a benchmark run lease. Returns `true` on success.
    pub async fn claim_benchmark_lease(
        &self,
        run_id: &str,
        now: &str,
        expires_at: &str,
        max_concurrency: usize,
    ) -> Result<bool> {
        let Some(store) = self.sqlite_store() else {
            return Ok(true);
        };
        let run_id = run_id.to_string();
        let now = now.to_string();
        let expires_at = expires_at.to_string();
        spawn_blocking(move || {
            store.claim_benchmark_lease(&run_id, &now, &expires_at, max_concurrency)
        })
        .await
        .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Renew a benchmark run lease. Returns `false` if the lease was reaped
    /// (slot lost) and the caller must abort the run.
    pub async fn renew_benchmark_lease(
        &self,
        run_id: &str,
        now: &str,
        expires_at: &str,
    ) -> Result<bool> {
        let Some(store) = self.sqlite_store() else {
            return Ok(true);
        };
        let run_id = run_id.to_string();
        let now = now.to_string();
        let expires_at = expires_at.to_string();
        spawn_blocking(move || store.renew_benchmark_lease(&run_id, &now, &expires_at))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Release a benchmark run lease (idempotent).
    pub async fn release_benchmark_lease(&self, run_id: &str) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        let run_id = run_id.to_string();
        spawn_blocking(move || store.release_benchmark_lease(&run_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Release a benchmark run lease only when it predates the recovery
    /// sweep start — a mid-sweep claim belongs to a live worker. Returns
    /// whether a row was removed (`false` also when no lease existed).
    pub async fn release_stale_benchmark_lease(
        &self,
        run_id: &str,
        acquired_before: &str,
    ) -> Result<bool> {
        let Some(store) = self.sqlite_store() else {
            return Ok(false);
        };
        let run_id = run_id.to_string();
        let acquired_before = acquired_before.to_string();
        spawn_blocking(move || store.release_stale_benchmark_lease(&run_id, &acquired_before))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Reap all expired leases. Returns the number removed.
    pub async fn reap_expired_benchmark_leases(&self, now: &str) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        let now = now.to_string();
        spawn_blocking(move || store.reap_expired_benchmark_leases(&now))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Count leases whose deadline is still in the future.
    pub async fn count_live_benchmark_leases(&self, now: &str) -> Result<i64> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        let now = now.to_string();
        spawn_blocking(move || store.count_live_benchmark_leases(&now))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Run ids whose lease deadline is still in the future — the liveness
    /// signal the abandon-recovery sweep uses to avoid reaping runs that are
    /// merely between `updated_at` stamps (a single task cell can run up to
    /// its own `timeout_seconds` without stamping progress).
    pub async fn list_live_benchmark_lease_run_ids(&self, now: &str) -> Result<Vec<String>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        let now = now.to_string();
        spawn_blocking(move || store.list_live_benchmark_lease_run_ids(&now))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn upsert_benchmark_scorecard(&self, scorecard: BenchmarkScorecard) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        spawn_blocking(move || store.upsert_benchmark_scorecard(&scorecard))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Live tokens for a run that is still going: the per-iteration
    /// `agent_run_steps` checkpoint, summed across the run's own sessions. A
    /// running cell has no `benchmark_task_runs` row yet, so this is the only
    /// figure that moves while the loop works.
    pub async fn benchmark_run_live_tokens(&self, run_id: &str) -> Result<(i64, i64, i64)> {
        let Some(store) = self.sqlite_store() else {
            return Ok((0, 0, 0));
        };
        let run_id = run_id.to_string();
        spawn_blocking(move || store.benchmark_run_live_tokens(&run_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Record an operator's verdict on a human-review benchmark cell. The
    /// caller owns what the verdict means (`benchmarks::apply_review`); this
    /// writes the cell's review triple together with the verdict-derived
    /// status/score/passed in one statement.
    #[allow(clippy::too_many_arguments)]
    pub async fn record_benchmark_task_review(
        &self,
        run_id: &str,
        task_run_id: &str,
        review_state: &str,
        review_note: Option<&str>,
        reviewed_at: &str,
        status: &str,
        score: f64,
        passed: bool,
        failure_reason: Option<&str>,
    ) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        let run_id = run_id.to_string();
        let task_run_id = task_run_id.to_string();
        let review_state = review_state.to_string();
        let review_note = review_note.map(str::to_string);
        let reviewed_at = reviewed_at.to_string();
        let status = status.to_string();
        let failure_reason = failure_reason.map(str::to_string);
        spawn_blocking(move || {
            store.record_benchmark_task_review(
                &run_id,
                &task_run_id,
                &review_state,
                review_note.as_deref(),
                &reviewed_at,
                &status,
                score,
                passed,
                failure_reason.as_deref(),
            )
        })
        .await
        .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Drop one cell from a run (and that cell's sessions) so a retry can
    /// re-execute it. Returns the number of cell rows removed — `0` means the
    /// cell is not in this run.
    pub async fn delete_benchmark_cell(&self, run_id: &str, task_run_id: &str) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        let run_id = run_id.to_string();
        let task_run_id = task_run_id.to_string();
        spawn_blocking(move || store.delete_benchmark_cell(&run_id, &task_run_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Delete one cell's sessions (its own plus any `:s<k>` samples). The cell
    /// address is `(run, target ordinal, task ordinal)` — the same addressing
    /// the runner builds its cell session ids from.
    pub async fn delete_benchmark_cell_sessions(
        &self,
        run_id: &str,
        target_ordinal: usize,
        task_ordinal: usize,
    ) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        let run_id = run_id.to_string();
        spawn_blocking(move || {
            store.delete_benchmark_cell_sessions(&run_id, target_ordinal, task_ordinal)
        })
        .await
        .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Drop a run's stored scorecard (derived presentation; a requeued cell
    /// makes it stale until the run finalizes again).
    pub async fn delete_benchmark_scorecard(&self, run_id: &str) -> Result<usize> {
        let Some(store) = self.sqlite_store() else {
            return Ok(0);
        };
        let run_id = run_id.to_string();
        spawn_blocking(move || store.delete_benchmark_scorecard(&run_id))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    pub async fn get_benchmark_scorecard(
        &self,
        run_id: &str,
        format: &str,
    ) -> Result<Option<BenchmarkScorecard>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(None);
        };
        let run_id = run_id.to_string();
        let format = format.to_string();
        spawn_blocking(move || store.get_benchmark_scorecard(&run_id, &format))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }
}
