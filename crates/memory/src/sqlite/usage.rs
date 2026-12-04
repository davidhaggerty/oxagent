//! Usage-stats rollup reads: the (model, UTC day) GROUP BY rows behind the
//! operator usage-stats surface. See `sql/queries/90_usage_stats.sql`.

use super::*;
use crate::{UsageProviderRow, UsageStepRow};

impl SqliteMemoryStore {
    pub fn read_usage_interactive_model_days(
        &self,
        since: Option<&str>,
        until: Option<&str>,
    ) -> Result<Vec<UsageModelDayRow>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("usage_interactive_by_model_day", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![since, until], |row| {
                Ok(UsageModelDayRow {
                    model: row.get(0)?,
                    day: row.get(1)?,
                    runs: row.get(2)?,
                    prompt_tokens: row.get(3)?,
                    completion_tokens: row.get(4)?,
                    total_tokens: row.get(5)?,
                    cached_input_tokens: row.get(6)?,
                    cache_write_tokens: row.get(7)?,
                    cache_miss_tokens: row.get(8)?,
                    cache_breakdown_calls: row.get(9)?,
                })
            })
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)
    }

    pub(crate) fn read_usage_interactive_status(
        &self,
        since: Option<&str>,
        until: Option<&str>,
    ) -> Result<Vec<UsageStatusRow>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("usage_interactive_by_status", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![since, until], |row| {
                Ok(UsageStatusRow {
                    status: row.get(0)?,
                    runs: row.get(1)?,
                })
            })
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)
    }

    pub(crate) fn read_usage_benchmark_model_days(
        &self,
        since: Option<&str>,
        until: Option<&str>,
    ) -> Result<Vec<BenchmarkUsageModelDayRow>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("usage_benchmark_by_model_day", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![since, until], |row| {
                Ok(BenchmarkUsageModelDayRow {
                    model: row.get(0)?,
                    day: row.get(1)?,
                    cells: row.get(2)?,
                    prompt_tokens: row.get(3)?,
                    completion_tokens: row.get(4)?,
                    total_tokens: row.get(5)?,
                })
            })
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)
    }

    pub(crate) fn read_usage_benchmark_recent_runs(
        &self,
        since: Option<&str>,
        until: Option<&str>,
    ) -> Result<Vec<shared::api::UsageBenchmarkRunRow>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("usage_benchmark_recent_runs", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![since, until], |row| {
                Ok(shared::api::UsageBenchmarkRunRow {
                    run_id: row.get(0)?,
                    label: row.get(1)?,
                    benchmark_id: row.get(2)?,
                    benchmark_name: row.get(3)?,
                    cells: row.get::<_, i64>(4)?.max(0) as u64,
                    prompt_tokens: row.get::<_, i64>(5)?.max(0) as u64,
                    completion_tokens: row.get::<_, i64>(6)?.max(0) as u64,
                    total_tokens: row.get::<_, i64>(7)?.max(0) as u64,
                    cost_usd: row.get(8)?,
                    finished_at: row.get(9)?,
                })
            })
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)
    }

    /// The endpoint-resolved rollup: one row per (serving profile, model) over
    /// the interactive usage population, joined to the profile's connection.
    pub(crate) fn read_usage_by_provider_profile(
        &self,
        since: Option<&str>,
        until: Option<&str>,
    ) -> Result<Vec<UsageProviderRow>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("usage_by_provider_profile", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![since, until], |row| {
                Ok(UsageProviderRow {
                    profile_id: row.get(0)?,
                    profile_name: row.get(1)?,
                    base_url: row.get(2)?,
                    connection_name: row.get(3)?,
                    model: row.get(4)?,
                    runs: row.get(5)?,
                    completed_runs: row.get(6)?,
                    attempts: row.get(7)?,
                    attempts_reported_runs: row.get(8)?,
                    prompt_tokens: row.get(9)?,
                    completion_tokens: row.get(10)?,
                    total_tokens: row.get(11)?,
                    cached_input_tokens: row.get(12)?,
                    cache_breakdown_calls: row.get(13)?,
                })
            })
            .map_err(sqlite_err)?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)
    }

    /// The per-step usage series behind the rolling-window peaks; a step whose
    /// timestamp SQLite could not parse (NULL epoch) is dropped here.
    pub(crate) fn read_usage_step_series(
        &self,
        since: Option<&str>,
        until: Option<&str>,
    ) -> Result<Vec<UsageStepRow>> {
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare_cached(&sql("usage_step_series", &[]))
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![since, until], |row| {
                Ok((
                    row.get::<_, Option<i64>>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            })
            .map_err(sqlite_err)?;
        let rows = rows
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sqlite_err)?;
        // A NULL epoch is a timestamp SQLite could not parse; it never reaches the caller.
        Ok(rows
            .into_iter()
            .filter_map(|(epoch, prompt_tokens, completion_tokens, total_tokens)| {
                epoch.map(|epoch| UsageStepRow {
                    epoch,
                    prompt_tokens,
                    completion_tokens,
                    total_tokens,
                })
            })
            .collect())
    }
}
