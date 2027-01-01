//! Tests for the bench_query broker + tool.
//!
//! The broker test seeds a temp Store with a benchmark definition and two runs
//! (mixed models/pass-fail), then asserts the broker's `pivot` returns the same
//! shape the pure `benchmarks::pivot` produces — proving the chat-side path
//! agrees with the gateway endpoint that shares the pure function.
//!
//! The tool test covers the no-broker error path (the broker-present happy path
//! is exercised end-to-end by the broker test + the gateway pivot handler
//! tests, so we don't duplicate a full agent run here).

use std::sync::Arc;

use chrono::Utc;
use memory::{BenchmarkDefinition, BenchmarkRun, BenchmarkTask, BenchmarkTaskRun, Memory, Store};
use serde_json::json;

use crate::{BenchmarkQueryTool, Broker};
use shared::api::BenchmarkPivotQuery;
use shared::command_policy::{CommandPolicy, NetworkPolicy};
use tools::{BenchmarkQueryBroker, Tool, ToolContext};

/// Build a temp Store with the oxmark-14 definition seeded (so the run/task FKs
/// resolve). The definition includes the three task_ids the fixtures use
/// (t-a/t-b/t-c). Mirrors the `store()` helper in benchmarks/src/runner.rs.
async fn store() -> (tempfile::TempDir, Arc<Store>) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bench_query_test.db");
    let memory = Memory::load_persistent(&path).await.unwrap();
    let now = Utc::now();
    let task_defs = ["t-a", "t-b", "t-c"]
        .iter()
        .enumerate()
        .map(|(i, id)| BenchmarkTask {
            additional_write_roots: Vec::new(),
            turn_text_char_cap: None,
            render_check: None,
            task_id: id.to_string(),
            benchmark_id: "oxmark-14".to_string(),
            ordinal: i as i64,
            name: format!("Task {id}"),
            description: None,
            prompt: "test prompt".to_string(),
            fixture_kind: "none".to_string(),
            fixture_ref: None,
            allowed_tools: vec![],
            allowed_skills: vec![],
            verification_commands: vec![],
            scoring_rules: json!({}),
            max_iterations: None,
            timeout_seconds: None,
            protected_paths: vec![],
            command_policy: CommandPolicy::default(),
            network_policy: NetworkPolicy::default(),
            attachments: vec![],
            allow_tools_on_image_turns: false,
            harness_features: vec![],
            created_at: now,
            updated_at: now,
        })
        .collect::<Vec<_>>();
    memory
        .upsert_benchmark(BenchmarkDefinition {
            benchmark_id: "oxmark-14".to_string(),
            name: "OxMark 14".to_string(),
            description: None,
            version: 3,
            cell_concurrency: None,
            created_at: now,
            updated_at: now,
            tasks: task_defs,
        })
        .await
        .unwrap();
    (dir, Arc::new(Store::from(memory)))
}

/// One task run with the given model/pass/tokens. Provider is "local" so the
/// provider filter test has something to match. `task_id` is per-call because
/// the schema enforces UNIQUE(run_id, target_agent, task_id) — two models on
/// the same run+task would collide.
fn task(run_id: &str, task_id: &str, model: &str, passed: bool, tokens: usize) -> BenchmarkTaskRun {
    let now = Utc::now();
    BenchmarkTaskRun {
        cached_input_tokens: 0,
        cache_write_tokens: 0,
        cache_miss_tokens: 0,
        cache_breakdown_calls: 0,
        estimated_cost_usd: None,
        pricing_revision: None,

        task_run_id: format!("{run_id}-{task_id}-{model}"),
        run_id: run_id.to_string(),
        task_id: task_id.to_string(),
        target_agent: "auto".to_string(),
        requested_agent: None,
        selected_agent: None,
        model: Some(model.to_string()),
        provider_type: Some("local".to_string()),
        receipt_id: None,
        status: if passed { "passed" } else { "failed" }.to_string(),
        score: if passed { 1.0 } else { 0.0 },
        passed,
        duration_ms: Some(1000),
        tool_call_count: 2,
        disallowed_tool_attempt_count: 0,
        verification_count: 1,
        verification_failed_count: if passed { 0 } else { 1 },
        changed_file_count: 0,
        failure_reason: if passed {
            None
        } else {
            Some("mismatch".to_string())
        },
        failure_category: if passed {
            None
        } else {
            Some("mismatch".to_string())
        },
        prompt_tokens: tokens / 2,
        completion_tokens: tokens / 2,
        total_tokens: tokens,
        scoring_details: json!({}),
        review_state: None,
        review_note: None,
        reviewed_at: None,
        created_at: now,
        updated_at: now,
    }
}

/// A task run carrying the attribution the runner stamps on every cell:
/// `model` (the model answered), `harness` (the cell could not be
/// executed), `timeout` (the cell ran past its deadline).
fn attributed_task(
    run_id: &str,
    task_id: &str,
    model: &str,
    passed: bool,
    origin: &str,
) -> BenchmarkTaskRun {
    let mut cell = task(run_id, task_id, model, passed, 100);
    cell.scoring_details = json!({"failure_origin": origin});
    cell
}

/// A task run carrying the attribution *and* the scoring rules that
/// decided it — the pair a scored cell records.
fn ruled_task(
    run_id: &str,
    task_id: &str,
    model: &str,
    passed: bool,
    origin: &str,
    rules: &[&str],
) -> BenchmarkTaskRun {
    let mut cell = attributed_task(run_id, task_id, model, passed, origin);
    cell.scoring_details["failed_rules"] = json!(rules
        .iter()
        .map(|rule| json!({"rule": rule, "detail": "detail"}))
        .collect::<Vec<_>>());
    cell
}

/// A task run carrying the cause of each failed tool call — the counts the
/// cell records beside the calls.
fn caused_task(
    run_id: &str,
    task_id: &str,
    model: &str,
    passed: bool,
    origin: &str,
    causes: &[(&str, u64)],
) -> BenchmarkTaskRun {
    let mut cell = attributed_task(run_id, task_id, model, passed, origin);
    let mut counts = serde_json::Map::new();
    for (cause, count) in causes {
        counts.insert((*cause).to_string(), json!(count));
    }
    cell.scoring_details["tool_failure_counts"] = serde_json::Value::Object(counts);
    cell
}

fn run(run_id: &str, tasks: Vec<BenchmarkTaskRun>) -> BenchmarkRun {
    let now = Utc::now();
    BenchmarkRun {
        run_id: run_id.to_string(),
        benchmark_id: "oxmark-14".to_string(),
        status: "complete".to_string(),
        target_agents: vec!["auto".to_string()],
        started_at: now,
        finished_at: Some(now),
        score: 0.5,
        passed: tasks.iter().filter(|t| t.passed).count() as i64,
        failed: tasks.iter().filter(|t| !t.passed).count() as i64,
        metadata: json!({}),
        created_at: now,
        updated_at: now,
        label: None,
        definition_version: None,
        task_runs: tasks,
    }
}

#[tokio::test]
async fn broker_pivot_groups_by_model_and_computes_pass_rate() {
    let (_dir, store) = store().await;
    // Two runs: alpha 2/3 pass, beta 1/2 pass.
    store
        .upsert_benchmark_run(run(
            "r1",
            vec![
                task("r1", "t-a", "alpha", true, 100),
                task("r1", "t-b", "alpha", false, 200),
                task("r1", "t-c", "beta", true, 50),
            ],
        ))
        .await
        .unwrap();
    store
        .upsert_benchmark_run(run(
            "r2",
            vec![
                task("r2", "t-a", "alpha", true, 120),
                task("r2", "t-b", "beta", false, 60),
            ],
        ))
        .await
        .unwrap();

    let broker = Broker::new(store);
    let query = BenchmarkPivotQuery {
        group_by: "model".to_string(),
        metric: "pass_rate".to_string(),
        ..Default::default()
    };
    let resp = broker.pivot(query).await.unwrap();

    assert_eq!(resp.group_by, "model");
    assert_eq!(resp.metric, "pass_rate");
    assert_eq!(resp.run_count, 2, "two runs fed the pivot");
    assert_eq!(resp.task_run_count, 5, "five task runs");

    let by_key: std::collections::HashMap<&str, &shared::api::BenchmarkPivotRow> =
        resp.rows.iter().map(|r| (r.key.as_str(), r)).collect();
    // alpha: 2 passed / 3 total; beta: 1 passed / 2 total.
    assert_eq!(by_key["alpha"].count, 3);
    assert!((by_key["alpha"].value - (2.0 / 3.0)).abs() < 1e-9);
    assert_eq!(by_key["beta"].count, 2);
    assert!((by_key["beta"].value - 0.5).abs() < 1e-9);
    // pass_rate carries a Wilson CI.
    assert!(by_key["alpha"].ci_low.is_some());
}

#[tokio::test]
async fn broker_pivot_applies_in_process_model_filter() {
    let (_dir, store) = store().await;
    store
        .upsert_benchmark_run(run(
            "r1",
            vec![
                task("r1", "t-a", "alpha", true, 100),
                task("r1", "t-b", "beta", true, 50),
            ],
        ))
        .await
        .unwrap();

    let broker = Broker::new(store);
    let query = BenchmarkPivotQuery {
        group_by: "model".to_string(),
        metric: "task_count".to_string(),
        model: Some("beta".to_string()),
        ..Default::default()
    };
    let resp = broker.pivot(query).await.unwrap();
    assert_eq!(resp.rows.len(), 1, "only beta rows survive the filter");
    assert_eq!(resp.rows[0].key, "beta");
    assert_eq!(resp.task_run_count, 1);
}

#[tokio::test]
async fn broker_pivot_rejects_unknown_dimension() {
    let (_dir, store) = store().await;
    let broker = Broker::new(store);
    let query = BenchmarkPivotQuery {
        group_by: "nonsense".to_string(),
        metric: "pass_rate".to_string(),
        ..Default::default()
    };
    let err = broker.pivot(query).await.unwrap_err();
    assert!(err.to_string().contains("group_by"));
}

#[tokio::test]
async fn broker_report_returns_the_full_bundle() {
    let (_dir, store) = store().await;
    // Same seed as the pivot test: alpha 2/3 pass, beta 1/2 pass across two
    // runs, one mismatch failure.
    store
        .upsert_benchmark_run(run(
            "r1",
            vec![
                task("r1", "t-a", "alpha", true, 100),
                task("r1", "t-b", "alpha", false, 200),
                task("r1", "t-c", "beta", true, 50),
            ],
        ))
        .await
        .unwrap();
    store
        .upsert_benchmark_run(run(
            "r2",
            vec![
                task("r2", "t-a", "alpha", true, 120),
                task("r2", "t-b", "beta", false, 60),
            ],
        ))
        .await
        .unwrap();

    let broker = Broker::new(store);
    let report = broker.report(BenchmarkPivotQuery::default()).await.unwrap();

    assert_eq!(report.run_count, 2);
    assert_eq!(report.task_run_count, 5);
    // Leaderboard aggregates per model: both models present, CI populated.
    let leaderboard_models: Vec<&str> = report
        .leaderboard
        .iter()
        .map(|row| row.model.as_str())
        .collect();
    assert!(leaderboard_models.contains(&"alpha"));
    assert!(leaderboard_models.contains(&"beta"));
    assert!(report
        .leaderboard
        .iter()
        .all(|row| row.ci_high >= row.ci_low));
    // Failure breakdown counts the two mismatches.
    let mismatch = report
        .failures
        .iter()
        .find(|slice| slice.category == "mismatch")
        .expect("mismatch failure slice");
    assert_eq!(mismatch.count, 2);
    // Trend carries one point per terminal run, oldest first.
    assert_eq!(report.trend.len(), 2);
    // Model comparisons: one row per (benchmark, model).
    assert_eq!(report.model_comparisons.len(), 2);
    let alpha = report
        .model_comparisons
        .iter()
        .find(|row| row.model == "alpha")
        .unwrap();
    assert_eq!(alpha.benchmark_id, "oxmark-14");
    assert_eq!(alpha.passed, 2);
    assert_eq!(alpha.total, 3);
    assert!((alpha.pass_rate - (2.0 / 3.0)).abs() < 1e-9);
}

#[tokio::test]
async fn broker_report_applies_in_process_model_filter() {
    let (_dir, store) = store().await;
    store
        .upsert_benchmark_run(run(
            "r1",
            vec![
                task("r1", "t-a", "alpha", true, 100),
                task("r1", "t-b", "beta", true, 50),
            ],
        ))
        .await
        .unwrap();

    let broker = Broker::new(store);
    let report = broker
        .report(BenchmarkPivotQuery {
            model: Some("beta".to_string()),
            ..Default::default()
        })
        .await
        .unwrap();
    // Only beta's task runs feed the aggregates; the run survives with one.
    assert_eq!(report.task_run_count, 1);
    assert_eq!(report.leaderboard.len(), 1);
    assert_eq!(report.leaderboard[0].model, "beta");
}

/// A context with a real broker armed over the given store, for tool-level
/// dispatch tests.
fn armed_ctx(store: Arc<Store>) -> ToolContext {
    ToolContext {
        session_id: "s".to_string(),
        user_id: None,
        channel: "api".to_string(),
        workspace: std::path::PathBuf::from("/tmp"),
        config: Arc::new(config::Config::default()),
        run_id: None,
        tool_call_id: None,
        approval_broker: None,
        approved_command_prefixes: Vec::new(),
        command_policy: None,
        orchestrator: None,
        consult_broker: None,
        router_probe: None,
        benchmark_broker: Some(Arc::new(Broker::new(store))),
        benchmark_control: None,
        wave_channel: None,
        approval_policy_override: None,
        sandbox_mode_override: None,
        additional_workspaces: Vec::new(),
        context_window: None,
        context_pressure: Default::default(),
        plan_mode: false,
        process_jobs: None,
    }
}

#[tokio::test]
async fn tool_rejects_exactly_one_of_group_by_metric() {
    let (_dir, store) = store().await;
    let tool = BenchmarkQueryTool;
    for params in [json!({"group_by": "model"}), json!({"metric": "pass_rate"})] {
        let err = tool
            .execute(armed_ctx(Arc::clone(&store)), params)
            .await
            .expect_err("one of group_by/metric must error, not guess a mode");
        let message = err.to_string();
        assert!(
            message.contains("both group_by and metric"),
            "unexpected: {message}"
        );
    }
}

#[tokio::test]
async fn tool_report_mode_outputs_summary_and_json() {
    let (_dir, store) = store().await;
    store
        .upsert_benchmark_run(run(
            "r1",
            vec![
                task("r1", "t-a", "alpha", true, 100),
                task("r1", "t-b", "beta", false, 50),
            ],
        ))
        .await
        .unwrap();
    let tool = BenchmarkQueryTool;
    let result = tool
        .execute(armed_ctx(Arc::clone(&store)), json!({}))
        .await
        .expect("empty params select report mode");
    assert!(result.output.contains("Report: 1 runs, 2 task runs."));
    assert!(result.output.contains("Leaderboard"));
    assert!(result.output.contains("```json"));
    assert!(result.output.contains("\"model_comparisons\""));
}

/// The tool surfaces a clear error when no broker is wired (the feature was
/// disabled or the run wasn't armed with one). This is the path a model hits
/// when `benchmark_query` somehow fires without the broker — it should never
/// crash the run.
#[tokio::test]
async fn tool_returns_clear_error_when_broker_absent() {
    let tool = BenchmarkQueryTool;
    let ctx = ToolContext {
        session_id: "s".to_string(),
        user_id: None,
        channel: "api".to_string(),
        workspace: std::path::PathBuf::from("/tmp"),
        config: Arc::new(config::Config::default()),
        run_id: None,
        tool_call_id: None,
        approval_broker: None,
        approved_command_prefixes: Vec::new(),
        command_policy: None,
        orchestrator: None,
        consult_broker: None,
        router_probe: None,
        benchmark_broker: None,
        benchmark_control: None,
        wave_channel: None,
        approval_policy_override: None,
        sandbox_mode_override: None,
        additional_workspaces: Vec::new(),
        context_window: None,
        context_pressure: Default::default(),
        plan_mode: false,
        process_jobs: None,
    };
    let params = json!({"group_by": "model", "metric": "pass_rate"});
    let result = tool.execute(ctx, params).await;
    assert!(result.is_err());
    let msg = result.unwrap_err().to_string();
    assert!(msg.contains("benchmark_query is not available"), "{msg}");
}

/// A task run with a distinct target agent — the dead-task view reads the
/// agent spread, not the model label.
fn agent_task(run_id: &str, task_id: &str, agent: &str, passed: bool) -> BenchmarkTaskRun {
    let mut cell = task(run_id, task_id, agent, passed, 100);
    cell.target_agent = agent.to_string();
    cell.scoring_details = json!({"failure_origin": "model"});
    cell
}

#[tokio::test]
async fn the_report_names_the_dead_and_saturated_tasks() {
    let (_dir, store) = store().await;
    // Two agents over two tasks: both fail t-a (it measures nothing), both
    // pass t-b (it separates nobody).
    store
        .upsert_benchmark_run(run(
            "r1",
            vec![
                agent_task("r1", "t-a", "alpha", false),
                agent_task("r1", "t-a", "beta", false),
                agent_task("r1", "t-b", "alpha", true),
                agent_task("r1", "t-b", "beta", true),
            ],
        ))
        .await
        .unwrap();

    let broker = Broker::new(store);
    let report = broker.report(BenchmarkPivotQuery::default()).await.unwrap();

    let suite = &report.suite_health[0];
    assert_eq!(suite.dead_tasks, vec!["t-a".to_string()]);
    assert_eq!(suite.saturated_tasks, vec!["t-b".to_string()]);
    assert_eq!(suite.discriminating_tasks, 0);

    let summary = crate::tool::summarize_report(&report);
    assert!(summary.contains("1 dead: t-a"), "{summary}");
    assert!(summary.contains("1 saturated: t-b"), "{summary}");
}

#[tokio::test]
async fn the_report_names_the_budget_that_produced_a_verdict() {
    // A verdict without the budget that produced it is half a verdict: the
    // same corpus and the same pattern pass at twelve turns and fail at
    // six. The report names the turns a task's cell worked against the cap
    // it was given, and the tasks whose cells ran out of budget.
    let (_dir, store) = store().await;
    let now = Utc::now();
    let task_def = |id: &str, ordinal: i64| BenchmarkTask {
        additional_write_roots: Vec::new(),
        turn_text_char_cap: None,
        render_check: None,
        task_id: id.to_string(),
        benchmark_id: "ladder".to_string(),
        ordinal,
        name: id.to_string(),
        description: None,
        prompt: "test prompt".to_string(),
        fixture_kind: "none".to_string(),
        fixture_ref: None,
        allowed_tools: vec![],
        allowed_skills: vec![],
        verification_commands: vec![],
        scoring_rules: json!({}),
        max_iterations: None,
        timeout_seconds: None,
        protected_paths: vec![],
        command_policy: CommandPolicy::default(),
        network_policy: NetworkPolicy::default(),
        attachments: vec![],
        allow_tools_on_image_turns: false,
        harness_features: vec![],
        created_at: now,
        updated_at: now,
    };
    store
        .upsert_benchmark(BenchmarkDefinition {
            benchmark_id: "ladder".to_string(),
            name: "Ladder".to_string(),
            description: None,
            version: 1,
            cell_concurrency: None,
            created_at: now,
            updated_at: now,
            tasks: vec![task_def("ladder:slugify", 0), task_def("ladder:census", 1)],
        })
        .await
        .unwrap();
    // Nine iterations against an eight-turn cap: the ninth is the loop's
    // recovery turn, so the cell worked its whole budget.
    let mut cut = task("r1", "ladder:slugify", "alpha", true, 100_000);
    cut.tool_call_count = 12;
    cut.scoring_details = json!({"failure_origin": "model", "workflow": {"iteration_count": 9}});
    let mut room = task("r1", "ladder:census", "alpha", true, 50_000);
    room.tool_call_count = 28;
    room.scoring_details = json!({"failure_origin": "model", "workflow": {"iteration_count": 9}});
    let mut run = run("r1", vec![cut, room]);
    run.benchmark_id = "ladder".to_string();
    run.metadata = json!({
        "definition_snapshot": {
            "tasks": [
                {"task_id": "ladder:slugify", "max_iterations": 8},
                {"task_id": "ladder:census", "max_iterations": 12}
            ]
        }
    });
    store.upsert_benchmark_run(run).await.unwrap();

    let broker = Broker::new(store);
    let report = broker.report(BenchmarkPivotQuery::default()).await.unwrap();
    let summary = crate::tool::summarize_report(&report);
    // The verdict and the turns it was given, side by side.
    assert!(
        summary.contains("slugify 100.0K tokens (12 calls, 1/1 passed, 8/8 turns)"),
        "{summary}"
    );
    assert!(
        summary.contains("census 50.0K tokens (28 calls, 1/1 passed, 9/12 turns)"),
        "{summary}"
    );
    // The task that ran out of budget is named on its own, so a cell the
    // budget decided is visible without opening a receipt.
    assert!(summary.contains("cut short: slugify 8/8"), "{summary}");
}

#[tokio::test]
async fn the_report_reaches_the_suites_that_measured_the_model() {
    // The suites that rank nothing come first — the debt — so a bound of
    // eight buried the operator's own nightly suite (it reads "saturated",
    // so it sorts below the dead zones) out of the report entirely. The
    // bound has to reach the suites that measured the model.
    let (_dir, store) = store().await;
    let now = Utc::now();
    // A stored suite with one task: the runs' cells point at it.
    let definition = |benchmark_id: &str, task_id: &str| BenchmarkDefinition {
        benchmark_id: benchmark_id.to_string(),
        name: benchmark_id.to_string(),
        description: None,
        version: 1,
        cell_concurrency: None,
        created_at: now,
        updated_at: now,
        tasks: vec![BenchmarkTask {
            additional_write_roots: Vec::new(),
            turn_text_char_cap: None,
            render_check: None,
            task_id: task_id.to_string(),
            benchmark_id: benchmark_id.to_string(),
            ordinal: 0,
            name: task_id.to_string(),
            description: None,
            prompt: "test prompt".to_string(),
            fixture_kind: "none".to_string(),
            fixture_ref: None,
            allowed_tools: vec![],
            allowed_skills: vec![],
            verification_commands: vec![],
            scoring_rules: json!({}),
            max_iterations: None,
            timeout_seconds: None,
            protected_paths: vec![],
            command_policy: CommandPolicy::default(),
            network_policy: NetworkPolicy::default(),
            attachments: vec![],
            allow_tools_on_image_turns: false,
            harness_features: vec![],
            created_at: now,
            updated_at: now,
        }],
    };
    for index in 0..8 {
        let id = format!("dead-{index}");
        store
            .upsert_benchmark(definition(&id, &format!("{id}:t")))
            .await
            .unwrap();
        let mut cell = task("r1", &format!("{id}:t"), "alpha", false, 1_000);
        cell.task_id = format!("{id}:t");
        let mut run = run("r1", vec![cell]);
        run.benchmark_id = id;
        store.upsert_benchmark_run(run).await.unwrap();
    }
    store
        .upsert_benchmark(definition("ladder", "ladder:census"))
        .await
        .unwrap();
    let measured = agent_task("r2", "ladder:census", "alpha", true);
    let mut run = run("r2", vec![measured]);
    run.benchmark_id = "ladder".to_string();
    store.upsert_benchmark_run(run).await.unwrap();

    let broker = Broker::new(store);
    let report = broker.report(BenchmarkPivotQuery::default()).await.unwrap();
    let summary = crate::tool::summarize_report(&report);
    assert!(summary.contains("ladder:"), "{summary}");
    // The eight dead zones are still there — the bound did not trade them
    // for the measured suite.
    assert!(summary.contains("dead-0:"), "{summary}");
}

#[tokio::test]
async fn the_report_names_what_each_task_cost() {
    let (_dir, store) = store().await;
    // A suite whose pass rate separates nobody is still separated by what
    // it cost to run the models on it — the free-tier ladder's cost column
    // is the signal its saturated pass rate is not, and it belongs in the
    // report the operator reads.
    let now = Utc::now();
    let task_def = |id: &str, ordinal: i64| BenchmarkTask {
        additional_write_roots: Vec::new(),
        turn_text_char_cap: None,
        render_check: None,
        task_id: id.to_string(),
        benchmark_id: "ladder".to_string(),
        ordinal,
        name: id.to_string(),
        description: None,
        prompt: "test prompt".to_string(),
        fixture_kind: "none".to_string(),
        fixture_ref: None,
        allowed_tools: vec![],
        allowed_skills: vec![],
        verification_commands: vec![],
        scoring_rules: json!({}),
        max_iterations: None,
        timeout_seconds: None,
        protected_paths: vec![],
        command_policy: CommandPolicy::default(),
        network_policy: NetworkPolicy::default(),
        attachments: vec![],
        allow_tools_on_image_turns: false,
        harness_features: vec![],
        created_at: now,
        updated_at: now,
    };
    store
        .upsert_benchmark(BenchmarkDefinition {
            benchmark_id: "ladder".to_string(),
            name: "Ladder".to_string(),
            description: None,
            version: 1,
            cell_concurrency: None,
            created_at: now,
            updated_at: now,
            tasks: vec![task_def("ladder:ledger", 0), task_def("ladder:slugify", 1)],
        })
        .await
        .unwrap();
    let mut dear = task("r1", "ladder:ledger", "alpha", true, 400_000);
    dear.tool_call_count = 25;
    let mut cheap = task("r1", "ladder:slugify", "alpha", true, 50_000);
    cheap.tool_call_count = 11;
    let mut run = run("r1", vec![dear, cheap]);
    run.benchmark_id = "ladder".to_string();
    store.upsert_benchmark_run(run).await.unwrap();

    let broker = Broker::new(store);
    let report = broker.report(BenchmarkPivotQuery::default()).await.unwrap();
    let summary = crate::tool::summarize_report(&report);
    assert!(summary.contains("cost:"), "{summary}");
    // The dearest task first, named without the suite prefix.
    assert!(
        summary.contains("ledger 400.0K tokens (25 calls)"),
        "{summary}"
    );
    assert!(
        summary.contains("slugify 50.0K tokens (11 calls)"),
        "{summary}"
    );
}

#[tokio::test]
async fn the_report_names_what_the_model_answered_when_a_cell_mismatched() {
    let (_dir, store) = store().await;
    // A mismatch is the commonest verdict in a benchmark and the least
    // legible: the report says what was wanted AND what came back, so the
    // operator does not open a receipt by hand to learn what the model
    // answered.
    let mut cell = task("r1", "t-a", "alpha", false, 100);
    cell.scoring_details = json!({
        "failure_origin": "model",
        "failed_rules": [
            {
                "rule": "expected_contains",
                "detail": "response missing 'ERR_LINES=37' (the answer ended with: ERR_LINES=35)"
            }
        ]
    });
    store
        .upsert_benchmark_run(run("r1", vec![cell]))
        .await
        .unwrap();

    let broker = Broker::new(store);
    let report = broker.report(BenchmarkPivotQuery::default()).await.unwrap();
    let summary = crate::tool::summarize_report(&report);
    assert!(summary.contains("mismatched:"), "{summary}");
    assert!(summary.contains("t-a ("), "{summary}");
    assert!(
        summary.contains("ERR_LINES=35"),
        "the answer that came back is in the report: {summary}"
    );
}

#[tokio::test]
async fn the_report_names_the_definition_drift() {
    let (_dir, store) = store().await;
    // The seeded definition is oxmark-14 v3; the repo ships a built-in
    // oxmark-14 at a much later version, and a definition is immutable once
    // runs exist — so the stored suite stays behind, and the report has to
    // say so rather than let the operator read old numbers as current.
    let mut stale = run(
        "r1",
        vec![attributed_task("r1", "t-a", "alpha", true, "model")],
    );
    stale.definition_version = Some(2);
    store.upsert_benchmark_run(stale).await.unwrap();

    let broker = Broker::new(store);
    let report = broker.report(BenchmarkPivotQuery::default()).await.unwrap();

    let suite = &report.suite_health[0];
    assert_eq!(suite.oldest_definition_version, Some(2));
    assert_eq!(suite.current_definition_version, Some(3));
    let builtin = suite
        .builtin_definition_version
        .expect("the repo ships a built-in oxmark-14");
    assert!(builtin > 3, "the built-in definition has moved on");

    let summary = crate::tool::summarize_report(&report);
    assert!(
        summary.contains("cells measured v2, the suite is now v3"),
        "{summary}"
    );
    assert!(
        summary.contains(&format!("stored v3, the repo ships v{builtin}")),
        "{summary}"
    );
}

#[tokio::test]
async fn broker_report_carries_the_suite_calibration_view() {
    let (_dir, store) = store().await;
    // Two cells measured the model (one passed, one missed) and one cell the
    // harness could not execute — the report must keep the two apart, so a
    // reader sees the suite's band and not just its headline pass rate.
    store
        .upsert_benchmark_run(run(
            "r1",
            vec![
                attributed_task("r1", "t-a", "alpha", true, "model"),
                attributed_task("r1", "t-b", "alpha", false, "model"),
                attributed_task("r1", "t-c", "beta", false, "harness"),
            ],
        ))
        .await
        .unwrap();

    let broker = Broker::new(store);
    let report = broker.report(BenchmarkPivotQuery::default()).await.unwrap();

    assert_eq!(report.suite_health.len(), 1);
    let suite = &report.suite_health[0];
    assert_eq!(suite.benchmark_id, "oxmark-14");
    assert_eq!(suite.cells, 3);
    assert_eq!(suite.verdict_cells, 2);
    assert_eq!(suite.harness_blocked, 1);
    assert_eq!(suite.passed, 1);
    assert!((suite.verdict_pass_rate.unwrap() - 0.5).abs() < 1e-9);
    assert_eq!(suite.band, "signal");
}

#[tokio::test]
async fn the_report_summary_names_the_rules_the_model_missed() {
    // The actionable half of a failure, in the summary the model reads:
    // which rule the cells kept failing, by name.
    let (_dir, store) = store().await;
    store
        .upsert_benchmark_run(run(
            "r1",
            vec![
                ruled_task("r1", "t-a", "alpha", false, "model", &["expected_contains"]),
                ruled_task("r1", "t-b", "alpha", false, "model", &["expected_contains"]),
                ruled_task("r1", "t-c", "alpha", false, "model", &["expected_tools"]),
            ],
        ))
        .await
        .unwrap();

    let broker = Broker::new(store);
    let report = broker.report(BenchmarkPivotQuery::default()).await.unwrap();
    let suite = &report.suite_health[0];
    assert_eq!(suite.model_failed_cells, 3);
    assert_eq!(suite.named_rule_cells, 3);
    assert_eq!(suite.failed_rule_counts.len(), 2);
    let summary = crate::tool::summarize_report(&report);
    assert!(
        summary.contains("missed rules: expected_contains 2, expected_tools 1"),
        "{summary}"
    );
}

#[tokio::test]
async fn the_report_summary_says_a_legacy_window_is_unnamed() {
    // Cells written before the rule names existed carry none: the summary
    // says the rule is unknown, never that no rule failed.
    let (_dir, store) = store().await;
    store
        .upsert_benchmark_run(run(
            "r1",
            vec![attributed_task("r1", "t-a", "alpha", false, "model")],
        ))
        .await
        .unwrap();

    let broker = Broker::new(store);
    let report = broker.report(BenchmarkPivotQuery::default()).await.unwrap();
    let summary = crate::tool::summarize_report(&report);
    assert!(
        summary.contains("named for 0 of 1 failed cells"),
        "{summary}"
    );
}

#[tokio::test]
async fn the_report_summary_names_the_failures_that_were_the_environments() {
    // The question a suite's failures raise first: was this my model or my
    // setup? The calls the environment refused are counted, beside the
    // calls the tool would not accept from the model.
    let (_dir, store) = store().await;
    store
        .upsert_benchmark_run(run(
            "r1",
            vec![
                caused_task(
                    "r1",
                    "t-a",
                    "alpha",
                    false,
                    "model",
                    &[("environment_refusal", 2), ("model_error", 1)],
                ),
                caused_task(
                    "r1",
                    "t-b",
                    "alpha",
                    false,
                    "model",
                    &[("environment_refusal", 1)],
                ),
            ],
        ))
        .await
        .unwrap();

    let broker = Broker::new(store);
    let report = broker.report(BenchmarkPivotQuery::default()).await.unwrap();
    let suite = &report.suite_health[0];
    assert_eq!(suite.tool_failure_causes.len(), 2);
    let summary = crate::tool::summarize_report(&report);
    assert!(
        summary.contains("3 calls the environment refused (in 2 cells)"),
        "{summary}"
    );
    assert!(
        summary.contains("1 call the tool would not accept (in 1 cell)"),
        "{summary}"
    );
}

#[tokio::test]
async fn the_report_summary_says_what_changed_since_the_stored_suite() {
    // The version note says the stored suite and the repo's built-in
    // differ; this says how — the tasks the built-in replaced and the
    // graders that moved.
    let (_dir, store) = store().await;
    store
        .upsert_benchmark_run(run("r1", vec![task("r1", "t-a", "alpha", true, 100)]))
        .await
        .unwrap();

    let broker = Broker::new(store);
    let report = broker.report(BenchmarkPivotQuery::default()).await.unwrap();
    let difference = report.suite_health[0]
        .definition_difference
        .as_ref()
        .expect("the stored suite differs from the repo's built-in");
    assert!(
        !difference.removed_tasks.is_empty(),
        "the stored suite's tasks the built-in no longer has are named"
    );
    let summary = crate::tool::summarize_report(&report);
    assert!(summary.contains("differs:"), "{summary}");
    assert!(summary.contains("task(s) replaced"), "{summary}");
}

#[tokio::test]
async fn the_report_summary_says_what_the_harness_said() {
    // A count of blocked cells says how many; the harness's own words say
    // why — the operator's first question about a dead suite.
    let (_dir, store) = store().await;
    let mut blocked = attributed_task("r1", "t-a", "alpha", false, "harness");
    blocked.failure_reason = Some(
        "Gateway error: pier exited with exit status: 1; harness output: docker inspect returned 1"
            .to_string(),
    );
    store
        .upsert_benchmark_run(run("r1", vec![blocked]))
        .await
        .unwrap();

    let broker = Broker::new(store);
    let report = broker.report(BenchmarkPivotQuery::default()).await.unwrap();
    assert!(report.suite_health[0].harness_failure_reason.is_some());
    let summary = crate::tool::summarize_report(&report);
    assert!(
        summary.contains("harness said: Gateway error: pier exited"),
        "{summary}"
    );
    assert!(summary.contains("docker inspect returned 1"), "{summary}");
}

#[tokio::test]
async fn the_report_summary_names_the_band_and_the_blocked_cells() {
    let (_dir, store) = store().await;
    store
        .upsert_benchmark_run(run(
            "r1",
            vec![
                attributed_task("r1", "t-a", "alpha", true, "model"),
                attributed_task("r1", "t-b", "alpha", false, "model"),
                attributed_task("r1", "t-c", "beta", false, "harness"),
            ],
        ))
        .await
        .unwrap();

    let broker = Broker::new(store);
    let report = broker.report(BenchmarkPivotQuery::default()).await.unwrap();
    let summary = crate::tool::summarize_report(&report);
    assert!(summary.contains("Suite health"), "{summary}");
    assert!(summary.contains("oxmark-14"), "{summary}");
    assert!(summary.contains("signal"), "{summary}");
    assert!(summary.contains("2/3 measured the model"), "{summary}");
    assert!(summary.contains("1 harness-blocked"), "{summary}");
}

/// M2: `benchmark_query` declares itself read-only, so its pivot and report
/// must not mutate durable state — an abandoned-looking run stays exactly as
/// stored. The explicit lifecycle sweep remains the only thing that re-queues
/// it (positive control).
#[tokio::test]
async fn broker_reads_leave_abandoned_runs_untouched() {
    let (_dir, store) = store().await;
    let mut abandoned = run(
        "r-abandoned",
        vec![task("r-abandoned", "t-a", "alpha", true, 10)],
    );
    abandoned.status = "running".to_string();
    abandoned.finished_at = None;
    abandoned.updated_at = Utc::now() - chrono::Duration::minutes(20);
    store.upsert_benchmark_run(abandoned).await.unwrap();
    let before = store
        .get_benchmark_run("r-abandoned")
        .await
        .unwrap()
        .unwrap();

    let broker = Broker::new(store.clone());
    let _ = broker
        .pivot(BenchmarkPivotQuery {
            group_by: "model".to_string(),
            metric: "pass_rate".to_string(),
            ..Default::default()
        })
        .await
        .unwrap();
    let _ = broker.report(BenchmarkPivotQuery::default()).await.unwrap();

    let after = store
        .get_benchmark_run("r-abandoned")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after.status, before.status, "reads are observational");
    assert_eq!(after.updated_at, before.updated_at);
    assert_eq!(after.metadata, before.metadata);
    assert_eq!(after.task_runs.len(), 1);

    // Positive control: the explicit recovery sweep still recovers the run.
    benchmarks::recover_abandoned_runs(&store).await.unwrap();
    let recovered = store
        .get_benchmark_run("r-abandoned")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(recovered.status, "queued");
    assert!(recovered.metadata.get("requeued_after_abandon").is_some());
}
