//! Benchmark analytics orchestration: recover → list → aggregate.
//!
//! Extracted so the gateway's `/api/v1/benchmark-analytics` and the CLI's
//! `oxagent benchmark results` / `oxagent analytics` share one code path. See
//! [`compute_analytics`], [`compute_pivot`], [`list_runs_with_recovery`], and
//! [`benchmark_results`].

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use benchmarks::{model_comparisons, pivot as pivot_runs, Analytics, ModelComparison};
use memory::{
    AgentRunRecord, AgentStepStreamTiming, BenchmarkDefinition, BenchmarkRun, BenchmarkRunQuery,
    SessionId, Store,
};
use shared::api::{
    AgentAnalytics, AgentAnalyticsEventRow, AgentAnalyticsModelRow, AgentAnalyticsRunRow,
    AgentAnalyticsSlice, BenchmarkPivotQuery, BenchmarkPivotResponse, ProviderLatencyStats,
};
use shared::error::Result;

/// Sweep abandoned runs, then list runs. The preamble duplicated across 4
/// gateway handlers and the CLI: every list/analytics/results view calls
/// `recover_abandoned_runs` first so stale "running" rows don't skew the
/// window, then issues the same query.
pub async fn list_runs_with_recovery(
    memory: &Arc<Store>,
    query: BenchmarkRunQuery,
) -> Result<Vec<BenchmarkRun>> {
    benchmarks::recover_abandoned_runs(memory).await?;
    memory.list_benchmark_runs(query).await
}

/// Recover, list, and aggregate in one call. Both surfaces call this so the
/// three steps exist exactly once.
pub(crate) async fn compute_analytics(
    memory: &Arc<Store>,
    query: BenchmarkRunQuery,
) -> Result<Analytics> {
    let runs = list_runs_with_recovery(memory, query).await?;
    Ok(benchmarks::aggregate(&runs))
}

/// Recover, list, and pivot in one call — the exploratory counterpart to
/// [`compute_analytics`]. Both the gateway's `/benchmark-analytics/pivot`
/// endpoint and the chat-side `benchmark_query` tool reduce through this one
/// function (and the pure [`benchmarks::pivot`] behind it), so the two surfaces
/// can never drift on aggregation logic.
///
/// The `BenchmarkRunQuery` carries the SQL-level filters (`benchmark_id`,
/// `target_agent`, `status`, `limit`); the `BenchmarkPivotQuery` carries the
/// in-process `model`/`provider` filters plus the group-by/metric selection.
pub async fn compute_pivot(
    memory: &Arc<Store>,
    run_query: BenchmarkRunQuery,
    pivot_query: &BenchmarkPivotQuery,
) -> Result<BenchmarkPivotResponse> {
    let runs = list_runs_with_recovery(memory, run_query).await?;
    pivot_runs(&runs, pivot_query)
}

/// Recover stale interactive runs, load a bounded recent window, and aggregate
/// the durable run/event telemetry for the analytics surface. Session titles
/// ride along so surfaces can attribute runs to named threads; a title lookup
/// failure degrades to title-less rows (the ids still ship) rather than
/// failing the whole dashboard. Event telemetry loads as SQL-side per-run
/// name counts — the aggregate consumes only names, so full event rows
/// (payload/message text) are never materialized (F-DP-33).
pub(crate) async fn compute_agent_analytics(
    memory: &Arc<Store>,
    limit: usize,
) -> Result<AgentAnalytics> {
    // The event-writing sweep: every finalization the analytics pass causes
    // lands its terminal timeline event, whatever surface triggered it. Gated
    // on the same liveness window as the boot sweep — a read of the dashboard
    // must never finalize a run another live process is driving.
    memory
        .recover_interrupted_agent_runs_with_events(
            chrono::Utc::now()
                - chrono::Duration::minutes(crate::recovery::ORPHANED_EVENT_STALENESS_MINUTES),
        )
        .await?;
    let runs = memory
        .list_all_agent_runs(limit.clamp(1, 500), false)
        .await?;
    let session_ids: Vec<SessionId> = runs.iter().map(|run| run.session_id.clone()).collect();
    let titles = match memory.session_titles_store(session_ids).await {
        Ok(titles) => titles,
        Err(error) => {
            tracing::warn!(
                ?error,
                "session title lookup failed; analytics rows ship without thread names"
            );
            HashMap::new()
        }
    };
    let run_ids: Vec<String> = runs.iter().map(|run| run.run_id.clone()).collect();
    let event_counts = memory
        .agent_event_name_counts_grouped(run_ids.clone())
        .await?;
    // The provider response-time inputs: one grouped lean read of the steps'
    // timing columns (F-DP-33) — never full step rows.
    let step_timings = memory.agent_step_stream_timings_for_runs(run_ids).await?;
    Ok(aggregate_agent_analytics(
        &runs,
        &event_counts,
        &step_timings,
        &titles,
    ))
}

#[derive(Default)]
struct ModelAccumulator {
    run_count: usize,
    successful_runs: usize,
    failed_runs: usize,
    cancelled_runs: usize,
    active_runs: usize,
    total_tokens: u64,
    reported_reasoning_tokens: u64,
    reasoning_complete_runs: usize,
    estimated_reasoning_tokens: u64,
    usage_source: String,
    usage_observations: usize,
    usage_reported_runs: usize,
    total_tool_calls: usize,
    retry_events: usize,
    provider_retry_count: usize,
    provider_retry_complete: bool,
    duration_sum_ms: i64,
    duration_count: usize,
    latency: LatencyAccumulator,
}

/// Streaming latency samples for one scope (the whole window, or one model
/// slice), folded into the shipped [`ProviderLatencyStats`] distribution.
/// Unmeasured fields (`None` on the step row) are skipped, never recorded as
/// zero — coverage is what `steps` vs `steps_measured` discloses.
#[derive(Default)]
struct LatencyAccumulator {
    steps: usize,
    first_token_ms: Vec<u64>,
    stream_open_ms: Vec<u64>,
    decode_ms: u64,
    decode_tokens: u64,
    decode_steps: usize,
    usage_less_steps: usize,
}

impl LatencyAccumulator {
    fn observe(&mut self, timing: &AgentStepStreamTiming) {
        self.steps += 1;
        if let Some(first_token) = timing.first_token_ms {
            self.first_token_ms.push(first_token);
        }
        if let Some(open) = timing.stream_open_ms {
            self.stream_open_ms.push(open);
        }
        // A zero-length decode window has no throughput meaning; it counts as
        // measured neither for the rate nor for the step count behind it.
        //
        // The cohort is the window AND the counted usage: a step whose
        // provider never sent the terminal usage chunk carries a zero token
        // count, and a zero numerator over a real window is a fabricated
        // speed, not a slow one. Such a step leaves the cohort, and the count
        // of them is its own absence — named apart from "no window was
        // measured".
        match timing.stream_decode_ms.filter(|ms| *ms > 0) {
            Some(decode) if shared::api::usage_counted(&timing.usage_source) => {
                self.decode_ms += decode;
                self.decode_tokens += timing.completion_tokens as u64;
                self.decode_steps += 1;
            }
            Some(_) => self.usage_less_steps += 1,
            None => {}
        }
    }

    fn finish(mut self) -> ProviderLatencyStats {
        self.first_token_ms.sort_unstable();
        self.stream_open_ms.sort_unstable();
        let first_token_ms = self.first_token_ms;
        let stream_open_ms = self.stream_open_ms;
        ProviderLatencyStats {
            steps: self.steps,
            steps_measured: first_token_ms.len(),
            first_token_avg_ms: mean_ms(&first_token_ms),
            first_token_p50_ms: nearest_rank_ms(&first_token_ms, 50),
            first_token_p95_ms: nearest_rank_ms(&first_token_ms, 95),
            first_token_max_ms: first_token_ms.last().copied().unwrap_or(0) as f64,
            stream_open_avg_ms: mean_ms(&stream_open_ms),
            stream_open_p95_ms: nearest_rank_ms(&stream_open_ms, 95),
            // The shared rate rule, not a second derivation of it. The
            // absence stays an absence: no measured window is not a measured
            // zero.
            decode_tokens_per_second: shared::api::decode_tokens_per_second(
                self.decode_tokens,
                self.decode_ms,
                self.decode_steps as u64,
            ),
            decode_steps: self.decode_steps,
            usage_less_steps: self.usage_less_steps,
        }
    }
}

fn mean_ms(samples: &[u64]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    samples.iter().sum::<u64>() as f64 / samples.len() as f64
}

/// Nearest-rank percentile over an ascending sample slice — the same rule the
/// window's `p95_duration_ms` uses, so duration and latency percentiles read
/// consistently. Empty input yields 0.0; coverage counts keep that honest.
fn nearest_rank_ms(sorted: &[u64], pct: usize) -> f64 {
    sorted
        .get((sorted.len() * pct).div_ceil(100).saturating_sub(1))
        .copied()
        .unwrap_or(0) as f64
}

#[derive(Default)]
struct SliceAccumulator {
    run_count: usize,
    total_tokens: u64,
    usage_reported_runs: usize,
    retry_events: usize,
    provider_retry_count: usize,
    provider_retry_complete: bool,
}

fn is_successful_agent_run(status: &str) -> bool {
    matches!(status, "completed" | "succeeded" | "complete")
}

fn is_active_agent_run(status: &str) -> bool {
    matches!(status, "running" | "blocked")
}

/// Runs the operator cancelled or a crash interrupted — terminal, but NOT a
/// model failure. The schema marks interrupted runs "distinct from a genuine
/// 'failed' run" (`30_agent_runs.sql`), so the aggregate must not fold them
/// Into `failed_runs` either.
fn is_cancelled_agent_run(status: &str) -> bool {
    matches!(status, "cancelled" | "interrupted")
}

/// One definition of "the agent itself lost this run": every status that is
/// not a success, not in flight, and not an operator-cancelled run. The
/// aggregate's failure count, the per-model count, and the per-run `failed`
/// flag all read this one function, so the panel's success rate and its run
/// table cannot disagree about which runs failed.
pub(crate) fn is_failed_agent_run(status: &str) -> bool {
    !is_successful_agent_run(status)
        && !is_active_agent_run(status)
        && !is_cancelled_agent_run(status)
}

pub(crate) fn duration_ms(run: &AgentRunRecord) -> Option<i64> {
    run.finished_at.map(|finished| {
        finished
            .signed_duration_since(run.started_at)
            .num_milliseconds()
            .max(0)
    })
}

/// Summed count of a run's events whose name contains `needle`, read from
/// the SQL-side per-run name counts. Grouping by name preserves the original
/// per-event `name.contains` semantics: every event with that name
/// contributes its whole count.
pub(crate) fn event_name_count(counts: &[(String, i64)], needle: &str) -> usize {
    counts
        .iter()
        .filter(|(name, _)| name.contains(needle))
        .map(|(_, count)| *count as usize)
        .sum()
}

fn merge_usage_source(current: &mut String, observations: &mut usize, source: &str) {
    if *observations == 0 {
        *current = source.to_string();
    } else if current.as_str() != source {
        *current = "mixed".to_string();
    }
    *observations = observations.saturating_add(1);
}

/// Pure aggregation over the durable interactive-run records. Keeping this
/// separate from the store query makes the dashboard logic straightforward to
/// test with the same shape the live gateway returns. `event_counts` maps
/// run id → that run's `(event name, count)` pairs — the aggregate's only
/// event need (F-DP-33). `step_timings` maps run id → that run's lean
/// stream-timing rows, the only input for the provider latency distributions
/// (also F-DP-33: timing columns, never step content). `session_titles` is
/// the store's raw id → title map (missing session / NULL title = `None`);
/// titles are normalized here — trimmed, blanks rejected — so every caller
/// ships the same shape.
pub fn aggregate_agent_analytics(
    runs: &[AgentRunRecord],
    event_counts: &HashMap<String, Vec<(String, i64)>>,
    step_timings: &HashMap<String, Vec<AgentStepStreamTiming>>,
    session_titles: &HashMap<String, Option<String>>,
) -> AgentAnalytics {
    let mut successful_runs = 0;
    let mut failed_runs = 0;
    let mut cancelled_runs = 0;
    let mut active_runs = 0;
    let mut total_prompt_tokens = 0u64;
    let mut total_completion_tokens = 0u64;
    let mut total_tokens = 0u64;
    let mut total_tool_calls = 0usize;
    let mut retry_events = 0usize;
    let mut recovery_events = 0usize;
    let mut reported_reasoning_tokens = 0u64;
    let mut reported_reasoning_complete_runs = 0usize;
    let mut estimated_reasoning_tokens = 0u64;
    let mut usage_reported_runs = 0usize;
    let mut provider_retry_count = 0usize;
    let mut provider_retry_complete_runs = 0usize;
    let mut durations = Vec::new();
    let mut latency = LatencyAccumulator::default();
    let mut models: HashMap<(Option<String>, String), ModelAccumulator> = HashMap::new();
    let mut channels: HashMap<String, SliceAccumulator> = HashMap::new();
    let mut events: HashMap<String, (usize, HashSet<String>)> = HashMap::new();
    let mut recent_runs = Vec::with_capacity(runs.len());

    for run in runs {
        let run_event_counts = event_counts
            .get(&run.run_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let run_retry_events = event_name_count(run_event_counts, "retry");
        let run_recovery_events = event_name_count(run_event_counts, "recovery");
        retry_events += run_retry_events;
        recovery_events += run_recovery_events;
        total_prompt_tokens += run.prompt_tokens as u64;
        total_completion_tokens += run.completion_tokens as u64;
        total_tokens += run.total_tokens as u64;
        total_tool_calls += run.total_tool_calls;
        reported_reasoning_tokens += run.reported_reasoning_tokens;
        estimated_reasoning_tokens += run.estimated_reasoning_tokens;
        if run.reasoning_tokens_complete {
            reported_reasoning_complete_runs += 1;
        }
        if shared::api::usage_counted(&run.usage_source) {
            usage_reported_runs += 1;
        }
        let known_provider_retries = run
            .provider_attempts_complete
            .then_some(run.provider_retry_count)
            .flatten();
        if let Some(retries) = known_provider_retries {
            provider_retry_count += retries;
            provider_retry_complete_runs += 1;
        }

        if is_successful_agent_run(&run.status) {
            successful_runs += 1;
        } else if is_active_agent_run(&run.status) {
            active_runs += 1;
        } else if is_cancelled_agent_run(&run.status) {
            // Operator-cancelled / crash-interrupted: terminal but not a
            // Model failure — never a "failed" label.
            cancelled_runs += 1;
        } else if is_failed_agent_run(&run.status) {
            failed_runs += 1;
        }
        if let Some(duration) = duration_ms(run) {
            durations.push(duration);
        }

        let model_key = (run.selected_agent.clone(), run.model.clone());
        let model = models.entry(model_key).or_insert_with(|| ModelAccumulator {
            provider_retry_complete: true,
            ..Default::default()
        });
        model.run_count += 1;
        for timing in step_timings
            .get(&run.run_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
        {
            latency.observe(timing);
            model.latency.observe(timing);
        }
        if is_successful_agent_run(&run.status) {
            model.successful_runs += 1;
        } else if is_active_agent_run(&run.status) {
            // In-flight — neither success nor failure nor cancelled, but the
            // row counts the run in `run_count`, so it needs a bucket of its
            // own or the row's counts do not add up to it.
            model.active_runs += 1;
        } else if is_cancelled_agent_run(&run.status) {
            model.cancelled_runs += 1;
        } else if is_failed_agent_run(&run.status) {
            model.failed_runs += 1;
        }
        model.total_tokens += run.total_tokens as u64;
        model.reported_reasoning_tokens += run.reported_reasoning_tokens;
        model.estimated_reasoning_tokens += run.estimated_reasoning_tokens;
        if run.reasoning_tokens_complete {
            model.reasoning_complete_runs += 1;
        }
        merge_usage_source(
            &mut model.usage_source,
            &mut model.usage_observations,
            &run.usage_source,
        );
        if shared::api::usage_counted(&run.usage_source) {
            model.usage_reported_runs += 1;
        }
        model.total_tool_calls += run.total_tool_calls;
        model.retry_events += run_retry_events;
        if let Some(retries) = known_provider_retries {
            model.provider_retry_count += retries;
        } else {
            model.provider_retry_complete = false;
        }
        if let Some(duration) = duration_ms(run) {
            model.duration_sum_ms += duration;
            model.duration_count += 1;
        }

        let channel = channels
            .entry(run.channel.clone())
            .or_insert_with(|| SliceAccumulator {
                provider_retry_complete: true,
                ..Default::default()
            });
        channel.run_count += 1;
        channel.total_tokens += run.total_tokens as u64;
        if shared::api::usage_counted(&run.usage_source) {
            channel.usage_reported_runs += 1;
        }
        channel.retry_events += run_retry_events;
        if let Some(retries) = known_provider_retries {
            channel.provider_retry_count += retries;
        } else {
            channel.provider_retry_complete = false;
        }

        for (name, count) in run_event_counts {
            let entry = events
                .entry(name.clone())
                .or_insert_with(|| (0, HashSet::new()));
            entry.0 += *count as usize;
            entry.1.insert(run.run_id.clone());
        }

        recent_runs.push(AgentAnalyticsRunRow {
            run_id: run.run_id.clone(),
            session_id: run.session_id.clone(),
            session_title: session_titles
                .get(run.session_id.as_str())
                .and_then(|title| title.as_deref())
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .map(str::to_string),
            channel: run.channel.clone(),
            model: run.model.clone(),
            selected_agent: run.selected_agent.clone(),
            status: run.status.clone(),
            failed: is_failed_agent_run(&run.status),
            started_at: run.started_at,
            finished_at: run.finished_at,
            duration_ms: duration_ms(run),
            total_tool_calls: run.total_tool_calls,
            prompt_tokens: run.prompt_tokens,
            completion_tokens: run.completion_tokens,
            total_tokens: run.total_tokens,
            retry_events: run_retry_events,
            recovery_events: run_recovery_events,
            reported_reasoning_tokens: run.reported_reasoning_tokens,
            reasoning_tokens_complete: run.reasoning_tokens_complete,
            estimated_reasoning_tokens: run.estimated_reasoning_tokens,
            usage_source: run.usage_source.clone(),
            provider_retry_count: run.provider_retry_count,
        });
    }

    let mut model_rows: Vec<_> = models
        .into_iter()
        .map(|((agent, model), stats)| AgentAnalyticsModelRow {
            agent,
            model,
            run_count: stats.run_count,
            successful_runs: stats.successful_runs,
            failed_runs: stats.failed_runs,
            cancelled_runs: stats.cancelled_runs,
            active_runs: stats.active_runs,
            total_tokens: stats.total_tokens,
            reported_reasoning_tokens: stats.reported_reasoning_tokens,
            reasoning_tokens_complete: stats.reasoning_complete_runs == stats.run_count,
            // The row's reported-reasoning total covers only the runs whose
            // provider reported a complete count, so the row carries that
            // count and a surface can name the size of the gap.
            reasoning_complete_runs: Some(stats.reasoning_complete_runs),
            estimated_reasoning_tokens: stats.estimated_reasoning_tokens,
            usage_source: stats.usage_source,
            usage_reported_runs: Some(stats.usage_reported_runs),
            total_tool_calls: stats.total_tool_calls,
            retry_events: stats.retry_events,
            provider_retry_count: stats
                .provider_retry_complete
                .then_some(stats.provider_retry_count),
            average_duration_ms: if stats.duration_count == 0 {
                0.0
            } else {
                stats.duration_sum_ms as f64 / stats.duration_count as f64
            },
            provider_latency: {
                let latency = stats.latency.finish();
                (latency.steps_measured > 0).then_some(latency)
            },
        })
        .collect();
    model_rows.sort_by(|a, b| {
        b.total_tokens
            .cmp(&a.total_tokens)
            .then_with(|| a.model.cmp(&b.model))
    });

    let mut channel_rows: Vec<_> = channels
        .into_iter()
        .map(|(key, stats)| AgentAnalyticsSlice {
            key,
            run_count: stats.run_count,
            total_tokens: stats.total_tokens,
            usage_reported_runs: Some(stats.usage_reported_runs),
            retry_events: stats.retry_events,
            provider_retry_count: stats
                .provider_retry_complete
                .then_some(stats.provider_retry_count),
        })
        .collect();
    channel_rows.sort_by(|a, b| {
        b.run_count
            .cmp(&a.run_count)
            .then_with(|| a.key.cmp(&b.key))
    });

    let mut event_rows: Vec<_> = events
        .into_iter()
        .map(|(name, (count, run_ids))| AgentAnalyticsEventRow {
            name,
            count,
            run_count: run_ids.len(),
        })
        .collect();
    event_rows.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.name.cmp(&b.name)));

    durations.sort_unstable();
    let p95_duration_ms = durations
        .get((durations.len() * 95).div_ceil(100).saturating_sub(1))
        .copied()
        .unwrap_or(0) as f64;

    AgentAnalytics {
        run_count: runs.len(),
        successful_runs,
        failed_runs,
        cancelled_runs,
        active_runs,
        total_prompt_tokens,
        total_completion_tokens,
        total_tokens,
        total_tool_calls,
        retry_events,
        recovery_events,
        reported_reasoning_tokens,
        reported_reasoning_complete_runs,
        estimated_reasoning_tokens,
        usage_reported_runs: Some(usage_reported_runs),
        provider_retry_count,
        provider_retry_complete_runs,
        average_duration_ms: if durations.is_empty() {
            0.0
        } else {
            durations.iter().sum::<i64>() as f64 / durations.len() as f64
        },
        p95_duration_ms,
        provider_latency: latency.finish(),
        models: model_rows,
        channels: channel_rows,
        events: event_rows,
        recent_runs,
    }
}

/// The benchmark-results bundle the CLI's `oxagent benchmark results` renders:
/// the recovered run window, the matching benchmark definitions (so the
/// renderer can show human names), and the per-benchmark model comparison the
/// grouped scorecard charts. Returning all three together means the CLI does
/// one service round-trip instead of three ad-hoc `Memory` calls.
pub struct BenchmarkResults {
    pub runs: Vec<BenchmarkRun>,
    pub benchmarks: Vec<BenchmarkDefinition>,
    pub comparisons: Vec<ModelComparison>,
    /// The set of benchmark_ids that have at least one run, anywhere in the
    /// table (not just the windowed `runs` query). This is the exact, window-
    /// independent basis for the UI's "locked" state: a definition is immutable
    /// once it has any run. Computing it server-side means the lock can't be
    /// fooled by a run that fell outside the loaded window.
    pub has_runs: std::collections::HashSet<String>,
}

/// Recover abandoned runs, then load the results bundle (definitions + runs +
/// model comparisons) the CLI scorecard renders.
pub(crate) async fn benchmark_results(
    memory: &Arc<Store>,
    query: BenchmarkRunQuery,
) -> Result<BenchmarkResults> {
    let runs = list_runs_with_recovery(memory, query).await?;
    let benchmarks = memory.list_benchmarks().await?;
    let has_runs = memory.benchmark_ids_with_runs().await?;
    let comparisons = model_comparisons(&runs, |id| {
        benchmarks
            .iter()
            .find(|b| b.benchmark_id == id)
            .map(|b| b.name.as_str())
    });
    Ok(BenchmarkResults {
        runs,
        benchmarks,
        comparisons,
        has_runs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, Utc};
    use memory::AgentRunEventRecord;

    fn run(
        id: &str,
        status: &str,
        model: &str,
        agent: &str,
        started_at: chrono::DateTime<Utc>,
        finished_at: Option<chrono::DateTime<Utc>>,
    ) -> AgentRunRecord {
        AgentRunRecord {
            final_message_id: None,
            harness_snapshot_id: None,
            thinking_style: None,
            reasoning_effort: None,
            run_id: id.to_string(),
            session_id: format!("session-{id}"),
            channel: "chat".to_string(),
            user_id: None,
            model: model.to_string(),
            thread_id: format!("thread-{id}"),
            route_mode: Some("chat".to_string()),
            requested_agent: Some(agent.to_string()),
            selected_agent: Some(agent.to_string()),
            status: status.to_string(),
            started_at,
            finished_at,
            final_response: None,
            final_reasoning: None,
            error: None,
            total_tool_calls: 2,
            steps: Vec::new(),
            events: vec![AgentRunEventRecord {
                event_id: format!("event-{id}"),
                run_id: id.to_string(),
                session_id: format!("session-{id}"),
                name: "oxloop.empty_response.retry".to_string(),
                iteration: Some(1),
                message: "retry".to_string(),
                payload: serde_json::json!({}),
                created_at: started_at,
            }],
            command_approvals: Vec::new(),
            prompt_tokens: 10,
            completion_tokens: 20,
            total_tokens: 30,
            reported_reasoning_tokens: 0,
            reasoning_tokens_complete: false,
            estimated_reasoning_tokens: 0,
            usage_source: "provider_reported".to_string(),
            provider_attempts: None,
            provider_retry_count: None,
            provider_attempts_complete: false,
            cached_input_tokens: 0,
            cache_write_tokens: 0,
            cache_miss_tokens: 0,
            cache_breakdown_calls: 0,

            prompt_section_sizes: Vec::new(),
            tool_surface_bytes: None,
        }
    }

    /// Derive the grouped per-run name counts the store now returns
    /// (`read_agent_event_name_counts_for_runs`) from records with their
    /// events embedded — the aggregate's input contract, unchanged in
    /// behavior, only in where the counts come from.
    fn counts_from_records(runs: &[AgentRunRecord]) -> HashMap<String, Vec<(String, i64)>> {
        let mut grouped: HashMap<String, Vec<(String, i64)>> = HashMap::new();
        for run in runs {
            let mut counts: HashMap<String, i64> = HashMap::new();
            for event in &run.events {
                *counts.entry(event.name.clone()).or_insert(0) += 1;
            }
            grouped.insert(run.run_id.clone(), counts.into_iter().collect());
        }
        grouped
    }

    #[test]
    fn interactive_analytics_reconciles_runs_tokens_and_durable_events() {
        let start = Utc::now();
        let mut completed = run(
            "one",
            "completed",
            "deepseek/deepseek-v4-flash-0731",
            "or_small_grug",
            start,
            Some(start + Duration::seconds(1)),
        );
        completed.channel = "consult".to_string();
        completed.provider_attempts = Some(2);
        completed.provider_retry_count = Some(1);
        completed.provider_attempts_complete = true;
        completed.events.push(AgentRunEventRecord {
            event_id: "recovery-one".to_string(),
            run_id: "one".to_string(),
            session_id: "session-one".to_string(),
            name: "oxloop.recovery".to_string(),
            iteration: Some(1),
            message: "recovery".to_string(),
            payload: serde_json::json!({}),
            created_at: start,
        });
        let failed = run(
            "two",
            "failed",
            "deepseek/deepseek-v4-flash-0731",
            "or_small_grug",
            start + Duration::seconds(2),
            Some(start + Duration::seconds(4)),
        );
        let active = run(
            "three",
            "running",
            "glm-5.2-start",
            "glm_5_2",
            start + Duration::seconds(5),
            None,
        );
        let cancelled = run(
            "four",
            "cancelled",
            "glm-5.2-start",
            "glm_5_2",
            start + Duration::seconds(6),
            Some(start + Duration::seconds(7)),
        );
        let interrupted = run(
            "five",
            "interrupted",
            "glm-5.2-start",
            "glm_5_2",
            start + Duration::seconds(8),
            Some(start + Duration::seconds(9)),
        );
        let timed_out = run(
            "six",
            "timed_out",
            "deepseek/deepseek-v4-flash-0731",
            "or_small_grug",
            start + Duration::seconds(10),
            Some(start + Duration::seconds(12)),
        );

        let records = vec![completed, failed, active, cancelled, interrupted, timed_out];
        let analytics = aggregate_agent_analytics(
            &records,
            &counts_from_records(&records),
            &HashMap::new(),
            &HashMap::new(),
        );
        assert_eq!(analytics.run_count, 6);
        assert_eq!(analytics.successful_runs, 1);
        // A timed-out run IS a failure; cancelled + interrupted are not.
        assert_eq!(analytics.failed_runs, 2);
        assert_eq!(analytics.cancelled_runs, 2);
        assert_eq!(analytics.active_runs, 1);
        assert_eq!(analytics.total_tokens, 180);
        assert_eq!(analytics.total_tool_calls, 12);
        assert_eq!(analytics.retry_events, 6);
        assert_eq!(analytics.recovery_events, 1);
        assert_eq!(analytics.provider_retry_count, 1);
        assert_eq!(analytics.provider_retry_complete_runs, 1);
        assert_eq!(analytics.channels[0].key, "chat");
        assert_eq!(analytics.events[0].name, "oxloop.empty_response.retry");
        assert_eq!(analytics.models.len(), 2);
        // The per-model Pass/fail bucket keeps cancelled/interrupted apart:
        // the glm model had 1 cancelled + 1 interrupted + 1 active, no
        // failures; the deepseek model had 1 completed + 1 failed + 1 timed
        // out (the timeout stays a failure).
        let glm = analytics
            .models
            .iter()
            .find(|row| row.model == "glm-5.2-start")
            .expect("glm row");
        assert_eq!(glm.successful_runs, 0);
        assert_eq!(glm.failed_runs, 0);
        assert_eq!(glm.cancelled_runs, 2);
        // The in-flight run gets a bucket of its own, so the row's counts add
        // up to the runs the row counts.
        assert_eq!(glm.active_runs, 1);
        assert_eq!(glm.run_count, 3);
        assert_eq!(
            glm.successful_runs + glm.failed_runs + glm.cancelled_runs + glm.active_runs,
            glm.run_count
        );
        let ds = analytics
            .models
            .iter()
            .find(|row| row.model == "deepseek/deepseek-v4-flash-0731")
            .expect("deepseek row");
        assert_eq!(ds.successful_runs, 1);
        assert_eq!(ds.failed_runs, 2);
        assert_eq!(ds.cancelled_runs, 0);
        assert_eq!(ds.active_runs, 0);
        assert_eq!(ds.run_count, 3);
        assert_eq!(
            ds.successful_runs + ds.failed_runs + ds.cancelled_runs + ds.active_runs,
            ds.run_count
        );
        assert_eq!(analytics.recent_runs[0].run_id, "one");
        assert_eq!(analytics.p95_duration_ms, 2000.0);
        // No titles supplied → rows ship ids only, never a fabricated name.
        assert_eq!(analytics.recent_runs[0].session_id, "session-one");
        assert_eq!(analytics.recent_runs[0].session_title, None);
    }

    #[test]
    fn recent_run_rows_carry_session_ids_and_resolved_thread_titles() {
        let start = Utc::now();
        let titled = run("one", "completed", "m", "a", start, Some(start));
        let untitled = run("two", "completed", "m", "a", start, Some(start));
        // A blank title is not a name — it must resolve to None, not " ".
        let blank = run("three", "completed", "m", "a", start, Some(start));
        let titles = HashMap::from([
            (
                "session-one".to_string(),
                Some("Fix the flaky gateway test".to_string()),
            ),
            ("session-three".to_string(), Some("   ".to_string())),
        ]);
        let records = vec![titled, untitled, blank];
        let analytics = aggregate_agent_analytics(
            &records,
            &counts_from_records(&records),
            &HashMap::new(),
            &titles,
        );
        let by_run = |run_id: &str| {
            analytics
                .recent_runs
                .iter()
                .find(|row| row.run_id == run_id)
                .expect("recent row")
        };
        assert_eq!(
            by_run("one").session_title.as_deref(),
            Some("Fix the flaky gateway test")
        );
        assert_eq!(by_run("two").session_title, None);
        assert_eq!(by_run("three").session_title, None);
    }

    #[test]
    fn a_run_row_carries_the_runtime_own_failure_classification() {
        let start = Utc::now();
        // "llm_error" is a run the agent lost: the aggregate counts it as a
        // failure, so the run row has to say the same thing.
        let lost = run("one", "llm_error", "m", "a", start, Some(start));
        // An operator's own stop is terminal but not a failure.
        let stopped = run("two", "cancelled", "m", "a", start, Some(start));
        // A run still in flight has no outcome yet.
        let in_flight = run("three", "running", "m", "a", start, None);
        let records = vec![lost, stopped, in_flight];
        let analytics = aggregate_agent_analytics(
            &records,
            &counts_from_records(&records),
            &HashMap::new(),
            &HashMap::new(),
        );
        assert_eq!(analytics.failed_runs, 1);
        let by_run = |run_id: &str| {
            analytics
                .recent_runs
                .iter()
                .find(|row| row.run_id == run_id)
                .expect("recent row")
        };
        assert!(by_run("one").failed);
        assert!(!by_run("two").failed);
        assert!(!by_run("three").failed);
    }

    fn timing(
        run_id: &str,
        first_token_ms: Option<u64>,
        stream_open_ms: Option<u64>,
        stream_decode_ms: Option<u64>,
        completion_tokens: usize,
    ) -> AgentStepStreamTiming {
        AgentStepStreamTiming {
            run_id: run_id.to_string(),
            stream_open_ms,
            first_token_ms,
            stream_decode_ms,
            reasoning_decode_ms: None,
            content_decode_ms: None,
            completion_tokens,
            reasoning_tokens: 0,
            usage_source: "provider_reported".to_string(),
        }
    }

    /// The same step, with the usage provenance spelled out: a step whose
    /// provider never sent the terminal usage chunk carries a zero token
    /// count, and its window cannot join a rate's denominator.
    fn timing_without_usage(
        run_id: &str,
        stream_decode_ms: Option<u64>,
        completion_tokens: usize,
    ) -> AgentStepStreamTiming {
        let mut step = timing(run_id, None, None, stream_decode_ms, completion_tokens);
        step.usage_source = "unknown".to_string();
        step
    }

    /// A step whose usage was never counted leaves the rate's cohort whole —
    /// the window with the tokens — and the count of them is the absence the
    /// surface names.
    #[test]
    fn an_uncounted_step_leaves_the_decode_cohort() {
        let mut accumulator = LatencyAccumulator::default();
        accumulator.observe(&timing("one", None, None, Some(1_000), 100));
        accumulator.observe(&timing_without_usage("one", Some(10_000), 0));
        let stats = accumulator.finish();
        // The counted step's window and tokens only.
        assert_eq!(stats.decode_steps, 1);
        assert_eq!(stats.decode_tokens_per_second, Some(100.0));
        // The uncounted step is counted as its own absence.
        assert_eq!(stats.usage_less_steps, 1);
    }

    #[test]
    fn provider_latency_distributions_are_coverage_gated_per_scope() {
        let start = Utc::now();
        let measured = run(
            "one",
            "completed",
            "glm-5.2-start",
            "glm_5_2",
            start,
            Some(start + Duration::seconds(1)),
        );
        let unmeasured = run(
            "two",
            "completed",
            "deepseek/deepseek-v4-flash-0731",
            "or_small_grug",
            start,
            Some(start + Duration::seconds(1)),
        );
        let records = vec![measured, unmeasured];
        let step_timings = HashMap::from([
            (
                "one".to_string(),
                vec![
                    timing("one", Some(100), Some(40), Some(1000), 150),
                    timing("one", Some(300), Some(60), Some(1000), 250),
                    // Whole-turn response: no streaming measurement at all —
                    // it must widen `steps` coverage, never count as 0 ms.
                    timing("one", None, None, None, 0),
                ],
            ),
            // "two" carries no timing rows at all.
        ]);

        let analytics = aggregate_agent_analytics(
            &records,
            &counts_from_records(&records),
            &step_timings,
            &HashMap::new(),
        );

        let overall = &analytics.provider_latency;
        assert_eq!(overall.steps, 3);
        assert_eq!(overall.steps_measured, 2);
        assert_eq!(overall.first_token_avg_ms, 200.0);
        assert_eq!(overall.first_token_p50_ms, 100.0);
        assert_eq!(overall.first_token_p95_ms, 300.0);
        assert_eq!(overall.first_token_max_ms, 300.0);
        assert_eq!(overall.stream_open_avg_ms, 50.0);
        assert_eq!(overall.stream_open_p95_ms, 60.0);
        // 400 completion tokens over 2 × 1000 ms of measured decode.
        assert_eq!(overall.decode_tokens_per_second, Some(200.0));
        assert_eq!(overall.decode_steps, 2);

        let glm = analytics
            .models
            .iter()
            .find(|row| row.model == "glm-5.2-start")
            .expect("glm row");
        let glm_latency = glm.provider_latency.as_ref().expect("glm latency");
        assert_eq!(glm_latency.steps, 3);
        assert_eq!(glm_latency.steps_measured, 2);
        // A model with no measured step ships `None` — "n/a", never zeros.
        let ds = analytics
            .models
            .iter()
            .find(|row| row.model == "deepseek/deepseek-v4-flash-0731")
            .expect("deepseek row");
        assert_eq!(ds.provider_latency, None);
    }

    #[test]
    fn analytics_without_step_timings_reports_unmeasured_latency() {
        let start = Utc::now();
        let records = vec![run(
            "one",
            "completed",
            "m",
            "a",
            start,
            Some(start + Duration::seconds(1)),
        )];
        let analytics = aggregate_agent_analytics(
            &records,
            &counts_from_records(&records),
            &HashMap::new(),
            &HashMap::new(),
        );
        assert_eq!(analytics.provider_latency.steps, 0);
        assert_eq!(analytics.provider_latency.steps_measured, 0);
        assert_eq!(analytics.provider_latency.first_token_p95_ms, 0.0);
        // No step measured a decode window: the rate is ABSENT, not a
        // measured zero.
        assert_eq!(analytics.provider_latency.decode_tokens_per_second, None);
        assert_eq!(analytics.models[0].provider_latency, None);
    }

    /// The token totals sum the window's runs, and a run whose provider never
    /// reported usage contributes a zero, not a measurement. The aggregate
    /// carries how many runs reported, so a surface can name the coverage
    /// instead of presenting a partial bill as whole.
    #[test]
    fn usage_coverage_counts_the_runs_that_reported() {
        let now = Utc::now();
        let mut reported = run("reported", "completed", "m", "a", now, Some(now));
        reported.usage_source = "provider_reported".to_string();
        let mut unreported = run("unreported", "completed", "m", "a", now, Some(now));
        unreported.usage_source = "unknown".to_string();
        let mut components = run("components", "completed", "other", "a", now, Some(now));
        components.usage_source = "provider_components".to_string();
        let records = vec![reported, unreported, components];
        let analytics = aggregate_agent_analytics(
            &records,
            &counts_from_records(&records),
            &HashMap::new(),
            &HashMap::new(),
        );
        assert_eq!(analytics.run_count, 3);
        // Two of the three runs reported their usage; the third contributes a
        // zero, not a measurement.
        assert_eq!(analytics.usage_reported_runs, Some(2));
        let model = analytics
            .models
            .iter()
            .find(|row| row.model == "m")
            .expect("the model's row");
        assert_eq!(model.run_count, 2);
        assert_eq!(model.usage_reported_runs, Some(1));
        // The channel row carries the same coverage: two of the window's
        // three runs reported their usage, the third contributes a zero.
        let channel = analytics
            .channels
            .iter()
            .find(|row| row.key == "chat")
            .expect("the chat row");
        assert_eq!(channel.run_count, 3);
        assert_eq!(channel.usage_reported_runs, Some(2));
    }

    /// The reported-reasoning total covers only the runs whose provider
    /// reported a complete reasoning count. The per-model row carries that
    /// count, so a surface can name the size of the gap instead of writing
    /// "(partial)".
    #[test]
    fn per_model_reasoning_coverage_counts_the_complete_runs() {
        let now = Utc::now();
        let mut complete = run("complete", "completed", "m", "a", now, Some(now));
        complete.reasoning_tokens_complete = true;
        complete.reported_reasoning_tokens = 120;
        let mut partial = run("partial", "completed", "m", "a", now, Some(now));
        partial.reasoning_tokens_complete = false;
        partial.reported_reasoning_tokens = 40;
        let records = vec![complete, partial];
        let analytics = aggregate_agent_analytics(
            &records,
            &counts_from_records(&records),
            &HashMap::new(),
            &HashMap::new(),
        );
        let model = analytics
            .models
            .iter()
            .find(|row| row.model == "m")
            .expect("the model's row");
        assert_eq!(model.run_count, 2);
        // One of the two runs reported a complete reasoning count, so the
        // row's total covers half of the model's reasoning.
        assert_eq!(model.reasoning_complete_runs, Some(1));
        assert!(!model.reasoning_tokens_complete);
        // The aggregate names the same cohort.
        assert_eq!(analytics.reported_reasoning_complete_runs, 1);
    }
}
