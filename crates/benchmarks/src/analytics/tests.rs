use super::*;
use chrono::Utc;
use memory::BenchmarkTaskRun;
use shared::api::BenchmarkPivotRow;

fn task_run(model: Option<&str>, passed: bool, score: f64, tokens: usize) -> BenchmarkTaskRun {
    BenchmarkTaskRun {
        cached_input_tokens: 0,
        cache_write_tokens: 0,
        cache_miss_tokens: 0,
        cache_breakdown_calls: 0,
        estimated_cost_usd: None,
        pricing_revision: None,

        task_run_id: "tr".to_string(),
        run_id: "r".to_string(),
        task_id: "t".to_string(),
        target_agent: "auto".to_string(),
        requested_agent: None,
        selected_agent: Some("auto".to_string()),
        model: model.map(str::to_string),
        provider_type: None,
        receipt_id: None,
        status: if passed { "passed" } else { "failed" }.to_string(),
        score,
        passed,
        duration_ms: Some(1000),
        tool_call_count: 0,
        disallowed_tool_attempt_count: 0,
        verification_count: 0,
        verification_failed_count: 0,
        changed_file_count: 0,
        failure_reason: if passed {
            None
        } else {
            Some("nope".to_string())
        },
        failure_category: if passed {
            None
        } else {
            Some("error".to_string())
        },
        prompt_tokens: tokens / 2,
        completion_tokens: tokens / 2,
        total_tokens: tokens,
        scoring_details: serde_json::json!({}),
        review_state: None,
        review_note: None,
        reviewed_at: None,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    }
}

fn run(status: &str, score: f64, tasks: Vec<BenchmarkTaskRun>) -> BenchmarkRun {
    run_for("b", status, score, tasks)
}

fn run_for(
    benchmark_id: &str,
    status: &str,
    score: f64,
    tasks: Vec<BenchmarkTaskRun>,
) -> BenchmarkRun {
    let now = Utc::now();
    BenchmarkRun {
        run_id: format!("r-{}-{}", benchmark_id, score),
        benchmark_id: benchmark_id.to_string(),
        status: status.to_string(),
        target_agents: vec!["auto".to_string()],
        started_at: now,
        finished_at: Some(now),
        score,
        passed: tasks.iter().filter(|t| t.passed).count() as i64,
        failed: tasks.iter().filter(|t| !t.passed).count() as i64,
        metadata: serde_json::json!({}),
        created_at: now,
        updated_at: now,
        label: None,
        definition_version: None,
        task_runs: tasks,
    }
}

#[test]
fn suite_health_names_what_each_task_cost() {
    // A suite whose pass rate separates nobody is still separated by what
    // it cost to run the models on it: the free-tier ladder's cost column
    // is the signal its saturated pass rate is not, so the view carries it.
    let mut dear = task_run(Some("m1"), true, 1.0, 400_000);
    dear.task_id = "b:ledger".to_string();
    dear.tool_call_count = 25;
    let mut cheap = task_run(Some("m1"), true, 1.0, 50_000);
    cheap.task_id = "b:slugify".to_string();
    cheap.tool_call_count = 11;
    let runs = vec![run_for("b", "complete", 1.0, vec![dear, cheap])];

    let suite = &suite_health(&runs)[0];
    assert_eq!(suite.task_costs.len(), 2);
    // Dearest first: the cost column reads like the ladder's own table.
    assert_eq!(suite.task_costs[0].task_id, "b:ledger");
    assert_eq!(suite.task_costs[0].total_tokens, 400_000);
    assert_eq!(suite.task_costs[0].tool_calls, 25);
    assert_eq!(suite.task_costs[0].cells, 1);
    assert_eq!(suite.task_costs[1].task_id, "b:slugify");
    assert_eq!(suite.task_costs[1].total_tokens, 50_000);
    assert_eq!(suite.task_costs[1].tool_calls, 11);
}

#[test]
fn the_cost_column_carries_the_verdict_and_the_budget_that_produced_it() {
    // A verdict without the budget that produced it is half a verdict: the
    // same corpus and the same pattern pass at twelve turns and fail at
    // six. The row carries the verdict (the cells that measured the model,
    // the cells that passed) and the budget (the turns the deepest cell
    // worked against the task's cap, as the run's own definition snapshot
    // recorded it).
    let mut cut_short = task_run(Some("m1"), true, 1.0, 100_000);
    cut_short.task_id = "b:slugify".to_string();
    cut_short.scoring_details =
        serde_json::json!({"failure_origin": "model", "workflow": {"iteration_count": 9}});
    let mut room = task_run(Some("m1"), true, 1.0, 50_000);
    room.task_id = "b:census".to_string();
    room.scoring_details =
        serde_json::json!({"failure_origin": "model", "workflow": {"iteration_count": 9}});
    let mut run = run_for("b", "complete", 1.0, vec![cut_short, room]);
    run.metadata = serde_json::json!({
        "definition_snapshot": {
            "tasks": [
                {"task_id": "b:slugify", "max_iterations": 8},
                {"task_id": "b:census", "max_iterations": 12}
            ]
        }
    });

    let suite = &suite_health(&[run])[0];
    let slugify = suite
        .task_costs
        .iter()
        .find(|cost| cost.task_id == "b:slugify")
        .expect("the row for the cut-short task");
    assert_eq!(slugify.verdict_cells, 1);
    assert_eq!(slugify.passed_cells, 1);
    // Nine iterations against an eight-turn cap: the ninth is the loop's
    // recovery turn, so the cell worked eight turns — its whole budget,
    // and the budget decided the cell.
    assert_eq!(slugify.turns_used, Some(8));
    assert_eq!(slugify.turn_cap, Some(8));
    assert!(slugify.cut_short);
    let census = suite
        .task_costs
        .iter()
        .find(|cost| cost.task_id == "b:census")
        .expect("the row for the task with room to spare");
    assert_eq!(census.turns_used, Some(9));
    assert_eq!(census.turn_cap, Some(12));
    assert!(!census.cut_short);
}

#[test]
fn a_run_without_a_definition_snapshot_says_nothing_about_its_budget() {
    // The budget comes from the run's own snapshot; a run that carries none
    // says nothing rather than guessing a cap.
    let mut cell = task_run(Some("m1"), true, 1.0, 100_000);
    cell.scoring_details =
        serde_json::json!({"failure_origin": "model", "workflow": {"iteration_count": 9}});
    let runs = vec![run_for("b", "complete", 1.0, vec![cell])];

    let suite = &suite_health(&runs)[0];
    let cost = &suite.task_costs[0];
    assert_eq!(cost.turns_used, Some(9));
    assert_eq!(cost.turn_cap, None);
    assert!(!cost.cut_short);
}

#[test]
fn suite_health_adds_the_cells_of_one_task_together() {
    // Two cells of one task (two models, or two samples) are one row in the
    // cost column: the task's cost is what the suite spent on it.
    let mut first = task_run(Some("m1"), true, 1.0, 100);
    first.task_id = "b:rung".to_string();
    let mut second = task_run(Some("m2"), true, 1.0, 300);
    second.task_id = "b:rung".to_string();
    let runs = vec![run_for("b", "complete", 1.0, vec![first, second])];

    let suite = &suite_health(&runs)[0];
    assert_eq!(suite.task_costs.len(), 1);
    assert_eq!(suite.task_costs[0].cells, 2);
    assert_eq!(suite.task_costs[0].total_tokens, 400);
}

#[test]
fn suite_health_names_the_cells_that_mismatched_and_what_came_back() {
    // A mismatch is the commonest verdict in a benchmark and the least
    // legible: "response missing 'ERR_LINES=37'" says what was wanted,
    // and the answer that came back is the other half of the story. The
    // reason carries both, so the report can name the cell and the answer.
    let mut cell = attributed_task_run("model", false);
    cell.task_id = "b:census".to_string();
    cell.scoring_details["failed_rules"] = serde_json::json!([
        {
            "rule": "expected_contains",
            "detail": "response missing 'ERR_LINES=37' (the answer ended with: ERR_LINES=35)"
        }
    ]);
    let runs = vec![run_for("b", "complete", 0.0, vec![cell])];

    let suite = &suite_health(&runs)[0];
    assert_eq!(suite.mismatched_cells.len(), 1);
    assert_eq!(suite.mismatched_cells[0].task_id, "b:census");
    assert_eq!(suite.mismatched_cells[0].rule, "expected_contains");
    assert!(
        suite.mismatched_cells[0].detail.contains("ERR_LINES=35"),
        "the answer comes back with the reason: {:?}",
        suite.mismatched_cells[0].detail
    );
}

#[test]
fn suite_health_does_not_call_a_construct_failure_a_mismatch() {
    // A construct gate that failed is not a mismatch: the model never
    // answered, so there is nothing to quote back.
    let mut cell = attributed_task_run("model", false);
    cell.task_id = "b:rung".to_string();
    cell.scoring_details["failed_rules"] = serde_json::json!([
        {"rule": "expected_tools", "detail": "tool 'grep' was never called"}
    ]);
    let runs = vec![run_for("b", "complete", 0.0, vec![cell])];

    let suite = &suite_health(&runs)[0];
    assert!(suite.mismatched_cells.is_empty());
}

#[test]
fn aggregate_skips_non_terminal_runs_for_trend_and_tokens() {
    let runs = vec![
        run("running", 0.5, vec![task_run(Some("m1"), true, 1.0, 100)]),
        run("complete", 1.0, vec![task_run(Some("m1"), true, 1.0, 200)]),
    ];
    let a = aggregate(&runs);
    assert_eq!(a.trend.len(), 1, "only terminal run in trend");
    assert_eq!(a.tokens.len(), 1, "only terminal run in tokens");
    // Leaderboard and failure breakdown are terminal-only too: an
    // in-flight run's partial cells would skew the aggregates mid-run.
    assert_eq!(a.leaderboard.len(), 1);
    assert_eq!(a.leaderboard[0].task_count, 1);
    assert_eq!(a.leaderboard[0].total_tokens, 200);
}

#[test]
fn trend_points_carry_the_runs_uncertainty() {
    // The honesty contract: a trend point must carry its run's sample
    // count and, when measured with repetition, the bootstrap CI — so a
    // surface can render "n=1 no CI" instead of a bare point.
    let mut single = run("complete", 0.4, vec![task_run(Some("m1"), false, 0.0, 1)]);
    single.metadata["samples"] = serde_json::json!(1);
    single.metadata["score_ci"] = serde_json::json!({"low": 0.2, "high": 0.8, "samples": 1});
    let mut multi = run("complete", 0.6, vec![task_run(Some("m1"), true, 1.0, 1)]);
    multi.metadata["samples"] = serde_json::json!(3);
    multi.metadata["score_ci"] = serde_json::json!({"low": 0.214, "high": 0.714, "samples": 1});
    // A run whose metadata predates the fields: samples falls back to 1.
    let legacy = run("complete", 0.5, vec![task_run(Some("m1"), true, 1.0, 1)]);

    let a = aggregate(&[single, multi, legacy]);
    assert_eq!(a.trend.len(), 3);
    assert_eq!(a.trend[0].samples, Some(1));
    assert_eq!(a.trend[0].ci_low, Some(0.2));
    assert_eq!(a.trend[1].samples, Some(3));
    assert_eq!(a.trend[1].ci_high, Some(0.714));
    assert_eq!(a.trend[2].samples, Some(1), "absent metadata = n=1");
    assert!(a.trend[2].ci_low.is_none());
}

#[test]
fn trend_points_carry_the_definition_version_they_executed() {
    // F16: a trend crossing a definition-version boundary mixes
    // non-comparable task sets (harness-abilities v6 had seven tasks, v7 has
    // nine). The point must expose the version it ran so renderers segment
    // or annotate instead of presenting definition drift as model drift.
    let mut v7 = run("complete", 0.5, vec![task_run(Some("m1"), true, 1.0, 1)]);
    v7.definition_version = Some(7);
    let legacy = run("complete", 0.6, vec![task_run(Some("m1"), true, 1.0, 1)]);

    let a = aggregate(&[v7, legacy]);
    assert_eq!(a.trend[0].definition_version, Some(7));
    assert_eq!(
        a.trend[1].definition_version, None,
        "pre-v42 rows carry no version and stay None"
    );
}

#[test]
fn leaderboard_aggregates_per_model() {
    let runs = vec![run(
        "complete",
        0.5,
        vec![
            task_run(Some("m1"), true, 1.0, 100),
            task_run(Some("m2"), false, 0.0, 50),
            task_run(Some("m1"), true, 1.0, 200),
        ],
    )];
    let a = aggregate(&runs);
    assert_eq!(a.leaderboard.len(), 2);
    let m1 = a
        .leaderboard
        .iter()
        .find(|row| row.model == "m1")
        .expect("m1 present");
    assert_eq!(m1.task_count, 2);
    assert!((m1.avg_score - 1.0).abs() < f64::EPSILON);
    assert!((m1.pass_rate - 1.0).abs() < f64::EPSILON);
    assert_eq!(m1.total_tokens, 300);
}

#[test]
fn leaderboard_sorts_by_descending_avg_score() {
    let runs = vec![run(
        "complete",
        0.5,
        vec![
            task_run(Some("weak"), false, 0.0, 10),
            task_run(Some("strong"), true, 1.0, 10),
        ],
    )];
    let a = aggregate(&runs);
    assert_eq!(a.leaderboard[0].model, "strong");
    assert_eq!(a.leaderboard[1].model, "weak");
}

#[test]
fn failures_count_by_category_descending() {
    let tasks = vec![
        task_run(Some("m"), false, 0.0, 0),
        task_run(Some("m"), false, 0.0, 0),
        task_run(Some("m"), true, 1.0, 0),
    ];
    // Override one failure category to differ from the rest.
    let mut tasks = tasks;
    tasks[1].failure_category = Some("timeout".to_string());
    let runs = vec![run("failed", 0.33, tasks)];
    let a = aggregate(&runs);
    assert_eq!(a.failures.len(), 2);
    assert!(a.failures[0].count >= a.failures[1].count);
}

#[test]
fn empty_runs_yield_empty_aggregates() {
    let a = aggregate(&[]);
    assert!(a.trend.is_empty());
    assert!(a.leaderboard.is_empty());
    assert!(a.failures.is_empty());
    assert!(a.tokens.is_empty());
    assert_eq!(a.run_count, 0);
}

#[test]
fn is_terminal_recognizes_final_states() {
    for s in ["complete", "partial", "failed", "cancelled"] {
        assert!(is_terminal(s), "{s} should be terminal");
    }
    for s in ["running", "queued", ""] {
        assert!(!is_terminal(s), "{s} should not be terminal");
    }
}

#[test]
fn model_comparisons_groups_by_benchmark_then_model() {
    // benchmark "b1": m1 2/2, m2 1/2 ; benchmark "b2": m1 1/1
    let runs = vec![
        run_for(
            "b1",
            "complete",
            0.75,
            vec![
                task_run(Some("m1"), true, 1.0, 10),
                task_run(Some("m1"), true, 1.0, 10),
                task_run(Some("m2"), true, 1.0, 10),
                task_run(Some("m2"), false, 0.0, 10),
            ],
        ),
        run_for(
            "b2",
            "complete",
            1.0,
            vec![task_run(Some("m1"), true, 1.0, 10)],
        ),
    ];
    let comps = model_comparisons(&runs, |_| None::<&str>);
    assert_eq!(
        comps,
        vec![
            ModelComparison {
                benchmark_id: "b1".into(),
                label: None,
                model: "m1".into(),
                passed: 2,
                total: 2,
                pass_rate: 1.0,
            },
            ModelComparison {
                benchmark_id: "b1".into(),
                label: None,
                model: "m2".into(),
                passed: 1,
                total: 2,
                pass_rate: 0.5,
            },
            ModelComparison {
                benchmark_id: "b2".into(),
                label: None,
                model: "m1".into(),
                passed: 1,
                total: 1,
                pass_rate: 1.0,
            },
        ]
    );
}

#[test]
fn model_comparisons_sorts_by_pass_rate_desc_within_benchmark() {
    // Tie on pass_rate between m2 and m3 -> name tiebreak (m2 before m3).
    let runs = vec![run_for(
        "b1",
        "complete",
        0.5,
        vec![
            task_run(Some("m1"), false, 0.0, 10), // 0/1 = 0%
            task_run(Some("m2"), true, 1.0, 10),  // 1/1 = 100%
            task_run(Some("m3"), true, 1.0, 10),  // 1/1 = 100%
        ],
    )];
    let comps = model_comparisons(&runs, |_| None::<&str>);
    let models: Vec<_> = comps.iter().map(|c| c.model.as_str()).collect();
    assert_eq!(models, vec!["m2", "m3", "m1"]);
}

#[test]
fn model_comparisons_preserves_first_seen_benchmark_order() {
    // b2 appears first in the runs slice -> it leads even though "b1" sorts
    // earlier alphabetically.
    let runs = vec![
        run_for(
            "b2",
            "complete",
            1.0,
            vec![task_run(Some("m1"), true, 1.0, 0)],
        ),
        run_for(
            "b1",
            "complete",
            0.0,
            vec![task_run(Some("m1"), false, 0.0, 0)],
        ),
    ];
    let comps = model_comparisons(&runs, |_| None::<&str>);
    let benches: Vec<_> = comps.iter().map(|c| c.benchmark_id.as_str()).collect();
    assert_eq!(benches, vec!["b2", "b1"]);
}

#[test]
fn model_comparisons_skips_tasks_without_a_model_label() {
    let runs = vec![run_for(
        "b1",
        "complete",
        0.5,
        vec![
            task_run(Some("m1"), true, 1.0, 0),
            task_run(None, true, 1.0, 0),     // no model -> ignored
            task_run(Some(""), true, 1.0, 0), // empty model -> ignored
        ],
    )];
    let comps = model_comparisons(&runs, |_| None::<&str>);
    assert_eq!(comps.len(), 1);
    assert_eq!(comps[0].total, 1, "only the labelled cell counts");
}

#[test]
fn model_comparisons_applies_benchmark_label() {
    let runs = vec![run_for(
        "b1",
        "complete",
        1.0,
        vec![task_run(Some("m1"), true, 1.0, 0)],
    )];
    let comps = model_comparisons(&runs, |id| (id == "b1").then_some("OxMark 14"));
    assert_eq!(comps[0].label.as_deref(), Some("OxMark 14"));
}

#[test]
fn model_comparisons_empty_yields_empty() {
    let comps = model_comparisons(&[], |_| None::<&str>);
    assert!(comps.is_empty());
}

// ── Wilson CI tests ──

#[test]
fn wilson_ci_brackets_pass_rate() {
    // 10/14 passed → pass_rate ≈ 0.714. CI should bracket it.
    let (lo, hi) = wilson_ci(10, 14);
    assert!(lo <= 0.714, "ci_low ({lo}) should be <= pass rate");
    assert!(hi >= 0.714, "ci_high ({hi}) should be >= pass rate");
    assert!(lo >= 0.0 && hi <= 1.0);
}

#[test]
fn wilson_ci_zero_total_returns_zeros() {
    let (lo, hi) = wilson_ci(0, 0);
    assert_eq!(lo, 0.0);
    assert_eq!(hi, 0.0);
}

#[test]
fn wilson_ci_all_pass_returns_high_ci() {
    let (lo, hi) = wilson_ci(14, 14);
    assert_eq!(hi, 1.0);
    assert!(lo > 0.5, "all-pass CI low should still be > 0.5 for n=14");
}

#[test]
fn leaderboard_includes_ci_fields() {
    let runs = vec![run(
        "complete",
        1.0,
        vec![task_run(Some("m1"), true, 1.0, 0)],
    )];
    let a = aggregate(&runs);
    assert_eq!(a.leaderboard.len(), 1);
    // ci_high should be 1.0 for a perfect pass rate.
    assert!((a.leaderboard[0].ci_high - 1.0).abs() < f64::EPSILON);
    assert!(a.leaderboard[0].ci_low >= 0.0);
}

/* ─── pivot() ─── */

// A richer task-run builder for pivot tests: the existing `task_run` helper
// doesn't populate provider/duration/tool-calls distinctly, but the pivot
// groups by all seven dimensions and reduces over seven metrics, so the
// fixtures need to differentiate along those axes.
// One parameter per pivot dimension is the point: a struct here would have to
// name every field the pivot groups by, and the call sites already read as
// a list of axes.
#[allow(clippy::too_many_arguments)]
fn pivot_task(
    model: Option<&str>,
    agent: &str,
    provider: Option<&str>,
    passed: bool,
    score: f64,
    tokens: usize,
    duration_ms: i64,
    tools: i64,
    failure_category: Option<&str>,
) -> BenchmarkTaskRun {
    let mut t = task_run(model, passed, score, tokens);
    t.target_agent = agent.to_string();
    t.provider_type = provider.map(str::to_string);
    t.duration_ms = Some(duration_ms);
    t.tool_call_count = tools;
    t.failure_category = failure_category.map(str::to_string);
    t.status = if passed { "passed" } else { "failed" }.to_string();
    t
}

// Two models, two providers, mixed pass/fail — the canonical fixture the
// dimension/metric/filter/sort tests below reduce from.
fn pivot_fixture() -> Vec<BenchmarkRun> {
    vec![
        run_for(
            "oxmark-14",
            "complete",
            0.5,
            vec![
                pivot_task(
                    Some("alpha"),
                    "auto",
                    Some("cloud"),
                    true,
                    1.0,
                    100,
                    1000,
                    2,
                    None,
                ),
                pivot_task(
                    Some("alpha"),
                    "auto",
                    Some("cloud"),
                    false,
                    0.0,
                    200,
                    2000,
                    4,
                    Some("mismatch"),
                ),
                pivot_task(
                    Some("beta"),
                    "auto",
                    Some("local"),
                    true,
                    1.0,
                    50,
                    500,
                    1,
                    None,
                ),
            ],
        ),
        run_for(
            "oxmark-14",
            "complete",
            0.66,
            vec![
                pivot_task(
                    Some("alpha"),
                    "auto",
                    Some("cloud"),
                    true,
                    1.0,
                    120,
                    1200,
                    3,
                    None,
                ),
                pivot_task(
                    Some("beta"),
                    "auto",
                    Some("local"),
                    false,
                    0.0,
                    60,
                    600,
                    2,
                    Some("error"),
                ),
            ],
        ),
    ]
}

fn pivot_query(group_by: &str, metric: &str) -> shared::api::BenchmarkPivotQuery {
    shared::api::BenchmarkPivotQuery {
        group_by: group_by.to_string(),
        metric: metric.to_string(),
        ..Default::default()
    }
}

#[test]
fn pivot_by_model_pass_rate_groups_and_computes_wilson_ci() {
    let runs = pivot_fixture();
    let resp = pivot(&runs, &pivot_query("model", "pass_rate")).unwrap();
    assert_eq!(resp.group_by, "model");
    assert_eq!(resp.metric, "pass_rate");
    assert_eq!(resp.run_count, 2, "run_count is runs fed in");
    assert_eq!(resp.task_run_count, 5, "5 task runs total");

    let by_key: std::collections::HashMap<&str, &BenchmarkPivotRow> =
        resp.rows.iter().map(|r| (r.key.as_str(), r)).collect();
    // alpha: 2 passed / 3 total = 0.667; beta: 1 passed / 2 total = 0.5.
    let alpha = by_key["alpha"];
    assert_eq!(alpha.count, 3);
    assert!((alpha.value - (2.0 / 3.0)).abs() < 1e-9);
    // pass_rate is the only metric that carries a Wilson CI.
    assert!(alpha.ci_low.unwrap() >= 0.0);
    assert!(alpha.ci_high.unwrap() <= 1.0);
    let beta = by_key["beta"];
    assert_eq!(beta.count, 2);
    assert!((beta.value - 0.5).abs() < 1e-9);
    assert!(beta.ci_low.is_some() && beta.ci_high.is_some());

    // Sorted descending by value → alpha (0.667) before beta (0.5).
    assert!(resp.rows[0].value >= resp.rows[1].value);
}

#[test]
fn pivot_by_model_total_tokens_sums_per_group() {
    let runs = pivot_fixture();
    let resp = pivot(&runs, &pivot_query("model", "total_tokens")).unwrap();
    let by_key: std::collections::HashMap<&str, f64> = resp
        .rows
        .iter()
        .map(|r| (r.key.as_str(), r.value))
        .collect();
    // alpha: 100+200+120 = 420; beta: 50+60 = 110. No CI for token metrics.
    assert!((by_key["alpha"] - 420.0).abs() < 1e-9);
    assert!((by_key["beta"] - 110.0).abs() < 1e-9);
    assert!(resp.rows.iter().all(|r| r.ci_low.is_none()));
}

#[test]
fn pivot_avg_metrics_divide_by_count() {
    let runs = pivot_fixture();
    // avg_tokens for alpha: 420/3 = 140; beta: 110/2 = 55.
    let resp = pivot(&runs, &pivot_query("model", "avg_tokens")).unwrap();
    let by_key: std::collections::HashMap<&str, f64> = resp
        .rows
        .iter()
        .map(|r| (r.key.as_str(), r.value))
        .collect();
    assert!((by_key["alpha"] - 140.0).abs() < 1e-9);
    assert!((by_key["beta"] - 55.0).abs() < 1e-9);

    // avg_score for alpha: (1.0+0.0+1.0)/3 = 0.667.
    let resp = pivot(&runs, &pivot_query("model", "avg_score")).unwrap();
    let alpha = resp.rows.iter().find(|r| r.key == "alpha").unwrap();
    assert!((alpha.value - (2.0 / 3.0)).abs() < 1e-9);

    // avg_duration_ms for beta: (500+600)/2 = 550.
    let resp = pivot(&runs, &pivot_query("model", "avg_duration_ms")).unwrap();
    let beta = resp.rows.iter().find(|r| r.key == "beta").unwrap();
    assert!((beta.value - 550.0).abs() < 1e-9);
}

#[test]
fn pivot_by_arm_groups_by_the_runs_ablation_label() {
    // Arm identity rides the run, not the cell: `benchmark ablation` stamps
    // `arm_name` into the run's metadata. A run that never carried a label is
    // its own bucket rather than folded into a named arm.
    let mut baseline = run_for(
        "oxmark-14",
        "complete",
        0.5,
        vec![task_run(Some("alpha"), true, 1.0, 100)],
    );
    baseline.metadata = serde_json::json!({ "arm_name": "balanced" });
    let mut lever = run_for(
        "oxmark-14",
        "complete",
        1.0,
        vec![task_run(Some("alpha"), true, 1.0, 40)],
    );
    lever.metadata = serde_json::json!({ "arm_name": "trusted" });
    let plain = run_for(
        "oxmark-14",
        "complete",
        0.0,
        vec![task_run(Some("alpha"), false, 0.0, 900)],
    );

    let resp = pivot(
        &[baseline, lever, plain],
        &pivot_query("arm", "tokens_per_pass"),
    )
    .unwrap();
    let by_key: std::collections::HashMap<&str, f64> = resp
        .rows
        .iter()
        .map(|row| (row.key.as_str(), row.value))
        .collect();
    assert!((by_key["balanced"] - 100.0).abs() < 1e-9);
    assert!((by_key["trusted"] - 40.0).abs() < 1e-9);
    // Zero passes over 900 tokens: charged to one pass, never reported free.
    assert!((by_key["(unlabeled)"] - 900.0).abs() < 1e-9);
}

#[test]
fn pivot_tokens_per_pass_divides_tokens_by_passes() {
    // The efficiency read: alpha burns 420 tokens over 2 passes = 210 per pass,
    // beta 110 over 1 = 110. `total_tokens` alone ranked alpha worse without
    // saying whether the extra tokens bought anything.
    let resp = pivot(&pivot_fixture(), &pivot_query("model", "tokens_per_pass")).unwrap();
    let by_key: std::collections::HashMap<&str, f64> = resp
        .rows
        .iter()
        .map(|row| (row.key.as_str(), row.value))
        .collect();
    assert!((by_key["alpha"] - 210.0).abs() < 1e-9);
    assert!((by_key["beta"] - 110.0).abs() < 1e-9);
}

#[test]
fn pivot_tokens_per_pass_charges_a_passless_group_its_whole_burn() {
    // No pass exists, so no per-pass figure does either: the group reports its
    // full token burn instead of a zero that would read as the cheapest arm.
    let runs = vec![run_for(
        "oxmark-14",
        "complete",
        0.0,
        vec![
            task_run(Some("alpha"), false, 0.0, 300),
            task_run(Some("alpha"), false, 0.0, 200),
        ],
    )];
    let resp = pivot(&runs, &pivot_query("model", "tokens_per_pass")).unwrap();
    assert_eq!(resp.rows.len(), 1);
    assert!((resp.rows[0].value - 500.0).abs() < 1e-9);
}

#[test]
fn pivot_tool_calls_sums_per_group() {
    let runs = pivot_fixture();
    // alpha tool calls: 2+4+3 = 9; beta: 1+2 = 3.
    let resp = pivot(&runs, &pivot_query("model", "tool_calls")).unwrap();
    let by_key: std::collections::HashMap<&str, f64> = resp
        .rows
        .iter()
        .map(|r| (r.key.as_str(), r.value))
        .collect();
    assert!((by_key["alpha"] - 9.0).abs() < 1e-9);
    assert!((by_key["beta"] - 3.0).abs() < 1e-9);
}

#[test]
fn pivot_task_count_returns_count_field() {
    let runs = pivot_fixture();
    let resp = pivot(&runs, &pivot_query("model", "task_count")).unwrap();
    let by_key: std::collections::HashMap<&str, usize> = resp
        .rows
        .iter()
        .map(|r| (r.key.as_str(), r.count))
        .collect();
    assert_eq!(by_key["alpha"], 3);
    assert_eq!(by_key["beta"], 2);
    // task_count's value == count (the metric is the group size itself).
    assert!(resp
        .rows
        .iter()
        .all(|r| (r.value - r.count as f64).abs() < 1e-9));
}

#[test]
fn pivot_failure_count_counts_non_passing_tasks_per_group() {
    let runs = pivot_fixture();
    let resp = pivot(&runs, &pivot_query("model", "failure_count")).unwrap();
    let by_key: std::collections::HashMap<&str, f64> = resp
        .rows
        .iter()
        .map(|r| (r.key.as_str(), r.value))
        .collect();
    // alpha: 3 total, 2 passed → 1 failure. beta: 2 total, 1 passed → 1 failure.
    assert!((by_key["alpha"] - 1.0).abs() < 1e-9);
    assert!((by_key["beta"] - 1.0).abs() < 1e-9);
    // failure_count carries no CI (only pass_rate does).
    assert!(resp
        .rows
        .iter()
        .all(|r| r.ci_low.is_none() && r.ci_high.is_none()));
}

#[test]
fn pivot_by_started_at_day_buckets_runs_by_utc_calendar_day() {
    // The time axis the other dimensions flatten away. Two runs on distinct
    // days produce two day buckets; this is what makes trend/regression
    // pivots answerable. Uses fixed timestamps so the buckets are stable.
    let day_one = chrono::DateTime::parse_from_rfc3339("2026-01-10T14:30:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let day_two = chrono::DateTime::parse_from_rfc3339("2026-01-12T09:05:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let mut run_a = run_for(
        "b",
        "complete",
        0.5,
        vec![pivot_task(
            Some("alpha"),
            "auto",
            Some("cloud"),
            false,
            0.0,
            100,
            1000,
            2,
            Some("mismatch"),
        )],
    );
    run_a.started_at = day_one;
    let mut run_b = run_for(
        "b",
        "complete",
        1.0,
        vec![pivot_task(
            Some("alpha"),
            "auto",
            Some("cloud"),
            true,
            1.0,
            120,
            1200,
            3,
            None,
        )],
    );
    run_b.started_at = day_two;
    let runs = vec![run_a, run_b];

    // failure_count by day: 2026-01-10 = 1 failure, 2026-01-12 = 0.
    let resp = pivot(&runs, &pivot_query("started_at_day", "failure_count")).unwrap();
    let by_key: std::collections::HashMap<&str, f64> = resp
        .rows
        .iter()
        .map(|r| (r.key.as_str(), r.value))
        .collect();
    assert_eq!(by_key.len(), 2);
    assert!((by_key["2026-01-10"] - 1.0).abs() < 1e-9);
    assert!((by_key["2026-01-12"] - 0.0).abs() < 1e-9);

    // pass_rate by day recovers the trend: 0% then 100%.
    let resp = pivot(&runs, &pivot_query("started_at_day", "pass_rate")).unwrap();
    let by_key: std::collections::HashMap<&str, f64> = resp
        .rows
        .iter()
        .map(|r| (r.key.as_str(), r.value))
        .collect();
    assert!((by_key["2026-01-10"] - 0.0).abs() < 1e-9);
    assert!((by_key["2026-01-12"] - 1.0).abs() < 1e-9);
}

#[test]
fn pivot_by_provider_groups_on_provider_type() {
    let runs = pivot_fixture();
    let resp = pivot(&runs, &pivot_query("provider", "task_count")).unwrap();
    let by_key: std::collections::HashMap<&str, usize> = resp
        .rows
        .iter()
        .map(|r| (r.key.as_str(), r.count))
        .collect();
    // cloud = alpha's 3; local = beta's 2.
    assert_eq!(by_key["cloud"], 3);
    assert_eq!(by_key["local"], 2);
}

#[test]
fn pivot_by_agent_groups_on_target_agent() {
    let runs = pivot_fixture();
    let resp = pivot(&runs, &pivot_query("agent", "task_count")).unwrap();
    assert_eq!(resp.rows.len(), 1);
    assert_eq!(resp.rows[0].key, "auto");
    assert_eq!(resp.rows[0].count, 5);
}

#[test]
fn pivot_by_status_groups_on_task_status() {
    let runs = pivot_fixture();
    let resp = pivot(&runs, &pivot_query("status", "task_count")).unwrap();
    let by_key: std::collections::HashMap<&str, usize> = resp
        .rows
        .iter()
        .map(|r| (r.key.as_str(), r.count))
        .collect();
    assert_eq!(by_key["passed"], 3);
    assert_eq!(by_key["failed"], 2);
}

#[test]
fn pivot_by_failure_category_includes_none_bucket_for_passes() {
    let runs = pivot_fixture();
    let resp = pivot(&runs, &pivot_query("failure_category", "task_count")).unwrap();
    let by_key: std::collections::HashMap<&str, usize> = resp
        .rows
        .iter()
        .map(|r| (r.key.as_str(), r.count))
        .collect();
    // 3 passed → "none"; 1 mismatch; 1 error.
    assert_eq!(by_key["none"], 3);
    assert_eq!(by_key["mismatch"], 1);
    assert_eq!(by_key["error"], 1);
}

#[test]
fn pivot_by_benchmark_keys_off_run() {
    let runs = pivot_fixture();
    let resp = pivot(&runs, &pivot_query("benchmark", "task_count")).unwrap();
    assert_eq!(resp.rows.len(), 1);
    assert_eq!(resp.rows[0].key, "oxmark-14");
    assert_eq!(resp.rows[0].count, 5);
}

#[test]
fn pivot_model_filter_restricts_to_one_model() {
    let runs = pivot_fixture();
    let mut query = pivot_query("model", "total_tokens");
    query.model = Some("beta".to_string());
    let resp = pivot(&runs, &query).unwrap();
    assert_eq!(resp.rows.len(), 1, "only beta rows survive the filter");
    assert_eq!(resp.rows[0].key, "beta");
    assert_eq!(resp.task_run_count, 2, "filtered count reflects survivors");
}

#[test]
fn pivot_provider_filter_restricts_to_one_provider() {
    let runs = pivot_fixture();
    let mut query = pivot_query("model", "task_count");
    query.provider = Some("local".to_string());
    let resp = pivot(&runs, &query).unwrap();
    assert_eq!(resp.rows.len(), 1);
    assert_eq!(resp.rows[0].key, "beta"); // beta is the local provider
}

#[test]
fn pivot_unknown_group_by_is_rejected_with_accepted_set() {
    let runs = pivot_fixture();
    let err = pivot(&runs, &pivot_query("nonsense", "pass_rate")).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("group_by"), "{msg}");
    assert!(
        msg.contains("model"),
        "message should name the accepted set: {msg}"
    );
}

#[test]
fn pivot_accepts_every_dimension_the_shared_const_advertises() {
    // Lockstep guard: a PIVOT_DIMENSIONS entry added without a match arm in
    // `pivot` sails through validation (the const is the accepted set) and
    // then dies on the "unreachable" arm at runtime. This turns that drift
    // into a build-time failure.
    let runs = pivot_fixture();
    for dimension in shared::api::PIVOT_DIMENSIONS {
        let resp = pivot(&runs, &pivot_query(dimension, "task_count")).unwrap_or_else(|error| {
            panic!("const dimension '{dimension}' does not group: {error}")
        });
        assert!(
            !resp.rows.is_empty(),
            "dimension '{dimension}' grouped the fixture to zero rows"
        );
    }
}

#[test]
fn pivot_unknown_metric_is_rejected_with_accepted_set() {
    let runs = pivot_fixture();
    let err = pivot(&runs, &pivot_query("model", "nonsense")).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("metric"), "{msg}");
    assert!(msg.contains("pass_rate"), "{msg}");
}

#[test]
fn pivot_empty_runs_returns_empty_rows() {
    let resp = pivot(&[], &pivot_query("model", "pass_rate")).unwrap();
    assert!(resp.rows.is_empty());
    assert_eq!(resp.run_count, 0);
    assert_eq!(resp.task_run_count, 0);
}

#[test]
fn pivot_unknown_model_keys_as_unknown_bucket() {
    // A task with no model label groups under "(unknown)" rather than being
    // dropped — mirrors how the leaderboard treats empty models.
    let runs = vec![run(
        "complete",
        0.5,
        vec![
            task_run(None, true, 1.0, 10),
            task_run(Some("alpha"), true, 1.0, 20),
        ],
    )];
    let resp = pivot(&runs, &pivot_query("model", "task_count")).unwrap();
    let keys: Vec<&str> = resp.rows.iter().map(|r| r.key.as_str()).collect();
    assert!(keys.contains(&"(unknown)"));
    assert!(keys.contains(&"alpha"));
}

#[test]
fn pivot_sort_is_descending_value_then_key_for_stability() {
    // Two models with identical pass_rate — the tie should break by key
    // ascending (alpha before zeta) for a deterministic order.
    let runs = vec![run(
        "complete",
        1.0,
        vec![
            task_run(Some("zeta"), true, 1.0, 0),
            task_run(Some("alpha"), true, 1.0, 0),
        ],
    )];
    let resp = pivot(&runs, &pivot_query("model", "pass_rate")).unwrap();
    assert_eq!(resp.rows[0].key, "alpha");
    assert_eq!(resp.rows[1].key, "zeta");
}

#[test]
fn pivot_by_cost_usd_sums_frozen_cell_prices_and_discloses_unpriced() {
    // cost_usd sums the priced floor; a tokened cell without a frozen
    // price lands in `unpriced` so the row can never read as complete.
    let mut runs = pivot_fixture();
    let mut priced = pivot_task(
        Some("priced-model"),
        "auto",
        None,
        true,
        1.0,
        100,
        1000,
        2,
        None,
    );
    priced.estimated_cost_usd = Some(0.75);
    let mut unpriced = pivot_task(
        Some("priced-model"),
        "auto",
        None,
        true,
        1.0,
        100,
        1000,
        2,
        None,
    );
    unpriced.estimated_cost_usd = None;
    unpriced.total_tokens = 100;
    runs[0].task_runs = vec![priced, unpriced];
    let response = pivot(&runs, &pivot_query("model", "cost_usd")).unwrap();
    let row = response
        .rows
        .iter()
        .find(|r| r.key == "priced-model")
        .expect("row");
    assert!((row.value - 0.75).abs() < 1e-12, "value was {}", row.value);
    assert_eq!(row.unpriced, Some(1));
    assert_eq!(row.count, 2);
}

// ── suite health (the calibration view) ──

/// A task run carrying the attribution the runner stamps on every cell:
/// `model` (the model answered), `harness` (the cell could not be
/// executed), `timeout` (the cell ran past its deadline).
fn attributed_task_run(origin: &str, passed: bool) -> BenchmarkTaskRun {
    let mut cell = task_run(Some("m1"), passed, if passed { 1.0 } else { 0.0 }, 10);
    cell.scoring_details = serde_json::json!({"failure_origin": origin});
    cell
}

/// A task run carrying the attribution *and* the scoring rules that
/// decided it — the pair a scored cell records.
fn ruled_task_run(origin: &str, passed: bool, rules: &[&str]) -> BenchmarkTaskRun {
    let mut cell = attributed_task_run(origin, passed);
    cell.scoring_details["failed_rules"] = serde_json::json!(rules
        .iter()
        .map(|rule| serde_json::json!({"rule": rule, "detail": "detail"}))
        .collect::<Vec<_>>());
    cell
}

/// A task run carrying the cause of each failed tool call — the counts the
/// cell records beside the calls.
fn caused_task_run(origin: &str, passed: bool, causes: &[(&str, u64)]) -> BenchmarkTaskRun {
    let mut cell = attributed_task_run(origin, passed);
    let mut counts = serde_json::Map::new();
    for (cause, count) in causes {
        counts.insert((*cause).to_string(), serde_json::json!(count));
    }
    cell.scoring_details["tool_failure_counts"] = serde_json::Value::Object(counts);
    cell
}

#[test]
fn suite_health_counts_the_causes_of_the_failed_calls() {
    // "Was this failure my model's or my setup's?" needs the count of the
    // calls the environment refused beside the count of the calls the tool
    // would not accept. The passing cell's calls failed nothing, so they
    // stay out of the failures.
    let runs = vec![run(
        "complete",
        0.0,
        vec![
            caused_task_run(
                "model",
                false,
                &[("environment_refusal", 2), ("model_error", 1)],
            ),
            caused_task_run("model", false, &[("environment_refusal", 1)]),
            caused_task_run("model", true, &[("environment_refusal", 5)]),
            attributed_task_run("model", false),
        ],
    )];
    let suite = &suite_health(&runs)[0];
    let refusal = suite
        .tool_failure_causes
        .iter()
        .find(|cause| cause.cause == "environment_refusal")
        .expect("the refusals are counted");
    assert_eq!(refusal.calls, 3);
    assert_eq!(refusal.cells, 2);
    let malformed = suite
        .tool_failure_causes
        .iter()
        .find(|cause| cause.cause == "model_error")
        .expect("the malformed calls are counted");
    assert_eq!(malformed.calls, 1);
    assert_eq!(malformed.cells, 1);
    // The cause with the most calls comes first.
    assert_eq!(suite.tool_failure_causes[0].cause, "environment_refusal");
}

#[test]
fn suite_health_reports_no_causes_for_a_legacy_window() {
    // Rows written before the causes were recorded carry none. The view
    // says so — the cause is unknown, not absent — and never guesses.
    let runs = vec![run(
        "complete",
        0.0,
        vec![attributed_task_run("model", false)],
    )];
    let suite = &suite_health(&runs)[0];
    assert!(suite.tool_failure_causes.is_empty());
}

#[test]
fn suite_health_separates_model_verdicts_from_harness_blocked_cells() {
    // The oxharness-6 shape: two cells measured the model (one passed) and
    // two never ran. The headline pass rate is 1 of 4; the pass rate over
    // the cells that measured the model is 1 of 2.
    let runs = vec![run(
        "complete",
        0.25,
        vec![
            attributed_task_run("model", true),
            attributed_task_run("model", false),
            attributed_task_run("harness", false),
            attributed_task_run("harness", false),
        ],
    )];
    let health = suite_health(&runs);
    assert_eq!(health.len(), 1);
    let suite = &health[0];
    assert_eq!(suite.cells, 4);
    assert_eq!(suite.verdict_cells, 2);
    assert_eq!(suite.harness_blocked, 2);
    assert_eq!(suite.timed_out, 0);
    assert_eq!(suite.unattributed, 0);
    assert_eq!(suite.passed, 1);
    assert!((suite.pass_rate - 0.25).abs() < 1e-9);
    assert!((suite.verdict_pass_rate.unwrap() - 0.5).abs() < 1e-9);
    assert_eq!(suite.band, "signal");
}

#[test]
fn suite_health_calls_a_suite_whose_cells_never_ran_unranked() {
    // A suite at 0% because the harness blocked every cell is not "dead" —
    // it measured nothing. Calling it dead would blame the model.
    let runs = vec![run(
        "complete",
        0.0,
        vec![
            attributed_task_run("harness", false),
            attributed_task_run("harness", false),
            attributed_task_run("timeout", false),
        ],
    )];
    let suite = &suite_health(&runs)[0];
    assert_eq!(suite.verdict_cells, 0);
    assert_eq!(suite.harness_blocked, 2);
    assert_eq!(suite.timed_out, 1);
    assert!(suite.verdict_pass_rate.is_none());
    assert_eq!(suite.band, "unranked");
}

#[test]
fn suite_health_bands_a_dead_a_floor_and_a_saturated_suite() {
    let dead = vec![run(
        "complete",
        0.0,
        (0..4)
            .map(|_| attributed_task_run("model", false))
            .collect(),
    )];
    assert_eq!(suite_health(&dead)[0].band, "dead");

    let floor = vec![run(
        "complete",
        0.0,
        (0..40)
            .map(|index| attributed_task_run("model", index == 0))
            .collect(),
    )];
    let floor_suite = &suite_health(&floor)[0];
    assert_eq!(floor_suite.band, "floor");
    assert!((floor_suite.verdict_pass_rate.unwrap() - 0.025).abs() < 1e-9);

    let saturated = vec![run(
        "complete",
        1.0,
        (0..4).map(|_| attributed_task_run("model", true)).collect(),
    )];
    assert_eq!(suite_health(&saturated)[0].band, "saturated");
}

#[test]
fn suite_health_counts_legacy_rows_as_unattributed() {
    // Rows written before the attribution existed must not be guessed into
    // the model's column — they read as unattributed, and the suite says
    // it measured nothing rather than claiming a verdict pass rate.
    let runs = vec![run(
        "complete",
        0.5,
        vec![
            task_run(Some("m1"), true, 1.0, 10),
            task_run(Some("m1"), false, 0.0, 10),
        ],
    )];
    let suite = &suite_health(&runs)[0];
    assert_eq!(suite.cells, 2);
    assert_eq!(suite.verdict_cells, 0);
    assert_eq!(suite.unattributed, 2);
    assert!(suite.verdict_pass_rate.is_none());
    assert_eq!(suite.band, "unranked");
}

#[test]
fn suite_health_leaves_a_pending_review_cell_out() {
    // A cell awaiting a human verdict is not a measurement yet — the run's
    // own score leaves it out of the denominator, and so does this view.
    let mut pending = attributed_task_run("model", false);
    pending.review_state = Some("pending".to_string());
    let runs = vec![run(
        "complete",
        1.0,
        vec![attributed_task_run("model", true), pending],
    )];
    let suite = &suite_health(&runs)[0];
    assert_eq!(suite.cells, 1);
    assert_eq!(suite.verdict_cells, 1);
    assert_eq!(suite.passed, 1);
}

#[test]
fn suite_health_names_the_rules_the_model_missed() {
    // "Which rule does this model keep missing?" is the actionable half of
    // a failure, and every scored cell records it by name.
    let runs = vec![run(
        "complete",
        0.0,
        vec![
            ruled_task_run("model", false, &["expected_contains"]),
            ruled_task_run("model", false, &["expected_contains"]),
            ruled_task_run("model", false, &["expected_tools"]),
            attributed_task_run("model", true),
        ],
    )];
    let suite = &suite_health(&runs)[0];
    assert_eq!(suite.model_failed_cells, 3);
    assert_eq!(suite.named_rule_cells, 3);
    assert_eq!(suite.failed_rule_counts.len(), 2);
    // The rule that decided the most cells comes first.
    assert_eq!(suite.failed_rule_counts[0].rule, "expected_contains");
    assert_eq!(suite.failed_rule_counts[0].cells, 2);
    assert_eq!(suite.failed_rule_counts[1].rule, "expected_tools");
    assert_eq!(suite.failed_rule_counts[1].cells, 1);
}

#[test]
fn suite_health_keeps_the_harness_failures_out_of_the_rule_breakdown() {
    // A cell the harness could not execute names the harness error — that
    // is not a construct the model missed, and counting it would blame the
    // model for the harness's failure.
    let runs = vec![run(
        "complete",
        0.0,
        vec![
            ruled_task_run("harness", false, &["execution_error"]),
            ruled_task_run("model", false, &["expected_contains"]),
        ],
    )];
    let suite = &suite_health(&runs)[0];
    assert_eq!(suite.model_failed_cells, 1);
    assert_eq!(suite.named_rule_cells, 1);
    assert_eq!(suite.failed_rule_counts.len(), 1);
    assert_eq!(suite.failed_rule_counts[0].rule, "expected_contains");
}

#[test]
fn suite_health_reports_legacy_failed_cells_as_unnamed() {
    // Rows written before the rule names were recorded carry none. The
    // view says so — the rule is unknown, not absent — and never guesses.
    let runs = vec![run(
        "complete",
        0.0,
        vec![
            attributed_task_run("model", false),
            attributed_task_run("model", false),
        ],
    )];
    let suite = &suite_health(&runs)[0];
    assert_eq!(suite.model_failed_cells, 2);
    assert_eq!(suite.named_rule_cells, 0);
    assert!(suite.failed_rule_counts.is_empty());
}

#[test]
fn suite_health_carries_the_harnesss_own_words() {
    // A count of blocked cells says how many; the harness's own words say
    // why — the operator's first question about a dead suite.
    let mut blocked = attributed_task_run("harness", false);
    blocked.failure_reason = Some(
        "Gateway error: pier exited with exit status: 1 (process log: /tmp/pier-process.log); \
         harness output: Skipping image OS validation: docker inspect returned 1"
            .to_string(),
    );
    let runs = vec![run(
        "complete",
        0.0,
        vec![blocked, attributed_task_run("model", true)],
    )];
    let suite = &suite_health(&runs)[0];
    assert_eq!(suite.harness_blocked, 1);
    let reason = suite
        .harness_failure_reason
        .as_deref()
        .expect("the harness's words travel with the suite");
    assert!(
        reason.contains("docker inspect returned 1"),
        "the blocker survives: {reason}"
    );
}

#[test]
fn suite_health_carries_no_harness_words_when_nothing_was_blocked() {
    let runs = vec![run(
        "complete",
        1.0,
        vec![attributed_task_run("model", true)],
    )];
    let suite = &suite_health(&runs)[0];
    assert!(suite.harness_failure_reason.is_none());
}

/// The band's thresholds are one definition: the shipped prose copies (the
/// tool prompt, the runtime contracts) quote `shared::api::band_summary()`,
/// so a copy that drifts from the numbers fails the gate.
#[test]
fn the_shipped_band_prose_quotes_the_thresholds() {
    let summary = shared::api::band_summary();
    let prompt = include_str!("../../../../prompts/benchmark-query-tool.md");
    assert!(
        prompt.contains(&summary),
        "the tool prompt must quote the band thresholds: {summary}"
    );
    let contracts = include_str!("../../../../docs/runtime-contracts.md");
    assert!(
        contracts.contains(&summary),
        "the runtime contracts must quote the band thresholds: {summary}"
    );
}

/// The band's edges are the thresholds: exactly at the floor's bound the
/// suite signals, exactly at the saturated bound it saturates.
#[test]
fn the_band_edges_are_the_thresholds() {
    // 1 of 20 passed is exactly the floor's bound (5%): `signal`, not
    // `floor`.
    let signal = vec![run(
        "complete",
        0.05,
        (0..20)
            .map(|index| attributed_task_run("model", index == 0))
            .collect(),
    )];
    assert_eq!(suite_health(&signal)[0].band, "signal");

    // 19 of 20 passed is exactly the saturated bound (95%): `saturated`.
    let saturated = vec![run(
        "complete",
        0.95,
        (0..20)
            .map(|index| attributed_task_run("model", index != 0))
            .collect(),
    )];
    assert_eq!(suite_health(&saturated)[0].band, "saturated");
}

#[test]
fn suite_health_sums_cost_and_counts_unfiled_failures() {
    let mut priced = attributed_task_run("model", false);
    priced.estimated_cost_usd = Some(0.25);
    priced.failure_category = None;
    let mut unpriced = attributed_task_run("model", false);
    unpriced.estimated_cost_usd = None;
    unpriced.failure_category = Some("mismatch".to_string());
    let runs = vec![run("complete", 0.0, vec![priced, unpriced])];
    let suite = &suite_health(&runs)[0];
    assert_eq!(suite.blank_categories, 1);
    assert!((suite.cost_usd - 0.25).abs() < 1e-12);
}

/// A task run carrying the attribution, a task id and an agent — the three
/// things the dead-task view reads.
fn attributed_cell(task_id: &str, agent: &str, passed: bool, origin: &str) -> BenchmarkTaskRun {
    let mut cell = task_run(Some(agent), passed, if passed { 1.0 } else { 0.0 }, 10);
    cell.task_id = task_id.to_string();
    cell.target_agent = agent.to_string();
    cell.scoring_details = serde_json::json!({"failure_origin": origin});
    cell
}

#[test]
fn suite_health_names_the_dead_and_saturated_tasks() {
    // Three tasks, two agents: one every agent failed (dead — it measures
    // nothing), one every agent passed (saturated — it separates nobody),
    // one they disagreed on (the one that discriminates).
    let runs = vec![run(
        "complete",
        0.5,
        vec![
            attributed_cell("t-dead", "a1", false, "model"),
            attributed_cell("t-dead", "a2", false, "model"),
            attributed_cell("t-saturated", "a1", true, "model"),
            attributed_cell("t-saturated", "a2", true, "model"),
            attributed_cell("t-mixed", "a1", true, "model"),
            attributed_cell("t-mixed", "a2", false, "model"),
        ],
    )];
    let suite = &suite_health(&runs)[0];
    assert_eq!(suite.dead_tasks, vec!["t-dead".to_string()]);
    assert_eq!(suite.saturated_tasks, vec!["t-saturated".to_string()]);
    assert_eq!(suite.discriminating_tasks, 1);
    assert_eq!(suite.unclassified_tasks, 0);
}

#[test]
fn suite_health_classifies_no_task_when_the_harness_ran_none() {
    // A suite whose cells were all blocked by the harness has no model
    // verdicts: nothing is dead, nothing is saturated — a task nobody was
    // asked about is not a dead task.
    let runs = vec![run(
        "complete",
        0.0,
        vec![
            attributed_cell("t-a", "a1", false, "harness"),
            attributed_cell("t-a", "a2", false, "harness"),
        ],
    )];
    let suite = &suite_health(&runs)[0];
    assert!(suite.dead_tasks.is_empty());
    assert!(suite.saturated_tasks.is_empty());
    assert_eq!(suite.discriminating_tasks, 0);
    assert_eq!(suite.unclassified_tasks, 0);
    assert_eq!(suite.band, "unranked");
}

#[test]
fn suite_health_reports_the_oldest_definition_version_its_cells_were_measured_against() {
    // The conservative answer to "are these numbers comparable?": the
    // OLDEST definition version in the window, not the newest.
    let mut old = run("complete", 0.5, vec![attributed_task_run("model", true)]);
    old.definition_version = Some(3);
    let mut new = run("complete", 0.5, vec![attributed_task_run("model", true)]);
    new.definition_version = Some(7);
    let suite = &suite_health(&[old, new])[0];
    assert_eq!(suite.oldest_definition_version, Some(3));
}

#[test]
fn suite_health_leaves_a_single_agent_suite_unclassified() {
    // One agent cannot separate models: the frozen rule calls every task
    // insufficient, so the suite claims no dead tasks.
    let runs = vec![run(
        "complete",
        0.0,
        vec![attributed_cell("t-a", "a1", false, "model")],
    )];
    let suite = &suite_health(&runs)[0];
    assert!(suite.dead_tasks.is_empty());
    assert_eq!(suite.unclassified_tasks, 1);
}

#[test]
fn suite_health_sorts_the_suites_that_measure_nothing_first() {
    let mut healthy = run("complete", 0.5, vec![attributed_task_run("model", true)]);
    healthy.benchmark_id = "healthy-suite".to_string();
    let mut blocked = run("complete", 0.0, vec![attributed_task_run("harness", false)]);
    blocked.benchmark_id = "blocked-suite".to_string();
    let health = suite_health(&[healthy, blocked]);
    assert_eq!(health[0].benchmark_id, "blocked-suite");
    assert_eq!(health[0].band, "unranked");
    assert_eq!(health[1].benchmark_id, "healthy-suite");
    assert_eq!(health[1].band, "saturated");
}
