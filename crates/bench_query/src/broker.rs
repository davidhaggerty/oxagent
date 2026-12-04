//! The `BenchmarkQueryBroker` impl — the chat-side counterpart of the gateway's
//! `/benchmark-analytics/pivot` endpoint.
//!
//! Both surfaces reduce through the same pure `benchmarks::pivot`. The only
//! difference is the caller: the gateway handler calls
//! `runtime::analytics::compute_pivot`, while this broker inlines the same
//! three-step orchestration (recover abandoned runs → list → pivot) because
//! `bench_query` cannot depend on `runtime` (that would form a cycle). The
//! duplication is the recover+list preamble — two lines — and is the same
//! preamble every gateway list/analytics handler shared before
//! `list_runs_with_recovery` extracted it.

use std::sync::Arc;

use async_trait::async_trait;
use memory::{BenchmarkRun, Store};
use shared::api::{BenchmarkPivotQuery, BenchmarkPivotResponse, BenchmarkReport};
use shared::error::Result;
use tools::BenchmarkQueryBroker;

/// Read-only pivot broker. Holds an `Arc<Store>` cloned from the runtime so it
/// outlives the `build_generation` frame that constructs it. No `AgentPool`, no
/// supervisor, no worktree — unlike [`consult::Broker`](crate::Broker) this is a
/// pure read over existing run data, so there is no approval gate and no child
/// run to register.
#[derive(Debug, Clone)]
pub struct Broker {
    store: Arc<Store>,
}

impl Broker {
    pub fn new(store: Arc<Store>) -> Self {
        Self { store }
    }
}

#[async_trait]
impl BenchmarkQueryBroker for Broker {
    async fn pivot(&self, query: BenchmarkPivotQuery) -> Result<BenchmarkPivotResponse> {
        let runs = self.window(&query).await?;
        benchmarks::pivot(&runs, &query)
    }

    async fn report(&self, query: BenchmarkPivotQuery) -> Result<BenchmarkReport> {
        // Same window as a pivot (recover → list with the shared
        // `run_query_from_pivot` limit semantics), then the same pure
        // aggregates the gateway's analytics endpoints render — the chat
        // surface and the dashboard cannot drift. `group_by`/`metric` carry no
        // meaning for a report and are ignored.
        let runs = self.window(&query).await?;
        let analytics = benchmarks::aggregate(&runs);
        let model_comparisons = benchmarks::model_comparisons(&runs, |_: &str| None::<&str>)
            .into_iter()
            .map(|comparison| shared::api::BenchmarkModelComparison {
                benchmark_id: comparison.benchmark_id,
                label: comparison.label,
                model: comparison.model,
                passed: comparison.passed,
                total: comparison.total,
                pass_rate: comparison.pass_rate,
            })
            .collect();
        let task_run_count = runs.iter().map(|run| run.task_runs.len()).sum();
        // The stored suite's version and the repo's built-in one. A
        // definition is immutable once runs exist, so a stored suite can sit
        // far behind the built-in template while the numbers keep describing
        // the old one — the report says so instead of leaving the operator
        // to compare against the repo.
        let stored_definitions: std::collections::HashMap<String, memory::BenchmarkDefinition> =
            self.store
                .list_benchmarks()
                .await?
                .into_iter()
                .map(|definition| (definition.benchmark_id.clone(), definition))
                .collect();
        let mut suite_health = benchmarks::suite_health(&runs);
        for row in &mut suite_health {
            row.current_definition_version = stored_definitions
                .get(&row.benchmark_id)
                .map(|definition| definition.version);
            let current = benchmarks::benchmark_from_template(&row.benchmark_id);
            row.builtin_definition_version = current.as_ref().map(|definition| definition.version);
            // What CHANGED, not just which versions: the operator's
            // decision (refresh under a new id, or keep the old numbers)
            // needs the difference — the tasks the built-in replaced and
            // the graders that moved.
            if let (Some(stored), Some(current)) =
                (stored_definitions.get(&row.benchmark_id), current)
            {
                let difference = benchmarks::definition_difference(stored, &current);
                if !difference.is_empty() {
                    row.definition_difference = Some(difference);
                }
            }
        }
        Ok(BenchmarkReport {
            trend: analytics.trend,
            leaderboard: analytics.leaderboard,
            failures: analytics.failures,
            tokens: analytics.tokens,
            model_comparisons,
            // The per-suite calibration view: which suites measured the
            // model at all, and the band their verdict pass rate lands in.
            // Same pure aggregator the rest of the report reduces through,
            // so the chat surface and the dashboard cannot drift.
            suite_health,
            run_count: analytics.run_count,
            task_run_count,
        })
    }
}

impl Broker {
    /// The recover→list preamble shared by `pivot` and `report`, mirrored from
    /// `runtime::analytics::compute_pivot`. `bench_query` can't call that
    /// function (runtime → bench_query → runtime cycle), so the two-line
    /// preamble is inlined here. Recover first so stale "running" rows from a
    /// crashed gateway don't skew the window. The run-query shape is shared
    /// with the REST pivot handler via `run_query_from_pivot` so the surfaces
    /// can't drift on the limit cap (DUP-004). The in-process model/provider
    /// task-run filters mirror `benchmarks::pivot`'s exact-match semantics.
    async fn window(&self, query: &BenchmarkPivotQuery) -> Result<Vec<BenchmarkRun>> {
        benchmarks::recover_abandoned_runs(&self.store).await?;
        let runs = self
            .store
            .list_benchmark_runs(benchmarks::run_query_from_pivot(query))
            .await?;
        if query.model.is_none() && query.provider.is_none() {
            return Ok(runs);
        }
        Ok(runs
            .into_iter()
            .filter_map(|mut run| {
                run.task_runs.retain(|task| {
                    let model_ok = query
                        .model
                        .as_ref()
                        .is_none_or(|model| task.model.as_deref() == Some(model.as_str()));
                    let provider_ok = query.provider.as_ref().is_none_or(|provider| {
                        task.provider_type.as_deref() == Some(provider.as_str())
                    });
                    model_ok && provider_ok
                });
                (!run.task_runs.is_empty()).then_some(run)
            })
            .collect())
    }
}
