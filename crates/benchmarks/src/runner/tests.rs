//! Coverage for the run-lifecycle recovery + resume paths.
//!
//! These tests use a tempdir-backed SQLite store via `Memory::load_persistent`
//! so they exercise the real persistence layer (upsert/list/get). The
//! runner's resume-skip lives inside `execute_benchmark_run`
//! which needs a full scheduler/invoker harness; the recovery functions are
//! directly testable and are the correctness-critical half of "no orphaned
//! runs."
use super::*;
use chrono::Utc;
use memory::{BenchmarkDefinition, Memory};
use shared::command_policy::{CommandPolicy, NetworkPolicy};

#[test]
fn benchmark_swarm_uptake_requires_matching_measured_ledger() {
    use shared::swarm::{GrubRunStatus, SwarmLedger, SwarmLedgerChild, SwarmLedgerWave};
    let mut metadata = SessionMetadata::new();
    assert!(benchmark_swarm_uptake(&metadata, "sample").is_none());
    let wave = SwarmLedgerWave {
        wave_index: 1,
        children: vec![SwarmLedgerChild {
            child_index: 0,
            specialist: "worker".into(),
            task_preview: "task".into(),
            status: GrubRunStatus::Completed,
            changed_files: 0,
            total_tokens: 10,
            channel_posts: 2,
            channel_reads: 1,
            channel_automatic_deliveries: 3,
        }],
        total_tokens: 10,
    };
    SwarmLedger::record_wave(&mut metadata, "sample", wave).unwrap();
    assert!(benchmark_swarm_uptake(&metadata, "other").is_none());
    let uptake = benchmark_swarm_uptake(&metadata, "sample").unwrap();
    assert_eq!(uptake["children"], 1);
    assert_eq!(uptake["children_posted"], 1);
    assert_eq!(uptake["channel_posts"], 2);
    assert_eq!(uptake["channel_reads"], 1);
}

/// A run id unique to this test: the cell workspace lives under a global temp
/// root keyed by the run id, so a fixed id would collide with the leftovers
/// of the previous run.
fn run_id() -> String {
    format!(
        "run-scaffold-{}",
        Utc::now().timestamp_nanos_opt().unwrap_or_default()
    )
}

/// A cell whose fixture the configured workspace does not have still runs:/// the runner materializes the built-in scaffold into the cell's own
/// workspace, so a suite does not die because the operator points the app
/// at another repo.
#[test]
fn a_cell_materializes_a_named_scaffold_when_the_workspace_lacks_the_fixture() {
    let workspace = tempfile::tempdir().unwrap();
    let now = Utc::now();
    let task = BenchmarkTask {
        additional_write_roots: Vec::new(),
        turn_text_char_cap: None,
        render_check: None,
        task_id: "needle".to_string(),
        benchmark_id: "long-horizon-agentic".to_string(),
        ordinal: 0,
        name: "Needle".to_string(),
        description: None,
        prompt: "test prompt".to_string(),
        fixture_kind: "workspace".to_string(),
        fixture_ref: Some("fixtures/long-horizon-agentic".to_string()),
        allowed_tools: vec![],
        allowed_skills: vec![],
        verification_commands: vec![],
        scoring_rules: serde_json::json!({}),
        max_iterations: None,
        timeout_seconds: None,
        protected_paths: vec![],
        command_policy: CommandPolicy::default(),
        network_policy: NetworkPolicy::default(),
        attachments: vec![],
        allow_tools_on_image_turns: false,
        harness_features: Vec::new(),
        created_at: now,
        updated_at: now,
    };
    let prepared =
        super::prepare_benchmark_task_workspace(workspace.path(), &task, &run_id(), 0, 0)
            .unwrap()
            .expect("a workspace-fixture task prepares a workspace");
    assert!(
        std::path::Path::new(&prepared.workspace_path)
            .join("pyproject.toml")
            .is_file(),
        "the scaffold is in the cell's own workspace: {}",
        prepared.workspace_path
    );
    assert!(
        !workspace.path().join("fixtures").exists(),
        "the configured workspace is never written by this path"
    );
}

/// Stand up a temp SQLite store with the oxmark-14 definition + one task
/// present (so the benchmark_runs and benchmark_task_runs FKs resolve),
/// wrapped in the RwLock the recovery fns expect. The TempDir is returned
/// so the caller keeps it alive for the test's duration.
async fn store() -> (tempfile::TempDir, Arc<Store>) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recovery_test.db");
    let memory = Memory::load_persistent(&path).await.unwrap();
    let now = Utc::now();
    memory
        .upsert_benchmark(BenchmarkDefinition {
            benchmark_id: "oxmark-14".to_string(),
            name: "OxMark 14".to_string(),
            description: None,
            version: 3,
            cell_concurrency: None,
            created_at: now,
            updated_at: now,
            tasks: vec![BenchmarkTask {
                additional_write_roots: Vec::new(),
                turn_text_char_cap: None,
                render_check: None,
                task_id: "constraint_discovery".to_string(),
                benchmark_id: "oxmark-14".to_string(),
                ordinal: 0,
                name: "Constraint Discovery".to_string(),
                description: None,
                prompt: "test prompt".to_string(),
                fixture_kind: "none".to_string(),
                fixture_ref: None,
                allowed_tools: vec![],
                allowed_skills: vec![],
                verification_commands: vec![],
                scoring_rules: serde_json::json!({}),
                max_iterations: None,
                timeout_seconds: None,
                protected_paths: vec![],
                command_policy: CommandPolicy::default(),
                network_policy: NetworkPolicy::default(),
                attachments: vec![],
                allow_tools_on_image_turns: false,
                harness_features: Vec::new(),
                created_at: now,
                updated_at: now,
            }],
        })
        .await
        .unwrap();
    (dir, Arc::new(Store::from(memory)))
}

/// Build a run in a non-terminal status with one already-completed task
/// cell (so we can assert resume preserves task_runs across re-queue).
fn fixture_run(run_id: &str, status: &str) -> BenchmarkRun {
    let now = Utc::now();
    BenchmarkRun {
        run_id: run_id.to_string(),
        benchmark_id: "oxmark-14".to_string(),
        status: status.to_string(),
        target_agents: vec!["lm_studio".to_string()],
        started_at: now,
        finished_at: None,
        score: 0.0,
        passed: 0,
        failed: 0,
        metadata: serde_json::json!({}),
        created_at: now,
        updated_at: now,
        label: None,
        definition_version: None,
        task_runs: vec![BenchmarkTaskRun {
            cached_input_tokens: 0,
            cache_write_tokens: 0,
            cache_miss_tokens: 0,
            cache_breakdown_calls: 0,
            estimated_cost_usd: None,
            pricing_revision: None,

            task_run_id: format!("{run_id}-task-1"),
            run_id: run_id.to_string(),
            task_id: "constraint_discovery".to_string(),
            target_agent: "lm_studio".to_string(),
            requested_agent: Some("benchmark".to_string()),
            selected_agent: Some("lm_studio".to_string()),
            model: Some("qwen3.5-4b-mlx".to_string()),
            provider_type: Some("local".to_string()),
            receipt_id: None,
            status: "passed".to_string(),
            score: 1.0,
            passed: true,
            duration_ms: Some(0),
            tool_call_count: 0,
            disallowed_tool_attempt_count: 0,
            verification_count: 0,
            verification_failed_count: 0,
            changed_file_count: 0,
            failure_reason: None,
            failure_category: None,
            prompt_tokens: 0,
            completion_tokens: 0,
            total_tokens: 0,
            scoring_details: serde_json::json!({}),
            review_state: None,
            review_note: None,
            reviewed_at: None,
            created_at: now,
            updated_at: now,
        }],
    }
}

#[tokio::test]
async fn a_terminal_persist_with_a_live_definition_lands() {
    let (_dir, memory) = store().await;
    let run = fixture_run("run-definition-live", "running");
    let outcome = persist_terminal_state(&memory, &run, "failed").await;
    assert!(
        matches!(outcome, TerminalPersist::Persisted),
        "a live definition's terminal state persists"
    );
    assert!(
        memory
            .get_benchmark_run("run-definition-live")
            .await
            .unwrap()
            .is_some(),
        "the row is stored"
    );
}

#[tokio::test]
async fn a_terminal_persist_for_a_definition_deleted_mid_run_is_abandoned() {
    // The live reproduction: the operator deletes the benchmark definition while
    // the run is in flight. The delete cascades the run row away, so the
    // runner's terminal persist is a resurrection attempt that fails with
    // `FOREIGN KEY constraint failed` and logs "may appear stuck until the
    // reaper sweep". It must be recognised as a deleted definition and dropped.
    let (_dir, memory) = store().await;
    memory.delete_benchmark("oxmark-14").await.unwrap();
    let mut run = fixture_run("run-definition-gone", "running");
    run.status = "failed".to_string();
    let outcome = persist_terminal_state(&memory, &run, "failed").await;
    assert!(
        matches!(outcome, TerminalPersist::DefinitionGone),
        "a deleted definition is reported, not retried"
    );
    assert!(
        memory
            .get_benchmark_run("run-definition-gone")
            .await
            .unwrap()
            .is_none(),
        "the runner must not resurrect the cascaded run row"
    );
}

#[tokio::test]
async fn startup_recovery_requeues_running_runs_and_preserves_task_runs() {
    let (_dir, memory) = store().await;
    let run = fixture_run("run-startup-1", "running");
    memory.upsert_benchmark_run(run.clone()).await.unwrap();

    let recovered = recover_orphaned_runs_on_startup(&memory).await.unwrap();
    assert_eq!(recovered, 1, "one run should be re-queued");

    let after = memory
        .get_benchmark_run("run-startup-1")
        .await
        .unwrap()
        .expect("run still exists");
    assert_eq!(
        after.status, "queued",
        "running run is re-queued, not failed"
    );
    assert_eq!(
        after.task_runs.len(),
        1,
        "completed task cells are preserved for resume"
    );
    assert!(
        after.metadata.get("resumed_after_restart").is_some(),
        "restart marker is stamped"
    );
    // started_at must not be reset — resume keeps the original start time.
    assert_eq!(after.started_at, run.started_at);
    // finished_at must remain None (the run is not terminal).
    assert!(after.finished_at.is_none());
}

#[tokio::test]
async fn startup_recovery_never_steals_a_live_lease() {
    // The collision: a second CLI's startup recovery released the
    // first process's healthy lease mid-cell; the owner's heartbeat found no
    // row and cancelled a run it was winning. A live lease = another process
    // owns the run — startup recovery must leave both the run AND the lease
    // untouched.
    let (_dir, memory) = store().await;
    memory
        .upsert_benchmark_run(fixture_run("run-live-owner", "running"))
        .await
        .unwrap();
    let now = chrono::Utc::now().to_rfc3339();
    let expires = (chrono::Utc::now() + chrono::Duration::seconds(60)).to_rfc3339();
    let claimed = memory
        .claim_benchmark_lease("run-live-owner", &now, &expires, 8)
        .await
        .unwrap();
    assert!(claimed, "precondition: the live lease is held");

    let recovered = recover_orphaned_runs_on_startup(&memory).await.unwrap();
    assert_eq!(
        recovered, 0,
        "a run with a live lease belongs to another process — not an orphan"
    );
    let after = memory
        .get_benchmark_run("run-live-owner")
        .await
        .unwrap()
        .expect("run still exists");
    assert_eq!(after.status, "running", "the owner's run keeps running");
    assert!(
        after.metadata.get("resumed_after_restart").is_none(),
        "no restart marker on a run that never restarted"
    );
    let live = memory
        .count_live_benchmark_leases(&chrono::Utc::now().to_rfc3339())
        .await
        .unwrap();
    assert_eq!(live, 1, "the live lease row must survive recovery");
}

#[tokio::test]
async fn stale_conditioned_release_spares_a_mid_sweep_claim() {
    // The TOCTOU behind the unconditional release: a queued run claims a
    // lease (a worker picks it up) while the recovery sweep is walking the
    // queue. The conditioned release must refuse any lease acquired after
    // the sweep start, and still release the genuinely-stale direction.
    let (_dir, memory) = store().await;
    memory
        .upsert_benchmark_run(fixture_run("run-mid-sweep", "queued"))
        .await
        .unwrap();
    let claimed_at = chrono::Utc::now().to_rfc3339();
    let expires = (chrono::Utc::now() + chrono::Duration::seconds(60)).to_rfc3339();
    assert!(
        memory
            .claim_benchmark_lease("run-mid-sweep", &claimed_at, &expires, 8)
            .await
            .unwrap(),
        "precondition: the worker holds the lease"
    );

    // A sweep that began BEFORE the claim must not release it.
    let sweep_started_early = (chrono::Utc::now() - chrono::Duration::seconds(1)).to_rfc3339();
    let released = memory
        .release_stale_benchmark_lease("run-mid-sweep", &sweep_started_early)
        .await
        .unwrap();
    assert!(
        !released,
        "a lease claimed after the sweep began belongs to a live worker"
    );
    let live = memory
        .list_live_benchmark_lease_run_ids(&chrono::Utc::now().to_rfc3339())
        .await
        .unwrap();
    assert!(
        live.iter().any(|id| id == "run-mid-sweep"),
        "the mid-sweep claim survives"
    );

    // A sweep that began AFTER the claim releases it (the crashed-process
    // direction the recovery sweep exists for).
    let sweep_started_late = chrono::Utc::now().to_rfc3339();
    let released = memory
        .release_stale_benchmark_lease("run-mid-sweep", &sweep_started_late)
        .await
        .unwrap();
    assert!(
        released,
        "a pre-sweep lease is the recovery sweep's to drop"
    );
}

#[tokio::test]
async fn startup_recovery_requeues_queued_runs_too() {
    let (_dir, memory) = store().await;
    memory
        .upsert_benchmark_run(fixture_run("run-startup-2", "queued"))
        .await
        .unwrap();

    let recovered = recover_orphaned_runs_on_startup(&memory).await.unwrap();
    assert_eq!(recovered, 1);

    let after = memory
        .get_benchmark_run("run-startup-2")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after.status, "queued");
}

#[tokio::test]
async fn startup_recovery_leaves_terminal_runs_alone() {
    let (_dir, memory) = store().await;
    memory
        .upsert_benchmark_run(fixture_run("run-startup-3", "partial"))
        .await
        .unwrap();

    let recovered = recover_orphaned_runs_on_startup(&memory).await.unwrap();
    assert_eq!(recovered, 0, "terminal runs are not touched");

    let after = memory
        .get_benchmark_run("run-startup-3")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after.status, "partial");
}

#[tokio::test]
async fn abandon_recovery_skips_recently_touched_runs() {
    // A run updated moments ago is still being executed (or freshly queued)
    // and must NOT be swept — the wall-clock cutoff protects active runs.
    let (_dir, memory) = store().await;
    let mut run = fixture_run("run-abandon-1", "running");
    run.updated_at = Utc::now();
    memory.upsert_benchmark_run(run).await.unwrap();

    recover_abandoned_runs(&memory).await.unwrap();

    let after = memory
        .get_benchmark_run("run-abandon-1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        after.status, "running",
        "recently-touched run is left alone"
    );
}

#[tokio::test]
async fn abandon_recovery_skips_runs_with_live_leases() {
    // A run whose `updated_at` is long stale but which still holds a LIVE
    // lease is provably alive (the owner heartbeats every 20s) — e.g. a
    // 900s task cell that simply hasn't stamped progress yet. The sweep
    // must NOT reap it (the CRITICAL-002 misfire).
    let (_dir, memory) = store().await;
    let mut run = fixture_run("run-abandon-live-lease", "running");
    run.updated_at = Utc::now() - ChronoDuration::minutes(20);
    memory.upsert_benchmark_run(run).await.unwrap();
    // Claim a lease that is still valid at sweep time.
    let now = Utc::now().to_rfc3339();
    let expires = (Utc::now() + ChronoDuration::minutes(5)).to_rfc3339();
    memory
        .claim_benchmark_lease("run-abandon-live-lease", &now, &expires, 8)
        .await
        .unwrap();

    recover_abandoned_runs(&memory).await.unwrap();

    let after = memory
        .get_benchmark_run("run-abandon-live-lease")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        after.status, "running",
        "stale-but-leased run must not be reaped"
    );
}

#[tokio::test]
async fn abandon_recovery_requeues_stale_unleased_runs() {
    let (_dir, memory) = store().await;
    let mut run = fixture_run("run-abandon-2", "running");
    // Push updated_at past the 15-minute staleness threshold, with no
    // lease — a genuinely abandoned run (crashed process).
    run.updated_at = Utc::now() - ChronoDuration::minutes(20);
    memory.upsert_benchmark_run(run).await.unwrap();

    recover_abandoned_runs(&memory).await.unwrap();

    let after = memory
        .get_benchmark_run("run-abandon-2")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after.status, "queued", "stale unleased run is re-queued");
    assert_eq!(after.task_runs.len(), 1, "task_runs preserved");
    assert!(
        after.metadata.get("requeued_after_abandon").is_some(),
        "abandon marker is stamped"
    );
}

#[tokio::test]
async fn sample_session_carries_project_root_for_swarm_children() {
    // At samples > 1, the runner creates a sample-specific session
    // (`<execution_session_id>:s<idx>`) distinct from the execution
    // session. Without stamping `oxagent.project_root` on it, swarm
    // children spawned during the cell resolve the config-default
    // Workspace instead of the isolated cell workspace (
    // finding: swarm_parallel_modules was floor across all profiles at
    // samples 3 because every child got the wrong workspace).
    //
    // The test drives the runner's real metadata producer
    // (`benchmark_session_metadata`) — the same call the sample loop
    // makes — persists it through the real create_session path, and
    // verifies `session_workspace` / `selected_project_root` can resolve
    // the cell workspace from the stored row.
    let (_dir, memory) = store().await;
    let cell_workspace = "/tmp/oxmark-cell-workspace";
    let sample_session_id = "benchmark-task:test-sample-session:0:0:s1";

    let sample_meta = benchmark_session_metadata(Some(cell_workspace), None);
    memory
        .create_session(sample_session_id.to_string(), sample_meta)
        .await
        .unwrap();

    // The sample session must carry project_root so swarm children
    // (and other harness tools) resolve the cell workspace.
    let stored = memory
        .get_session_metadata(&sample_session_id.to_string())
        .await
        .expect("sample session exists");
    let resolved = stored
        .metadata
        .get(shared::types::SESSION_PROJECT_ROOT_KEY)
        .and_then(serde_json::Value::as_str);
    assert_eq!(
        resolved,
        Some(cell_workspace),
        "sample session must carry the cell workspace as project_root"
    );
}

// ── F1 (audit ledger): supervised-run terminal transitions ──────────────────
//
// A successful supervised run must transition the run-level ticket
// `Completed`. The runner's terminal status used to land only in the
// `finalize_run` clone (execute_benchmark_run), so the supervised match saw
// the pre-execution "running" status — and even with the status threaded,
// the arm compared against a "completed" vocabulary nothing writes
// (finalize_run says "complete"). Every successful run published `Failed`
// to the supervisor's live registry — observable by the command-center
// snapshot between transition and remove.

#[derive(Debug, Default)]
struct RecordingSupervisor {
    registered: std::sync::Mutex<Vec<String>>,
    transitions: std::sync::Mutex<Vec<(String, shared::supervisor::RunStatus)>>,
    removed: std::sync::Mutex<Vec<String>>,
    /// A live token per registered run, the way the host registry mints one —
    /// a test fires it to play the Command Center's cancel.
    tokens: std::sync::Mutex<HashMap<String, tokio_util::sync::CancellationToken>>,
}

#[async_trait::async_trait]
impl shared::supervisor::RunSupervisor for RecordingSupervisor {
    async fn register(&self, ticket: shared::supervisor::RunTicket) -> shared::error::Result<()> {
        self.registered.lock().unwrap().push(ticket.run_id.clone());
        self.tokens
            .lock()
            .unwrap()
            .insert(ticket.run_id, tokio_util::sync::CancellationToken::new());
        Ok(())
    }

    async fn transition(
        &self,
        run_id: &str,
        status: shared::supervisor::RunStatus,
    ) -> shared::error::Result<()> {
        self.transitions
            .lock()
            .unwrap()
            .push((run_id.to_string(), status));
        Ok(())
    }

    async fn cancel(
        &self,
        _run_id: &str,
        _expected_generation: Option<u64>,
    ) -> shared::error::Result<()> {
        Ok(())
    }

    async fn pause(&self, _run_id: &str) -> shared::error::Result<()> {
        Ok(())
    }

    async fn resume(&self, _run_id: &str) -> shared::error::Result<()> {
        Ok(())
    }

    async fn pause_signal(&self, _run_id: &str) -> Option<shared::supervisor::RunPauseSignal> {
        None
    }

    async fn cancellation_token(
        &self,
        run_id: &str,
    ) -> Option<tokio_util::sync::CancellationToken> {
        self.tokens.lock().unwrap().get(run_id).cloned()
    }

    async fn snapshot(
        &self,
        _run_id: &str,
    ) -> shared::error::Result<Option<shared::supervisor::RunSnapshot>> {
        Ok(None)
    }

    async fn active_runs(&self) -> shared::error::Result<Vec<shared::supervisor::RunSnapshot>> {
        Ok(Vec::new())
    }

    async fn session_runs(
        &self,
        _session_id: &str,
    ) -> shared::error::Result<Vec<shared::supervisor::RunSnapshot>> {
        Ok(Vec::new())
    }

    async fn remove(&self, run_id: &str) -> shared::error::Result<()> {
        self.removed.lock().unwrap().push(run_id.to_string());
        Ok(())
    }

    async fn drain(&self, _timeout: std::time::Duration) -> shared::error::Result<usize> {
        Ok(0)
    }
}

/// A scripted invoker whose cells always answer successfully with no tool
/// calls — the minimal shape that scores `passed` under empty scoring rules
/// with no receipt (no error, zero disallowed tools, nothing else to AND).
/// Records the `hermetic_instructions` flag per invocation so tests can pin
/// the runner's fixture-kind → hermeticity mapping.
#[derive(Debug, Default)]
struct PassAgent {
    hermetic_flags: std::sync::Mutex<Vec<bool>>,
}

#[async_trait::async_trait]
impl BenchmarkAgentInvoker for PassAgent {
    async fn process_benchmark_message(
        &self,
        _session_id: String,
        _user_message: &str,
        _task_ref: Option<&str>,
        _channel: &str,
        _user_id: Option<&str>,
        _requested_agent: Option<&str>,
        _allowed_tools: &[String],
        _allowed_skills: &[String],
        _additional_write_roots: &[String],
        _harness_features: &[String],
        hermetic_instructions: bool,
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
    ) -> shared::error::Result<(Option<String>, AgentResponse)> {
        self.hermetic_flags
            .lock()
            .unwrap()
            .push(hermetic_instructions);
        Ok((
            Some("scripted".to_string()),
            AgentResponse {
                content: "done".to_string(),
                tool_calls: None,
                tokens_used: Some(8),
                reasoning_content: None,
                files_changed: None,
                commits: None,
                budget_unverified_suites: None,
            },
        ))
    }
}

#[test]
fn external_fixture_tasks_skip_host_workspace_prep() {
    // External tasks have no host-side fixture: prep must return None
    // without touching the workspace root (Pier's container is the fixture).
    let task = BenchmarkTask {
        additional_write_roots: Vec::new(),
        turn_text_char_cap: None,
        render_check: None,
        task_id: "fix-git".to_string(),
        benchmark_id: "terminal-bench-21".to_string(),
        ordinal: 0,
        name: "fix-git".to_string(),
        description: None,
        prompt: "recover the lost commits".to_string(),
        fixture_kind: "external".to_string(),
        fixture_ref: Some("terminal-bench-21/fix-git".to_string()),
        allowed_tools: vec![],
        allowed_skills: vec![],
        verification_commands: vec![],
        scoring_rules: serde_json::json!({ "external_reward": true }),
        max_iterations: None,
        timeout_seconds: None,
        protected_paths: vec![],
        command_policy: CommandPolicy::default(),
        network_policy: NetworkPolicy::default(),
        attachments: vec![],
        allow_tools_on_image_turns: false,
        harness_features: Vec::new(),
        created_at: Utc::now(),
        updated_at: Utc::now(),
    };
    let prepared = prepare_benchmark_task_workspace(
        std::path::Path::new("/nonexistent-workspace-root"),
        &task,
        "run-1",
        0,
        0,
    );
    assert!(prepared.unwrap().is_none());
}

/// Stand up a store whose definition has one inline-fixture task with no
/// verification, no allowed tools, and no scoring rules — the minimal cell
/// that passes without a workspace.
async fn store_with_inline_task() -> (tempfile::TempDir, Arc<Store>) {
    store_with_inline_tasks(1).await
}

/// The same minimal cell repeated `count` times, with distinct ids and ordinals —
/// the matrix a fan-out test needs.
async fn store_with_inline_tasks(count: usize) -> (tempfile::TempDir, Arc<Store>) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("supervised_test.db");
    let memory = Memory::load_persistent(&path).await.unwrap();
    let now = Utc::now();
    memory
        .upsert_benchmark(BenchmarkDefinition {
            benchmark_id: "supervised-e2e".to_string(),
            name: "Supervised E2E".to_string(),
            description: None,
            version: 1,
            cell_concurrency: None,
            created_at: now,
            updated_at: now,
            tasks: (0..count)
                .map(|ordinal| BenchmarkTask {
                    additional_write_roots: Vec::new(),
                    turn_text_char_cap: None,
                    render_check: None,
                    task_id: if ordinal == 0 {
                        "answer_only".to_string()
                    } else {
                        format!("task_{ordinal}")
                    },
                    benchmark_id: "supervised-e2e".to_string(),
                    ordinal: ordinal as i64,
                    name: format!("Cell {ordinal}"),
                    description: None,
                    prompt: "test prompt".to_string(),
                    fixture_kind: "inline".to_string(),
                    fixture_ref: None,
                    allowed_tools: vec![],
                    allowed_skills: vec![],
                    verification_commands: vec![],
                    scoring_rules: serde_json::json!({}),
                    max_iterations: None,
                    timeout_seconds: None,
                    protected_paths: vec![],
                    command_policy: CommandPolicy::default(),
                    network_policy: NetworkPolicy::default(),
                    attachments: vec![],
                    allow_tools_on_image_turns: false,
                    harness_features: Vec::new(),
                    created_at: now,
                    updated_at: now,
                })
                .collect(),
        })
        .await
        .unwrap();
    (dir, Arc::new(Store::from(memory)))
}

fn queued_run(run_id: &str) -> BenchmarkRun {
    let now = Utc::now();
    BenchmarkRun {
        run_id: run_id.to_string(),
        benchmark_id: "supervised-e2e".to_string(),
        status: "queued".to_string(),
        target_agents: vec!["scripted".to_string()],
        started_at: now,
        finished_at: None,
        score: 0.0,
        passed: 0,
        failed: 0,
        metadata: serde_json::json!({ "samples": 1 }),
        created_at: now,
        updated_at: now,
        label: None,
        definition_version: None,
        task_runs: vec![],
    }
}

/// An `inline` fixture puts the cell on the configured workspace itself, so
/// the scoped agent must run hermetic (workspace instruction tiers stripped);
/// a `fixture_ref`-backed cell carries authored fixture content only, so it
/// must not. Pins the runner-side half of the inline-cell hermeticity
/// contract; the scoped-config half lives in the agent crate's
/// `scoped_benchmark_config` tests.
#[tokio::test]
async fn hermetic_instructions_follows_fixture_kind() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("AGENTS.md"), "operator conventions").unwrap();
    let fixture = dir.path().join("fixture-src");
    std::fs::create_dir_all(&fixture).unwrap();
    std::fs::write(fixture.join("main.py"), "print(1)\n").unwrap();

    let memory = Memory::load_persistent(&dir.path().join("hermetic_test.db"))
        .await
        .unwrap();
    let now = Utc::now();
    let inline_task = BenchmarkTask {
        additional_write_roots: Vec::new(),
        turn_text_char_cap: None,
        render_check: None,
        task_id: "inline_answer".to_string(),
        benchmark_id: "hermetic-e2e".to_string(),
        ordinal: 0,
        name: "Inline Answer".to_string(),
        description: None,
        prompt: "test prompt".to_string(),
        fixture_kind: "inline".to_string(),
        fixture_ref: None,
        allowed_tools: vec![],
        allowed_skills: vec![],
        verification_commands: vec![],
        scoring_rules: serde_json::json!({}),
        max_iterations: None,
        timeout_seconds: None,
        protected_paths: vec![],
        command_policy: CommandPolicy::default(),
        network_policy: NetworkPolicy::default(),
        attachments: vec![],
        allow_tools_on_image_turns: false,
        harness_features: Vec::new(),
        created_at: now,
        updated_at: now,
    };
    let mut fixture_task = inline_task.clone();
    fixture_task.task_id = "fixture_cell".to_string();
    fixture_task.name = "Fixture Cell".to_string();
    fixture_task.ordinal = 1;
    fixture_task.fixture_kind = "workspace".to_string();
    fixture_task.fixture_ref = Some("fixture-src".to_string());
    memory
        .upsert_benchmark(BenchmarkDefinition {
            benchmark_id: "hermetic-e2e".to_string(),
            name: "Hermetic E2E".to_string(),
            description: None,
            version: 1,
            cell_concurrency: None,
            created_at: now,
            updated_at: now,
            tasks: vec![inline_task, fixture_task],
        })
        .await
        .unwrap();
    let memory = Arc::new(Store::from(memory));

    let mut run = queued_run("run-hermetic-flags");
    run.benchmark_id = "hermetic-e2e".to_string();
    memory.upsert_benchmark_run(run.clone()).await.unwrap();
    let benchmark = memory
        .get_benchmark("hermetic-e2e")
        .await
        .unwrap()
        .expect("definition exists");

    let scheduler = BenchmarkScheduler::new(1);
    let invoker = PassAgent::default();
    let ctx = BenchmarkRunContext {
        pricing: Arc::new(|_: &str| None),
        cell_concurrency: 1,

        memory: Arc::clone(&memory),
        scheduler,
        invoker: &invoker,
        supervisor: None,
        generation_id: 0,
        workspace_root: dir.path().to_path_buf(),
        artifacts_root: None,
    };
    run_benchmark(
        &ctx,
        benchmark,
        run,
        vec!["scripted".to_string()],
        None,
        HashMap::new(),
    )
    .await
    .expect("run succeeds");

    let flags = invoker.hermetic_flags.lock().unwrap().clone();
    assert_eq!(
        flags,
        vec![true, false],
        "inline fixture ⇒ hermetic; fixture_ref-backed cell ⇒ not hermetic"
    );
}

/// A cell whose fixture cannot be resolved never ran: the harness owns that
/// failure, and the row says so. The model is not blamed for a cell it was
/// never asked, and the run's own summary counts the cell as harness-blocked
/// rather than as a measured miss.
#[tokio::test]
async fn a_cell_whose_fixture_cannot_be_resolved_is_attributed_to_the_harness() {
    let dir = tempfile::tempdir().unwrap();
    let memory = Memory::load_persistent(&dir.path().join("blocked_test.db"))
        .await
        .unwrap();
    let now = Utc::now();
    // The fixture directory does not exist under the configured workspace.
    let task = BenchmarkTask {
        additional_write_roots: Vec::new(),
        turn_text_char_cap: None,
        render_check: None,
        task_id: "needle".to_string(),
        benchmark_id: "blocked-e2e".to_string(),
        ordinal: 0,
        name: "Needle".to_string(),
        description: None,
        prompt: "test prompt".to_string(),
        fixture_kind: "workspace".to_string(),
        // A custom fixture (no built-in scaffold of that name): the
        // cell cannot materialize one, so the resolution fails and the
        // failure is the harness's.
        fixture_ref: Some("fixtures/operator-project".to_string()),
        allowed_tools: vec![],
        allowed_skills: vec![],
        verification_commands: vec![],
        scoring_rules: serde_json::json!({"expected_contains": "HX-941DBA5B3B33"}),
        max_iterations: None,
        timeout_seconds: None,
        protected_paths: vec![],
        command_policy: CommandPolicy::default(),
        network_policy: NetworkPolicy::default(),
        attachments: vec![],
        allow_tools_on_image_turns: false,
        harness_features: Vec::new(),
        created_at: now,
        updated_at: now,
    };
    memory
        .upsert_benchmark(BenchmarkDefinition {
            benchmark_id: "blocked-e2e".to_string(),
            name: "Blocked E2E".to_string(),
            description: None,
            version: 1,
            cell_concurrency: None,
            created_at: now,
            updated_at: now,
            tasks: vec![task],
        })
        .await
        .unwrap();
    let memory = Arc::new(Store::from(memory));

    let mut run = queued_run("run-blocked-cell");
    run.benchmark_id = "blocked-e2e".to_string();
    memory.upsert_benchmark_run(run.clone()).await.unwrap();
    let benchmark = memory
        .get_benchmark("blocked-e2e")
        .await
        .unwrap()
        .expect("definition exists");

    let scheduler = BenchmarkScheduler::new(1);
    let invoker = PassAgent::default();
    let ctx = BenchmarkRunContext {
        pricing: Arc::new(|_: &str| None),
        cell_concurrency: 1,
        memory: Arc::clone(&memory),
        scheduler,
        invoker: &invoker,
        supervisor: None,
        generation_id: 0,
        workspace_root: dir.path().to_path_buf(),
        artifacts_root: None,
    };
    run_benchmark(
        &ctx,
        benchmark,
        run.clone(),
        vec!["scripted".to_string()],
        None,
        HashMap::new(),
    )
    .await
    .expect("run succeeds");

    assert!(
        invoker.hermetic_flags.lock().unwrap().is_empty(),
        "the model was never asked — the cell could not be prepared"
    );
    let stored = memory
        .get_benchmark_run(&run.run_id)
        .await
        .unwrap()
        .expect("run row");
    let cell = stored.task_runs.first().expect("the cell was recorded");
    assert!(!cell.passed);
    let reason = cell.failure_reason.clone().unwrap_or_default();
    assert!(
        reason.contains("resolving workspace fixture_ref"),
        "the harness error is the verdict: {reason}"
    );
    assert!(
        !reason.contains("response missing"),
        "no phantom model verdict: {reason}"
    );
    assert_eq!(
        cell.scoring_details["failure_origin"],
        serde_json::json!("harness")
    );
    assert_eq!(
        stored.metadata["cell_origins"]["harness"],
        serde_json::json!(1)
    );
    assert_eq!(stored.metadata["verdict_cells"], serde_json::json!(0));
}

/// Fan-out must not change what a run *scores*: the same matrix at
/// `cell_concurrency` 2 produces the same cells in the same order as the
/// sequential run it replaces, and the run records how wide it went.
#[tokio::test]
async fn parallel_cells_match_the_sequential_matrix() {
    let (dir, memory) = store_with_inline_tasks(3).await;
    let run = queued_run("run-parallel-cells");
    memory.upsert_benchmark_run(run.clone()).await.unwrap();
    let benchmark = memory
        .get_benchmark("supervised-e2e")
        .await
        .unwrap()
        .expect("definition exists");

    let invoker = PassAgent::default();
    let ctx = BenchmarkRunContext {
        pricing: Arc::new(|_: &str| None),
        cell_concurrency: 2,
        memory: Arc::clone(&memory),
        scheduler: BenchmarkScheduler::new(1),
        invoker: &invoker,
        supervisor: None,
        generation_id: 0,
        workspace_root: dir.path().to_path_buf(),
        artifacts_root: None,
    };

    run_benchmark(
        &ctx,
        benchmark,
        run,
        vec!["scripted".to_string()],
        None,
        HashMap::new(),
    )
    .await
    .expect("run succeeds");

    let after = memory
        .get_benchmark_run("run-parallel-cells")
        .await
        .unwrap()
        .expect("run row");
    let order: Vec<&str> = after
        .task_runs
        .iter()
        .map(|cell| cell.task_id.as_str())
        .collect();
    assert_eq!(
        order,
        vec!["answer_only", "task_1", "task_2"],
        "cells merge in matrix order, not completion order"
    );
    assert!(
        after.task_runs.iter().all(|cell| cell.passed),
        "every cell ran to a verdict under fan-out"
    );
    assert_eq!(after.metadata["cell_concurrency"], serde_json::json!(2));
}

/// A run whose execution errors must settle the row `failed`, not leave it
/// `running`. The error class in the wild: a mid-run memory write that trips
/// a constraint (a cell flight receipt that violates `agent_flight_receipts`'
/// FKs, for one) propagates out of the cell future and the run errors AFTER
/// being promoted to `running` — the supervisor hears Failed, but the
/// `benchmark_runs` row is what the explorer, the rail, and the scorecard
/// read, and it stayed `running` forever. A BEFORE-INSERT trigger on the
/// receipts table injects that write failure deterministically.
#[tokio::test]
async fn a_run_whose_cell_write_fails_settles_failed_not_running() {
    let (dir, memory) = store_with_inline_tasks(1).await;
    let run = queued_run("run-red-settle");
    memory.upsert_benchmark_run(run.clone()).await.unwrap();
    let benchmark = memory
        .get_benchmark("supervised-e2e")
        .await
        .unwrap()
        .expect("definition exists");

    let raw = rusqlite::Connection::open(dir.path().join("supervised_test.db")).unwrap();
    raw.execute_batch(
        "CREATE TRIGGER block_execution_session BEFORE INSERT ON sessions
         WHEN NEW.id = 'benchmark:run-red-settle'
         BEGIN SELECT RAISE(ABORT, 'injected mid-run write failure'); END;",
    )
    .unwrap();

    let invoker = PassAgent::default();
    let ctx = BenchmarkRunContext {
        pricing: Arc::new(|_: &str| None),
        cell_concurrency: 1,
        memory: Arc::clone(&memory),
        scheduler: BenchmarkScheduler::new(1),
        invoker: &invoker,
        supervisor: None,
        generation_id: 0,
        workspace_root: dir.path().to_path_buf(),
        artifacts_root: None,
    };

    let result = run_benchmark(
        &ctx,
        benchmark,
        run,
        vec!["scripted".to_string()],
        None,
        HashMap::new(),
    )
    .await;
    assert!(result.is_err(), "the injected write failure propagates");
    let stored = memory
        .get_benchmark_run("run-red-settle")
        .await
        .unwrap()
        .expect("run row");
    assert_eq!(
        stored.status, "failed",
        "a failed execution settles the row — never stuck 'running'"
    );
    assert!(
        stored.metadata["error"].is_string(),
        "the row names the error that failed it"
    );
}

#[tokio::test]
async fn supervised_run_transitions_completed_on_success() {
    let (ws_dir, memory) = store_with_inline_task().await;
    let run = queued_run("run-supervised-ok");
    memory.upsert_benchmark_run(run.clone()).await.unwrap();

    let benchmark = memory
        .get_benchmark("supervised-e2e")
        .await
        .unwrap()
        .expect("definition exists");

    let scheduler = BenchmarkScheduler::new(1);
    let invoker = PassAgent::default();
    let supervisor = Arc::new(RecordingSupervisor::default());
    let ctx = BenchmarkRunContext {
        pricing: Arc::new(|_: &str| None),
        cell_concurrency: 1,

        memory: Arc::clone(&memory),
        scheduler,
        invoker: &invoker,
        supervisor: Some(Arc::clone(&supervisor) as Arc<dyn shared::supervisor::RunSupervisor>),
        generation_id: 0,
        workspace_root: ws_dir.path().to_path_buf(),
        artifacts_root: None,
    };

    run_benchmark(
        &ctx,
        benchmark,
        run,
        vec!["scripted".to_string()],
        None,
        HashMap::new(),
    )
    .await
    .expect("run succeeds");

    // The durable row terminal state is the ground truth the supervised
    // transition must mirror.
    let after = memory
        .get_benchmark_run("run-supervised-ok")
        .await
        .unwrap()
        .expect("run exists");
    assert_eq!(after.status, "complete", "run executes its one cell");

    // The run-level ticket's FINAL transition must be Completed — with the
    // bug it is Failed (stale "running" status matched against a
    // "completed" vocabulary nothing writes).
    let transitions = supervisor.transitions.lock().unwrap().clone();
    let run_level: Vec<_> = transitions
        .iter()
        .filter(|(id, _)| id == "run-supervised-ok")
        .map(|(_, status)| *status)
        .collect();
    assert!(
        !run_level.is_empty(),
        "run-level ticket is transitioned at least once; all transitions: {transitions:?}"
    );
    assert_eq!(
        run_level.last(),
        Some(&shared::supervisor::RunStatus::Completed),
        "successful supervised run must publish Completed, not Failed; transitions: {run_level:?}"
    );
}

// ── Command Center cancel reaches a running cell ────────────────────────────
//
// The board's Cancel fires the CELL ticket's own token — the one the
// supervisor registry mints at register — and that token is bridged into the
// cell's cancellation: the in-flight call stops, the ticket ends Cancelled,
// and the driver drops the non-verdict while the run itself completes. This
// test pins the bridge by firing the ticket token directly.

/// An invoker that signals when the model call is in flight and then blocks
/// until its cancellation token fires — the shape of a cell sitting in a slow
/// provider call when the operator hits Cancel.
#[derive(Debug, Default)]
struct BlockingAgent {
    started: Arc<tokio::sync::Notify>,
}

#[async_trait::async_trait]
impl BenchmarkAgentInvoker for BlockingAgent {
    async fn process_benchmark_message(
        &self,
        _session_id: String,
        _user_message: &str,
        _task_ref: Option<&str>,
        _channel: &str,
        _user_id: Option<&str>,
        _requested_agent: Option<&str>,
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
        cancellation: tokio_util::sync::CancellationToken,
    ) -> shared::error::Result<(Option<String>, AgentResponse)> {
        self.started.notify_one();
        cancellation.cancelled().await;
        Err(shared::error::Error::Agent(
            "cell cancelled mid-call".to_string(),
        ))
    }
}

#[tokio::test]
async fn a_ticket_token_cancel_stops_a_running_cell_and_books_no_verdict() {
    let (ws_dir, memory) = store_with_inline_task().await;
    let run = queued_run("run-cell-cancel");
    memory.upsert_benchmark_run(run.clone()).await.unwrap();
    let benchmark = memory
        .get_benchmark("supervised-e2e")
        .await
        .unwrap()
        .expect("definition exists");

    let scheduler = BenchmarkScheduler::new(1);
    let invoker = BlockingAgent::default();
    let started = Arc::clone(&invoker.started);
    let supervisor = Arc::new(RecordingSupervisor::default());
    let supervisor_for_task = Arc::clone(&supervisor);
    let memory_for_task = Arc::clone(&memory);
    let run_task = tokio::spawn(async move {
        let ctx = BenchmarkRunContext {
            pricing: Arc::new(|_: &str| None),
            cell_concurrency: 1,
            memory: memory_for_task,
            scheduler,
            invoker: &invoker,
            supervisor: Some(supervisor_for_task as Arc<dyn shared::supervisor::RunSupervisor>),
            generation_id: 0,
            workspace_root: ws_dir.path().to_path_buf(),
            artifacts_root: None,
        };
        run_benchmark(
            &ctx,
            benchmark,
            run,
            vec!["scripted".to_string()],
            None,
            HashMap::new(),
        )
        .await
    });

    // Wait until the cell's model call is in flight, then play the Command
    // Center's cancel: the supervisor fires the CELL ticket's own token.
    started.notified().await;
    let cell_id = "run-cell-cancel:cell:0:0";
    let ticket_token = supervisor
        .tokens
        .lock()
        .unwrap()
        .get(cell_id)
        .expect("cell ticket registered with its own token")
        .clone();
    ticket_token.cancel();

    run_task
        .await
        .expect("run task joins")
        .expect("the run completes despite the cell cancel");

    // The cell's ticket ended Cancelled — never a scored pass/fail the board
    // could read as an outcome.
    let transitions = supervisor.transitions.lock().unwrap().clone();
    let cell = transitions
        .iter()
        .filter(|(id, _)| id == cell_id)
        .map(|(_, status)| *status)
        .collect::<Vec<_>>();
    assert_eq!(
        cell.last(),
        Some(&shared::supervisor::RunStatus::Cancelled),
        "a cancelled cell's ticket publishes Cancelled; transitions: {cell:?}"
    );

    // No verdict was booked for the cancelled cell; the run itself completes.
    let after = memory
        .get_benchmark_run("run-cell-cancel")
        .await
        .unwrap()
        .expect("run exists");
    assert_eq!(
        after.status, "cancelled",
        "a run whose only cell was cancelled ends cancelled, not failed"
    );
    assert!(
        after.task_runs.is_empty(),
        "a cancelled cell books no verdict: {:?}",
        after
            .task_runs
            .iter()
            .map(|task| (&task.task_id, &task.status, task.passed))
            .collect::<Vec<_>>()
    );
}

// ── F3 (audit ledger): a panicked verification task is a harness fault ──────
//
// The old shape was `spawn_blocking(..).await.unwrap_or_default()` — a panic
// (or runtime-shutdown cancellation) inside the blocking task silently
// yielded an empty verification vec, which the scorer reads as "verification
// ran and failed" and books a fake model failure into the cell, the run, and
// every aggregate downstream. The seam now converts the join error into
// `Error::Gateway` — the same contract the changed-file collection spawn
// (runner.rs changed-file path) already had.

#[tokio::test]
async fn panicking_verification_task_is_a_harness_error_not_an_empty_result() {
    let error =
        super::spawn_verification_task("verification", || -> Vec<shared::VerificationResult> {
            panic!("verification harness exploded")
        })
        .await
        .expect_err("a panicked verification task must surface as an error");

    let message = error.to_string();
    assert!(
        message.contains("verification"),
        "error must name the faulting task: {message}"
    );
    assert!(
        message.contains("panicked"),
        "error must carry the join-error cause: {message}"
    );
}

#[tokio::test]
async fn healthy_verification_task_result_flows_through_the_seam() {
    let results = super::spawn_verification_task("verification", || {
        vec![shared::VerificationResult {
            command: "cargo test".to_string(),
            success: true,
            exit_code: Some(0),
            output: "ok".to_string(),
            executed_at: chrono::Utc::now(),
        }]
    })
    .await
    .expect("a healthy task returns its value");

    assert_eq!(results.len(), 1);
    assert!(results[0].success);
}

/// A cell's attribution follows its samples': the origin the most failed
/// samples carry, and a tie reads as the model's.
#[test]
fn a_cell_follows_its_samples_attribution() {
    let sample = |origin: &str| SampleOutcome {
        passed: false,
        failure_category: Some("mismatch".to_string()),
        failure_reason: None,
        failure_origin: Some(origin.to_string()),
    };
    // Two samples refused by the environment and one the model's own: the
    // cell's attribution is the environment's.
    assert_eq!(
        cell_origin(
            false,
            &[
                sample(crate::scoring::ORIGIN_HARNESS),
                sample(crate::scoring::ORIGIN_HARNESS),
                sample(crate::scoring::ORIGIN_MODEL),
            ]
        ),
        crate::scoring::ORIGIN_HARNESS
    );
    // One refusal and two model failures: the model's.
    assert_eq!(
        cell_origin(
            false,
            &[
                sample(crate::scoring::ORIGIN_HARNESS),
                sample(crate::scoring::ORIGIN_MODEL),
                sample(crate::scoring::ORIGIN_MODEL),
            ]
        ),
        crate::scoring::ORIGIN_MODEL
    );
    // A tie reads as the model's: the attribution is the model's unless
    // the record says otherwise.
    assert_eq!(
        cell_origin(
            false,
            &[
                sample(crate::scoring::ORIGIN_HARNESS),
                sample(crate::scoring::ORIGIN_MODEL),
            ]
        ),
        crate::scoring::ORIGIN_MODEL
    );
    // A cell that passed is the model's.
    assert_eq!(
        cell_origin(
            true,
            &[SampleOutcome {
                passed: true,
                ..sample(crate::scoring::ORIGIN_MODEL)
            }]
        ),
        crate::scoring::ORIGIN_MODEL
    );
}
