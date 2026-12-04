//! Benchmark analytics aggregation.
//!
//! Pure functions that turn a slice of [`BenchmarkRun`] (with task runs eagerly
//! loaded) into the typed aggregates the dashboard and CLI render: score-over-
//! time trend, model leaderboard, failure-category breakdown, token-usage per
//! run, and the per-benchmark model comparison.
//!
//! Lives in `benchmarks` so both the gateway handler and the CLI call the same
//! code. The gateway pulls runs from `Memory` then hands them here; the CLI
//! does the same — no HTTP, no duplication.

use std::collections::{HashMap, HashSet};

use memory::{BenchmarkRun, BenchmarkRunQuery, REVIEW_STATE_PENDING};
use shared::api::{
    AnalyticsFailureSlice, AnalyticsLeaderboardRow, AnalyticsTokenBar, AnalyticsTrendPoint,
    BenchmarkCellMismatch, BenchmarkPivotResponse, BenchmarkRuleFailure, BenchmarkSuiteHealth,
    BenchmarkTaskCost, BenchmarkToolFailureCause, BAND_DEAD_MAX_PASS_RATE,
    BAND_FLOOR_MAX_PASS_RATE, BAND_SATURATED_MIN_PASS_RATE,
};
use shared::error::Result;

use crate::{failure_origin_of, ORIGIN_HARNESS, ORIGIN_MODEL, ORIGIN_TIMEOUT};

/// The full analytics bundle returned by [`aggregate`].
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Analytics {
    /// Score-over-time, terminal runs oldest-first (the chart is a timeline).
    pub trend: Vec<AnalyticsTrendPoint>,
    /// Per-model aggregates sorted by descending avg score.
    pub leaderboard: Vec<AnalyticsLeaderboardRow>,
    /// Failure-category counts sorted by descending count.
    pub failures: Vec<AnalyticsFailureSlice>,
    /// Token usage per run (terminal runs only), most tokens first.
    pub tokens: Vec<AnalyticsTokenBar>,
    /// How many runs fed the aggregates.
    pub run_count: usize,
}

/// One bar in the per-benchmark model comparison: how a single model performed
/// on a single benchmark across every task cell it produced. The CLI scorecard
/// and the desktop Benchmarks tab render from the same definition (parity is
/// enforced by the matching JS helper in `state/benchmarks.js`).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct ModelComparison {
    pub benchmark_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub model: String,
    pub passed: usize,
    /// Task cells this model produced for this benchmark.
    pub total: usize,
    /// `passed / total` in `0.0..=1.0`. Zero when there were no cells.
    pub pass_rate: f64,
}

/// A run status that has reached a final state. Only terminal runs contribute
/// meaningful score/failure/token aggregates; in-flight runs would skew the
/// trend.
pub fn is_terminal(status: &str) -> bool {
    matches!(
        status,
        // Run-level status describes completion, not quality.
        "complete" | "partial" | "failed" | "cancelled"
    )
}

/// Wilson score 95% confidence interval for a binomial proportion.
///
/// More accurate than the normal approximation (`p ± z*sqrt(p(1-p)/n)`) for
/// small samples and near-0/1 proportions. Returns `(0.0, 0.0)` for `n == 0`.
///
/// Used for the leaderboard's per-model pass-rate CI (cross-run aggregation),
/// complementing the per-run bootstrap CI in `update_run_progress`.
fn wilson_ci(passed: usize, total: usize) -> (f64, f64) {
    if total == 0 {
        return (0.0, 0.0);
    }
    let n = total as f64;
    let p = passed as f64 / n;
    let z = 1.96f64; // 95% confidence
    let z2 = z * z;
    let denominator = 1.0 + z2 / n;
    let center = (p + z2 / (2.0 * n)) / denominator;
    let spread = z * (p * (1.0 - p) / n + z2 / (4.0 * n * n)).sqrt() / denominator;
    let lo = (center - spread).max(0.0);
    let hi = (center + spread).min(1.0);
    (lo, hi)
}

/// Aggregate a window of runs into the dashboard bundle. The caller is
/// responsible for fetching, filtering, and limiting the runs (e.g. via
/// `Memory::list_benchmark_runs` with the query fields and a limit).
pub fn aggregate(runs: &[BenchmarkRun]) -> Analytics {
    // Score-over-time: terminal runs, oldest first.
    let mut trend: Vec<AnalyticsTrendPoint> = runs
        .iter()
        .filter(|run| is_terminal(&run.status))
        .map(|run| {
            // Carry the run's own uncertainty forward so the trend can render
            // more than a bare point: the bootstrap CI over task cells and the
            // per-cell sample count, both already written to `metadata` at
            // finalize. `samples` is `Some(1)` for single-execution runs, so a
            // surface can print "n=1, no confidence interval" instead of
            // presenting a CI that per-cell coin flips don't support.
            let ci = run.metadata.get("score_ci").cloned().unwrap_or_default();
            let (ci_low, ci_high) = match (ci.get("low"), ci.get("high")) {
                (Some(lo), Some(hi)) => (lo.as_f64(), hi.as_f64()),
                _ => (None, None),
            };
            let samples = run
                .metadata
                .get("samples")
                .and_then(|v| v.as_u64())
                // Absent metadata means the run executed at the default — a
                // single execution per cell (same fallback as the runner).
                .or(Some(1));
            let definition_version = run.definition_version;
            AnalyticsTrendPoint {
                run_id: run.run_id.clone(),
                benchmark_id: run.benchmark_id.clone(),
                label: run.label.clone(),
                target_agent: run.target_agents.first().cloned().unwrap_or_default(),
                started_at: run.started_at,
                score: run.score,
                ci_low,
                ci_high,
                samples,
                definition_version,
            }
        })
        .collect();
    trend.sort_by_key(|point| point.started_at);

    // Model leaderboard + failure breakdown: aggregated over task runs.
    // Tuple: (task_count, passed, score_sum, token_sum). Distinct run count per
    // model is tracked separately via a set, since a model may appear in many
    // task runs of the same run.
    // Terminal-only, matching the contract at the top of this function: an
    // in-flight run's partial cells (including a resumed run's old cells)
    // would skew the leaderboard and failure-category breakdown while the
    // run is still executing.
    let mut by_model: HashMap<String, (usize, usize, f64, usize)> = HashMap::new();
    let mut failure_counts: HashMap<String, usize> = HashMap::new();
    let mut model_runs: HashMap<String, HashSet<String>> = HashMap::new();
    for run in runs.iter().filter(|run| is_terminal(&run.status)) {
        for task in &run.task_runs {
            if let Some(model) = task.model.as_deref().filter(|m| !m.is_empty()) {
                let entry = by_model.entry(model.to_string()).or_insert((0, 0, 0.0, 0));
                entry.0 += 1; // task_count
                entry.1 += usize::from(task.passed); // passed
                entry.2 += task.score; // score_sum
                entry.3 = entry.3.saturating_add(task.total_tokens); // token_sum
                model_runs
                    .entry(model.to_string())
                    .or_default()
                    .insert(run.run_id.clone());
            }
            if let Some(category) = task.failure_category.as_deref() {
                *failure_counts.entry(category.to_string()).or_insert(0) += 1;
            }
        }
    }
    let mut leaderboard: Vec<AnalyticsLeaderboardRow> = by_model
        .into_iter()
        .map(|(model, (task_count, passed, score_sum, token_sum))| {
            let run_count = model_runs.get(&model).map(|s| s.len()).unwrap_or(0);
            let avg_score = if task_count > 0 {
                score_sum / task_count as f64
            } else {
                0.0
            };
            let pass_rate = if task_count > 0 {
                passed as f64 / task_count as f64
            } else {
                0.0
            };
            let avg_tokens = if task_count > 0 {
                token_sum as f64 / task_count as f64
            } else {
                0.0
            };
            // Wilson score 95% CI for the pass rate. More accurate than the
            // normal approximation for small task counts (common in a 14-task
            // suite). z=1.96 for 95% confidence.
            let (ci_low, ci_high) = wilson_ci(passed, task_count);
            AnalyticsLeaderboardRow {
                model,
                run_count,
                task_count,
                avg_score,
                pass_rate,
                avg_tokens,
                total_tokens: token_sum as u64,
                ci_low,
                ci_high,
            }
        })
        .collect();
    leaderboard.sort_by(|a, b| {
        b.avg_score
            .partial_cmp(&a.avg_score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let mut failures: Vec<AnalyticsFailureSlice> = failure_counts
        .into_iter()
        .map(|(category, count)| AnalyticsFailureSlice { category, count })
        .collect();
    failures.sort_by_key(|slice| std::cmp::Reverse(slice.count));

    // Token usage per run (terminal runs only, most-recent first).
    let mut tokens: Vec<AnalyticsTokenBar> = runs
        .iter()
        .filter(|run| is_terminal(&run.status))
        .map(|run| {
            let (prompt, completion) = run.task_runs.iter().fold((0u64, 0u64), |(p, c), task| {
                (
                    p.saturating_add(task.prompt_tokens as u64),
                    c.saturating_add(task.completion_tokens as u64),
                )
            });
            AnalyticsTokenBar {
                run_id: run.run_id.clone(),
                label: run.label.clone(),
                benchmark_id: run.benchmark_id.clone(),
                prompt_tokens: prompt,
                completion_tokens: completion,
                total_tokens: prompt + completion,
            }
        })
        .collect();
    tokens.sort_by_key(|bar| std::cmp::Reverse(bar.total_tokens));

    Analytics {
        trend,
        leaderboard,
        failures,
        tokens,
        run_count: runs.len(),
    }
}

/// Per-suite calibration view over a window of runs.
///
/// A suite's pass rate blends two different measurements: cells that
/// measured the model and cells the harness never ran. This view keeps them
/// apart — `verdict_cells` measured the model, `harness_blocked` and
/// `timed_out` did not, and `unattributed` cells are rows written before
/// the attribution existed. The band is read from the verdict pass rate: a
/// suite whose cells never reached the model is `unranked`, not `dead` —
/// calling it dead would blame the model for the harness's failure.
/// The turn budgets the run's own definition snapshot recorded: each task's
/// `max_iterations` as this run saw it. A run that carries no snapshot (an
/// older run, or one whose definition was never snapshotted) says nothing
/// about its budget rather than guessing one.
fn snapshot_turn_caps(run: &BenchmarkRun) -> HashMap<String, u32> {
    let mut caps = HashMap::new();
    let Some(tasks) = run
        .metadata
        .get("definition_snapshot")
        .and_then(|snapshot| snapshot.get("tasks"))
        .and_then(|tasks| tasks.as_array())
    else {
        return caps;
    };
    for task in tasks {
        let (Some(task_id), Some(cap)) = (
            task.get("task_id").and_then(|id| id.as_str()),
            task.get("max_iterations").and_then(|cap| cap.as_u64()),
        ) else {
            continue;
        };
        caps.insert(task_id.to_string(), cap.min(u32::MAX as u64) as u32);
    }
    caps
}

pub fn suite_health(runs: &[BenchmarkRun]) -> Vec<BenchmarkSuiteHealth> {
    #[derive(Default)]
    struct Accumulator {
        cells: usize,
        verdict_cells: usize,
        verdict_passed: usize,
        harness_blocked: usize,
        timed_out: usize,
        unattributed: usize,
        passed: usize,
        blank_categories: usize,
        cost_usd: f64,
        oldest_definition_version: Option<i64>,
        /// The cells that measured the model and failed — the denominator
        /// the rule breakdown speaks for.
        model_failed_cells: usize,
        /// Of those, the cells that carry a named rule.
        named_rule_cells: usize,
        /// The harness's own words for the most recent blocked cell, and
        /// the run it happened in.
        harness_failure_reason: Option<String>,
        harness_failure_at: Option<chrono::DateTime<chrono::Utc>>,
        /// How many cells each scoring rule decided.
        rule_counts: HashMap<String, usize>,
        /// How many failed tool calls each cause explains, and how many
        /// failed cells carry that cause.
        cause_calls: HashMap<String, usize>,
        cause_cells: HashMap<String, usize>,
        /// What each task of the suite cost: the cells that ran, their
        /// tokens, their calls and their time.
        task_costs: HashMap<String, BenchmarkTaskCost>,
        /// The cells whose answer did not say what the task wanted, with
        /// the reason — which carries what the model answered.
        mismatched_cells: Vec<BenchmarkCellMismatch>,
    }

    let mut order: Vec<String> = Vec::new();
    let mut suites: HashMap<String, Accumulator> = HashMap::new();
    // The cells that produced a model verdict, per suite: the dead-task
    // view is classified over exactly these, so it and the band read the
    // same cells. A cell the harness blocked is not a verdict, and a legacy
    // row with no attribution is never guessed into the model's column.
    let mut verdict_cells: HashMap<String, Vec<memory::BenchmarkTaskRun>> = HashMap::new();
    for run in runs.iter().filter(|run| is_terminal(&run.status)) {
        let entry = suites.entry(run.benchmark_id.clone()).or_insert_with(|| {
            order.push(run.benchmark_id.clone());
            Accumulator::default()
        });
        // The oldest definition version this suite's cells were measured
        // against: the conservative answer to "are these numbers
        // comparable?".
        if let Some(version) = run.definition_version {
            entry.oldest_definition_version = Some(
                entry
                    .oldest_definition_version
                    .map_or(version, |current: i64| current.min(version)),
            );
        }
        // The turn budgets the run's own definition snapshot recorded: the
        // task's `max_iterations` as this run saw it. A run that carries no
        // snapshot says nothing about its budget rather than guessing one.
        let turn_caps = snapshot_turn_caps(run);
        for cell in &run.task_runs {
            // A cell awaiting a human verdict is not a measurement yet — the
            // run's own score leaves it out of the denominator.
            if cell.review_state.as_deref() == Some(REVIEW_STATE_PENDING) {
                continue;
            }
            entry.cells += 1;
            if cell.passed {
                entry.passed += 1;
            }
            // The causes of the failed tool calls: the cell records the
            // count per cause, and the window sums them, so the operator
            // can see how many of the failures were the environment's and
            // how many were the model's own malformed calls. Only the
            // failed cells speak: a call the model recovered from did not
            // fail anything.
            if !cell.passed {
                if let Some(counts) = cell
                    .scoring_details
                    .get("tool_failure_counts")
                    .and_then(|counts| counts.as_object())
                {
                    for (cause, count) in counts {
                        let calls = count.as_u64().unwrap_or(0) as usize;
                        *entry.cause_calls.entry(cause.clone()).or_insert(0) += calls;
                        *entry.cause_cells.entry(cause.clone()).or_insert(0) += 1;
                    }
                }
            }
            let origin = failure_origin_of(cell);
            match origin {
                ORIGIN_MODEL => {
                    entry.verdict_cells += 1;
                    if cell.passed {
                        entry.verdict_passed += 1;
                    }
                    // Which rule decided the cell: the model's own misses,
                    // named. The harness's failures are not the model's
                    // construct gaps and stay out of the breakdown.
                    if !cell.passed {
                        entry.model_failed_cells += 1;
                        let named = failed_rule_names(cell);
                        if !named.is_empty() {
                            entry.named_rule_cells += 1;
                            for rule in named {
                                *entry.rule_counts.entry(rule).or_insert(0) += 1;
                            }
                        }
                        // The cells whose answer did not say what the task
                        // wanted: the reason carries what the model
                        // answered, so the report can name the cell and
                        // what came back.
                        for (rule, detail) in failed_rule_details(cell) {
                            if !crate::scoring::CONTENT_MISMATCH_RULES.contains(&rule.as_str()) {
                                continue;
                            }
                            entry.mismatched_cells.push(BenchmarkCellMismatch {
                                task_id: cell.task_id.clone(),
                                rule,
                                detail,
                            });
                        }
                    }
                    verdict_cells
                        .entry(run.benchmark_id.clone())
                        .or_default()
                        .push(cell.clone());
                }
                ORIGIN_HARNESS => {
                    entry.harness_blocked += 1;
                    // The harness's own words: the most recent blocked
                    // cell's reason, so the report can say WHY a suite is
                    // blocked and not only how many cells were.
                    let reason = cell.failure_reason.clone().unwrap_or_default();
                    if !reason.trim().is_empty()
                        && entry
                            .harness_failure_at
                            .is_none_or(|at| run.started_at > at)
                    {
                        entry.harness_failure_at = Some(run.started_at);
                        entry.harness_failure_reason = Some(reason);
                    }
                }
                ORIGIN_TIMEOUT => entry.timed_out += 1,
                _ => entry.unattributed += 1,
            }
            if !cell.passed
                && cell
                    .failure_category
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or("")
                    .is_empty()
            {
                entry.blank_categories += 1;
            }
            entry.cost_usd += cell.estimated_cost_usd.unwrap_or(0.0);
            // What this task cost: a suite whose pass rate separates nobody
            // is still separated by what it cost to run the models on it.
            let task_cost = entry
                .task_costs
                .entry(cell.task_id.clone())
                .or_insert_with(|| BenchmarkTaskCost {
                    task_id: cell.task_id.clone(),
                    ..Default::default()
                });
            task_cost.cells += 1;
            task_cost.total_tokens += cell.total_tokens as u64;
            task_cost.tool_calls += cell.tool_call_count.max(0) as u64;
            task_cost.duration_ms += cell.duration_ms.unwrap_or(0).max(0) as u64;
            task_cost.cost_usd += cell.estimated_cost_usd.unwrap_or(0.0);
            // The verdict, and the budget that produced it: a verdict
            // without the turns it was given is half a verdict — the same
            // corpus and the same pattern pass at twelve turns and fail at
            // six. The verdict is the cells that measured the model, so
            // the row says what the suite's verdict-scoped rate says.
            if origin == ORIGIN_MODEL {
                task_cost.verdict_cells += 1;
                if cell.passed {
                    task_cost.passed_cells += 1;
                }
            }
            let cap = turn_caps.get(&cell.task_id).copied();
            if task_cost.turn_cap.is_none() {
                task_cost.turn_cap = cap;
            }
            if let Some(iterations) = cell
                .scoring_details
                .get("workflow")
                .and_then(|workflow| workflow.get("iteration_count"))
                .and_then(|count| count.as_u64())
            {
                // The receipt's counter includes the loop's recovery turn,
                // which the loop makes when a cell runs out of budget: a
                // cell that ran past its cap worked one turn fewer.
                let ran_past_cap = cap.is_some_and(|cap| iterations > cap as u64);
                let worked = if ran_past_cap {
                    iterations - 1
                } else {
                    iterations
                };
                task_cost.turns_used = Some(
                    task_cost
                        .turns_used
                        .unwrap_or_default()
                        .max(worked.min(u32::MAX as u64) as u32),
                );
                if ran_past_cap {
                    task_cost.cut_short = true;
                }
            }
        }
    }

    let mut rows: Vec<BenchmarkSuiteHealth> = order
        .iter()
        .filter_map(|benchmark_id| {
            let acc = suites.get(benchmark_id)?;
            let verdict_pass_rate = if acc.verdict_cells > 0 {
                Some(acc.verdict_passed as f64 / acc.verdict_cells as f64)
            } else {
                None
            };
            // Which tasks earn their slot: the frozen discrimination rule
            // (ceiling / floor / discriminating / insufficient) applied to
            // the cells that produced a model verdict. A task every measured
            // agent failed measures nothing; one every agent passed cannot
            // separate them.
            let classes = crate::discrimination_map(
                verdict_cells
                    .get(benchmark_id)
                    .map(Vec::as_slice)
                    .unwrap_or_default(),
            );
            let mut dead_tasks = Vec::new();
            let mut saturated_tasks = Vec::new();
            let mut discriminating_tasks = 0usize;
            let mut unclassified_tasks = 0usize;
            for task in &classes {
                match task.classification.as_str() {
                    crate::CLASSIFICATION_FLOOR => dead_tasks.push(task.task_id.clone()),
                    crate::CLASSIFICATION_CEILING => saturated_tasks.push(task.task_id.clone()),
                    crate::CLASSIFICATION_DISCRIMINATING => discriminating_tasks += 1,
                    _ => unclassified_tasks += 1,
                }
            }
            let mut failed_rule_counts: Vec<BenchmarkRuleFailure> = acc
                .rule_counts
                .iter()
                .map(|(rule, cells)| BenchmarkRuleFailure {
                    rule: rule.clone(),
                    cells: *cells,
                })
                .collect();
            // The rule that decided the most cells comes first: the
            // breakdown exists to say what to work on next.
            failed_rule_counts
                .sort_by(|a, b| b.cells.cmp(&a.cells).then_with(|| a.rule.cmp(&b.rule)));
            // The causes of the failed tool calls, most calls first: the
            // environment's share is the number the operator is after.
            let mut tool_failure_causes: Vec<BenchmarkToolFailureCause> = acc
                .cause_calls
                .iter()
                .map(|(cause, calls)| BenchmarkToolFailureCause {
                    cause: cause.clone(),
                    calls: *calls,
                    cells: acc.cause_cells.get(cause).copied().unwrap_or(0),
                })
                .collect();
            tool_failure_causes
                .sort_by(|a, b| b.calls.cmp(&a.calls).then_with(|| a.cause.cmp(&b.cause)));
            // The cost column, dearest first: the report reads like the
            // ladder's own table — what each rung cost.
            let mut task_costs: Vec<BenchmarkTaskCost> = acc.task_costs.values().cloned().collect();
            task_costs.sort_by(|a, b| {
                b.total_tokens
                    .cmp(&a.total_tokens)
                    .then_with(|| a.task_id.cmp(&b.task_id))
            });
            Some(BenchmarkSuiteHealth {
                benchmark_id: benchmark_id.clone(),
                cells: acc.cells,
                verdict_cells: acc.verdict_cells,
                harness_blocked: acc.harness_blocked,
                timed_out: acc.timed_out,
                unattributed: acc.unattributed,
                passed: acc.passed,
                pass_rate: if acc.cells > 0 {
                    acc.passed as f64 / acc.cells as f64
                } else {
                    0.0
                },
                verdict_pass_rate,
                band: calibration_band(verdict_pass_rate).to_string(),
                blank_categories: acc.blank_categories,
                cost_usd: acc.cost_usd,
                dead_tasks,
                saturated_tasks,
                discriminating_tasks,
                unclassified_tasks,
                oldest_definition_version: acc.oldest_definition_version,
                current_definition_version: None,
                builtin_definition_version: None,
                failed_rule_counts,
                model_failed_cells: acc.model_failed_cells,
                named_rule_cells: acc.named_rule_cells,
                tool_failure_causes,
                task_costs,
                mismatched_cells: acc.mismatched_cells.clone(),
                harness_failure_reason: acc.harness_failure_reason.clone(),
                // The difference is filled by the surface that holds both
                // definitions (the stored one and the repo's built-in); the
                // aggregator sees only the runs.
                definition_difference: None,
            })
        })
        .collect();
    // The suites that rank nothing come first: a calibration view whose
    // dead zones sit at the bottom is a calibration view nobody reads.
    rows.sort_by(|a, b| {
        band_rank(&a.band)
            .cmp(&band_rank(&b.band))
            .then_with(|| b.cells.cmp(&a.cells))
            .then_with(|| a.benchmark_id.cmp(&b.benchmark_id))
    });
    rows
}

/// The scoring rules that decided a cell's verdict, by name. Empty for a
/// cell written before the rule names were recorded — the instrument never
/// guesses a rule it did not observe fail.
fn failed_rule_names(cell: &memory::BenchmarkTaskRun) -> Vec<String> {
    failed_rule_details(cell)
        .into_iter()
        .map(|(name, _)| name)
        .collect()
}

/// The scoring rules that decided a cell's verdict, with their reasons: the
/// reason says what was wanted and what came back ("the response was
/// missing 'ERR_LINES=37' — and the answer ended with 'ERR_LINES=35'").
fn failed_rule_details(cell: &memory::BenchmarkTaskRun) -> Vec<(String, String)> {
    cell.scoring_details
        .get("failed_rules")
        .and_then(|rules| rules.as_array())
        .map(|rules| {
            rules
                .iter()
                .filter_map(|rule| {
                    let name = rule.get("rule").and_then(|name| name.as_str())?;
                    let detail = rule
                        .get("detail")
                        .and_then(|detail| detail.as_str())
                        .unwrap_or_default();
                    Some((name.to_string(), detail.to_string()))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The band a suite's verdict pass rate lands in.
fn calibration_band(verdict_pass_rate: Option<f64>) -> &'static str {
    let Some(rate) = verdict_pass_rate else {
        return "unranked";
    };
    if rate <= BAND_DEAD_MAX_PASS_RATE {
        "dead"
    } else if rate < BAND_FLOOR_MAX_PASS_RATE {
        "floor"
    } else if rate >= BAND_SATURATED_MIN_PASS_RATE {
        "saturated"
    } else {
        "signal"
    }
}

/// Sort order for the bands: the ones that measure nothing come first.
fn band_rank(band: &str) -> u8 {
    match band {
        "unranked" => 0,
        "dead" => 1,
        "floor" => 2,
        "saturated" => 3,
        _ => 4,
    }
}

/// Group a window of runs by `(benchmark_id, model)` and reduce each group to a
/// pass rate. Unlike [`aggregate`]'s leaderboard (which groups by model across
/// *all* benchmarks), this keeps the benchmark axis so models can be compared
/// within a single suite.
///
/// Sorting is benchmark-first (first-seen order of `benchmark_id` across the
/// runs slice, mirroring how the run list is already ordered server-side) then
/// descending pass rate within a benchmark, so the strongest model tops each
/// chart. Task cells without a non-empty `model` label are skipped — they
/// represent a run that never reported which model it used.
///
/// `benchmark_label` lets the caller supply the human name per benchmark id
/// (e.g. from a `BenchmarkDefinition` lookup); ids with no mapping get `None`
/// and renderers fall back to the id.
pub fn model_comparisons<I, S>(runs: &[BenchmarkRun], benchmark_label: I) -> Vec<ModelComparison>
where
    I: Fn(&str) -> Option<S>,
    S: AsRef<str>,
{
    // Preserve first-seen benchmark order; within a benchmark, accumulate per
    // model into (passed, total). LinkedHashMap semantics via an ordered vec of
    // keys + a HashSet for O(1) membership (instead of a linear scan per run)
    // plus a HashMap for the accumulator.
    let mut benchmark_order: Vec<String> = Vec::new();
    let mut seen_benchmarks: HashSet<String> = HashSet::new();
    let mut by_bench_model: HashMap<(String, String), (usize, usize)> = HashMap::new();
    for run in runs {
        let bench = run.benchmark_id.clone();
        if seen_benchmarks.insert(bench.clone()) {
            benchmark_order.push(bench.clone());
        }
        for task in &run.task_runs {
            if let Some(model) = task.model.as_deref().filter(|m| !m.is_empty()) {
                let entry = by_bench_model
                    .entry((bench.clone(), model.to_string()))
                    .or_insert((0, 0));
                entry.0 += usize::from(task.passed);
                entry.1 += 1;
            }
        }
    }

    let mut out: Vec<ModelComparison> = Vec::new();
    for bench in &benchmark_order {
        // Collect this benchmark's models, then sort by descending pass rate
        // (ties break by model name for a stable order).
        let mut rows: Vec<ModelComparison> = by_bench_model
            .iter()
            .filter_map(|((b, model), (passed, total))| {
                if b != bench {
                    return None;
                }
                let total = *total;
                let passed = *passed;
                let pass_rate = if total > 0 {
                    passed as f64 / total as f64
                } else {
                    0.0
                };
                Some(ModelComparison {
                    benchmark_id: bench.clone(),
                    label: benchmark_label(bench).map(|s| s.as_ref().to_string()),
                    model: model.clone(),
                    passed,
                    total,
                    pass_rate,
                })
            })
            .collect();
        rows.sort_by(|a, b| {
            b.pass_rate
                .partial_cmp(&a.pass_rate)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.model.cmp(&b.model))
        });
        out.append(&mut rows);
    }
    out
}

/// Exploratory pivot: group task runs by a chosen dimension and reduce each
/// group to a chosen metric. This is the exploratory counterpart to
/// [`aggregate`] — where `aggregate` returns four fixed cross-sections (trend,
/// leaderboard, failures, tokens), `pivot` lets the caller pick *any* axis ×
/// metric combination. Both the gateway's `/benchmark-analytics/pivot`
/// endpoint and the chat-side `benchmark_query` tool reduce through this one
/// pure function, so the two surfaces can never drift.
///
/// `benchmark_id` / `target_agent` / `status` are assumed already applied by
/// the SQL-level `list_benchmark_runs` call (the same tuple every list/analytics
/// endpoint uses). This function applies only the two task-run-level filters
/// the SQL can't express — `model` and `provider` (there is no normalized
/// column for either on `benchmark_runs`).
///
/// Returns [`shared::error::Error::Gateway`] for an unknown `group_by` or
/// `metric`, naming the accepted set so the caller (HTTP handler or tool) can
/// surface a clear `400`.
/// Maximum number of runs the list/analytics/pivot surfaces return per page.
/// The store re-clamps to `1..=500` as the hard ceiling. Shared between the
/// REST pivot/list handlers and the chat-side `benchmark_query` tool so the
/// two surfaces return the same window for the same request.
pub const BENCHMARK_RUN_PAGE_MAX: usize = 250;

/// Build the SQL-level [`BenchmarkRunQuery`] from a pivot request, clamping the
/// limit to [`BENCHMARK_RUN_PAGE_MAX`]. Shared by the REST pivot handler
/// (`/api/v1/benchmark-analytics/pivot`) and the chat-side `benchmark_query`
/// tool so the two surfaces cannot drift on the run-query derivation or the
/// limit cap (DUP-004).
///
/// The recover→list preamble (`recover_abandoned_runs` + `list_benchmark_runs`)
/// stays at each call site — `bench_query` can't call `runtime::analytics` (a
/// runtime → bench_query → runtime cycle), and the aggregation is already
/// shared through [`pivot`]. This constructor only owns the query-shape.
pub fn run_query_from_pivot(query: &shared::api::BenchmarkPivotQuery) -> BenchmarkRunQuery {
    BenchmarkRunQuery {
        benchmark_id: query.benchmark_id.clone(),
        target_agent: query.target_agent.clone(),
        status: query.status.clone(),
        limit: query.limit.unwrap_or(100).min(BENCHMARK_RUN_PAGE_MAX),
        offset: 0,
    }
}

pub fn pivot(
    runs: &[BenchmarkRun],
    query: &shared::api::BenchmarkPivotQuery,
) -> Result<BenchmarkPivotResponse> {
    use shared::api::{BenchmarkPivotRow, PIVOT_DIMENSIONS, PIVOT_METRICS};

    if !PIVOT_DIMENSIONS.contains(&query.group_by.as_str()) {
        return Err(shared::error::Error::Gateway(format!(
            "pivot: 'group_by' must be one of {:?}, got {:?}",
            PIVOT_DIMENSIONS, query.group_by
        )));
    }
    if !PIVOT_METRICS.contains(&query.metric.as_str()) {
        return Err(shared::error::Error::Gateway(format!(
            "pivot: 'metric' must be one of {:?}, got {:?}",
            PIVOT_METRICS, query.metric
        )));
    }

    // One accumulator per group key. The fields used depend on the metric, but
    // we keep a single accumulator shape so the reduce + sort stays one path.
    // `(passed, score_sum, token_sum, duration_sum, tool_sum, cost_sum,
    // unpriced, count)` — sums the metric needs; `pass_rate`/`avg_*` derive
    // `passed`/`sum / count`.
    #[derive(Default, Clone, Copy)]
    struct Acc {
        passed: usize,
        score_sum: f64,
        token_sum: u64,
        duration_sum: f64,
        tool_sum: i64,
        cost_sum: f64,
        unpriced: usize,
        count: usize,
    }

    let mut groups: HashMap<String, Acc> = HashMap::new();
    let mut task_run_count = 0usize;

    for run in runs {
        // The benchmark dimension keys off the run, not the task — but we still
        // iterate task runs so every other dimension counts each task once.
        for task in &run.task_runs {
            // In-process model/provider filters (SQL handled the rest).
            if let Some(model) = query.model.as_deref() {
                if task.model.as_deref() != Some(model) {
                    continue;
                }
            }
            if let Some(provider) = query.provider.as_deref() {
                if task.provider_type.as_deref() != Some(provider) {
                    continue;
                }
            }

            let key = match query.group_by.as_str() {
                "model" => task
                    .model
                    .clone()
                    .unwrap_or_else(|| "(unknown)".to_string()),
                "agent" => task.target_agent.clone(),
                "provider" => task
                    .provider_type
                    .clone()
                    .unwrap_or_else(|| "(unknown)".to_string()),
                "status" => task.status.clone(),
                "failure_category" => task
                    .failure_category
                    .clone()
                    .unwrap_or_else(|| "none".to_string()),
                "task" => task.task_id.clone(),
                "benchmark" => run.benchmark_id.clone(),
                // The run's ablation arm. `arm_name` rides the run's metadata
                // (the CLI's `benchmark ablation` stamps it) rather than a
                // typed field, so this reads it the way `load_queued_run` reads
                // `definition_snapshot`. An unlabelled run is its own bucket:
                // folding it into a named arm would attribute a lever effect to
                // a run that never carried that lever.
                "arm" => run
                    .metadata
                    .get("arm_name")
                    .and_then(|value| value.as_str())
                    .unwrap_or("(unlabeled)")
                    .to_string(),
                // UTC calendar day of the run's start. Bucketing at day
                // granularity keeps the row count bounded while exposing the
                // time axis the other dimensions flatten away — this is the
                // arm that makes trend/regression pivots possible.
                "started_at_day" => run.started_at.format("%Y-%m-%d").to_string(),
                // Unreachable: validated above. Reaching here is a logic bug.
                other => {
                    return Err(shared::error::Error::Gateway(format!(
                        "pivot: unhandled group_by {other:?} (accepted set changed without a \
                         matching arm)"
                    )))
                }
            };

            let acc = groups.entry(key).or_default();
            acc.passed += usize::from(task.passed);
            acc.score_sum += task.score;
            acc.token_sum += task.total_tokens as u64;
            acc.duration_sum += task.duration_ms.unwrap_or(0) as f64;
            acc.tool_sum += task.tool_call_count;
            // Frozen cell pricing: a tokened cell without one counts as
            // unpriced — its spend is unknown, not free.
            match task.estimated_cost_usd {
                Some(cost) => acc.cost_sum += cost,
                None if task.total_tokens > 0 => acc.unpriced += 1,
                None => {}
            }
            acc.count += 1;
            task_run_count += 1;
        }
    }

    let metric = query.metric.as_str();
    let mut rows: Vec<BenchmarkPivotRow> = groups
        .into_iter()
        .map(|(key, acc)| {
            let (value, ci_low, ci_high) = match metric {
                "pass_rate" => {
                    let rate = if acc.count > 0 {
                        acc.passed as f64 / acc.count as f64
                    } else {
                        0.0
                    };
                    let (lo, hi) = wilson_ci(acc.passed, acc.count);
                    (rate, Some(lo), Some(hi))
                }
                "avg_score" => (acc.score_sum / acc.count.max(1) as f64, None, None),
                "total_tokens" => (acc.token_sum as f64, None, None),
                "avg_tokens" => (acc.token_sum as f64 / acc.count.max(1) as f64, None, None),
                "avg_duration_ms" => (acc.duration_sum / acc.count.max(1) as f64, None, None),
                "tool_calls" => (acc.tool_sum as f64, None, None),
                "task_count" => (acc.count as f64, None, None),
                // Priced-cell floor; `unpriced` (set below for this metric)
                // discloses the remainder so the sum never reads as complete
                // while a tokened cell carried no frozen price.
                "cost_usd" => (acc.cost_sum, None, None),
                // Tokens per passing task. A group with no passes has no
                // per-pass figure, so `passed.max(1)` charges its whole burn
                // against one: the arm sorts expensive instead of reading as
                // the cheapest thing on the board.
                "tokens_per_pass" => (acc.token_sum as f64 / acc.passed.max(1) as f64, None, None),
                // Tasks that did not pass = count - passed. Saturating so a
                // scoring glitch (more passed than counted) can't go negative.
                "failure_count" => (acc.count.saturating_sub(acc.passed) as f64, None, None),
                // Unreachable: validated above. Reaching here is a logic bug —
                // an error like the group_by arm, never a panic: library code
                // panicking on one request must not take down a worker.
                other => {
                    return Err(shared::error::Error::Gateway(format!(
                        "pivot: unhandled metric {other:?} (accepted set changed without a \
                         matching arm)"
                    )))
                }
            };
            Ok(BenchmarkPivotRow {
                key,
                value,
                count: acc.count,
                ci_low,
                ci_high,
                unpriced: (metric == "cost_usd").then_some(acc.unpriced),
            })
        })
        .collect::<shared::error::Result<Vec<_>>>()?;

    // Descending value; ties break by key for a stable, deterministic order.
    rows.sort_by(|a, b| {
        b.value
            .partial_cmp(&a.value)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.key.cmp(&b.key))
    });

    Ok(BenchmarkPivotResponse {
        group_by: query.group_by.clone(),
        metric: query.metric.clone(),
        rows,
        run_count: runs.len(),
        task_run_count,
    })
}

#[cfg(test)]
mod tests;
