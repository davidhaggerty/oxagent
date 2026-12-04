//! Usage-stats facade: the (model, UTC day) rollup rows behind the operator
//! usage-stats surface (`runtime::usage_stats` → `GET /api/v1/usage-stats`).
//! SQLite-only, like every analytics projection; a non-SQLite store yields
//! empty row sets so the reduction renders an honest zeroed report.

use super::*;

impl Memory {
    /// Interactive-surface usage cells: one row per (model, UTC day) over
    /// terminal agent runs excluding the benchmark bookkeeping channel.
    /// `since`/`until` are inclusive UTC dates (`YYYY-MM-DD`); `None` is
    /// unbounded.
    pub async fn usage_interactive_model_days(
        &self,
        since: Option<String>,
        until: Option<String>,
    ) -> Result<Vec<UsageModelDayRow>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        spawn_blocking(move || {
            store.read_usage_interactive_model_days(since.as_deref(), until.as_deref())
        })
        .await
        .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Terminal interactive-run counts by status over the same population as
    /// [`Memory::usage_interactive_model_days`] — the composition disclosure
    /// that keeps a token total from reading as "successful spend".
    pub async fn usage_interactive_status(
        &self,
        since: Option<String>,
        until: Option<String>,
    ) -> Result<Vec<UsageStatusRow>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        spawn_blocking(move || {
            store.read_usage_interactive_status(since.as_deref(), until.as_deref())
        })
        .await
        .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// The endpoint-resolved rollup rows (one per serving profile × model) over
    /// the interactive usage population; see `usage_by_provider_profile`.
    pub async fn usage_by_provider_profile(
        &self,
        since: Option<String>,
        until: Option<String>,
    ) -> Result<Vec<UsageProviderRow>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        spawn_blocking(move || {
            store.read_usage_by_provider_profile(since.as_deref(), until.as_deref())
        })
        .await
        .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// The per-step usage series behind the rolling-window peaks over the same
    /// population; see `usage_step_series`.
    pub async fn usage_step_series(
        &self,
        since: Option<String>,
        until: Option<String>,
    ) -> Result<Vec<UsageStepRow>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        spawn_blocking(move || store.read_usage_step_series(since.as_deref(), until.as_deref()))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Benchmark-surface usage cells: one row per (model, UTC day) over the
    /// task cells of terminal benchmark runs.
    pub async fn usage_benchmark_model_days(
        &self,
        since: Option<String>,
        until: Option<String>,
    ) -> Result<Vec<BenchmarkUsageModelDayRow>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        spawn_blocking(move || {
            store.read_usage_benchmark_model_days(since.as_deref(), until.as_deref())
        })
        .await
        .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Benchmark-surface recent runs: one row per terminal benchmark run that
    /// has task cells — the run's own spend (identity, suite name, cells,
    /// tokens, cost) so the surface answers "which run spent it".
    pub async fn usage_benchmark_recent_runs(
        &self,
        since: Option<String>,
        until: Option<String>,
    ) -> Result<Vec<shared::api::UsageBenchmarkRunRow>> {
        let Some(store) = self.sqlite_store() else {
            return Ok(Vec::new());
        };
        spawn_blocking(move || {
            store.read_usage_benchmark_recent_runs(since.as_deref(), until.as_deref())
        })
        .await
        .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }
}
