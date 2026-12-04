//! `benchmark_query` — the tool an agent calls to answer data questions by
//! pivoting the benchmark DB.
//!
//! The tool reads `ctx.benchmark_broker` and returns a clear error when it is
//! `None` (the operator disabled `[benchmark_query]`, or no store is wired).
//! The model supplies a dimension to group by, a metric to measure, and
//! optional filters; the broker does the recover→list→pivot work and returns
//! grouped rows. The tool result is the serialized [`BenchmarkPivotResponse`]
//! plus a terse human-readable summary so a weak model can read the answer
//! without parsing JSON.

use async_trait::async_trait;
use serde::Deserialize;
use shared::api::{
    BenchmarkCellMismatch, BenchmarkPivotQuery, BenchmarkPivotResponse, BenchmarkRuleFailure,
    BenchmarkTaskCost, PIVOT_DIMENSIONS, PIVOT_METRICS,
};
use shared::error::{Error, Result};
use shared::types::ToolResult;
use tools::{Tool, ToolContext, ToolSchema};

/// Argument payload. The model fills this per the schema; we deserialize it
/// back out. The dimension/metric strings are validated by the pure
/// `benchmarks::pivot` (and mirrored in the schema's enum description), so an
/// invalid value surfaces as a clear `Gateway` error naming the accepted set.
/// Omitting both selects report mode (the full analytics bundle).
#[derive(Debug, Deserialize)]
struct BenchmarkQueryArgs {
    /// Dimension to group task runs by. One of: model, agent, provider,
    /// status, failure_category, task, benchmark, started_at_day.
    #[serde(default)]
    group_by: Option<String>,
    /// Metric to reduce each group to. One of: pass_rate, avg_score,
    /// total_tokens, avg_tokens, avg_duration_ms, tool_calls, task_count,
    /// failure_count.
    #[serde(default)]
    metric: Option<String>,
    #[serde(default)]
    benchmark_id: Option<String>,
    #[serde(default)]
    target_agent: Option<String>,
    #[serde(default)]
    status: Option<String>,
    /// In-process filter on the task run's model column.
    #[serde(default)]
    model: Option<String>,
    /// In-process filter on the task run's provider_type column.
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

/// `benchmark_query` — query benchmark run analytics. With `group_by` +
/// `metric`, pivot task runs into grouped rows with counts (and, for
/// pass_rate, a 95% confidence interval). With both omitted, return the full
/// report: leaderboard, trend, failure breakdown, tokens, and per-benchmark
/// model comparisons. Use this to answer data questions ("which model passes
/// most?", "where do failures concentrate?", "give me the state of
/// benchmarking here") from real run data instead of guessing.
#[derive(Debug, Default)]
pub struct BenchmarkQueryTool;

#[async_trait]
impl Tool for BenchmarkQueryTool {
    fn name(&self) -> &str {
        "benchmark_query"
    }

    fn concurrency(&self) -> tools::ToolConcurrency {
        tools::ToolConcurrency::Parallel
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            include_str!("../../../prompts/benchmark-query-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "group_by": {
                        "type": "string",
                        "enum": PIVOT_DIMENSIONS,
                        "description": "Dimension to group task runs by. Omit both group_by and metric for the full report (leaderboard, trend, failures, tokens, model comparisons)."
                    },
                    "metric": {
                        "type": "string",
                        "enum": PIVOT_METRICS,
                        "description": "Metric to reduce each group to. Omit both group_by and metric for the full report."
                    },
                    "benchmark_id": {
                        "type": "string",
                        "description": "Optional: restrict to one benchmark id."
                    },
                    "target_agent": {
                        "type": "string",
                        "description": "Optional: restrict to one target agent."
                    },
                    "status": {
                        "type": "string",
                        "description": "Optional: restrict to one run status (queued/running/complete/partial/failed/cancelled)."
                    },
                    "model": {
                        "type": "string",
                        "description": "Optional: restrict to task runs tagged with this model."
                    },
                    "provider": {
                        "type": "string",
                        "description": "Optional: restrict to task runs from this provider type."
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Optional: max recent runs to consider (default 100, capped at 250)."
                    }
                }
            }),
        )
        .with_short_description("Pivot benchmark run data (read-only analytics).")
    }

    /// Read-only: pivots existing run data, mutates nothing.
    fn is_mutation(&self) -> bool {
        false
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let broker = ctx.benchmark_broker.as_ref().ok_or_else(|| {
            Error::Tool(
                "benchmark_query is not available: this run was not armed with a benchmark query \
                 broker. Either [benchmark_query] is disabled, or no store is configured."
                    .to_string(),
            )
        })?;
        let args: BenchmarkQueryArgs = serde_json::from_value(params)?;

        let query = BenchmarkPivotQuery {
            // Report mode leaves group_by/metric empty — the broker ignores
            // them there and the pure pivot never sees the query.
            group_by: args.group_by.clone().unwrap_or_default(),
            metric: args.metric.clone().unwrap_or_default(),
            benchmark_id: args.benchmark_id,
            target_agent: args.target_agent,
            status: args.status,
            model: args.model,
            provider: args.provider,
            limit: args.limit,
        };
        let (summary, output) = match (args.group_by, args.metric) {
            (Some(_), Some(_)) => {
                let response = broker.pivot(query).await?;
                let summary = summarize(&response);
                let output = serde_json::to_string_pretty(&response)
                    .map_err(|e| Error::Serialization(format!("serialize pivot result: {e}")))?;
                (summary, output)
            }
            (None, None) => {
                let report = broker.report(query).await?;
                let summary = summarize_report(&report);
                let output = serde_json::to_string_pretty(&report)
                    .map_err(|e| Error::Serialization(format!("serialize report: {e}")))?;
                (summary, output)
            }
            _ => {
                return Err(Error::Tool(
                    "Supply both group_by and metric for a pivot, or neither for the full \
                     report."
                        .to_string(),
                ));
            }
        };
        Ok(ToolResult {
            tool_name: self.name().to_string(),
            output: format!("{summary}\n\n```json\n{output}\n```"),
            error: None,
            data: None,
        })
    }
}

/// A terse, model-readable summary of the pivot so a weak model can answer the
/// user's question without parsing the full JSON. Names the dimension, metric,
/// sample size, and the top few groups by value.
fn summarize(response: &BenchmarkPivotResponse) -> String {
    let dim = response.group_by.replace('_', " ");
    let met = response.metric.replace('_', " ");
    let header = format!(
        "Pivot: {} by {} ({} runs, {} task runs)",
        met, dim, response.run_count, response.task_run_count
    );
    if response.rows.is_empty() {
        return format!("{header}\nNo task runs matched this query.");
    }
    let proportion = matches!(response.metric.as_str(), "pass_rate" | "avg_score");
    let fmt = |v: f64| {
        if proportion {
            format!("{}%", (v * 100.0).round() as i64)
        } else if v >= 1000.0 {
            format!("{}", v.round() as i64)
        } else {
            format!("{}", (v * 100.0).round() / 100.0)
        }
    };
    let top = response
        .rows
        .iter()
        .take(8)
        .map(|r| {
            let ci = if proportion && (r.ci_low.is_some() && r.ci_high.is_some()) {
                format!(
                    " [{}%-{}%]",
                    ((r.ci_low.unwrap_or(0.0)) * 100.0).round() as i64,
                    ((r.ci_high.unwrap_or(0.0)) * 100.0).round() as i64
                )
            } else {
                String::new()
            };
            format!("  • {} = {} (n={}){}", r.key, fmt(r.value), r.count, ci)
        })
        .collect::<Vec<_>>()
        .join("\n");
    let more = if response.rows.len() > 8 {
        format!("\n  … and {} more", response.rows.len() - 8)
    } else {
        String::new()
    };
    format!("{header}\n{top}{more}")
}

/// The first few task ids of a list, comma-separated, with a count of the
/// rest — a report line naming every dead task would outgrow the summary.
fn task_list(task_ids: &[String]) -> String {
    const SHOWN: usize = 3;
    let shown = task_ids
        .iter()
        .take(SHOWN)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if task_ids.len() > SHOWN {
        format!("{shown}, +{} more", task_ids.len() - SHOWN)
    } else {
        shown
    }
}

/// The rules that decided the failed cells, most-decided first: the
/// breakdown reads as "what to work on next", so it is capped and the rest
/// counted.
fn rule_list(rules: &[BenchmarkRuleFailure]) -> String {
    const SHOWN: usize = 3;
    let shown = rules
        .iter()
        .take(SHOWN)
        .map(|rule| format!("{} {}", rule.rule, rule.cells))
        .collect::<Vec<_>>()
        .join(", ");
    if rules.len() > SHOWN {
        format!("{shown}, +{} more", rules.len() - SHOWN)
    } else {
        shown
    }
}

/// A count with its noun: "1 cell", "2 cells". The report is read by a
/// person and by a model, and "1 cells" is neither.
fn counted(count: usize, singular: &str, plural: &str) -> String {
    if count == 1 {
        format!("{count} {singular}")
    } else {
        format!("{count} {plural}")
    }
}

/// What each task of a suite cost, dearest first: the tokens it spent, the
/// calls it made, the verdict it reached and the turns it was given. A
/// suite whose pass rate separates nobody is still separated by what it
/// cost to run the models on it — the free-tier ladder's cost column is
/// the signal its saturated pass rate is not.
fn task_cost_list(suite_id: &str, costs: &[BenchmarkTaskCost]) -> String {
    const SHOWN: usize = 3;
    let prefix = format!("{suite_id}:");
    let shown = costs
        .iter()
        .take(SHOWN)
        .map(|cost| {
            let name = cost
                .task_id
                .strip_prefix(prefix.as_str())
                .unwrap_or(&cost.task_id);
            format!(
                "{} {} tokens ({} calls{}{})",
                name,
                compact_tokens(cost.total_tokens),
                cost.tool_calls,
                verdict_suffix(cost),
                turns_suffix(cost),
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    if costs.len() > SHOWN {
        format!("{shown}, +{} more", costs.len() - SHOWN)
    } else {
        shown
    }
}

/// The task's verdict, when the run recorded one: "1/1 passed" over the
/// cells that measured the model. A run whose cells carry no attribution
/// says nothing about the verdict rather than claiming "0/0".
fn verdict_suffix(cost: &BenchmarkTaskCost) -> String {
    if cost.verdict_cells == 0 {
        return String::new();
    }
    format!(", {}/{} passed", cost.passed_cells, cost.verdict_cells)
}

/// The turns a task's deepest cell worked against the budget it was given,
/// when the run recorded both: "9/12 turns". A run that carries no
/// definition snapshot says nothing about its budget rather than guessing.
fn turns_suffix(cost: &BenchmarkTaskCost) -> String {
    match (cost.turns_used, cost.turn_cap) {
        (Some(used), Some(cap)) => format!(", {used}/{cap} turns"),
        _ => String::new(),
    }
}

/// The tasks whose cells ran past their turn budget: the budget decided
/// those cells, so their verdict is the loop's as much as the model's — a
/// verdict without the budget that produced it is half a verdict.
fn cut_short_list(suite_id: &str, costs: &[BenchmarkTaskCost]) -> Option<String> {
    const SHOWN: usize = 3;
    let prefix = format!("{suite_id}:");
    let cut: Vec<&BenchmarkTaskCost> = costs.iter().filter(|cost| cost.cut_short).collect();
    if cut.is_empty() {
        return None;
    }
    let shown = cut
        .iter()
        .take(SHOWN)
        .map(|cost| {
            let name = cost
                .task_id
                .strip_prefix(prefix.as_str())
                .unwrap_or(&cost.task_id);
            match (cost.turns_used, cost.turn_cap) {
                (Some(used), Some(cap)) => format!("{name} {used}/{cap}"),
                _ => name.to_string(),
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    if cut.len() > SHOWN {
        Some(format!("{shown}, +{} more", cut.len() - SHOWN))
    } else {
        Some(shown)
    }
}

/// The cells whose answer did not say what the task wanted, with their
/// reasons, bounded: a report line naming every mismatch would outgrow the
/// summary. The reason carries what the model answered, so the operator
/// learns what came back without opening a receipt.
fn mismatch_list(cells: &[BenchmarkCellMismatch]) -> String {
    const SHOWN: usize = 2;
    let shown = cells
        .iter()
        .take(SHOWN)
        .map(|cell| {
            let name = cell.task_id.rsplit(':').next().unwrap_or(&cell.task_id);
            if cell.detail.is_empty() {
                name.to_string()
            } else {
                format!("{name} ({})", cell.detail)
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    if cells.len() > SHOWN {
        format!("{shown}, +{} more", cells.len() - SHOWN)
    } else {
        shown
    }
}

/// A token count in the report's own scale: "446.1K" reads faster than
/// "446110", and the report is read on a budget.
fn compact_tokens(tokens: u64) -> String {
    if tokens < 1_000 {
        return tokens.to_string();
    }
    if tokens < 1_000_000 {
        return format!("{:.1}K", tokens as f64 / 1_000.0);
    }
    format!("{:.1}M", tokens as f64 / 1_000_000.0)
}

/// The harness's own words, bounded: a reason is read in a line, and the
/// front is the informative end ("pier exited with … ; harness output: …").
fn harness_words(reason: &str) -> String {
    const MAX: usize = 160;
    let collapsed = reason.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= MAX {
        return collapsed;
    }
    let head: String = collapsed.chars().take(MAX).collect();
    format!("{head}…")
}

/// A terse, model-readable summary of the full report: leaderboard top rows
/// with their Wilson CI, failure concentration, trend span, the per-suite
/// calibration view, and per-benchmark model comparisons — enough to answer
/// "how are we doing?" without parsing the JSON.
pub(crate) fn summarize_report(report: &shared::api::BenchmarkReport) -> String {
    let mut lines = vec![format!(
        "Report: {} runs, {} task runs.",
        report.run_count, report.task_run_count
    )];
    if report.run_count == 0 {
        lines.push("No benchmark data matched — run a benchmark first.".to_string());
        return lines.join("\n");
    }
    if !report.leaderboard.is_empty() {
        lines.push("Leaderboard (avg score, pass rate [95% CI], task runs):".to_string());
        for row in report.leaderboard.iter().take(5) {
            lines.push(format!(
                "  • {} = {}% avg, {}% pass [{}%-{}%] (n={})",
                row.model,
                (row.avg_score * 100.0).round() as i64,
                (row.pass_rate * 100.0).round() as i64,
                (row.ci_low * 100.0).round() as i64,
                (row.ci_high * 100.0).round() as i64,
                row.task_count,
            ));
        }
    }
    if !report.failures.is_empty() {
        let failures = report
            .failures
            .iter()
            .take(3)
            .map(|slice| format!("{} ×{}", slice.category, slice.count))
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!("Failures: {failures}."));
    }
    if let (Some(first), Some(last)) = (report.trend.first(), report.trend.last()) {
        lines.push(format!(
            "Trend: {} run(s), {} → {}, latest score {}%.",
            report.trend.len(),
            first.started_at.format("%Y-%m-%d"),
            last.started_at.format("%Y-%m-%d"),
            (last.score * 100.0).round() as i64,
        ));
    }
    if !report.suite_health.is_empty() {
        lines.push(
            "Suite health (band · cells that measured the model / total · pass rate over those cells):"
                .to_string(),
        );
        // The suites that rank nothing come first (the debt), and the
        // suites that measured the model follow — so the bound has to be
        // wide enough to reach them: the operator's own nightly suite reads
        // "saturated" and sat below eight bigger dead zones, out of the
        // report entirely.
        const SUITES_SHOWN: usize = 16;
        for suite in report.suite_health.iter().take(SUITES_SHOWN) {
            let rate = match suite.verdict_pass_rate {
                Some(rate) => format!("{}% over verdicts", (rate * 100.0).round() as i64),
                None => "no model verdict".to_string(),
            };
            let mut line = format!(
                "  • {}: {} — {}/{} measured the model · {}",
                suite.benchmark_id, suite.band, suite.verdict_cells, suite.cells, rate
            );
            // The definition drift: the numbers describe the definition the
            // cells ran against, which is not always the suite the operator
            // has now (a definition is immutable once runs exist) and not
            // always the one the repo ships.
            if let (Some(current), Some(builtin)) = (
                suite.current_definition_version,
                suite.builtin_definition_version,
            ) {
                if current < builtin {
                    line.push_str(&format!(" · stored v{current}, the repo ships v{builtin}"));
                }
            }
            if let (Some(oldest), Some(current)) = (
                suite.oldest_definition_version,
                suite.current_definition_version,
            ) {
                if oldest < current {
                    line.push_str(&format!(
                        " · cells measured v{oldest}, the suite is now v{current}"
                    ));
                }
            }
            if suite.harness_blocked > 0 {
                line.push_str(&format!(" · {} harness-blocked", suite.harness_blocked));
            }
            if suite.timed_out > 0 {
                line.push_str(&format!(" · {} timed out", suite.timed_out));
            }
            if suite.unattributed > 0 {
                line.push_str(&format!(" · {} unattributed", suite.unattributed));
            }
            if !suite.dead_tasks.is_empty() {
                line.push_str(&format!(
                    " · {} dead: {}",
                    suite.dead_tasks.len(),
                    task_list(&suite.dead_tasks)
                ));
            }
            if !suite.saturated_tasks.is_empty() {
                line.push_str(&format!(
                    " · {} saturated: {}",
                    suite.saturated_tasks.len(),
                    task_list(&suite.saturated_tasks)
                ));
            }
            // What each task cost: a suite whose pass rate separates nobody
            // is still separated by what it cost to run the models on it.
            // The ladder's cost column is the signal its saturated pass
            // rate is not, and it belongs in the report the operator reads.
            if !suite.task_costs.is_empty() {
                line.push_str(&format!(
                    " · cost: {}",
                    task_cost_list(&suite.benchmark_id, &suite.task_costs)
                ));
            }
            // The tasks whose cells ran out of budget: the budget decided
            // those cells, so the verdict is the loop's as much as the
            // model's, and a report that names a verdict without it names
            // half the fact.
            if let Some(cut_short) = cut_short_list(&suite.benchmark_id, &suite.task_costs) {
                line.push_str(&format!(" · cut short: {cut_short}"));
            }
            // What the model answered when a cell mismatched: the reason
            // carries the answer's tail, so the operator learns what came
            // back without opening the receipt by hand. A mismatch is the
            // commonest verdict in a benchmark and the least legible.
            if !suite.mismatched_cells.is_empty() {
                line.push_str(&format!(
                    " · mismatched: {}",
                    mismatch_list(&suite.mismatched_cells)
                ));
            }
            // Which rule decided the model's misses: the actionable half of
            // a failure ("it never called the tool"), named instead of
            // buried in a sentence. A window whose rows predate the rule
            // names says so, rather than reading as "no rule failed".
            if !suite.failed_rule_counts.is_empty() {
                line.push_str(&format!(
                    " · missed rules: {}",
                    rule_list(&suite.failed_rule_counts)
                ));
            } else if suite.model_failed_cells > 0 {
                line.push_str(&format!(
                    " · named for 0 of {} failed cells",
                    suite.model_failed_cells
                ));
            }
            // Which failures were the environment's: the cause of each
            // failed tool call, counted. A call the platform refused is
            // not the model's miss, and the count says how much of the
            // window it explains.
            for (cause, phrase) in [
                (
                    benchmarks::tool_failure::CAUSE_ENVIRONMENT_REFUSAL,
                    "the environment refused",
                ),
                (
                    benchmarks::tool_failure::CAUSE_MODEL_ERROR,
                    "the tool would not accept",
                ),
            ] {
                if let Some(count) = suite
                    .tool_failure_causes
                    .iter()
                    .find(|entry| entry.cause == cause)
                {
                    line.push_str(&format!(
                        " · {} {phrase} (in {})",
                        counted(count.calls, "call", "calls"),
                        counted(count.cells, "cell", "cells")
                    ));
                }
            }
            // Why the harness blocked the suite: a count says how many, the
            // harness's own words say why ("docker inspect returned 1": the
            // task's container image is not on this machine).
            // What changed between the stored suite and the repo's
            // built-in: the version note above says they differ, this says
            // how.
            if let Some(difference) = &suite.definition_difference {
                line.push_str(&format!(
                    " · differs: {} task(s) replaced, {} rule(s) changed",
                    difference.removed_tasks.len(),
                    difference.changed_rules.len()
                ));
            }
            if let Some(reason) = &suite.harness_failure_reason {
                line.push_str(&format!(" · harness said: {}", harness_words(reason)));
            }
            lines.push(line);
        }
        if report.suite_health.len() > SUITES_SHOWN {
            lines.push(format!(
                "  · +{} more suite(s) in the window",
                report.suite_health.len() - SUITES_SHOWN
            ));
        }
    }
    if !report.model_comparisons.is_empty() {
        let mut benchmark_ids: Vec<&str> = Vec::new();
        for comparison in &report.model_comparisons {
            if !benchmark_ids.contains(&comparison.benchmark_id.as_str()) {
                benchmark_ids.push(&comparison.benchmark_id);
            }
        }
        let mut comparison_lines = Vec::new();
        for id in benchmark_ids.iter().take(3) {
            let models = report
                .model_comparisons
                .iter()
                .filter(|comparison| comparison.benchmark_id == *id)
                .map(|comparison| {
                    format!(
                        "{} {}% (n={})",
                        comparison.model,
                        (comparison.pass_rate * 100.0).round() as i64,
                        comparison.total
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            comparison_lines.push(format!("  • {id}: {models}"));
        }
        lines.push("Model comparisons by benchmark:".to_string());
        lines.extend(comparison_lines);
    }
    lines.join("\n")
}

/// Factory for the benchmark query tool. The runtime registers this in the
/// immutable generation catalog; the active per-run broker arrives through
/// `RunBindings::benchmark` → `ToolContext::benchmark_broker`. Mirrors
/// `consult::consult_tools()`.
pub fn benchmark_tools() -> Vec<std::sync::Arc<dyn Tool>> {
    vec![std::sync::Arc::new(BenchmarkQueryTool) as std::sync::Arc<dyn Tool>]
}
