//! Full-pipeline scenario coverage against a real project fixture — the
//! "actual project" proof for benchmark mode. A materialized
//! python-coding-project scaffold, a workspace-fixture task over it, and a
//! scripted agent that honors the harness contract (resolves the session's
//! `project_root`, performs the edit a `workspace_patch` call would, and
//! persists the flight receipt the scorer reads). Everything else is the
//! real machinery: workspace isolation (git worktree or copy + baseline),
//! subprocess verification through the allowlisted runner path, git-based
//! changed-file detection, scoring, scorecard persistence, and teardown.
//! The only scripted piece is the model itself.
use super::*;
use crate::{materialize_fixture, validate_definition};
use memory::{FlightReceipt, FlightToolCall, Memory};
use shared::types::{AgentResponse, SESSION_PROJECT_ROOT_KEY};

const EXPECTED_OUTPUT: &str = "HELLO_OXMARK_E2E";
const VERIFY_COMMAND: &str = "uv run --no-project python -m src.main";

/// `uv` gates the verification leg (the allowlist is build/test runners —
/// `python3` directly is not one). Mirrors the `lint.rs` interpreter probe:
/// skip with a visible note where the runner is absent rather than fail
/// the suite on tool availability.
fn uv_available() -> bool {
    std::process::Command::new("uv")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

/// The two ways these tests end are indistinguishable in the pass count
/// (skip and ran both print `ok`), so each ending carries a greppable
/// marker. The audit runbook proves real execution with
/// `cargo test -p benchmarks project_e2e -- --nocapture | grep OXMARK_E2E_RAN`
/// — two marker lines, one per test, and no `OXMARK_E2E_SKIPPED`. CI has no
/// `uv` install step, so green CI has never meant these ran.
fn skip_without_uv() {
    println!(
        "OXMARK_E2E_SKIPPED: uv not on PATH — worktree execution, verification, and \
         changed-file scoring did NOT run"
    );
}

fn e2e_ran_marker(what: &str) {
    println!("OXMARK_E2E_RAN: {what}");
}

fn completed_main_py() -> &'static str {
    "def main() -> None:\n    print(\"HELLO_OXMARK_E2E\")\n\n\nif __name__ == \"__main__\":\n    main()\n"
}

/// The task definition exactly as the authoring metadata teaches a model
/// to write it: workspace fixture, read+patch tool surface, one allowlisted
/// verification command, execution-graded scoring rules.
fn workspace_fixture_task() -> BenchmarkTask {
    let now = Utc::now();
    BenchmarkTask {
        additional_write_roots: Vec::new(),
        turn_text_char_cap: None,
        render_check: None,
        task_id: "complete_program".to_string(),
        benchmark_id: "project-e2e".to_string(),
        ordinal: 0,
        name: "Complete the program".to_string(),
        description: Some(
            "Complete src/main.py so the verification command prints the expected line."
                .to_string(),
        ),
        prompt: format!(
            "Complete src/main.py so that `{VERIFY_COMMAND}` prints exactly {EXPECTED_OUTPUT}."
        ),
        fixture_kind: "workspace".to_string(),
        fixture_ref: Some("fixtures/python-coding-project".to_string()),
        allowed_tools: vec![
            "read".to_string(),
            "grep".to_string(),
            "glob".to_string(),
            "workspace_patch".to_string(),
        ],
        allowed_skills: vec![],
        verification_commands: vec![VERIFY_COMMAND.to_string()],
        scoring_rules: serde_json::json!({
            "expected_output": EXPECTED_OUTPUT,
            "requires_verification": true,
            "requires_changed_file": true,
        }),
        max_iterations: Some(4),
        timeout_seconds: Some(120),
        protected_paths: vec![],
        command_policy: CommandPolicy::default(),
        network_policy: NetworkPolicy::default(),
        attachments: vec![],
        allow_tools_on_image_turns: false,
        harness_features: vec![],
        created_at: now,
        updated_at: now,
    }
}

fn project_definition() -> BenchmarkDefinition {
    let now = Utc::now();
    BenchmarkDefinition {
        benchmark_id: "project-e2e".to_string(),
        name: "Project E2E".to_string(),
        description: None,
        version: 1,
        cell_concurrency: None,
        created_at: now,
        updated_at: now,
        tasks: vec![workspace_fixture_task()],
    }
}

/// What the scripted agent does in the cell workspace.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scenario {
    /// Read the stub, patch it correctly — a passing daily-driver run.
    CompleteTheProgram,
    /// Read the stub and stop — the model that answers without working.
    LeaveTheStubUnfinished,
    /// Complete the task while recording a simulated drained swarm wave.
    CompleteWithSwarm,
}

fn flight_tool_call(receipt_id: &str, ordinal: usize, tool: &str, path: &str) -> FlightToolCall {
    FlightToolCall {
        receipt_id: receipt_id.to_string(),
        ordinal,
        iteration: Some(0),
        tool_name: tool.to_string(),
        arguments: serde_json::json!({"path": path}),
        result_text: Some(format!("{tool} {path}: ok")),
        success: Some(true),
        started_at: Some(Utc::now()),
        finished_at: Some(Utc::now()),
    }
}

struct ScriptedProjectAgent {
    memory: Arc<Store>,
    scenario: Scenario,
}

#[async_trait::async_trait]
impl BenchmarkAgentInvoker for ScriptedProjectAgent {
    async fn process_benchmark_message(
        &self,
        session_id: String,
        _user_message: &str,
        _task_ref: Option<&str>,
        _channel: &str,
        _user_id: Option<&str>,
        _requested: Option<&str>,
        _allowed_tools: &[String],
        _allowed_skills: &[String],
        _additional_write_roots: &[String],
        _harness_features: &[String],
        _hermetic_instructions: bool,
        _command_policy: &CommandPolicy,
        _network_policy: NetworkPolicy,
        _temperature_override: Option<f32>,
        _max_iterations: Option<i64>,
        _turn_text_char_cap: Option<usize>,
        _reasoning_effort_override: Option<&str>,
        _builtin_tool_names: &[&'static str],
        _attachments: &[MessageAttachment],
        _allow_tools_on_image_turns: bool,
        _cancellation: tokio_util::sync::CancellationToken,
    ) -> Result<(Option<String>, AgentResponse)> {
        // Resolve the cell workspace the way every harness tool does: the
        // runner stamps the isolated workspace as the session's
        // project_root before invoking.
        let workspace = self
            .memory
            .get_session_metadata(&session_id)
            .await
            .and_then(|meta| {
                meta.metadata
                    .get(SESSION_PROJECT_ROOT_KEY)
                    .and_then(|value| value.as_str().map(str::to_string))
            })
            .ok_or_else(|| {
                Error::Gateway(
                    "scripted agent: the harness did not stamp the session's project_root"
                        .to_string(),
                )
            })?;
        let receipt_id = format!("e2e-receipt-{session_id}");
        let mut tool_calls = vec![flight_tool_call(&receipt_id, 0, "read", "src/main.py")];
        if self.scenario == Scenario::CompleteWithSwarm {
            let child = shared::swarm::SwarmLedgerChild {
                child_index: 0,
                specialist: "worker".into(),
                task_preview: "task".into(),
                status: shared::swarm::GrubRunStatus::Completed,
                changed_files: 1,
                total_tokens: 10,
                channel_posts: 2,
                channel_reads: 1,
                channel_automatic_deliveries: 0,
            };
            self.memory
                .update_session_metadata(&session_id, |metadata| {
                    shared::swarm::SwarmLedger::record_wave(
                        metadata,
                        &session_id,
                        shared::swarm::SwarmLedgerWave {
                            wave_index: 1,
                            children: vec![child],
                            total_tokens: 10,
                        },
                    )
                    .unwrap();
                })
                .await?;
        }
        if self.scenario != Scenario::LeaveTheStubUnfinished {
            std::fs::write(
                std::path::Path::new(&workspace).join("src/main.py"),
                completed_main_py(),
            )
            .map_err(|error| Error::Gateway(format!("scripted patch failed: {error}")))?;
            tool_calls.push(flight_tool_call(
                &receipt_id,
                1,
                "workspace_patch",
                "src/main.py",
            ));
        }
        let now = Utc::now();
        self.memory
            .upsert_flight_receipt(FlightReceipt {
                receipt_id: receipt_id.clone(),
                kind: "oxloop".to_string(),
                run_id: format!("{session_id}-run"),
                session_id: session_id.clone(),
                thread_id: session_id,
                route_mode: None,
                requested_agent: Some("benchmark".to_string()),
                selected_agent: Some("scripted".to_string()),
                status: "completed".to_string(),
                outcome_reason: None,
                channel: Some("benchmark".to_string()),
                user_id: None,
                model: Some("scripted-model".to_string()),
                trigger: None,
                workspace_path: None,
                branch_name: None,
                base_revision: None,
                head_revision: None,
                started_at: Some(now),
                finished_at: Some(now),
                duration_ms: Some(5),
                total_tool_calls: tool_calls.len(),
                verification_count: 0,
                verification_failed_count: 0,
                approval_count: 0,
                approval_denied_count: 0,
                changed_file_count: 0,
                changes_diff: None,
                final_response: None,
                final_reasoning: None,
                error: None,
                summary: None,
                prompt_tokens: 64,
                completion_tokens: 32,
                total_tokens: 96,
                metadata: serde_json::json!({}),
                created_at: now,
                updated_at: now,
                tool_calls,
                command_approvals: Vec::new(),
                verifications: Vec::new(),
                files: Vec::new(),
                events: Vec::new(),
                skills: Vec::new(),
            })
            .await?;
        Ok((
            Some("scripted".to_string()),
            AgentResponse {
                content: "Completed src/main.py; the program now prints the expected line."
                    .to_string(),
                tool_calls: None,
                tokens_used: Some(96),
                reasoning_content: None,
                files_changed: Some(vec!["src/main.py".to_string()]),
                commits: None,
                budget_unverified_suites: None,
            },
        ))
    }
}

/// Temp SQLite store carrying the definition (so run/task FKs resolve).
async fn project_store() -> (tempfile::TempDir, Arc<Store>) {
    let dir = tempfile::tempdir().unwrap();
    let memory = Memory::load_persistent(dir.path().join("project_e2e.db"))
        .await
        .unwrap();
    memory.upsert_benchmark(project_definition()).await.unwrap();
    (dir, Arc::new(Store::from(memory)))
}

/// Seed a queued run and drive it through the real executor. This is the
/// exact reduction the gateway/CLI/drain-worker surfaces call — only the
/// invoker is scripted.
/// The e2e run ids carry this process, because a cell's isolated workspace is
/// keyed on the run id under a MACHINE-wide temp root. Two test binaries
/// running at once (two worktrees, one machine) would otherwise share
/// `…/benchmark-workspaces/e2e-pass/` and tear each other's cells out mid-run —
/// the observed `cannot change to …: No such file or directory` came from a
/// sibling process's teardown removing a live cell's workspace.
fn e2e_run_id(name: &str) -> String {
    format!("{name}-p{}", std::process::id())
}

async fn execute_project_run(
    run_id: &str,
    scenario: Scenario,
    workspace_root: &std::path::Path,
    store: Arc<Store>,
) -> Result<()> {
    let now = Utc::now();
    let run = BenchmarkRun {
        run_id: run_id.to_string(),
        benchmark_id: "project-e2e".to_string(),
        status: "queued".to_string(),
        target_agents: vec!["auto".to_string()],
        started_at: now,
        finished_at: None,
        score: 0.0,
        passed: 0,
        failed: 0,
        metadata: serde_json::json!({"samples": 1}),
        created_at: now,
        updated_at: now,
        label: None,
        definition_version: Some(1),
        task_runs: Vec::new(),
    };
    store.upsert_benchmark_run(run.clone()).await.unwrap();
    let invoker = ScriptedProjectAgent {
        memory: Arc::clone(&store),
        scenario,
    };
    let ctx = BenchmarkRunContext {
        pricing: Arc::new(|_: &str| None),
        cell_concurrency: 1,

        memory: store,
        scheduler: BenchmarkScheduler::new(1),
        invoker: &invoker,
        supervisor: None,
        generation_id: 0,
        workspace_root: workspace_root.to_path_buf(),
        artifacts_root: None,
    };
    let facts: AgentFacts = [(
        // Keyed by the selected agent the invoker reports — the same way
        // fill_agent_facts resolves a cell's model/provider facts.
        "scripted".to_string(),
        ("scripted-model".to_string(), "local".to_string()),
    )]
    .into_iter()
    .collect();
    let mut definition = project_definition();
    if scenario == Scenario::CompleteWithSwarm {
        definition.tasks[0].harness_features.push("swarm".into());
    }
    run_benchmark(
        &ctx,
        definition,
        run,
        vec!["auto".to_string()],
        Some(0.0),
        facts,
    )
    .await
}

/// A committed git fixture — the daily-driver project shape. The runner
/// must isolate the cell as a detached worktree from HEAD.
fn commit_fixture(workspace: &std::path::Path) {
    for args in [
        vec!["init", "--quiet"],
        vec!["add", "--all"],
        vec![
            "-c",
            "user.name=E2E",
            "-c",
            "user.email=e2e@localhost",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--quiet",
            "-m",
            "fixture",
        ],
    ] {
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(workspace)
            .args(&args)
            .status()
            .expect("git spawns");
        assert!(status.success(), "git {args:?} failed in fixture repo");
    }
}

#[tokio::test]
async fn benchmark_swarm_uptake_persists_with_cell_verdict() {
    if !uv_available() {
        skip_without_uv();
        return;
    }
    let workspace = tempfile::tempdir().unwrap();
    materialize_fixture("python-coding-project", None, workspace.path()).unwrap();
    let (_dir, store) = project_store().await;
    let run_id = e2e_run_id("e2e-swarm-uptake");
    execute_project_run(
        &run_id,
        Scenario::CompleteWithSwarm,
        workspace.path(),
        Arc::clone(&store),
    )
    .await
    .unwrap();
    let run = store.get_benchmark_run(&run_id).await.unwrap().unwrap();
    let cell = &run.task_runs[0];
    assert!(cell.passed, "{:?}", cell.failure_reason);
    assert_eq!(cell.scoring_details["swarm_uptake"]["children"], 1);
    assert_eq!(cell.scoring_details["swarm_uptake"]["channel_posts"], 2);
    e2e_ran_marker("swarm uptake persisted");
}

#[tokio::test]
async fn committed_project_runs_edits_verifies_and_scores_end_to_end() {
    if !uv_available() {
        skip_without_uv();
        return;
    }
    let workspace = tempfile::tempdir().unwrap();
    materialize_fixture("python-coding-project", None, workspace.path()).unwrap();
    commit_fixture(workspace.path());

    let definition = project_definition();
    assert!(
        validate_definition(&definition).is_empty(),
        "the fixture task must satisfy the authoring contract"
    );
    let (_dir, store) = project_store().await;
    let run_id = e2e_run_id("e2e-pass");
    execute_project_run(
        &run_id,
        Scenario::CompleteTheProgram,
        workspace.path(),
        Arc::clone(&store),
    )
    .await
    .unwrap();

    let run = store
        .get_benchmark_run(&run_id)
        .await
        .unwrap()
        .expect("run row exists");
    assert_eq!(run.status, "complete");
    assert_eq!(run.passed, 1);
    assert_eq!(run.failed, 0);
    assert!((run.score - 1.0).abs() < 1e-9);

    let cell = run.task_runs.first().expect("one task cell");
    assert!(cell.passed, "failure: {:?}", cell.failure_reason);
    assert_eq!(cell.model.as_deref(), Some("scripted-model"));
    assert_eq!(cell.provider_type.as_deref(), Some("local"));
    assert_eq!(
        cell.changed_file_count, 1,
        "the patch is detected as a change"
    );
    assert_eq!(cell.tool_call_count, 2, "read + workspace_patch");
    assert_eq!(cell.verification_count, 1);
    assert_eq!(cell.verification_failed_count, 0);
    assert!(cell.failure_reason.is_none());
    // maj@k bookkeeping is recorded even at k=1.
    assert_eq!(cell.scoring_details["samples"]["count"], 1);
    assert_eq!(cell.scoring_details["samples"]["passed"], 1);

    // The scorecard persisted and reports the pass.
    let scorecard = store
        .get_benchmark_scorecard(&run_id, "markdown")
        .await
        .unwrap()
        .expect("scorecard persisted");
    assert_eq!(scorecard.run_id, run_id);
    assert!(
        scorecard.content.contains("Score: 1.00"),
        "{}",
        scorecard.content
    );
    assert!(
        scorecard.content.contains("Passed: 1"),
        "{}",
        scorecard.content
    );

    // Isolation: the source project is untouched — the agent worked in the
    // detached worktree, and the run's workspace tree was torn down.
    let source_main = std::fs::read_to_string(
        workspace
            .path()
            .join("fixtures/python-coding-project/src/main.py"),
    )
    .unwrap();
    assert!(
        source_main.contains("TODO"),
        "the source fixture must keep its stub"
    );
    assert!(
        !crate::benchmark_workspaces_root()
            .join(crate::safe_component(&run_id))
            .exists(),
        "the run's isolated workspace must be torn down"
    );

    // The flight receipt captured the real execution evidence: the
    // worktree strategy, the verification command's output, and the diff.
    let receipts = store
        .list_flight_receipts(FlightReceiptQuery {
            thread_id: Some(format!("benchmark-task:{run_id}:0:0")),
            kind: Some("oxloop".to_string()),
            limit: 1,
            include_children: true,
            ..Default::default()
        })
        .await
        .unwrap();
    let receipt = receipts.first().expect("cell receipt persisted");
    assert_eq!(
        receipt.metadata["workspace_strategy"], "detached_git_worktree",
        "a committed fixture must isolate via a detached worktree"
    );
    assert_eq!(receipt.changed_file_count, 1);
    assert_eq!(receipt.files.len(), 1);
    assert!(receipt.files[0].path.ends_with("main.py"));
    assert_eq!(receipt.verifications.len(), 1);
    assert!(receipt.verifications[0].success);
    assert!(
        receipt.verifications[0].output.contains(EXPECTED_OUTPUT),
        "verification output: {}",
        receipt.verifications[0].output
    );
    // The list projection NULLs changes_diff (no list consumer reads the
    // potentially-large diff); the recovery capture is the single-receipt
    // read's contract.
    let full = store
        .get_flight_receipt(&receipt.receipt_id)
        .await
        .unwrap()
        .expect("receipt row exists");
    assert!(
        full.changes_diff
            .as_deref()
            .is_some_and(|diff| diff.contains("main.py")),
        "the produced code is captured for recovery after teardown"
    );
    e2e_ran_marker("committed_project — worktree isolation, verification, changed-file scoring");
}

#[tokio::test]
async fn unfinished_project_fails_every_execution_rule_not_just_the_first() {
    if !uv_available() {
        skip_without_uv();
        return;
    }
    // No git repo: an uncommitted fixture directory isolates via copy +
    // local baseline — the other half of the isolation strategy pair.
    let workspace = tempfile::tempdir().unwrap();
    materialize_fixture("python-coding-project", None, workspace.path()).unwrap();

    let (_dir, store) = project_store().await;
    let run_id = e2e_run_id("e2e-fail");
    execute_project_run(
        &run_id,
        Scenario::LeaveTheStubUnfinished,
        workspace.path(),
        Arc::clone(&store),
    )
    .await
    .unwrap();

    let run = store
        .get_benchmark_run(&run_id)
        .await
        .unwrap()
        .expect("run row exists");
    // The RUN completes; the CELL fails — a lazy model is a scored 0, not
    // a harness error.
    assert_eq!(run.status, "complete");
    assert_eq!(run.passed, 0);
    assert_eq!(run.failed, 1);
    let cell = run.task_runs.first().expect("one task cell");
    assert!(!cell.passed);
    assert_eq!(cell.score, 0.0);
    assert_eq!(cell.changed_file_count, 0);
    assert_eq!(cell.verification_failed_count, 1);
    let reason = cell.failure_reason.as_deref().expect("failure explained");
    assert!(
        reason.contains("verification"),
        "requires_verification must fire: {reason}"
    );
    assert!(
        reason.contains("output missing"),
        "expected_output must fire: {reason}"
    );
    assert!(
        reason.contains("missing changed-file record"),
        "requires_changed_file must fire: {reason}"
    );

    // Copy-strategy receipt evidence.
    let receipts = store
        .list_flight_receipts(FlightReceiptQuery {
            thread_id: Some(format!("benchmark-task:{run_id}:0:0")),
            kind: Some("oxloop".to_string()),
            limit: 1,
            include_children: true,
            ..Default::default()
        })
        .await
        .unwrap();
    let receipt = receipts.first().expect("cell receipt persisted");
    assert_eq!(receipt.metadata["workspace_strategy"], "copy");
    assert_eq!(receipt.changed_file_count, 0);
    e2e_ran_marker("unfinished_project — copy isolation, every execution rule fires");
}
