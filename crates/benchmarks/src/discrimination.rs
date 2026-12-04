//! Dead-weight classification of benchmark tasks from stored cell verdicts.
//!
//! The calibration loop's lens-2 instrument: a task is dead
//! weight when its verdict never varies across models — ceiling (every
//! measured agent passes) or floor (every measured agent fails) — and
//! discriminating when it spreads. Classification is a pure function of the
//! recorded per-cell pass flags, so the map is reproducible from any stored
//! measurement. `oxagent benchmark discrimination` is the CLI surface.
//!
//! Harness-signal guard: cells whose failure category is the harness `error`
//! Class (e.g. The prepare-time git fatal that made bracket_
//! validation score floor 0/3 with zero model tokens) are counted separately
//! and surface as a `!` — a floor or ceiling built on harness errors is an
//! artifact signal, not a model signal.

use memory::{BenchmarkTaskRun, FAILURE_CATEGORY_ERROR};

/// Fewer than two agents measured the task — not classifiable yet.
pub const CLASSIFICATION_INSUFFICIENT: &str = "insufficient";
/// Every measured agent passed the task — it cannot separate the models.
pub const CLASSIFICATION_CEILING: &str = "ceiling";
/// Every measured agent failed the task — it measures nothing.
pub const CLASSIFICATION_FLOOR: &str = "floor";
/// The measured agents disagreed on the task — it discriminates.
pub const CLASSIFICATION_DISCRIMINATING: &str = "discriminating";

/// One task's verdict spread across the measured agents.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct TaskDiscrimination {
    pub task_id: String,
    pub cells: usize,
    pub passed: usize,
    pub pass_rate: f64,
    /// Wilson 95% interval over (passed, cells) — `Some` only when the cell
    /// count supports it (≥ 5; the samples-3 protocol yields 9 per task).
    /// `None` for n=1-era rows, where the interval would be uninformative.
    pub pass_rate_ci_95: Option<(f64, f64)>,
    pub agents_measured: usize,
    /// Harness-error cells (failure_category == "error") — a classification
    /// built on these is an artifact signal, not a model signal.
    pub error_cells: usize,
    /// First failure reason seen on a failed cell, preferring model-signal
    /// categories (mismatch/timeout) over harness errors — the "why" behind a
    /// Floor or discriminating verdict at a glance (the
    /// swarm_investigate construct audit was resolvable from exactly this —
    /// "tool 'swarm_spawn' was never called" vs genuine delegation).
    pub first_failure_reason: Option<String>,
    /// "ceiling" | "floor" | "discriminating" | "insufficient"
    pub classification: String,
    /// Agents excluded from this task's measured set because every cell they
    /// recorded anywhere in the input is a harness error — a target whose
    /// provider never answered measures nothing, and counting it as a
    /// "measured agent" let a dead provider manufacture `discriminating`
    /// verdicts (live: two agents passed router_probe and a dead third's
    /// error cell flipped it to 2/3 discriminating, ledger F13). Their cells
    /// still count in `error_cells` for the `!` flag. Omitted from JSON when
    /// empty so existing consumers see no change.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_agents: Vec<String>,
    /// The task_id no longer exists in the current definition — the
    /// measurement predates a definition replacement (e.g. v3's
    /// algorithmic_trace, whose impossible expected output was replaced at
    /// v4) and its floor/ceiling says nothing about the current suite.
    /// Set only by the `*_against` constructors; omitted from JSON when
    /// false so existing consumers see no change.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stale_task: bool,
}

/// Minimum cell count for a meaningful Wilson interval. n=1-era rows (3 cells
/// per task across 3 agents) produce intervals spanning most of [0, 1] — noise
/// dressed as precision; the samples-3 protocol (9 cells) clears the bar.
const MIN_CI_CELLS: usize = 5;

/// Wilson score interval (95%) for a proportion — the same estimator the
/// samples-3 maj@k scoring uses for its bootstrap CIs, closed-form here.
fn wilson_95(passed: usize, cells: usize) -> (f64, f64) {
    let n = cells as f64;
    let p = passed as f64 / n;
    let z = 1.959_964_f64; // 95% two-sided
    let z2 = z * z;
    let center = (p + z2 / (2.0 * n)) / (1.0 + z2 / n);
    let half = z * (((p * (1.0 - p) + z2 / (4.0 * n)) / n).sqrt()) / (1.0 + z2 / n);
    let lo = (center - half).max(0.0);
    let hi = (center + half).min(1.0);
    ((lo * 1000.0).round() / 10.0, (hi * 1000.0).round() / 10.0)
}

/// The CI counts *samples*, not cells: a samples-3 cell carries its three
/// outcomes in `scoring_details.samples.outcomes` (the row-level `passed`
/// flag is the maj@k verdict). n=1-era rows have no samples key — one sample
/// per cell.
fn sample_counts(run: &BenchmarkTaskRun) -> (usize, usize) {
    run.scoring_details
        .get("samples")
        .and_then(|samples| samples.get("outcomes"))
        .and_then(|outcomes| outcomes.as_array())
        .map(|outcomes| {
            let passed = outcomes
                .iter()
                .filter(|outcome| {
                    outcome
                        .get("passed")
                        .and_then(|value| value.as_bool())
                        .unwrap_or(false)
                })
                .count();
            (passed, outcomes.len())
        })
        .unwrap_or((usize::from(run.passed), 1))
}

/// One agent's verdict spread on one task — the per-agent drill-down that
/// surfaces role patterns (GLM-only passes, deepseek-only passes) at a
/// glance instead of requiring per-benchmark cross-referencing.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct AgentDiscrimination {
    pub task_id: String,
    pub agent: String,
    pub cells: usize,
    pub passed: usize,
    pub pass_rate: f64,
    pub pass_rate_ci_95: Option<(f64, f64)>,
    /// See [`TaskDiscrimination::stale_task`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stale_task: bool,
    pub first_failure_reason: Option<String>,
}

/// Per-(task, agent) accumulation row: `(cells, passed, sample_passed,
/// sample_total, first_failure_reason)`. Named so the `BTreeMap` in
/// [`discrimination_by_agent`] stays under clippy's complexity threshold.
type CellCounts = (usize, usize, usize, usize, Option<String>);

/// Per-task accumulation row: `(cells, passed, error_cells, failed_agents,
/// sample_passed, sample_total, first_failure_reason)`. Same naming rationale
/// as [`CellCounts`], for [`discrimination_map`].
type TaskCounts = (
    usize,
    usize,
    usize,
    std::collections::BTreeSet<String>,
    usize,
    usize,
    Option<String>,
);

/// Per-(task, agent) verdict rows.
pub fn discrimination_by_agent(task_runs: &[BenchmarkTaskRun]) -> Vec<AgentDiscrimination> {
    let mut by_cell: std::collections::BTreeMap<(String, String), CellCounts> =
        std::collections::BTreeMap::new();
    for run in task_runs {
        let entry = by_cell
            .entry((run.task_id.clone(), run.target_agent.clone()))
            .or_insert_with(|| (0, 0, 0, 0, None));
        entry.0 += 1;
        if run.passed {
            entry.1 += 1;
        }
        let (sample_passed, sample_total) = sample_counts(run);
        entry.2 += sample_passed;
        entry.3 += sample_total;
        if !run.passed && entry.4.is_none() {
            entry.4 = run.failure_reason.clone();
        }
    }
    by_cell
        .into_iter()
        .map(
            |(
                (task_id, agent),
                (cells, passed, sample_passed, sample_total, first_failure_reason),
            )| {
                let pass_rate = if cells == 0 {
                    0.0
                } else {
                    passed as f64 / cells as f64
                };
                AgentDiscrimination {
                    task_id,
                    agent,
                    cells,
                    passed,
                    pass_rate: (pass_rate * 1000.0).round() / 10.0,
                    pass_rate_ci_95: (sample_total >= MIN_CI_CELLS)
                        .then(|| wilson_95(sample_passed, sample_total)),
                    stale_task: false,
                    first_failure_reason,
                }
            },
        )
        .collect()
}

/// Classify every task represented in `task_runs`, one row per task_id.
///
/// Frozen decision rule:
/// - fewer than 2 distinct agents measured → `insufficient`
/// - pass rate 1.0 → `ceiling`
/// - pass rate 0.0 → `floor`
/// - anything else → `discriminating`
pub fn discrimination_map(task_runs: &[BenchmarkTaskRun]) -> Vec<TaskDiscrimination> {
    // F13 pre-pass: an agent whose every cell is a harness error never
    // actually participated — a dead provider, a prepare failure — so it is
    // not a "measured agent". Wholly-errored agents leave the cells, passes,
    // agent set, and samples of every task they touched; their cells keep
    // feeding `error_cells` (the `!` flag) and never feed failure reasons.
    let mut agent_totals: std::collections::BTreeMap<&str, (usize, usize)> =
        std::collections::BTreeMap::new();
    for run in task_runs {
        let entry = agent_totals
            .entry(run.target_agent.as_str())
            .or_insert((0, 0));
        entry.0 += 1;
        if run.failure_category.as_deref() == Some(FAILURE_CATEGORY_ERROR) {
            entry.1 += 1;
        }
    }
    let dead_agents: std::collections::HashSet<&str> = agent_totals
        .iter()
        .filter(|(_, (total, errors))| total == errors)
        .map(|(agent, _)| *agent)
        .collect();
    let mut by_task: std::collections::BTreeMap<String, TaskCounts> =
        std::collections::BTreeMap::new();
    for run in task_runs {
        let dead = dead_agents.contains(run.target_agent.as_str());
        let entry = by_task
            .entry(run.task_id.clone())
            .or_insert_with(|| (0, 0, 0, std::collections::BTreeSet::new(), 0, 0, None));
        if run.failure_category.as_deref() == Some(FAILURE_CATEGORY_ERROR) {
            entry.2 += 1;
        }
        if dead {
            continue;
        }
        entry.0 += 1;
        if run.passed {
            entry.1 += 1;
        }
        entry.3.insert(run.target_agent.clone());
        // First failure reason: prefer model-signal categories (mismatch,
        // timeout) over harness errors — the "why" behind a floor verdict.
        // Two-pass so an early harness-error cell can't shadow a later model
        // signal: pass 1 records only non-error reasons; pass 2 fills the
        // gaps with any failed cell's reason.
        if !run.passed
            && entry.6.is_none()
            && run.failure_category.as_deref() != Some(FAILURE_CATEGORY_ERROR)
        {
            entry.6 = run.failure_reason.clone();
        }
        // The CI counts *samples*, not cells (see `sample_counts`).
        let (sample_passed, sample_total) = sample_counts(run);
        entry.4 += sample_passed;
        entry.5 += sample_total;
    }
    // Pass 2: fill any task still missing a reason with the first failed
    // cell's reason (harness errors included) — better than no explanation.
    // Dead agents' reasons never fill: "all providers failed" is noise, not
    // the why behind a verdict.
    for run in task_runs {
        if run.passed || dead_agents.contains(run.target_agent.as_str()) {
            continue;
        }
        if let Some(entry) = by_task.get_mut(&run.task_id) {
            if entry.6.is_none() {
                entry.6 = run.failure_reason.clone();
            }
        }
    }
    let mut excluded_by_task: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    for run in task_runs {
        if dead_agents.contains(run.target_agent.as_str()) {
            excluded_by_task
                .entry(run.task_id.clone())
                .or_default()
                .push(run.target_agent.clone());
        }
    }
    for excluded in excluded_by_task.values_mut() {
        excluded.sort();
        excluded.dedup();
    }
    by_task
        .into_iter()
        .map(
            |(
                task_id,
                (
                    cells,
                    passed,
                    error_cells,
                    agents,
                    sample_passed,
                    sample_total,
                    first_failure_reason,
                ),
            )| {
                let pass_rate = if cells == 0 {
                    0.0
                } else {
                    passed as f64 / cells as f64
                };
                let pass_rate_ci_95 =
                    (sample_total >= MIN_CI_CELLS).then(|| wilson_95(sample_passed, sample_total));
                let classification = if agents.len() < 2 {
                    CLASSIFICATION_INSUFFICIENT
                } else if pass_rate == 1.0 {
                    CLASSIFICATION_CEILING
                } else if pass_rate == 0.0 {
                    CLASSIFICATION_FLOOR
                } else {
                    CLASSIFICATION_DISCRIMINATING
                };
                let excluded = excluded_by_task.remove(&task_id).unwrap_or_default();
                TaskDiscrimination {
                    task_id,
                    cells,
                    passed,
                    pass_rate: (pass_rate * 1000.0).round() / 10.0,
                    pass_rate_ci_95,
                    agents_measured: agents.len(),
                    error_cells,
                    first_failure_reason,
                    classification: classification.to_string(),
                    excluded_agents: excluded,
                    stale_task: false,
                }
            },
        )
        .collect()
}

/// [`discrimination_by_agent`] with the current-definition context: a row
/// whose task_id is absent from `current_task_ids` marks `stale_task` — the
/// cells were measured against a definition that has since replaced the
/// task, so the verdict spread describes history, not the current suite.
pub fn discrimination_by_agent_against(
    task_runs: &[BenchmarkTaskRun],
    current_task_ids: &std::collections::HashSet<String>,
) -> Vec<AgentDiscrimination> {
    let mut rows = discrimination_by_agent(task_runs);
    for row in &mut rows {
        row.stale_task = !current_task_ids.contains(&row.task_id);
    }
    rows
}

/// [`discrimination_map`] with the current-definition context — see
/// [`discrimination_by_agent_against`].
pub fn discrimination_map_against(
    task_runs: &[BenchmarkTaskRun],
    current_task_ids: &std::collections::HashSet<String>,
) -> Vec<TaskDiscrimination> {
    let mut rows = discrimination_map(task_runs);
    for row in &mut rows {
        row.stale_task = !current_task_ids.contains(&row.task_id);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn cell(
        task: &str,
        agent: &str,
        passed: bool,
        category: Option<&str>,
    ) -> BenchmarkTaskRun {
        cell_with_samples(task, agent, passed, category, &[])
    }

    /// A samples-k cell: `passed` is the maj@k verdict; `sample_outcomes`
    /// mirrors the `scoring_details.samples.outcomes` shape the runner stamps
    /// for samples > 1.
    fn cell_with_samples(
        task: &str,
        agent: &str,
        passed: bool,
        category: Option<&str>,
        sample_outcomes: &[bool],
    ) -> BenchmarkTaskRun {
        let scoring_details = if sample_outcomes.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::json!({
                "samples": {
                    "count": sample_outcomes.len(),
                    "maj_passed": passed,
                    "outcomes": sample_outcomes.iter().map(|p| serde_json::json!({"passed": p})).collect::<Vec<_>>(),
                }
            })
        };
        BenchmarkTaskRun {
            cached_input_tokens: 0,
            cache_write_tokens: 0,
            cache_miss_tokens: 0,
            cache_breakdown_calls: 0,
            estimated_cost_usd: None,
            pricing_revision: None,

            task_run_id: format!("{task}:{agent}"),
            run_id: "r".to_string(),
            task_id: task.to_string(),
            target_agent: agent.to_string(),
            requested_agent: None,
            selected_agent: None,
            model: None,
            provider_type: None,
            receipt_id: None,
            status: "complete".to_string(),
            passed,
            score: if passed { 1.0 } else { 0.0 },
            duration_ms: Some(1),
            tool_call_count: 0,
            disallowed_tool_attempt_count: 0,
            verification_count: 0,
            verification_failed_count: 0,
            changed_file_count: 0,
            failure_reason: None,
            failure_category: category.map(|c| c.to_string()),
            prompt_tokens: 100,
            completion_tokens: 10,
            total_tokens: 110,
            scoring_details,
            review_state: None,
            review_note: None,
            reviewed_at: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn all_pass_is_ceiling() {
        let runs = vec![
            cell("b:t1", "a1", true, None),
            cell("b:t1", "a2", true, None),
            cell("b:t1", "a3", true, None),
        ];
        let map = discrimination_map(&runs);
        assert_eq!(map.len(), 1);
        assert_eq!(map[0].classification, "ceiling");
        assert_eq!(map[0].pass_rate, 100.0);
        assert_eq!(map[0].agents_measured, 3);
    }

    #[test]
    fn all_fail_is_floor() {
        let runs = vec![
            cell("b:t2", "a1", false, None),
            cell("b:t2", "a2", false, None),
        ];
        let map = discrimination_map(&runs);
        assert_eq!(map[0].classification, "floor");
    }

    #[test]
    fn mixed_verdicts_are_discriminating() {
        let runs = vec![
            cell("b:t3", "a1", true, None),
            cell("b:t3", "a2", false, None),
            cell("b:t3", "a3", false, None),
        ];
        let map = discrimination_map(&runs);
        assert_eq!(map[0].classification, "discriminating");
    }

    #[test]
    fn single_agent_is_insufficient() {
        let runs = vec![cell("b:t4", "a1", true, None)];
        let map = discrimination_map(&runs);
        assert_eq!(map[0].classification, "insufficient");
    }

    #[test]
    fn a_wholly_errored_agent_is_not_a_measured_agent() {
        // The live F13 shape: two agents genuinely passed a task and a dead
        // provider's error cell manufactured a 2/3 "discriminating" verdict.
        // The dead agent measures nothing — the verdict is a ceiling over the
        // agents that actually ran, with the artifact still flagged.
        let runs = vec![
            cell("b:t13", "alpha", true, None),
            cell("b:t13", "beta", true, None),
            cell("b:t13", "gamma", false, Some(FAILURE_CATEGORY_ERROR)),
        ];
        let map = discrimination_map(&runs);
        assert_eq!(map[0].classification, "ceiling");
        assert_eq!(map[0].agents_measured, 2);
        assert_eq!(map[0].cells, 2);
        assert_eq!(map[0].passed, 2);
        assert_eq!(map[0].error_cells, 1, "the artifact still feeds the ! flag");
        assert_eq!(map[0].excluded_agents, vec!["gamma".to_string()]);
    }

    #[test]
    fn dead_agent_reasons_neither_mask_nor_fill_failure_reasons() {
        let mut live = cell("b:t13b", "alpha", false, Some("mismatch"));
        live.failure_reason = Some("response missing 'ROUTING: S, S, B'".to_string());
        let mut dead = cell("b:t13b", "gamma", false, Some(FAILURE_CATEGORY_ERROR));
        dead.failure_reason = Some("Agent error: All configured providers failed".to_string());
        let map = discrimination_map(&[live, dead]);
        assert_eq!(map[0].classification, "insufficient", "one live agent");
        assert_eq!(
            map[0].first_failure_reason.as_deref(),
            Some("response missing 'ROUTING: S, S, B'"),
            "the dead agent's provider noise never becomes the why"
        );
        assert_eq!(map[0].error_cells, 1);
    }

    #[test]
    fn a_mixed_agent_stays_measured() {
        // An agent with some error cells but at least one real cell keeps
        // counting — only wholly-errored agents are excluded (nemotron's
        // enforcement-error cells are model behavior, not a dead provider).
        let runs = vec![
            cell("b:t13c", "alpha", false, Some("mismatch")),
            cell("b:t13c", "beta", false, Some(FAILURE_CATEGORY_ERROR)),
            cell("b:t13c", "beta", true, None),
        ];
        let map = discrimination_map(&runs);
        assert_eq!(map[0].agents_measured, 2);
        assert_eq!(
            map[0].cells, 3,
            "live agents' error cells keep their weight"
        );
        assert_eq!(map[0].excluded_agents, Vec::<String>::new());
    }

    #[test]
    fn excluded_agents_are_omitted_from_json_when_empty() {
        let runs = vec![cell("b:t13d", "alpha", true, None)];
        let json = serde_json::to_value(&discrimination_map(&runs)[0]).unwrap();
        assert!(json.get("excluded_agents").is_none());
    }

    #[test]
    fn harness_error_cells_are_counted() {
        // The artifact shape: every agent's cell is a prepare-time
        // harness error (git fatal, zero model tokens). Since F13, agents
        // with only error cells are excluded from the measured set — so the
        // row reads `insufficient !` (nothing was measured, three artifacts
        // flagged) instead of a `floor !` that implied three agents failed
        // the task. The error-cell count still surfaces the artifact signal.
        let runs = vec![
            cell("b:t5", "a1", false, Some("error")),
            cell("b:t5", "a2", false, Some("error")),
            cell("b:t5", "a3", false, Some("error")),
        ];
        let map = discrimination_map(&runs);
        assert_eq!(map[0].classification, "insufficient");
        assert_eq!(map[0].agents_measured, 0);
        assert_eq!(map[0].error_cells, 3);
        assert_eq!(
            map[0].excluded_agents,
            vec!["a1".to_string(), "a2".to_string(), "a3".to_string()]
        );
    }

    #[test]
    fn multiple_tasks_group_independently() {
        let runs = vec![
            cell("b:ceiling", "a1", true, None),
            cell("b:ceiling", "a2", true, None),
            cell("b:mixed", "a1", true, None),
            cell("b:mixed", "a2", false, None),
        ];
        let map = discrimination_map(&runs);
        assert_eq!(map.len(), 2);
        assert_eq!(map[0].classification, "ceiling");
        assert_eq!(map[1].classification, "discriminating");
    }

    #[test]
    fn wilson_interval_appears_only_with_enough_cells() {
        // n=1-era rows (3 cells) → no CI (uninformative noise); the
        // samples-3 protocol (9 cells) → a Wilson 95% interval.
        let n1: Vec<_> = (0..3)
            .map(|i| cell("b:t6", &format!("a{i}"), true, None))
            .collect();
        let map = discrimination_map(&n1);
        assert_eq!(map[0].cells, 3);
        assert!(map[0].pass_rate_ci_95.is_none());

        let n3: Vec<_> = (0..9)
            .map(|i| cell("b:t7", &format!("a{}", i % 3), i % 3 != 0, None))
            .collect();
        let map = discrimination_map(&n3);
        assert_eq!(map[0].cells, 9);
        assert_eq!(map[0].passed, 6);
        let (lo, hi) = map[0].pass_rate_ci_95.unwrap();
        assert!(
            lo <= map[0].pass_rate && map[0].pass_rate <= hi,
            "{lo} {hi}"
        );
        assert!(lo < hi, "interval should have width for a mixed rate");
    }

    #[test]
    fn wilson_interval_sat_urates_at_zero_and_one() {
        // 9/9 passes → interval includes 100%; 0/9 → includes 0%.
        let all_pass: Vec<_> = (0..9)
            .map(|i| cell("b:t8", &format!("a{}", i % 3), true, None))
            .collect();
        let map = discrimination_map(&all_pass);
        assert_eq!(map[0].pass_rate_ci_95.unwrap().1, 100.0);

        let all_fail: Vec<_> = (0..9)
            .map(|i| cell("b:t9", &format!("a{}", i % 3), false, None))
            .collect();
        let map = discrimination_map(&all_fail);
        assert_eq!(map[0].pass_rate_ci_95.unwrap().0, 0.0);
    }

    #[test]
    fn wilson_interval_counts_samples_not_cells() {
        // Samples-3 protocol shape: 3 cells per task, each carrying 3
        // outcomes (maj@k verdict in `passed`). Sample total = 9 → CI
        // appears; classification stays on the cell-level majority verdicts.
        let runs = vec![
            cell_with_samples("b:s3", "a1", true, None, &[true, true, true]),
            cell_with_samples("b:s3", "a2", false, None, &[true, false, false]),
            cell_with_samples("b:s3", "a3", false, None, &[false, false, false]),
        ];
        let map = discrimination_map(&runs);
        assert_eq!(map[0].cells, 3, "cell count unchanged");
        assert_eq!(map[0].classification, "discriminating");
        let (lo, hi) = map[0].pass_rate_ci_95.unwrap();
        // 4/9 samples passed → Wilson 95% ≈ (18.2%, 73.6%).
        assert!(
            lo > 10.0 && hi < 85.0,
            "interval {lo}-{hi} should sit near 44%"
        );
        assert!(lo <= 44.4 && 44.4 <= hi, "sample rate must sit inside");
    }

    #[test]
    fn first_failure_reason_prefers_model_signals_over_harness_errors() {
        // Shape: a cell failing the expected_tools gate carries a
        // mismatch-category reason; a harness error carries the error
        // category. The surfaced reason must be the model signal, not the
        // harness error — that's what makes construct audits one command.
        let runs = vec![
            cell("b:audit", "a1", true, None),
            cell_with_reason(
                "b:audit",
                "a2",
                false,
                Some("error"),
                Some("Agent error: All configured providers failed"),
            ),
            cell_with_reason(
                "b:audit",
                "a3",
                false,
                Some("mismatch"),
                Some("tool 'swarm_spawn' was never called"),
            ),
        ];
        let map = discrimination_map(&runs);
        assert_eq!(
            map[0].first_failure_reason.as_deref(),
            Some("tool 'swarm_spawn' was never called")
        );
    }

    /// Like `cell`, but with an explicit failure reason.
    fn cell_with_reason(
        task: &str,
        agent: &str,
        passed: bool,
        category: Option<&str>,
        reason: Option<&str>,
    ) -> BenchmarkTaskRun {
        let mut run = cell(task, agent, passed, category);
        run.failure_reason = reason.map(|r| r.to_string());
        run
    }

    #[test]
    fn by_agent_drill_down_groups_per_task_and_agent() {
        // The GLM-only pattern shape: one agent passes a task across cells,
        // another fails it — the drill-down must show both rows.
        let runs = vec![
            cell("b:glm_only", "glm_small", true, None),
            cell("b:glm_only", "glm_small", true, None),
            cell("b:glm_only", "or_small_grug", false, None),
            cell_with_reason(
                "b:glm_only",
                "ds_v4_pro",
                false,
                Some("mismatch"),
                Some("response missing 'ROUTING: S, S, B, B, B'"),
            ),
        ];
        let map = discrimination_by_agent(&runs);
        assert_eq!(map.len(), 3, "one row per (task, agent)");
        let glm = map.iter().find(|row| row.agent == "glm_small").unwrap();
        assert_eq!(glm.pass_rate, 100.0);
        let ds = map.iter().find(|row| row.agent == "ds_v4_pro").unwrap();
        assert_eq!(ds.pass_rate, 0.0);
        assert!(ds.first_failure_reason.is_some());
    }
}

#[cfg(test)]
mod stale_tests {
    use super::tests::cell;
    use super::*;

    /// F8 (audit ledger): the discrimination run reported
    /// `oxmark-14:algorithmic_trace` as a 0/4 floor with no context — but
    /// that task was replaced at v4 (its v3 expected output was structurally
    /// impossible). The floor described history; the lens presented it as
    /// the current suite's dead weight. Rows for task_ids absent from the
    /// current definition must carry the stale mark.
    #[test]
    fn stale_tasks_are_marked_against_the_current_definition() {
        let runs = vec![
            cell("oxmark-14:alive", "a1", true, None),
            cell("oxmark-14:alive", "a2", false, None),
            cell("oxmark-14:algorithmic_trace", "a1", false, None),
            cell("oxmark-14:algorithmic_trace", "a2", false, None),
        ];
        let current: std::collections::HashSet<String> =
            ["oxmark-14:alive".to_string()].into_iter().collect();

        let map = discrimination_map_against(&runs, &current);
        let alive = map
            .iter()
            .find(|row| row.task_id == "oxmark-14:alive")
            .unwrap();
        assert!(!alive.stale_task);
        let ghost = map
            .iter()
            .find(|row| row.task_id == "oxmark-14:algorithmic_trace")
            .unwrap();
        assert!(
            ghost.stale_task,
            "the replaced task must carry the stale mark"
        );
        assert_eq!(
            ghost.classification, "floor",
            "classification itself unchanged"
        );

        let by_agent = discrimination_by_agent_against(&runs, &current);
        assert!(by_agent
            .iter()
            .filter(|row| row.task_id == "oxmark-14:algorithmic_trace")
            .all(|row| row.stale_task));
        assert!(by_agent
            .iter()
            .filter(|row| row.task_id == "oxmark-14:alive")
            .all(|row| !row.stale_task));
    }

    #[test]
    fn stale_flag_is_omitted_from_json_when_false() {
        let runs = vec![
            cell("b:t", "a1", true, None),
            cell("b:t", "a2", false, None),
        ];
        let current: std::collections::HashSet<String> = ["b:t".to_string()].into_iter().collect();
        let map = discrimination_map_against(&runs, &current);
        let json = serde_json::to_value(&map).unwrap();
        assert!(
            json[0].get("stale_task").is_none(),
            "live tasks serialize unchanged"
        );
    }
}
