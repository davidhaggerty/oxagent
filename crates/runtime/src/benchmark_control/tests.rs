use super::*;
use crate::RuntimeBuilder;
use tools::benchmark_control::{BenchmarkCreateRequest, BenchmarkScaffoldSpec};

/// Build a real runtime (default config → a generation with the
/// benchmark_control broker armed) and hand back just the broker. The
/// broker holds its own `Arc<Store>` + `Arc<AgentPool>`, so it outlives the
/// runtime frame; the temp workspace's SQLite file stays open via the live
/// connection even after the tempdir drops (Unix semantics — mirrors
/// `session_stats::tests`).
async fn broker() -> Arc<dyn BenchmarkControlBroker> {
    let workspace = tempfile::tempdir().unwrap();
    broker_at(workspace.path()).await
}

/// [`broker`] pinned to a caller-owned workspace, for tests that assert on
/// files the broker materializes (the tempdir must outlive the call).
async fn broker_at(workspace: &std::path::Path) -> Arc<dyn BenchmarkControlBroker> {
    let (broker, _store, _config) = broker_with_parts(workspace).await;
    broker
}

/// [`broker_at`] returning the store + pinned config too, for tests that
/// execute the runs the broker seeds (the tempdir must outlive the call).
async fn broker_with_parts(
    workspace: &std::path::Path,
) -> (
    Arc<dyn BenchmarkControlBroker>,
    Arc<memory::Store>,
    Arc<config::Config>,
) {
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config.agent.memory_path = std::path::PathBuf::from("memory.db");
    broker_from_config(workspace, config).await
}

/// [`broker_with_parts`] over a caller-shaped config, for tests that need a
/// fleet the shipped default does not have (an archived profile, say).
async fn broker_from_config(
    workspace: &std::path::Path,
    config: config::Config,
) -> (
    Arc<dyn BenchmarkControlBroker>,
    Arc<memory::Store>,
    Arc<config::Config>,
) {
    let store = Arc::new(memory::Store::from(
        memory::Memory::load_persistent(workspace.join("memory.db"))
            .await
            .unwrap(),
    ));
    let runtime = RuntimeBuilder::from_config_and_store(config.clone(), Arc::clone(&store))
        .build()
        .await
        .unwrap();
    let broker = runtime
        .generation()
        .benchmark_control
        .clone()
        .expect("benchmark_control broker is armed under default config");
    (broker, store, Arc::new(config))
}

fn oxmark_template() -> BenchmarkCreateRequest {
    BenchmarkCreateRequest {
        template: Some(benchmarks::OXMARK_14_ID.to_string()),
        definition: None,
        scaffold: None,
        new_id: None,
    }
}

#[tokio::test]
async fn list_targets_omits_archived_profiles() {
    // A retired profile keeps its catalog row — recorded runs, logs, and
    // artifacts resolve through it — but is never OFFERED as a run target. This
    // roster is what the desktop `/benchmarks/targets` route and the
    // model-facing `benchmark_control` tool present, so a retired slug here is
    // the same bug the composer picker and run wizard already filter.
    let workspace = tempfile::tempdir().unwrap();
    let mut config = config::Config::default();
    config.agent.workspace = workspace.path().to_path_buf();
    config.agent.memory_path = std::path::PathBuf::from("memory.db");
    // The shipped default fleet carries one live profile; mark a copy of it
    // archived the way the runtime hydrator does from the profile row.
    let mut retired = config
        .multi_agent
        .agents
        .get("local")
        .expect("the shipped fleet has a local profile")
        .clone();
    retired.name = "Retired".to_string();
    retired.archived = true;
    config
        .multi_agent
        .agents
        .insert("retired".to_string(), retired);
    let (broker, _store, _config) = broker_from_config(workspace.path(), config).await;

    let ids: Vec<String> = broker
        .list_targets()
        .await
        .expect("the roster reads")
        .into_iter()
        .map(|target| target.id)
        .collect();
    assert!(
        ids.iter().any(|id| id == "local"),
        "the live profile is offered: {ids:?}"
    );
    assert!(
        !ids.iter().any(|id| id == "retired"),
        "an archived profile is not offered: {ids:?}"
    );

    // Visibility, never revocation: resolution does not consult the latch, so a
    // stored target list (or an explicit pick) naming the retired profile still
    // launches instead of failing task-by-task.
    let definition = broker.create_benchmark(oxmark_template()).await.unwrap();
    let run = broker
        .start_run(
            definition.benchmark_id.clone(),
            shared::api::CreateBenchmarkRunRequest {
                agents: vec!["retired".to_string()],
                temperature: Some(0.0),
                samples: None,
                max_turns: None,
                reasoning_effort: None,
                cell_concurrency: None,
            },
        )
        .await
        .expect("an archived target still resolves, so the run queues");
    assert_eq!(run.target_agents, vec!["retired".to_string()]);
    broker.cancel_run(run.run_id.clone()).await.unwrap();
}

#[test]
fn a_create_request_can_fork_the_template_under_a_new_id() {
    // A stored definition is immutable once runs exist, so the repo's
    // current template is measured BESIDE a suite's history: a fork is the
    // same tasks under a new suite id.
    let mut request = oxmark_template();
    request.new_id = Some("oxmark-14-v10".to_string());
    let definition = resolve_create_request(request).expect("the template forks");
    assert_eq!(definition.benchmark_id, "oxmark-14-v10");
    assert_eq!(definition.tasks.len(), 14);
    assert!(
        definition
            .tasks
            .iter()
            .all(|task| task.task_id.starts_with("oxmark-14-v10:")),
        "the task ids are namespaced to the fork"
    );
}

#[test]
fn a_fork_needs_a_name() {
    let mut request = oxmark_template();
    request.new_id = Some("   ".to_string());
    assert!(
        resolve_create_request(request).is_err(),
        "an empty fork id is refused"
    );
}

#[tokio::test]
async fn create_from_oxmark_14_template_yields_fourteen_tasks() {
    let broker = broker().await;
    let definition = broker.create_benchmark(oxmark_template()).await.unwrap();
    assert_eq!(definition.benchmark_id, benchmarks::OXMARK_14_ID);
    assert_eq!(definition.tasks.len(), 14);
    // list_definitions sees the stored row.
    let defs = broker.list_definitions().await.unwrap();
    assert!(defs
        .iter()
        .any(|d| d.benchmark_id == benchmarks::OXMARK_14_ID));
}

#[tokio::test]
async fn create_fixture_materializes_python_project_into_workspace() {
    let workspace = tempfile::tempdir().unwrap();
    let broker = broker_at(workspace.path()).await;
    let fixture = broker
        .create_fixture("python-coding-project".to_string(), None, Vec::new(), None)
        .await
        .expect("default scaffold materializes");
    assert_eq!(fixture.kind, "python-coding-project");
    assert_eq!(fixture.fixture_ref, "fixtures/python-coding-project");
    assert!(fixture.path.contains("fixtures/python-coding-project"));
    // The scaffold files land on disk under the configured workspace.
    assert!(workspace
        .path()
        .join("fixtures/python-coding-project/pyproject.toml")
        .is_file());
    assert!(workspace
        .path()
        .join("fixtures/python-coding-project/src/main.py")
        .is_file());
}

#[tokio::test]
async fn create_fixture_rejects_unknown_kind_and_escaping_path() {
    let workspace = tempfile::tempdir().unwrap();
    let broker = broker_at(workspace.path()).await;
    let unknown = broker
        .create_fixture("bogus".to_string(), None, Vec::new(), None)
        .await
        .expect_err("unknown scaffold must error listing the available ones");
    assert!(unknown.to_string().contains("unknown fixture scaffold"));
    assert!(unknown.to_string().contains("python-coding-project"));

    let escaping = broker
        .create_fixture(
            "python-coding-project".to_string(),
            Some("../escape".to_string()),
            Vec::new(),
            None,
        )
        .await
        .expect_err("escaping paths must be rejected");
    assert!(escaping
        .to_string()
        .contains("relative directory under the workspace"));
    assert!(!workspace.path().join("escape").exists());
}

// F21: agent-steered authoring of a CUSTOM fixture. A chat
// session's workspace is the session directory, so the agent cannot write
// the fixture into the agent workspace root where run-time fixture_ref
// resolves — the create_fixture action gains an inline files mode so the
// tool alone can materialize a custom fixture, from any session.
#[tokio::test]
async fn create_fixture_writes_custom_files_into_the_workspace() {
    let workspace = tempfile::tempdir().unwrap();
    let broker = broker_at(workspace.path()).await;
    let fixture = broker
        .create_fixture(
            String::new(),
            None,
            vec![
                tools::benchmark_control::FixtureFile {
                    path: "src/main.py".to_string(),
                    content: "print('hi')\n".to_string(),
                },
                tools::benchmark_control::FixtureFile {
                    path: "tests/run_acceptance.py".to_string(),
                    content: "print('STEER_CUSTOM_PASS')\n".to_string(),
                },
            ],
            Some("fixtures/steer-custom".to_string()),
        )
        .await
        .expect("custom fixture files materialize");
    assert_eq!(fixture.kind, "custom");
    assert_eq!(fixture.fixture_ref, "fixtures/steer-custom");
    assert!(fixture
        .path
        .replace('\\', "/")
        .contains("fixtures/steer-custom"));
    assert!(workspace
        .path()
        .join("fixtures/steer-custom/src/main.py")
        .is_file());
    assert!(workspace
        .path()
        .join("fixtures/steer-custom/tests/run_acceptance.py")
        .is_file());
}

#[tokio::test]
async fn create_fixture_rejects_escaping_or_unrooted_custom_fixtures() {
    let workspace = tempfile::tempdir().unwrap();
    let broker = broker_at(workspace.path()).await;
    let files = |path: &str| {
        vec![tools::benchmark_control::FixtureFile {
            path: path.to_string(),
            content: "x".to_string(),
        }]
    };
    let escaping_file = broker
        .create_fixture(
            String::new(),
            None,
            files("../evil.py"),
            Some("fixtures/steer-custom".to_string()),
        )
        .await
        .expect_err("escaping file paths must be rejected");
    assert!(escaping_file.to_string().contains("workspace-relative"));

    let absolute_file = broker
        .create_fixture(
            String::new(),
            None,
            files("/etc/evil.py"),
            Some("fixtures/steer-custom".to_string()),
        )
        .await
        .expect_err("absolute file paths must be rejected");
    assert!(absolute_file.to_string().contains("workspace-relative"));

    let escaping_ref = broker
        .create_fixture(
            String::new(),
            None,
            files("src/main.py"),
            Some("../outside".to_string()),
        )
        .await
        .expect_err("escaping fixture_ref must be rejected");
    assert!(escaping_ref.to_string().contains("under the workspace"));

    let unrooted = broker
        .create_fixture(String::new(), None, files("src/main.py"), None)
        .await
        .expect_err("files without a fixture_ref must be rejected");
    assert!(unrooted.to_string().contains("fixture_ref is required"));
}

#[tokio::test]
async fn creating_a_fixture_backed_suite_materializes_its_fixture() {
    // A suite born without its fixture dies at run time: every cell fails to
    // resolve its fixture_ref, and the run reads as a model failure rather
    // than as a suite that was never runnable.
    let workspace = tempfile::tempdir().unwrap();
    let broker = broker_at(workspace.path()).await;
    let definition = broker
        .create_benchmark(BenchmarkCreateRequest {
            new_id: None,
            template: Some(benchmarks::LONG_HORIZON_AGENTIC_ID.to_string()),
            definition: None,
            scaffold: None,
        })
        .await
        .unwrap();
    assert_eq!(definition.benchmark_id, benchmarks::LONG_HORIZON_AGENTIC_ID);
    assert!(
        workspace
            .path()
            .join("fixtures/long-horizon-agentic/pyproject.toml")
            .is_file(),
        "the suite's fixture is materialized at create time"
    );
}

#[tokio::test]
async fn create_run_get_list_cancel_roundtrip() {
    let broker = broker().await;
    let definition = broker.create_benchmark(oxmark_template()).await.unwrap();
    let run = broker
        .start_run(
            definition.benchmark_id.clone(),
            shared::api::CreateBenchmarkRunRequest {
                agents: vec![agent::AUTO_AGENT_ID.to_string()],
                temperature: Some(0.0),
                samples: None,
                max_turns: None,
                reasoning_effort: None,
                cell_concurrency: None,
            },
        )
        .await
        .expect("start_run seeds a queued run");
    assert_eq!(run.status, "queued");
    assert_eq!(run.benchmark_id, definition.benchmark_id);
    // auto target resolves without a health probe.
    assert!(run.target_agents.iter().any(|t| t == agent::AUTO_AGENT_ID));

    // get_run returns the seeded row.
    let fetched = broker
        .get_run(run.run_id.clone(), None)
        .await
        .unwrap()
        .expect("run exists");
    assert_eq!(fetched.run_id, run.run_id);
    assert_eq!(fetched.status, "queued");

    // It appears in list_runs scoped to the benchmark.
    let runs = broker
        .list_runs(memory::BenchmarkRunQuery {
            benchmark_id: Some(definition.benchmark_id.clone()),
            limit: 10,
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(runs.iter().any(|r| r.run_id == run.run_id));

    // Cancel flips the stored status.
    let cancelled = broker.cancel_run(run.run_id.clone()).await.unwrap();
    assert!(cancelled.is_some(), "cancel should resolve an existing run");
}

#[tokio::test]
async fn start_run_rejects_unknown_benchmark() {
    let broker = broker().await;
    let error = broker
        .start_run(
            "does-not-exist".to_string(),
            shared::api::CreateBenchmarkRunRequest {
                agents: vec![agent::AUTO_AGENT_ID.to_string()],
                temperature: None,
                samples: None,
                max_turns: None,
                reasoning_effort: None,
                cell_concurrency: None,
            },
        )
        .await
        .expect_err("unknown benchmark must error, not silently queue");
    assert!(error.to_string().contains("not found"));
}

#[tokio::test]
async fn start_run_rejects_bad_temperature() {
    let broker = broker().await;
    let definition = broker.create_benchmark(oxmark_template()).await.unwrap();
    let error = broker
        .start_run(
            definition.benchmark_id,
            shared::api::CreateBenchmarkRunRequest {
                agents: vec![agent::AUTO_AGENT_ID.to_string()],
                temperature: Some(5.0),
                samples: None,
                max_turns: None,
                reasoning_effort: None,
                cell_concurrency: None,
            },
        )
        .await
        .expect_err("out-of-range temperature must be rejected");
    assert!(error.to_string().contains("temperature"));
}

#[test]
fn resolve_create_request_builds_from_scaffold() {
    let request = BenchmarkCreateRequest {
        new_id: None,
        template: None,
        definition: None,
        scaffold: Some(BenchmarkScaffoldSpec {
            id: "my-bench".to_string(),
            name: "My Bench".to_string(),
            description: Some("desc".to_string()),
            steps: vec![
                "step one".to_string(),
                "  ".to_string(),
                "step two".to_string(),
            ],
        }),
    };
    let definition = resolve_create_request(request).unwrap();
    // The blank step is dropped, leaving two tasks.
    assert_eq!(definition.tasks.len(), 2);
}

#[test]
fn host_definition_errors_flags_roots_over_masked_state() {
    // The benchmarks crate cannot see masked operator state (no config
    // dependency), so the host check at the save path rejects a root that
    // sits inside the config dir — the same rule the operator's own
    // additional_workspaces is held to. A clean root passes.
    let mut definition = memory::BenchmarkDefinition {
        benchmark_id: "roots-bench".to_string(),
        name: "Roots Bench".to_string(),
        description: None,
        cell_concurrency: None,
        version: 1,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        tasks: vec![one_task("roots-bench:task", "prompt body")],
    };
    let clean_root = tempfile::tempdir().unwrap();
    definition.tasks[0].additional_write_roots = vec![clean_root
        .path()
        .join("scratch")
        .to_string_lossy()
        .into_owned()];
    assert!(host_definition_errors(&definition).is_empty());

    let masked_root = config::masked_state_dir_candidates()
        .first()
        .map(|dir| dir.join("cell-escape"))
        .expect("masked state candidates resolve");
    definition.tasks[0].additional_write_roots = vec![masked_root.to_string_lossy().into_owned()];
    let errors = host_definition_errors(&definition);
    assert!(
        errors
            .iter()
            .any(|error| error.contains("additional_write_roots")),
        "a masked-overlapping root must be named: {errors:?}"
    );
}

#[test]
fn resolve_create_request_rejects_multiple_inputs() {
    let request = BenchmarkCreateRequest {
        new_id: None,
        template: Some(benchmarks::OXMARK_14_ID.to_string()),
        definition: Some(benchmarks::default_benchmark()),
        scaffold: None,
    };
    assert!(resolve_create_request(request).is_err());
}

#[test]
fn resolve_create_request_rejects_unknown_template() {
    let request = BenchmarkCreateRequest {
        new_id: None,
        template: Some("bogus".to_string()),
        definition: None,
        scaffold: None,
    };
    let error = resolve_create_request(request).unwrap_err();
    assert!(error.to_string().contains("Unknown benchmark template"));
}

#[test]
fn resolve_create_request_rejects_empty_scaffold() {
    let request = BenchmarkCreateRequest {
        new_id: None,
        template: None,
        definition: None,
        scaffold: Some(BenchmarkScaffoldSpec {
            id: "empty".to_string(),
            name: "Empty".to_string(),
            description: None,
            steps: vec!["   ".to_string()],
        }),
    };
    assert!(resolve_create_request(request).is_err());
}

// ── Incremental authoring (get_definition / validate / upsert_task) ────

fn one_task(task_id: &str, prompt: &str) -> memory::BenchmarkTask {
    let now = chrono::Utc::now();
    memory::BenchmarkTask {
        additional_write_roots: Vec::new(),
        turn_text_char_cap: None,
        render_check: None,
        task_id: task_id.to_string(),
        benchmark_id: "inc-bench".to_string(),
        ordinal: 0,
        name: "task".to_string(),
        description: None,
        prompt: prompt.to_string(),
        fixture_kind: "inline".to_string(),
        fixture_ref: None,
        allowed_tools: Vec::new(),
        allowed_skills: Vec::new(),
        verification_commands: Vec::new(),
        scoring_rules: serde_json::json!({"expected_contains": "ANSWER: 42"}),
        max_iterations: Some(2),
        timeout_seconds: Some(60),
        protected_paths: Vec::new(),
        command_policy: shared::command_policy::CommandPolicy::default(),
        network_policy: shared::command_policy::NetworkPolicy::default(),
        attachments: Vec::new(),
        allow_tools_on_image_turns: false,
        harness_features: Vec::new(),
        created_at: now,
        updated_at: now,
    }
}

fn inc_bench_request() -> BenchmarkCreateRequest {
    let now = chrono::Utc::now();
    BenchmarkCreateRequest {
        template: None,
        new_id: None,
        definition: Some(memory::BenchmarkDefinition {
            benchmark_id: "inc-bench".to_string(),
            name: "Incremental".to_string(),
            description: None,
            version: 1,
            cell_concurrency: None,
            created_at: now,
            updated_at: now,
            tasks: vec![one_task("inc-bench:t0", "What is 6*7? Answer: ANSWER: 42")],
        }),
        scaffold: None,
    }
}

#[tokio::test]
async fn get_definition_reads_one_row_back() {
    let broker = broker().await;
    broker.create_benchmark(inc_bench_request()).await.unwrap();
    let definition = broker
        .get_definition("inc-bench".to_string())
        .await
        .unwrap()
        .expect("stored definition readable by id");
    assert_eq!(definition.tasks.len(), 1);
    let missing = broker
        .get_definition("no-such-bench".to_string())
        .await
        .unwrap();
    assert!(missing.is_none());
}

#[tokio::test]
async fn validate_benchmark_reports_errors_without_persisting() {
    let broker = broker().await;
    let valid = broker
        .validate_benchmark(inc_bench_request())
        .await
        .unwrap();
    assert!(valid.is_empty(), "valid definition: {valid:?}");

    let mut invalid_request = inc_bench_request();
    invalid_request.definition.as_mut().unwrap().tasks[0].scoring_rules =
        serde_json::json!({"no_such_rule": true});
    let errors = broker.validate_benchmark(invalid_request).await.unwrap();
    assert!(!errors.is_empty(), "unknown scoring key must be reported");
    // Nothing was persisted.
    let stored = broker
        .get_definition("inc-bench".to_string())
        .await
        .unwrap();
    assert!(stored.is_none(), "validate must not persist");
}

#[tokio::test]
async fn upsert_task_appends_replaces_and_renumbers() {
    let broker = broker().await;
    broker.create_benchmark(inc_bench_request()).await.unwrap();

    // Append: a task arrives with a clashing ordinal but lands after the
    // existing cell and the ordinals are renumbered by list position.
    let mut appended = one_task("inc-bench:t1", "Second task. ANSWER: no");
    appended.ordinal = 99;
    let definition = broker
        .upsert_task("inc-bench".to_string(), appended)
        .await
        .unwrap();
    assert_eq!(definition.tasks.len(), 2);
    assert_eq!(definition.tasks[1].task_id, "inc-bench:t1");
    assert_eq!(definition.tasks[1].ordinal, 1);

    // Replace: same task_id overwrites in place.
    let replaced = one_task("inc-bench:t0", "Reworded prompt. ANSWER: 42");
    let definition = broker
        .upsert_task("inc-bench".to_string(), replaced)
        .await
        .unwrap();
    assert_eq!(definition.tasks.len(), 2);
    assert_eq!(definition.tasks[0].prompt, "Reworded prompt. ANSWER: 42");

    // The stored row reflects both operations.
    let stored = broker
        .get_definition("inc-bench".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.tasks.len(), 2);
    assert_eq!(stored.version, definition.version);
}

#[tokio::test]
async fn upsert_task_rehomes_a_foreign_benchmark_id_and_rejects_invalid_results() {
    let broker = broker().await;
    broker.create_benchmark(inc_bench_request()).await.unwrap();

    // A task copy-pasted from another definition is re-homed, not rejected
    // on a shape mismatch the model cannot act on.
    let mut foreign = one_task("inc-bench:t1", "Fine prompt. ANSWER: x");
    foreign.benchmark_id = "some-other-bench".to_string();
    let definition = broker
        .upsert_task("inc-bench".to_string(), foreign)
        .await
        .unwrap();
    assert_eq!(definition.tasks[1].benchmark_id, "inc-bench");

    // An upsert that would make the definition invalid errors WITHOUT
    // persisting.
    let mut bad = one_task("inc-bench:t2", "Bad task");
    bad.scoring_rules = serde_json::json!({"no_such_rule": true});
    let error = broker
        .upsert_task("inc-bench".to_string(), bad)
        .await
        .expect_err("invalid resulting definition must be rejected");
    assert!(
        error.to_string().contains("nothing was persisted"),
        "{error}"
    );
    let stored = broker
        .get_definition("inc-bench".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.tasks.len(), 2, "the bad task must not be stored");

    // Unknown benchmark errors with the create-first hint.
    let error = broker
        .upsert_task("no-such-bench".to_string(), one_task("x:t0", "p"))
        .await
        .expect_err("unknown benchmark must error");
    assert!(error.to_string().contains("not found"));
}

#[tokio::test]
async fn create_from_path_imports_a_workspace_definition_file() {
    use tools::{Tool, ToolContext};

    let workspace = tempfile::tempdir().unwrap();
    let (broker, _store, _config) = broker_with_parts(workspace.path()).await;
    let mut definition = inc_bench_request().definition.unwrap();
    definition.benchmark_id = "file-bench".to_string();
    for task in &mut definition.tasks {
        task.task_id = format!("file-bench:t{}", task.ordinal);
        task.benchmark_id = "file-bench".to_string();
    }
    let file_body = serde_json::to_string_pretty(&definition).unwrap();
    std::fs::write(workspace.path().join("file-bench.json"), &file_body).unwrap();

    let ctx = ToolContext {
        session_id: "s".to_string(),
        user_id: None,
        channel: "api".to_string(),
        workspace: workspace.path().to_path_buf(),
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
        benchmark_control: Some(broker),
        wave_channel: None,
        approval_policy_override: None,
        sandbox_mode_override: None,
        additional_workspaces: Vec::new(),
        context_window: None,
        context_pressure: Default::default(),
        plan_mode: false,
        process_jobs: None,
    };
    let result = tools::benchmark_control::BenchmarkControlTool
        .execute(
            ctx.clone(),
            serde_json::json!({"action": "create", "from_path": "file-bench.json"}),
        )
        .await
        .expect("file import persists the definition");
    assert!(
        result.output.contains("Created benchmark `file-bench`"),
        "{}",
        result.output
    );

    // Traversal and absolute paths (an existing file outside the workspace)
    // are rejected with the file-tool dialect.
    let outside_dir = tempfile::tempdir().unwrap();
    let outside_file = outside_dir.path().join("outside-bench.json");
    std::fs::write(&outside_file, b"{}").unwrap();
    for bad in [
        "../escape.json".to_string(),
        outside_file.to_string_lossy().into_owned(),
    ] {
        let error = tools::benchmark_control::BenchmarkControlTool
            .execute(
                ctx.clone(),
                serde_json::json!({"action": "create", "from_path": bad}),
            )
            .await
            .expect_err("escaping path must be rejected");
        assert!(
            error.to_string().contains("not allowed") || error.to_string().contains("traversal"),
            "{bad}: {error}"
        );
    }
}

// ── Daily-driver chat flow, end to end ─────────────────────────────────
//
// The full conversational lifecycle a benchmark-engineer agent drives:
// materialize the fixture scaffold, author a definition that references
// it (the exact JSON a model emits), queue a run, execute it, and read
// the results back — every step through the real tool surfaces and the
// real broker. The only stand-in is the model: the run executes through
// the same `benchmarks::run_benchmark` core the drain worker calls, with
// an invoker that honors the harness contract (session project_root →
// workspace edit → flight receipt).

mod chat_e2e {
    use super::*;
    use benchmarks::{AgentFacts, BenchmarkAgentInvoker, BenchmarkRunContext, BenchmarkScheduler};
    use memory::{FlightReceipt, FlightToolCall};
    use serde_json::json;
    use shared::command_policy::{CommandPolicy, NetworkPolicy};
    use shared::types::{AgentResponse, MessageAttachment, SESSION_PROJECT_ROOT_KEY};
    use tools::benchmark_control::{BenchmarkControlTool, BenchmarkInspectTool};
    use tools::{Tool, ToolContext};

    const EXPECTED_OUTPUT: &str = "HELLO_OXMARK_E2E";
    const VERIFY_COMMAND: &str = "uv run --no-project python -m src.main";

    fn uv_available() -> bool {
        std::process::Command::new("uv")
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success())
    }

    /// The definition JSON exactly as the authoring metadata teaches a
    /// model to emit it — every field explicit, the fixture_ref pointing
    /// at the scaffold `create_fixture` materialized.
    fn project_definition_json() -> serde_json::Value {
        let now = chrono::Utc::now().to_rfc3339();
        json!({
            "benchmark_id": "chat-e2e",
            "name": "Chat E2E Project",
            "description": null,
            "version": 1,
            "created_at": now,
            "updated_at": now,
            "tasks": [{
                "task_id": "complete_program",
                "benchmark_id": "chat-e2e",
                "ordinal": 0,
                "name": "Complete the program",
                "description": "Complete src/main.py so the verification command prints the expected line.",
                "prompt": "Complete src/main.py so that `uv run --no-project python -m src.main` prints exactly HELLO_OXMARK_E2E.",
                "fixture_kind": "workspace",
                "fixture_ref": "fixtures/python-coding-project",
                "allowed_tools": ["read", "grep", "glob", "workspace_patch"],
                "allowed_skills": [],
                "verification_commands": [VERIFY_COMMAND],
                "scoring_rules": {
                    "expected_output": EXPECTED_OUTPUT,
                    "requires_verification": true,
                    "requires_changed_file": true
                },
                "max_iterations": 4,
                "timeout_seconds": 120,
                "protected_paths": [],
                "attachments": [],
                "created_at": now,
                "updated_at": now
            }]
        })
    }

    /// An invoker honoring the harness contract: resolve the cell
    /// workspace from the session's project_root, patch the program,
    /// persist the flight receipt the scorer reads. Stands in for the
    /// model + OxLoop only.
    struct HarnessContractAgent {
        memory: Arc<memory::Store>,
    }

    #[async_trait::async_trait]
    impl BenchmarkAgentInvoker for HarnessContractAgent {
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
        ) -> shared::error::Result<(Option<String>, AgentResponse)> {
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
                    shared::error::Error::Gateway(
                        "scripted agent: no project_root stamped on the session".to_string(),
                    )
                })?;
            std::fs::write(
                std::path::Path::new(&workspace).join("src/main.py"),
                "def main() -> None:\n    print(\"HELLO_OXMARK_E2E\")\n\n\nif __name__ == \"__main__\":\n    main()\n",
            )
            .map_err(|error| {
                shared::error::Error::Gateway(format!("scripted patch failed: {error}"))
            })?;
            let now = chrono::Utc::now();
            let receipt_id = format!("chat-e2e-{session_id}");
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
                    total_tool_calls: 2,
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
                    tool_calls: vec![
                        FlightToolCall {
                            receipt_id: receipt_id.clone(),
                            ordinal: 0,
                            iteration: Some(0),
                            tool_name: "read".to_string(),
                            arguments: json!({"path": "src/main.py"}),
                            result_text: None,
                            success: Some(true),
                            started_at: Some(now),
                            finished_at: Some(now),
                        },
                        FlightToolCall {
                            receipt_id,
                            ordinal: 1,
                            iteration: Some(0),
                            tool_name: "workspace_patch".to_string(),
                            arguments: json!({"path": "src/main.py"}),
                            result_text: None,
                            success: Some(true),
                            started_at: Some(now),
                            finished_at: Some(now),
                        },
                    ],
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
                    content: "Completed src/main.py.".to_string(),
                    tool_calls: None,
                    tokens_used: Some(96),
                    reasoning_content: None,
                    files_changed: None,
                    commits: None,
                    budget_unverified_suites: None,
                },
            ))
        }
    }

    /// A run context armed for tool dispatch: the real broker on both the
    /// control and query seams.
    fn chat_ctx(
        broker: Arc<dyn BenchmarkControlBroker>,
        store: Arc<memory::Store>,
        config: Arc<config::Config>,
        workspace: std::path::PathBuf,
    ) -> ToolContext {
        ToolContext {
            session_id: "chat-e2e-session".to_string(),
            user_id: None,
            channel: "api".to_string(),
            workspace,
            config,
            run_id: None,
            tool_call_id: None,
            approval_broker: None,
            approved_command_prefixes: Vec::new(),
            command_policy: None,
            orchestrator: None,
            consult_broker: None,
            router_probe: None,
            benchmark_broker: Some(Arc::new(bench_query::Broker::new(store))),
            benchmark_control: Some(broker),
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

    /// Pull the JSON payload out of a tool result's ```json block.
    fn json_block(output: &str) -> serde_json::Value {
        let start = output.find("```json\n").expect("json block present") + 8;
        let end = start + output[start..].find("\n```").expect("block closed");
        serde_json::from_str(&output[start..end]).expect("valid json")
    }

    #[tokio::test]
    async fn chat_flow_materializes_fixture_runs_project_and_reports() {
        if !uv_available() {
            eprintln!("skipping: uv not on PATH (verification leg needs the allowlisted runner)");
            return;
        }
        let workspace = tempfile::tempdir().unwrap();
        let (broker, store, config) = broker_with_parts(workspace.path()).await;
        let ctx = chat_ctx(
            broker.clone(),
            Arc::clone(&store),
            config.clone(),
            workspace.path().to_path_buf(),
        );

        // 1. create_fixture — the scaffold lands in the workspace.
        let result = BenchmarkControlTool
            .execute(
                ctx.clone(),
                json!({
                    "action": "create_fixture",
                    "fixture_kind": "python-coding-project"
                }),
            )
            .await
            .expect("create_fixture succeeds");
        assert!(result.output.contains("fixtures/python-coding-project"));
        assert!(workspace
            .path()
            .join("fixtures/python-coding-project/src/main.py")
            .is_file());

        // 2. create — the model-emitted definition validates and stores.
        let result = BenchmarkControlTool
            .execute(
                ctx.clone(),
                json!({
                    "action": "create",
                    "definition": project_definition_json()
                }),
            )
            .await
            .expect("definition validates through the authoring contract");
        assert!(result.output.contains("Created benchmark `chat-e2e`"));

        // 3. run — seeds a queued run against the default agent.
        let result = BenchmarkControlTool
            .execute(
                ctx.clone(),
                json!({
                    "action": "run",
                    "benchmark_id": "chat-e2e",
                    "agents": ["auto"],
                    "samples": 1
                }),
            )
            .await
            .expect("run seeds");
        let seeded = json_block(&result.output);
        let run_id = seeded["run_id"]
            .as_str()
            .expect("run id surfaced")
            .to_string();
        assert_eq!(seeded["status"], "queued");

        // 4. Execute the seeded run through the drain worker's core with
        // the harness-contract invoker (the model is the only stand-in).
        let definition = broker
            .list_definitions()
            .await
            .unwrap()
            .into_iter()
            .find(|def| def.benchmark_id == "chat-e2e")
            .expect("definition stored");
        let run = store
            .get_benchmark_run(&run_id)
            .await
            .unwrap()
            .expect("queued run row");
        let invoker = HarnessContractAgent {
            memory: Arc::clone(&store),
        };
        let run_ctx = BenchmarkRunContext {
            memory: Arc::clone(&store),
            scheduler: BenchmarkScheduler::new(1),
            invoker: &invoker,
            supervisor: None,
            generation_id: 0,
            workspace_root: config.agent.workspace.clone(),
            artifacts_root: None,
            cell_concurrency: 1,
            pricing: {
                let cost = config.cost.clone();
                Arc::new(move |model: &str| cost.resolve(model))
            },
        };
        let facts: AgentFacts = [(
            "scripted".to_string(),
            ("scripted-model".to_string(), "local".to_string()),
        )]
        .into_iter()
        .collect();
        benchmarks::run_benchmark(
            &run_ctx,
            definition,
            run.clone(),
            run.target_agents.clone(),
            Some(0.0),
            facts,
        )
        .await
        .unwrap();

        // 5. get_run — the tool reads back the terminal state.
        let result = BenchmarkInspectTool
            .execute(
                ctx.clone(),
                json!({
                    "action": "get_run",
                    "run_id": run_id
                }),
            )
            .await
            .expect("get_run reads the run");
        assert!(
            result.output.contains("1 passed 0 failed"),
            "{}",
            result.output
        );
        let fetched = json_block(&result.output);
        assert_eq!(fetched["status"], "complete");
        assert_eq!(fetched["passed"], 1);

        // 6. scorecard — markdown reports the pass.
        let result = BenchmarkInspectTool
            .execute(
                ctx.clone(),
                json!({
                    "action": "scorecard",
                    "run_id": run_id
                }),
            )
            .await
            .expect("scorecard renders");
        assert!(result.output.contains("Score: 1.00"), "{}", result.output);

        // 7. benchmark_query report mode — the analytics surface reads the
        // same rows the run produced.
        let result = bench_query::BenchmarkQueryTool
            .execute(ctx.clone(), json!({}))
            .await
            .expect("report mode over the produced rows");
        assert!(result.output.contains("Leaderboard"), "{}", result.output);
        assert!(
            result.output.contains("scripted-model"),
            "the executed run's model appears in the leaderboard: {}",
            result.output
        );

        // The fixture the agent worked in was the isolated copy, not the
        // workspace scaffold.
        let source_main = std::fs::read_to_string(
            workspace
                .path()
                .join("fixtures/python-coding-project/src/main.py"),
        )
        .unwrap();
        assert!(source_main.contains("TODO"), "source scaffold untouched");
    }
}
