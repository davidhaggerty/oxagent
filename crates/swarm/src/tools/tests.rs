use super::*;
use crate::channel::SharedWaveChannel;
use shared::swarm::{GrubRunResult, GrubRunStatus, SwarmRunContext, SwarmSpawnOutcome};
use std::sync::{Arc, Mutex};
use tools::WaveChannel;

fn spawn_task(body: &str) -> SwarmSpawnTask {
    SwarmSpawnTask {
        task: body.to_string(),
        access: Some(shared::swarm::SwarmTaskAccess::WorkspaceWrite),
    }
}

#[test]
fn duplicate_task_bodies_are_rejected_before_spawning() {
    let tasks = vec![
        spawn_task("Implement the retry helper in src/retry.rs — done when the tests pass."),
        spawn_task("Audit the config loader for unknown-key handling."),
        spawn_task("Implement the retry helper in src/retry.rs — done when the tests pass."),
    ];
    let error = validate_no_duplicate_tasks(&tasks).unwrap_err();
    assert!(error.to_string().contains("same body"), "{error}");
}

#[test]
fn whitespace_only_differences_still_count_as_duplicates() {
    let tasks = vec![
        spawn_task("Audit the config loader\n  for unknown keys."),
        spawn_task("Audit  the config loader for unknown keys."),
    ];
    assert!(validate_no_duplicate_tasks(&tasks).is_err());
}

#[test]
fn template_batch_expands_one_task_per_item() {
    let args = SwarmSpawnArgs {
        base_ref: None,
        tasks: vec![],
        prompt_template: Some(
            "Audit {{item}} for unknown-key handling — done when the findings are listed."
                .to_string(),
        ),
        items: vec!["src/config.rs".into(), "  src/runtime/  ".into()],
        resume: Vec::new(),
        access: Some(SwarmTaskAccess::ReadOnly),
        wave_index: 1,
        background: false,
    };
    let expanded = expand_template_batch(&args).unwrap().expect("batch form");
    assert_eq!(expanded.len(), 2);
    assert!(expanded[0].task.starts_with("Audit src/config.rs"));
    assert!(expanded[0].task.ends_with("findings are listed."));
    // Items are trimmed at substitution; the template wraps them.
    assert_eq!(
        expanded[1].task,
        "Audit src/runtime/ for unknown-key handling — done when the findings are listed."
    );
    assert_eq!(expanded[1].access, Some(SwarmTaskAccess::ReadOnly));
    assert!(
        expanded.iter().all(|task| task.access.is_some()),
        "an explicit batch stamp is carried onto every expanded child"
    );
}

#[test]
fn omitted_batch_access_expands_as_an_inheritance() {
    let args = SwarmSpawnArgs {
        base_ref: None,
        tasks: Vec::new(),
        prompt_template: Some("Audit {{item}} for unknown keys.".to_string()),
        items: vec!["src/config.rs".into()],
        resume: Vec::new(),
        access: None,
        wave_index: 1,
        background: false,
    };
    let expanded = expand_template_batch(&args)
        .unwrap()
        .expect("the batch form expands");
    assert_eq!(
        expanded[0].access, None,
        "omitted batch access stays omitted so the seat inherits the session tier"
    );
}

#[test]
fn template_batch_misuses_error_clearly() {
    let marker = || SwarmSpawnArgs {
        base_ref: None,
        tasks: vec![],
        prompt_template: Some("no marker here".to_string()),
        items: vec!["a".into()],
        resume: Vec::new(),
        access: Some(SwarmTaskAccess::ReadOnly),
        wave_index: 1,
        background: false,
    };
    assert!(expand_template_batch(&marker())
        .unwrap_err()
        .to_string()
        .contains("{{item}}"));
    // Template without items, and items without a template.
    let orphan = SwarmSpawnArgs {
        prompt_template: Some("audit {{item}}".to_string()),
        items: vec![],
        ..marker()
    };
    assert!(expand_template_batch(&orphan)
        .unwrap_err()
        .to_string()
        .contains("items"));
    let headless = SwarmSpawnArgs {
        base_ref: None,
        prompt_template: None,
        items: vec!["a".into()],
        ..marker()
    };
    assert!(expand_template_batch(&headless)
        .unwrap_err()
        .to_string()
        .contains("prompt_template"));
    // Empty items are rejected too.
    let empty_item = SwarmSpawnArgs {
        base_ref: None,
        prompt_template: Some("audit {{item}}".to_string()),
        items: vec!["   ".into()],
        ..marker()
    };
    assert!(expand_template_batch(&empty_item).is_err());
}

#[test]
fn explicit_tasks_form_skips_the_batch_expansion() {
    let args = SwarmSpawnArgs {
        base_ref: None,
        tasks: vec![spawn_task("solo contract")],
        prompt_template: None,
        items: vec![],
        resume: Vec::new(),
        access: Some(SwarmTaskAccess::ReadOnly),
        wave_index: 1,
        background: false,
    };
    assert!(expand_template_batch(&args).unwrap().is_none());
}

#[test]
fn blank_prompt_template_is_absent_and_keeps_the_explicit_tasks_form() {
    // Models pad unused optional string fields with "": a whitespace-only or
    // empty prompt_template alongside explicit tasks must read as absent,
    // never as a form-misuse error.
    for blank in ["", "   "] {
        let args = SwarmSpawnArgs {
            base_ref: None,
            tasks: vec![spawn_task("Audit the config loader for unknown keys.")],
            prompt_template: Some(blank.to_string()),
            items: vec![],
            resume: Vec::new(),
            access: None,
            wave_index: 1,
            background: false,
        };
        assert!(
            expand_template_batch(&args).unwrap().is_none(),
            "blank template {blank:?} falls through to the explicit tasks list"
        );
    }
}

#[test]
fn distinct_task_bodies_pass_and_a_single_task_needs_no_dedup() {
    let tasks = vec![
        spawn_task("Audit the config loader for unknown keys."),
        spawn_task("Write the migration guide under docs/."),
    ];
    validate_no_duplicate_tasks(&tasks).unwrap();
    validate_no_duplicate_tasks(&[spawn_task("solo")]).unwrap();
}

fn test_run_context(worker_count: usize) -> SwarmRunContext {
    SwarmRunContext {
        child_sandbox_mode: None,
        apply_policy: "agent".to_string(),
        child_channel: true,
        swarm_run_id: "swarm-1".into(),
        worker_count,
        approval_policy: "workspace".into(),
        worker_reasoning: std::collections::HashMap::new(),
        direct_writes: false,
        full_access_children: false,
        parent_network: shared::command_policy::NetworkPolicy::default(),
        parent_max_turns: None,
        worker_profiles: vec!["grug".into()],
        parent_session_id: "big-session".into(),
        started_at: chrono::Utc::now(),
        cancel_token: None,
    }
}

#[derive(Debug)]
struct RecordingOrchestrator {
    ctx: SwarmRunContext,
    spawn_calls: Mutex<Vec<usize>>,    // records tasks.len() per call
    resumes_seen: Mutex<Vec<String>>,  // records resume ids across calls
    background_seen: Mutex<Vec<bool>>, // records the background flag per call
}

#[async_trait]
impl tools::SwarmOrchestrator for RecordingOrchestrator {
    fn run_context(&self) -> SwarmRunContext {
        self.ctx.clone()
    }

    fn for_run(&self, ctx: SwarmRunContext) -> Arc<dyn tools::SwarmOrchestrator> {
        // Test mock — creates a new instance with the given context.
        // The test constructs the orchestrator with the desired run context
        // directly; this is the trait method that the gateway calls.
        Arc::new(Self {
            ctx,
            spawn_calls: Mutex::new(Vec::new()),
            resumes_seen: Mutex::new(Vec::new()),
            background_seen: Mutex::new(Vec::new()),
        })
    }

    async fn swarm_spawn(&self, request: SwarmSpawnRequest) -> Result<SwarmSpawnOutcome> {
        self.spawn_calls.lock().unwrap().push(request.tasks.len());
        self.resumes_seen
            .lock()
            .unwrap()
            .extend(request.resume.iter().cloned());
        self.background_seen
            .lock()
            .unwrap()
            .push(request.background);
        let results = request
            .tasks
            .iter()
            .map(|_| result(GrubRunStatus::Completed))
            .collect();
        Ok(SwarmSpawnOutcome::Completed { results })
    }

    async fn apply_child(
        &self,
        _workspace: &std::path::Path,
        _child_index: usize,
    ) -> Result<shared::swarm::ApplyOutcome> {
        // Test mock for the spawn tool — apply is not exercised here.
        Ok(shared::swarm::ApplyOutcome::Rejected {
            reason: "mock orchestrator does not implement apply".to_string(),
        })
    }

    async fn grug_agent(
        &self,
        _request: shared::swarm::GrugAgentRequest,
    ) -> Result<shared::swarm::GrugAgentOutcome> {
        // Test mock for the spawn tool — the single-child path is not
        // exercised through this mock.
        Err(Error::Tool(
            "mock orchestrator does not implement grug_agent".to_string(),
        ))
    }
}

fn result(status: GrubRunStatus) -> GrubRunResult {
    GrubRunResult {
        session_id: "child".into(),
        specialist: "worker".into(),
        task: "task".into(),
        status,
        final_response: None,
        final_reasoning: None,
        error: None,
        changed_files: vec![],
        artifact: None,
        steps: vec![],
        step_count: 0,
        prompt_tokens: 0,
        completion_tokens: 0,
        total_tokens: 0,
        blocked: None,
    }
}

fn context(orchestrator: Arc<dyn tools::SwarmOrchestrator>) -> ToolContext {
    ToolContext {
        session_id: "big-session".into(),
        user_id: None,
        channel: "api".into(),
        workspace: std::path::PathBuf::from("/tmp"),
        config: std::sync::Arc::new(config::Config::default()),
        run_id: None,
        tool_call_id: None,
        approval_broker: None,
        approved_command_prefixes: vec![],
        command_policy: None,
        orchestrator: Some(orchestrator),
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
    }
}

#[test]
fn swarm_tools_returns_spawn_and_apply() {
    let tools = swarm_tools(true);
    let names: Vec<&str> = tools.iter().map(|t| t.name()).collect();
    assert!(names.contains(&"swarm_spawn"), "names: {names:?}");
    assert!(names.contains(&"swarm_apply"), "names: {names:?}");
}

#[test]
fn apply_policy_manual_refuses_and_agent_allows() {
    assert!(apply_policy_refusal("manual").is_some());
    let refusal = apply_policy_refusal("manual").unwrap();
    assert!(refusal.contains("MANUAL"));
    assert!(refusal.contains("artifact id"));
    // The default ("agent") and anything unrecognized never refuse —
    // the refusal is opt-in via the launch request.
    assert!(apply_policy_refusal("agent").is_none());
    assert!(apply_policy_refusal("").is_none());
}

#[test]
fn apply_policy_pr_refuses_with_the_report_instruction() {
    // F-SWARM-12 acceptance: under PR fan-out the landing already
    // happened at child completion — the refusal must redirect the
    // planner to REPORT the PR urls, not apply.
    let refusal = apply_policy_refusal("pr").expect("pr refuses");
    assert!(refusal.contains("pull_request"), "{refusal}");
    assert!(refusal.contains("GitHub pull request"), "{refusal}");
    assert!(!refusal.contains("MANUAL"), "{refusal}");
}

#[test]
fn swarm_apply_is_marked_mutation() {
    // Mutation tools flow through the approval machinery — under `prompt`
    // policy swarm_apply stops for approval, like workspace_patch.
    assert!(SwarmApplyTool.is_mutation());
    // spawn is NOT a mutation: children mutate their own isolated worktree,
    // not the Big Brain's workspace.
    assert!(!SwarmSpawnTool.is_mutation());
}

#[tokio::test]
async fn swarm_apply_rejects_zero_child_index() {
    // child_index is 1-based; 0 is a clear error (a model emitting the
    // 0-based array index). Must surface as a tool error before reaching
    // the orchestrator.
    let orchestrator = Arc::new(RecordingOrchestrator {
        ctx: test_run_context(2),
        spawn_calls: Mutex::new(vec![]),
        resumes_seen: Mutex::new(Vec::new()),
        background_seen: Mutex::new(vec![]),
    });
    let err = SwarmApplyTool
        .execute(
            context(orchestrator),
            serde_json::json!({ "child_index": 0 }),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("1-based"), "msg: {err}");
}

#[tokio::test]
async fn swarm_apply_surfaces_orchestrator_rejection_as_tool_error() {
    // A Rejected outcome (missing artifact, dirty tree, moved HEAD) must
    // surface as a tool error so the Big Brain reports it rather than
    // treating the non-landing apply as a success. The mock returns
    // Rejected for every call.
    let orchestrator = Arc::new(RecordingOrchestrator {
        ctx: test_run_context(2),
        spawn_calls: Mutex::new(vec![]),
        resumes_seen: Mutex::new(Vec::new()),
        background_seen: Mutex::new(vec![]),
    }) as Arc<dyn tools::SwarmOrchestrator>;
    let res = SwarmApplyTool
        .execute(
            context(orchestrator),
            serde_json::json!({ "child_index": 1 }),
        )
        .await
        .unwrap();
    assert!(res.error.is_some(), "rejected apply must be a tool error");
    assert!(
        res.output.contains("was not applied"),
        "output: {}",
        res.output
    );
}

#[tokio::test]
async fn swarm_apply_errors_without_orchestrator() {
    // A non-swarm run has no orchestrator; the tool must explain that
    // clearly rather than panicking.
    let mut ctx = context(Arc::new(RecordingOrchestrator {
        ctx: test_run_context(2),
        spawn_calls: Mutex::new(vec![]),
        resumes_seen: Mutex::new(Vec::new()),
        background_seen: Mutex::new(vec![]),
    }));
    ctx.orchestrator = None;
    let err = SwarmApplyTool
        .execute(ctx, serde_json::json!({ "child_index": 1 }))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("swarm_apply is not available"));
}

#[test]
fn swarm_spawn_schema_admits_resume_only_waves() {
    let tool = SwarmSpawnTool;
    let schema = tool.schema();
    assert_eq!(schema.name, "swarm_spawn");
    // No field is schema-required: a wave is fresh `tasks`, `resume`
    // ids, or both (F-SWARM-03) — emptiness is rejected at the tool
    // boundary with a directive error, which a JSON-schema `required`
    // could not phrase.
    assert!(
        !schema
            .parameters
            .get("required")
            .is_some_and(|v| v.is_array()),
        "no required fields: {schema:?}"
    );
    // Task items have task + access.
    let task_props = schema
        .parameters
        .get("properties")
        .and_then(|p| p.get("tasks"))
        .and_then(|t| t.get("items"))
        .and_then(|i| i.get("properties"))
        .expect("tasks.items.properties");
    assert!(task_props.get("task").is_some());
    assert!(task_props.get("access").is_some());
    // The resume surface is advertised (string ids, validated host-side).
    let resume = schema
        .parameters
        .get("properties")
        .and_then(|p| p.get("resume"))
        .expect("resume property advertised");
    assert!(
        resume
            .get("description")
            .and_then(|d| d.as_str())
            .is_some_and(|d| d.contains("validated")),
        "the schema tells the planner ids are validated: {resume:?}"
    );
}

#[tokio::test]
async fn spawn_resume_round_trip_flows_ids_to_the_orchestrator() {
    // F-SWARM-03 acceptance (the round-trip): `resume` ids deserialize
    // with the wave, ride the request to the orchestrator verbatim, mix
    // with fresh tasks against the same slots, and stand alone (a
    // resume-only wave is legal).
    let orchestrator = Arc::new(RecordingOrchestrator {
        ctx: test_run_context(4),
        spawn_calls: Mutex::new(Vec::new()),
        resumes_seen: Mutex::new(Vec::new()),
        background_seen: Mutex::new(Vec::new()),
    });
    let result = SwarmSpawnTool
        .execute(
            context(Arc::clone(&orchestrator) as Arc<dyn tools::SwarmOrchestrator>),
            serde_json::json!({
                "tasks": [{"task": "a fresh unit", "access": "workspace_write"}],
                "resume": ["child-1", "child-2"],
                "wave_index": 2
            }),
        )
        .await
        .expect("mixed wave passes");
    assert!(result.error.is_none());
    assert_eq!(*orchestrator.spawn_calls.lock().unwrap(), vec![1]);
    assert_eq!(
        *orchestrator.resumes_seen.lock().unwrap(),
        vec!["child-1".to_string(), "child-2".to_string()]
    );

    // A resume-only wave: no tasks key at all.
    let orchestrator = Arc::new(RecordingOrchestrator {
        ctx: test_run_context(2),
        spawn_calls: Mutex::new(Vec::new()),
        resumes_seen: Mutex::new(Vec::new()),
        background_seen: Mutex::new(Vec::new()),
    });
    SwarmSpawnTool
        .execute(
            context(Arc::clone(&orchestrator) as Arc<dyn tools::SwarmOrchestrator>),
            serde_json::json!({"resume": ["child-9"]}),
        )
        .await
        .expect("resume-only wave passes");
    assert_eq!(*orchestrator.spawn_calls.lock().unwrap(), vec![0]);
    assert_eq!(
        *orchestrator.resumes_seen.lock().unwrap(),
        vec!["child-9".to_string()]
    );
}

#[tokio::test]
async fn spawn_resume_boundary_rejections_never_reach_the_orchestrator() {
    // Duplicate resume ids and slot over-subscription fail at the tool
    // boundary — before the orchestrator is called (the
    // `spawn_rejects_task_text_over_4000_chars` contract).
    let orchestrator = Arc::new(RecordingOrchestrator {
        ctx: test_run_context(2),
        spawn_calls: Mutex::new(Vec::new()),
        resumes_seen: Mutex::new(Vec::new()),
        background_seen: Mutex::new(Vec::new()),
    });
    let err = SwarmSpawnTool
        .execute(
            context(Arc::clone(&orchestrator) as Arc<dyn tools::SwarmOrchestrator>),
            serde_json::json!({"resume": ["child-1", "child-1"]}),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("resume lists 'child-1' twice"), "{err}");

    let err = SwarmSpawnTool
        .execute(
            context(Arc::clone(&orchestrator) as Arc<dyn tools::SwarmOrchestrator>),
            serde_json::json!({
                "tasks": [{"task": "one", "access": "read_only"}],
                "resume": ["child-1", "child-2"]
            }),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("worker slot"), "{err}");

    // And a fully empty call still errors.
    let err = SwarmSpawnTool
        .execute(
            context(Arc::clone(&orchestrator) as Arc<dyn tools::SwarmOrchestrator>),
            serde_json::json!({}),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("non-empty"), "{err}");
    assert!(
        orchestrator.spawn_calls.lock().unwrap().is_empty(),
        "no rejection may reach the orchestrator"
    );
}

#[test]
fn non_completed_children_surface_as_tool_errors() {
    assert!(result_error(&result(GrubRunStatus::Completed)).is_none());
    assert!(result_error(&result(GrubRunStatus::MaxIterations))
        .expect("iteration exhaustion is a failure")
        .contains("iteration budget"));
    assert!(result_error(&result(GrubRunStatus::Cancelled))
        .expect("cancellation is a failure")
        .contains("cancelled"));
    // A Failed child — the case the orchestrator now produces instead of
    // aborting the wave — surfaces its error string into the ToolResult.
    let failed = GrubRunResult {
        status: GrubRunStatus::Failed,
        error: Some("Failed to parse tool arguments".to_string()),
        ..result(GrubRunStatus::Failed)
    };
    assert!(result_error(&failed)
        .expect("a failed child surfaces a tool error")
        .contains("Failed to parse tool arguments"));
}

#[tokio::test]
async fn swarm_channel_errors_without_a_bound_channel() {
    let err = SwarmChannelTool
        .execute(
            context(Arc::new(RecordingOrchestrator {
                ctx: test_run_context(2),
                spawn_calls: Mutex::new(vec![]),
                resumes_seen: Mutex::new(Vec::new()),
                background_seen: Mutex::new(vec![]),
            })),
            serde_json::json!({"action": "post", "message": "hi"}),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("no wave channel bound"));
}

#[tokio::test]
async fn swarm_channel_posts_and_reads_through_the_bound_board() {
    use crate::channel::SharedWaveChannel;
    let board = Arc::new(SharedWaveChannel::new());
    let mut ctx = context(Arc::new(RecordingOrchestrator {
        ctx: test_run_context(2),
        spawn_calls: Mutex::new(vec![]),
        resumes_seen: Mutex::new(Vec::new()),
        background_seen: Mutex::new(vec![]),
    }));
    let view: Arc<dyn tools::WaveChannel> = Arc::new(board.authored("worker 1 (grug)"));
    ctx.wave_channel = Some(view);

    let result = SwarmChannelTool
        .execute(
            ctx.clone(),
            serde_json::json!({"action": "post", "message": "  src/config.js is the shared module  "}),
        )
        .await
        .unwrap();
    assert!(result.output.contains("#1"), "output: {}", result.output);
    assert!(result.error.is_none());
    // The runner's live-activity side channel rides the result data.
    let marker = result
        .data
        .as_ref()
        .and_then(|d| d.get("wave_note_posted"))
        .expect("post result carries the wave_note_posted marker");
    assert_eq!(marker["seq"], 1);
    assert_eq!(marker["author"], "worker 1 (grug)");

    // A second author's note lands on the shared board.
    board
        .authored("worker 2 (grug2)")
        .post(String::new(), "wiring HUD".into())
        .await
        .unwrap();

    // Bare read = the host-managed unread cursor: everything this child
    // has not been shown yet — its own note and the sibling's.
    let result = SwarmChannelTool
        .execute(ctx.clone(), serde_json::json!({"action": "read"}))
        .await
        .unwrap();
    assert!(
        result.output.contains("2 new wave note(s), board total 2"),
        "output: {}",
        result.output
    );
    assert!(
        result.output.contains(", 2 worker(s) have posted"),
        "sibling presence rides the read output: {}",
        result.output
    );
    assert!(
        result.output.contains("worker 1 (grug)"),
        "own notes echo too: {}",
        result.output
    );
    assert!(
        result.output.contains("worker 2 (grug2)"),
        "sibling visible: {}",
        result.output
    );

    // The cursor advanced — the next bare read is empty, never a resend.
    let result = SwarmChannelTool
        .execute(ctx.clone(), serde_json::json!({"action": "read"}))
        .await
        .unwrap();
    assert!(
        result
            .output
            .contains("No new wave notes (board total: 2, 2 worker(s) have posted)"),
        "output: {}",
        result.output
    );

    // An explicit `since: 0` is the full-board history read.
    let result = SwarmChannelTool
        .execute(ctx, serde_json::json!({"action": "read", "since": 0}))
        .await
        .unwrap();
    assert!(
        result
            .output
            .contains("2 history wave note(s), board total 2"),
        "output: {}",
        result.output
    );
    assert!(result.output.contains("shared module"));
    assert!(result.output.contains("wiring HUD"));
}

#[tokio::test]
async fn swarm_channel_rejects_unknown_action_and_empty_post() {
    let board = Arc::new(SharedWaveChannel::new());
    let mut ctx = context(Arc::new(RecordingOrchestrator {
        ctx: test_run_context(2),
        spawn_calls: Mutex::new(vec![]),
        resumes_seen: Mutex::new(Vec::new()),
        background_seen: Mutex::new(vec![]),
    }));
    ctx.wave_channel = Some(Arc::new(board.authored("worker 1")));

    let err = SwarmChannelTool
        .execute(ctx.clone(), serde_json::json!({"action": "gossip"}))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("unknown action"));

    let err = SwarmChannelTool
        .execute(ctx, serde_json::json!({"action": "post", "message": "   "}))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("empty note"));
}

/// A params failure reaches the model as the schema's own vocabulary — the
/// field name and the tool that wants it — not as a serializer's report, which
/// names neither and spends a turn the model cannot use.
#[tokio::test]
async fn swarm_channel_missing_action_names_the_required_field() {
    let board = Arc::new(SharedWaveChannel::new());
    let mut ctx = context(Arc::new(RecordingOrchestrator {
        ctx: test_run_context(2),
        spawn_calls: Mutex::new(vec![]),
        resumes_seen: Mutex::new(Vec::new()),
        background_seen: Mutex::new(vec![]),
    }));
    ctx.wave_channel = Some(Arc::new(board.authored("worker 1")));

    let err = SwarmChannelTool
        .execute(ctx, serde_json::json!({"message": "status?"}))
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("missing required field `action`"),
        "the refusal names the field: {err}"
    );
    assert!(!err.contains("Serialization"), "no serde text: {err}");
    assert!(
        err.contains("swarm_channel"),
        "the refusal names the tool: {err}"
    );
}

#[tokio::test]
async fn background_flag_reaches_the_orchestrator_and_defaults_on() {
    // F-SWARM-13 acceptance (launch half): `background` plumbs through to the
    // spawn request, ABSENCE defaults to the detached launch (a planner that
    // blocks inside the call cannot plan, delegate again, or react to a
    // failing child), and an explicit `false` still asks for the blocking
    // wave. A Completed outcome renders the digest either way.
    let orchestrator = Arc::new(RecordingOrchestrator {
        ctx: test_run_context(4),
        spawn_calls: Mutex::new(vec![]),
        resumes_seen: Mutex::new(Vec::new()),
        background_seen: Mutex::new(vec![]),
    });
    SwarmSpawnTool
        .execute(
            context(orchestrator.clone()),
            serde_json::json!({"tasks": [{"task": "audit the loader", "access": "read_only"}]}),
        )
        .await
        .unwrap();
    SwarmSpawnTool
        .execute(
            context(orchestrator.clone()),
            serde_json::json!({"tasks": [{"task": "second", "access": "read_only"}], "background": true}),
        )
        .await
        .unwrap();
    SwarmSpawnTool
        .execute(
            context(orchestrator.clone()),
            serde_json::json!({"tasks": [{"task": "third", "access": "read_only"}], "background": false}),
        )
        .await
        .unwrap();
    assert_eq!(
        *orchestrator.background_seen.lock().unwrap(),
        vec![true, true, false],
        "absence defaults to detached; an explicit false still blocks"
    );
}

/// A mock whose wave launches detached — the background payload path.
#[derive(Debug)]
struct LaunchingOrchestrator {
    ctx: SwarmRunContext,
}
#[async_trait]
impl tools::SwarmOrchestrator for LaunchingOrchestrator {
    fn run_context(&self) -> SwarmRunContext {
        self.ctx.clone()
    }
    fn for_run(&self, ctx: SwarmRunContext) -> Arc<dyn tools::SwarmOrchestrator> {
        Arc::new(Self { ctx })
    }
    async fn swarm_spawn(&self, _request: SwarmSpawnRequest) -> Result<SwarmSpawnOutcome> {
        Ok(SwarmSpawnOutcome::Launched {
            children: vec![shared::swarm::LaunchedChild {
                child_index: 1,
                specialist: "grug-fast".to_string(),
                task_preview: "audit the config loader".to_string(),
                resolved_access: shared::swarm::ResolvedSeatAccess::read_only(),
            }],
        })
    }
    async fn apply_child(
        &self,
        _workspace: &std::path::Path,
        _child_index: usize,
    ) -> Result<shared::swarm::ApplyOutcome> {
        Err(Error::Tool("unused".to_string()))
    }

    async fn grug_agent(
        &self,
        _request: shared::swarm::GrugAgentRequest,
    ) -> Result<shared::swarm::GrugAgentOutcome> {
        Err(Error::Tool("unused".to_string()))
    }
}

#[tokio::test]
async fn background_launch_renders_the_queued_payload_not_results() {
    let orchestrator = Arc::new(LaunchingOrchestrator {
        ctx: test_run_context(4),
    });
    let result = SwarmSpawnTool
        .execute(
            context(orchestrator),
            serde_json::json!({"tasks": [{"task": "audit the config loader", "access": "read_only"}], "background": true}),
        )
        .await
        .unwrap();
    assert!(
        result
            .output
            .starts_with("Big Brain launching a Small Brain swarm"),
        "{}",
        result.output
    );
    assert!(
        result.output.contains("(detached)"),
        "the launch names its mode: {}",
        result.output
    );
    assert!(
        result
            .output
            .contains("Their results arrive automatically as system notes"),
        "{}",
        result.output
    );
    assert!(
        result.output.contains("audit the config loader"),
        "the seat manifest names the task: {}",
        result.output
    );
    // No result digest may leak before children finish.
    assert!(!result.output.contains("--- Child"), "{}", result.output);
    assert!(result.error.is_none());
}

#[tokio::test]
async fn swarm_spawn_rejects_empty_tasks() {
    let orchestrator = Arc::new(RecordingOrchestrator {
        ctx: test_run_context(4),
        spawn_calls: Mutex::new(vec![]),
        resumes_seen: Mutex::new(Vec::new()),
        background_seen: Mutex::new(vec![]),
    });
    let err = SwarmSpawnTool
        .execute(context(orchestrator), serde_json::json!({"tasks": []}))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("non-empty"));
}

#[tokio::test]
async fn spawn_rejects_task_text_over_4000_chars() {
    // A task body over the cap is a transcript, not a contract: reject at
    // the input boundary with a model-visible error naming the fix, before
    // the orchestrator runs anything. This bounds the child's prompt AND
    // the wave digest's task echo simultaneously.
    let orchestrator = Arc::new(RecordingOrchestrator {
        ctx: test_run_context(4),
        spawn_calls: Mutex::new(vec![]),
        resumes_seen: Mutex::new(Vec::new()),
        background_seen: Mutex::new(vec![]),
    });
    let oversized = "x".repeat(shared::swarm::DEFAULT_MAX_TASK_CHARS + 1);
    let err = SwarmSpawnTool
        .execute(
            context(orchestrator.clone()),
            serde_json::json!({
                "tasks": [
                    {"task": oversized, "access": "read_only"}
                ]
            }),
        )
        .await
        .unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("Split the task"), "msg: {msg}");
    assert!(msg.contains("one focused unit per child"), "msg: {msg}");
    // Nothing reached the orchestrator.
    assert!(orchestrator.spawn_calls.lock().unwrap().is_empty());
    // Boundary: exactly at the cap is accepted.
    let at_cap = "x".repeat(shared::swarm::DEFAULT_MAX_TASK_CHARS);
    let orchestrator = Arc::new(RecordingOrchestrator {
        ctx: test_run_context(4),
        spawn_calls: Mutex::new(vec![]),
        resumes_seen: Mutex::new(Vec::new()),
        background_seen: Mutex::new(vec![]),
    });
    let result = SwarmSpawnTool
        .execute(
            context(orchestrator),
            serde_json::json!({
                "tasks": [
                    {"task": at_cap, "access": "read_only"}
                ]
            }),
        )
        .await
        .expect("a task exactly at the cap is valid");
    assert!(result.error.is_none());
}

#[tokio::test]
async fn swarm_spawn_rejects_more_tasks_than_slots() {
    let orchestrator = Arc::new(RecordingOrchestrator {
        ctx: test_run_context(2),
        spawn_calls: Mutex::new(vec![]),
        resumes_seen: Mutex::new(Vec::new()),
        background_seen: Mutex::new(vec![]),
    });
    let err = SwarmSpawnTool
        .execute(
            context(orchestrator),
            serde_json::json!({
                "tasks": [
                    {"task": "a", "access": "read_only"},
                    {"task": "b", "access": "read_only"},
                    {"task": "c", "access": "read_only"}
                ]
            }),
        )
        .await
        .unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("3 task(s)"), "msg: {msg}");
    assert!(msg.contains("2 worker slot(s)"), "msg: {msg}");
}

#[tokio::test]
async fn swarm_spawn_dispatches_to_orchestrator_when_within_slots() {
    let orchestrator = Arc::new(RecordingOrchestrator {
        ctx: test_run_context(4),
        spawn_calls: Mutex::new(vec![]),
        resumes_seen: Mutex::new(Vec::new()),
        background_seen: Mutex::new(vec![]),
    });
    let result = SwarmSpawnTool
        .execute(
            context(orchestrator.clone()),
            serde_json::json!({
                "tasks": [
                    {"task": "a", "access": "read_only"},
                    {"task": "b", "access": "workspace_write"}
                ]
            }),
        )
        .await
        .unwrap();
    assert!(result.error.is_none());
    assert_eq!(orchestrator.spawn_calls.lock().unwrap().as_slice(), &[2]);
}

#[tokio::test]
async fn swarm_spawn_returns_ok_when_one_child_fails() {
    // A wave where one child failed (e.g. on malformed tool-arg JSON past
    // the retry budget) and one completed must NOT abort. The orchestrator
    // now converts the failed child into a `Failed` GrubRunResult; the tool
    // returns Ok with that failure surfaced in the result list and the
    // ToolResult.error field, so the Big Brain can report it and use the
    // sibling's completed work.
    #[derive(Debug)]
    struct MixedOrchestrator {
        ctx: SwarmRunContext,
    }
    #[async_trait]
    impl tools::SwarmOrchestrator for MixedOrchestrator {
        fn run_context(&self) -> SwarmRunContext {
            self.ctx.clone()
        }
        fn for_run(&self, ctx: SwarmRunContext) -> Arc<dyn tools::SwarmOrchestrator> {
            Arc::new(Self { ctx })
        }
        async fn swarm_spawn(&self, _request: SwarmSpawnRequest) -> Result<SwarmSpawnOutcome> {
            Ok(SwarmSpawnOutcome::Completed {
                results: vec![
                    result(GrubRunStatus::Completed),
                    GrubRunResult {
                        status: GrubRunStatus::Failed,
                        error: Some("Failed to parse tool arguments".to_string()),
                        final_response: Some("Child run failed".to_string()),
                        ..result(GrubRunStatus::Failed)
                    },
                ],
            })
        }
        async fn apply_child(
            &self,
            _workspace: &std::path::Path,
            _child_index: usize,
        ) -> Result<shared::swarm::ApplyOutcome> {
            Ok(shared::swarm::ApplyOutcome::Rejected {
                reason: "mock orchestrator does not implement apply".to_string(),
            })
        }

        async fn grug_agent(
            &self,
            _request: shared::swarm::GrugAgentRequest,
        ) -> Result<shared::swarm::GrugAgentOutcome> {
            Err(Error::Tool(
                "mock orchestrator does not implement grug_agent".to_string(),
            ))
        }
    }

    let orchestrator = Arc::new(MixedOrchestrator {
        ctx: test_run_context(4),
    }) as Arc<dyn tools::SwarmOrchestrator>;
    let result = SwarmSpawnTool
        .execute(
            context(orchestrator),
            serde_json::json!({
                "tasks": [
                    {"task": "ok-task", "access": "workspace_write"},
                    {"task": "bad-task", "access": "workspace_write"}
                ]
            }),
        )
        .await
        .expect("a failed child must not abort the wave");

    // The completed sibling's result is present in the output.
    assert!(result.output.contains("ok-task") || result.output.contains("worker"));
    // The failed child's error is surfaced into the ToolResult.error field.
    assert!(
        result
            .error
            .as_deref()
            .is_some_and(|e| e.contains("Failed to parse tool arguments")),
        "expected the failed child's error to surface, got: {:?}",
        result.error
    );
}

#[tokio::test]
async fn swarm_spawn_errors_without_orchestrator() {
    let err = SwarmSpawnTool
        .execute(
            ToolContext {
                session_id: "s".into(),
                user_id: None,
                channel: "api".into(),
                workspace: std::path::PathBuf::from("/tmp"),
                config: std::sync::Arc::new(config::Config::default()),
                run_id: None,
                tool_call_id: None,
                approval_broker: None,
                approved_command_prefixes: vec![],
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
            },
            serde_json::json!({"tasks": [{"task": "a", "access": "read_only"}]}),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("not available"));
}

/// A mock for the `grug_agent` tool: records the request and returns a
/// scripted outcome.
#[derive(Debug)]
struct GrugRecordingOrchestrator {
    ctx: SwarmRunContext,
    requests: Mutex<Vec<shared::swarm::GrugAgentRequest>>,
    outcome: Option<shared::swarm::GrugAgentOutcome>,
}

impl Default for GrugRecordingOrchestrator {
    fn default() -> Self {
        Self {
            ctx: test_run_context(2),
            requests: Mutex::new(Vec::new()),
            outcome: None,
        }
    }
}

#[async_trait]
impl tools::SwarmOrchestrator for GrugRecordingOrchestrator {
    fn run_context(&self) -> SwarmRunContext {
        self.ctx.clone()
    }
    fn for_run(&self, ctx: SwarmRunContext) -> Arc<dyn tools::SwarmOrchestrator> {
        Arc::new(Self {
            ctx,
            requests: Mutex::new(Vec::new()),
            outcome: self.outcome.clone(),
        })
    }
    async fn swarm_spawn(&self, _request: SwarmSpawnRequest) -> Result<SwarmSpawnOutcome> {
        Err(Error::Tool("unused".to_string()))
    }
    async fn apply_child(
        &self,
        _workspace: &std::path::Path,
        _child_index: usize,
    ) -> Result<shared::swarm::ApplyOutcome> {
        Err(Error::Tool("unused".to_string()))
    }
    async fn grug_agent(
        &self,
        request: shared::swarm::GrugAgentRequest,
    ) -> Result<shared::swarm::GrugAgentOutcome> {
        self.requests.lock().unwrap().push(request);
        Ok(self.outcome.clone().expect("test must script an outcome"))
    }
}

#[tokio::test]
async fn grug_agent_boundary_rejections_never_reach_the_orchestrator() {
    // Empty prompt, oversized prompt, and two resume ids each fail at
    // the tool boundary with a directive error.
    let orchestrator = Arc::new(GrugRecordingOrchestrator::default());
    let ctx = context(Arc::clone(&orchestrator) as Arc<dyn tools::SwarmOrchestrator>);
    let err = GrugAgentTool::default()
        .execute(ctx.clone(), serde_json::json!({"prompt": "   "}))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("non-empty"), "{err}");

    let oversized = "x".repeat(shared::swarm::DEFAULT_MAX_TASK_CHARS + 1);
    let err = GrugAgentTool::default()
        .execute(ctx.clone(), serde_json::json!({"prompt": oversized}))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("Split the work"), "{err}");

    let err = GrugAgentTool::default()
        .execute(
            ctx,
            serde_json::json!({"prompt": "ok", "resume": ["a", "b"]}),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("ONE resume id"), "{err}");
}

/// A mock whose cap is resolved from a configured `[swarm]
/// max_task_chars` rather than the trait default — the fixture for the
/// configurability contract.
#[derive(Debug)]
struct FixedCapOrchestrator {
    cap: usize,
}

#[async_trait]
impl tools::SwarmOrchestrator for FixedCapOrchestrator {
    fn run_context(&self) -> SwarmRunContext {
        test_run_context(4)
    }

    fn max_task_chars(&self) -> usize {
        self.cap
    }

    fn for_run(&self, _ctx: SwarmRunContext) -> Arc<dyn tools::SwarmOrchestrator> {
        unreachable!("the cap fixture is never re-run")
    }

    async fn swarm_spawn(&self, request: SwarmSpawnRequest) -> Result<SwarmSpawnOutcome> {
        let results = request
            .tasks
            .iter()
            .map(|_| result(GrubRunStatus::Completed))
            .collect();
        Ok(SwarmSpawnOutcome::Completed { results })
    }

    async fn grug_agent(
        &self,
        _request: shared::swarm::GrugAgentRequest,
    ) -> Result<shared::swarm::GrugAgentOutcome> {
        unreachable!("the cap fixture never runs a subagent")
    }

    async fn apply_child(
        &self,
        _workspace: &std::path::Path,
        _child_index: usize,
    ) -> std::result::Result<shared::swarm::ApplyOutcome, shared::Error> {
        unreachable!("the cap fixture never applies children")
    }
}

#[tokio::test]
async fn task_cap_is_resolved_from_the_orchestrator_not_the_default() {
    // [swarm] max_task_chars flows through the orchestrator: a cap below
    // the shipped default rejects a body the default would accept.
    let orchestrator = Arc::new(FixedCapOrchestrator { cap: 10 });
    let err = SwarmSpawnTool
        .execute(
            context(orchestrator),
            serde_json::json!({
                "tasks": [
                    {"task": "x".repeat(11), "access": "read_only"}
                ]
            }),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("the cap is 10"), "{err}");
    // And the same body passes under the shipped default (the trait
    // default the RecordingOrchestrator mock inherits).
    let orchestrator = Arc::new(RecordingOrchestrator {
        ctx: test_run_context(4),
        spawn_calls: Mutex::new(vec![]),
        resumes_seen: Mutex::new(Vec::new()),
        background_seen: Mutex::new(vec![]),
    });
    let result = SwarmSpawnTool
        .execute(
            context(orchestrator),
            serde_json::json!({
                "tasks": [
                    {"task": "x".repeat(11), "access": "read_only"}
                ]
            }),
        )
        .await
        .expect("a body under the default cap is valid");
    assert!(result.error.is_none());
}

#[tokio::test]
async fn grug_agent_passes_args_and_renders_the_completed_digest() {
    let mut child = result(GrubRunStatus::Completed);
    child.specialist = "glm-flash".to_string();
    child.session_id = "child-9".to_string();
    child.final_response = Some("14 callers across 6 files; the weird one is X.".to_string());
    child.total_tokens = 3100;
    child.prompt_tokens = 2800;
    child.completion_tokens = 300;
    let orchestrator = Arc::new(GrugRecordingOrchestrator {
        ctx: test_run_context(3),
        requests: Mutex::new(Vec::new()),
        outcome: Some(shared::swarm::GrugAgentOutcome::Completed {
            result: Box::new(child),
        }),
    });
    let result = GrugAgentTool::default()
        .execute(
            context(Arc::clone(&orchestrator) as Arc<dyn tools::SwarmOrchestrator>),
            serde_json::json!({
                "prompt": "find every caller of run_child — done when the list is complete",
                "access": "read_only"
            }),
        )
        .await
        .unwrap();
    let requests = orchestrator.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].access, Some(SwarmTaskAccess::ReadOnly));
    assert!(requests[0].agent.is_none(), "omitted agent stays None");
    assert!(
        requests[0].background,
        "a read-only seat detaches by default — the planner keeps planning"
    );
    assert!(result.error.is_none());
    let output = &result.output;
    assert!(output.contains("glm-flash"), "{output}");
    assert!(output.contains("completed"), "{output}");
    assert!(
        output.contains("14 callers"),
        "final answer rides the digest"
    );
    assert!(output.contains("Tokens: 3100"), "{output}");
    // A read-only child's digest carries no apply pointer.
    assert!(!output.contains("swarm_apply"), "{output}");
}

#[tokio::test]
async fn grug_agent_write_digest_carries_the_apply_pointer_and_resume_hint() {
    let mut child = result(GrubRunStatus::MaxIterations);
    child.final_response = Some("I got halfway through the refactor.".to_string());
    child.session_id = "child-7".to_string();
    child.artifact = Some(shared::swarm::SwarmArtifactSummary {
        status: "captured".to_string(),
        changed_file_count: 2,
        insertions: 30,
        deletions: 4,
        child_index: Some(1),
        commit_sha: Some("abc123def456".to_string()),
        ref_name: Some("refs/oxagent/swarm/run-1/1".to_string()),
        pr_url: None,
    });
    let orchestrator = Arc::new(GrugRecordingOrchestrator {
        ctx: test_run_context(3),
        requests: Mutex::new(Vec::new()),
        outcome: Some(shared::swarm::GrugAgentOutcome::Completed {
            result: Box::new(child),
        }),
    });
    let result = GrugAgentTool::default()
        .execute(
            context(Arc::clone(&orchestrator) as Arc<dyn tools::SwarmOrchestrator>),
            serde_json::json!({"prompt": "refactor the loader", "access": "workspace_write"}),
        )
        .await
        .unwrap();
    assert!(result.error.is_some(), "iteration exhaustion is an error");
    assert!(
        result.output.contains("swarm_apply with child_index 1"),
        "the apply pointer names the index: {}",
        result.output
    );
    assert!(
        result
            .output
            .contains("resume it later with grug_agent { resume: [\"child-7\"] }"),
        "non-finished children carry the resume hint: {}",
        result.output
    );
}

#[tokio::test]
async fn grug_agent_background_renders_the_launch_manifest() {
    let orchestrator = Arc::new(GrugRecordingOrchestrator {
        ctx: test_run_context(3),
        requests: Mutex::new(Vec::new()),
        outcome: Some(shared::swarm::GrugAgentOutcome::Launched {
            child_index: 2,
            specialist: "glm-flash".to_string(),
            task_preview: "audit the config loader".to_string(),
        }),
    });
    let result = GrugAgentTool::default()
        .execute(
            context(Arc::clone(&orchestrator) as Arc<dyn tools::SwarmOrchestrator>),
            serde_json::json!({"prompt": "audit the config loader", "background": true}),
        )
        .await
        .unwrap();
    assert!(result.output.contains("launched in the background"));
    assert!(result.output.contains("child 2"));
    assert!(result.output.contains("audit the config loader"));
    assert!(result.error.is_none());
    assert!(
        orchestrator.requests.lock().unwrap()[0].background,
        "the flag plumbs through"
    );
}

#[tokio::test]
async fn grug_agent_errors_without_orchestrator() {
    let mut ctx = context(Arc::new(GrugRecordingOrchestrator::default()));
    ctx.orchestrator = None;
    let err = GrugAgentTool::default()
        .execute(ctx, serde_json::json!({"prompt": "anything"}))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("grug_agent is not available"));
}

#[test]
fn grug_agent_schema_fits_the_per_tool_wire_budget() {
    // `grug_agent` rides every wire when armed — the same 2,500-byte
    // per-tool ceiling the agent crate's core-surface guard enforces.
    // Growth comes out of this budget; the drift guard fails the build,
    // not runtime.
    const PER_TOOL_BUDGET_BYTES: usize = 2_500;
    let schema = GrugAgentTool::default().schema();
    let bytes = serde_json::to_string(&serde_json::json!({
        "name": schema.name,
        "description": schema.description,
        "parameters": schema.parameters,
    }))
    .unwrap_or_default()
    .len();
    assert!(
        bytes <= PER_TOOL_BUDGET_BYTES,
        "grug_agent serializes to {bytes} bytes (budget {PER_TOOL_BUDGET_BYTES}) — \
         trim the description before adding schema surface"
    );
    let short = schema
        .short_description
        .expect("the delegation family curates its distilled line");
    // The distilled line rides every request under the Subagents pill, and
    // `short_line` returns a curated line verbatim — so it obeys the same
    // `SHORT_LINE_MAX` the fallback path truncates to.
    assert!(
        short.len() <= tools::SHORT_LINE_MAX,
        "grug_agent's distilled line is {} bytes; the wire carries it verbatim",
        short.len()
    );
}

#[test]
fn grug_agent_is_registered_by_its_own_constructor() {
    let tools = grug_agent_tools(vec![(
        "explore".to_string(),
        "read-only investigation".to_string(),
    )]);
    let names: Vec<&str> = tools.iter().map(|t| t.name()).collect();
    assert_eq!(names, vec!["grug_agent"]);
    // Not a mutation: read_only children are clamped, write children
    // mutate only their worktree — the landing (`swarm_apply`) is the
    // approval-gated step.
    assert!(!GrugAgentTool::default().is_mutation());
}

/// [swarm_status] mock: a controllable in-flight count and completion stream,
/// so the report/consume/wait contract is testable without a real wave.
#[derive(Debug)]
struct StatusOrchestrator {
    ctx: SwarmRunContext,
    background: Arc<crate::background::BackgroundState>,
    roster: Mutex<Vec<shared::swarm::LiveChild>>,
    adopted: Mutex<Vec<shared::swarm::LiveChild>>,
}

impl StatusOrchestrator {
    fn new(in_flight: usize) -> Arc<Self> {
        let background = Arc::new(crate::background::BackgroundState::new());
        for _ in 0..in_flight {
            background.register_child();
        }
        Arc::new(Self {
            ctx: test_run_context(4),
            background,
            roster: Mutex::new(Vec::new()),
            adopted: Mutex::new(Vec::new()),
        })
    }

    fn set_roster(&self, roster: Vec<shared::swarm::LiveChild>) {
        *self.roster.lock().unwrap() = roster;
    }

    fn set_adopted(&self, adopted: Vec<shared::swarm::LiveChild>) {
        *self.adopted.lock().unwrap() = adopted;
    }

    fn push_finished(&self) {
        self.background
            .push_finished(result(GrubRunStatus::Completed));
    }
}

#[async_trait]
impl tools::SwarmOrchestrator for StatusOrchestrator {
    fn run_context(&self) -> SwarmRunContext {
        self.ctx.clone()
    }

    fn for_run(&self, ctx: SwarmRunContext) -> Arc<dyn tools::SwarmOrchestrator> {
        Arc::new(Self {
            ctx,
            background: Arc::default(),
            roster: Mutex::new(Vec::new()),
            adopted: Mutex::new(Vec::new()),
        })
    }

    async fn swarm_spawn(&self, _request: SwarmSpawnRequest) -> Result<SwarmSpawnOutcome> {
        Err(Error::Tool("mock does not launch waves".to_string()))
    }

    async fn grug_agent(
        &self,
        _request: shared::swarm::GrugAgentRequest,
    ) -> Result<shared::swarm::GrugAgentOutcome> {
        Err(Error::Tool("mock does not run subagents".to_string()))
    }

    fn background_in_flight(&self) -> usize {
        self.background.in_flight()
    }

    fn drain_background_updates(&self) -> Vec<shared::swarm::BackgroundUpdate> {
        self.background.drain()
    }

    async fn wait_background_updates(&self) -> Vec<shared::swarm::BackgroundUpdate> {
        self.background.wait_updates().await
    }

    fn live_children(&self) -> Vec<shared::swarm::LiveChild> {
        self.roster.lock().unwrap().clone()
    }

    async fn adopted_children(&self) -> Vec<shared::swarm::LiveChild> {
        self.adopted.lock().unwrap().clone()
    }

    async fn apply_child(
        &self,
        _workspace: &std::path::Path,
        _child_index: usize,
    ) -> Result<shared::swarm::ApplyOutcome> {
        Ok(shared::swarm::ApplyOutcome::Rejected {
            reason: "mock".to_string(),
        })
    }
}

#[tokio::test]
async fn status_reports_in_flight_and_consumes_what_it_shows() {
    // The pull side of a detached wave: an immediate report names the live
    // count and renders a finished child's digest. Draining is consuming —
    // the runner must not inject the same update again at the next boundary.
    let orchestrator = StatusOrchestrator::new(3);
    orchestrator.push_finished();
    let ctx = context(Arc::clone(&orchestrator) as Arc<dyn tools::SwarmOrchestrator>);
    let first = SwarmStatusTool
        .execute(ctx.clone(), serde_json::json!({}))
        .await
        .expect("an immediate status reports");
    assert!(
        first
            .output
            .contains("2 background child(ren) still running"),
        "{}",
        first.output
    );
    assert!(
        first.output.contains("consumed the updates it returned"),
        "the report states that it consumed its updates: {}",
        first.output
    );
    assert!(
        orchestrator.background.drain().is_empty(),
        "the drain took the update with it"
    );
    let second = SwarmStatusTool
        .execute(ctx, serde_json::json!({}))
        .await
        .expect("a second status still reports");
    assert!(
        second.output.contains("Nothing has reported yet"),
        "{}",
        second.output
    );
}

#[tokio::test]
async fn status_says_nothing_is_running_once_the_wave_empties() {
    let orchestrator = StatusOrchestrator::new(0);
    let output = SwarmStatusTool
        .execute(
            context(Arc::clone(&orchestrator) as Arc<dyn tools::SwarmOrchestrator>),
            serde_json::json!({}),
        )
        .await
        .expect("an idle status is not an error")
        .output;
    assert!(
        output.contains("No background children are running"),
        "{output}"
    );
}

#[tokio::test]
async fn status_waits_and_returns_as_soon_as_a_child_reports() {
    let orchestrator = StatusOrchestrator::new(1);
    let reporter = Arc::clone(&orchestrator);
    tokio::spawn(async move {
        reporter.push_finished();
    });
    let output = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        SwarmStatusTool.execute(
            context(Arc::clone(&orchestrator) as Arc<dyn tools::SwarmOrchestrator>),
            serde_json::json!({"wait_seconds": 30}),
        ),
    )
    .await
    .expect("a completion wakes the waiter before a two-second polling tick")
    .expect("the wait reports")
    .output;
    assert!(
        output.contains("returned as soon as something reported"),
        "{output}"
    );
    assert!(
        output.contains("No background children are running"),
        "{output}"
    );
}

/// One roster seat for the status tests.
fn live_child() -> shared::swarm::LiveChild {
    shared::swarm::LiveChild {
        child_index: 1,
        wave_index: 1,
        specialist: "grug-a".to_string(),
        session_id: Some("session-11112222-3333-4444-5555-666677778888".to_string()),
        status: "running".to_string(),
        task: "verify the wall clock fix".to_string(),
        task_message: "You are a worker.\n\nverify the wall clock fix\n\nYou have 40 \
                       iterations for this task."
            .to_string(),
        iteration_cap: Some(40),
        wall_clock_seconds: None,
        resolved_access: shared::swarm::ResolvedSeatAccess::workspace_write(),
        elapsed_seconds: 252,
        activity: vec!["Reading crates/swarm/src/tools.rs [read]".to_string()],
        tool_calls: 1,
        final_answer: None,
    }
}

#[tokio::test]
async fn status_lists_the_roster_so_the_planner_sees_what_its_children_do() {
    // A live child's status must name what it is doing, not only how many are
    // live: the planner needs each seat's clocks and last activity without
    // spending a deep read on every child.
    let orchestrator = StatusOrchestrator::new(1);
    orchestrator.set_roster(vec![live_child()]);
    let output = SwarmStatusTool
        .execute(
            context(Arc::clone(&orchestrator) as Arc<dyn tools::SwarmOrchestrator>),
            serde_json::json!({}),
        )
        .await
        .expect("a live roster reports")
        .output;
    assert!(
        output.contains("Children this run launched (1)"),
        "{output}"
    );
    assert!(
        output.contains("child 1 (grug-a) running 4m12s"),
        "{output}"
    );
    assert!(
        output.contains("last: Reading crates/swarm/src/tools.rs [read]"),
        "{output}"
    );
    assert!(
        output.contains("task: verify the wall clock fix"),
        "{output}"
    );
    assert!(output.contains("access: workspace_write"), "{output}");
}

#[tokio::test]
async fn status_child_index_returns_the_exact_task_message_and_bounds() {
    // The post-compaction question: what did I actually tell child 1, and what
    // bounds does the host enforce on it? The deep read answers both from host
    // state rather than from the planner's rewritten transcript.
    let orchestrator = StatusOrchestrator::new(1);
    orchestrator.set_roster(vec![live_child()]);
    let output = SwarmStatusTool
        .execute(
            context(Arc::clone(&orchestrator) as Arc<dyn tools::SwarmOrchestrator>),
            serde_json::json!({"child_index": 1}),
        )
        .await
        .expect("a deep read reports")
        .output;
    assert!(output.contains("--- begin task message ---"), "{output}");
    assert!(
        output.contains("You have 40 iterations for this task."),
        "the full message is verbatim: {output}"
    );
    assert!(
        output.contains("wall-clock limit: none (unbounded)"),
        "an unset clock is named as unbounded, not left blank: {output}"
    );
    assert!(
        output.contains("no clock bounds this seat"),
        "the receipt states which limits DO apply: {output}"
    );
    assert!(output.contains("iteration cap: 40 iterations"), "{output}");
    assert!(
        output.contains("Reading crates/swarm/src/tools.rs [read]"),
        "{output}"
    );
}

#[tokio::test]
async fn status_child_index_names_the_children_that_do_exist() {
    let orchestrator = StatusOrchestrator::new(1);
    orchestrator.set_roster(vec![live_child()]);
    let output = SwarmStatusTool
        .execute(
            context(Arc::clone(&orchestrator) as Arc<dyn tools::SwarmOrchestrator>),
            serde_json::json!({"child_index": 9}),
        )
        .await
        .expect("a missing index is a report, not an error")
        .output;
    assert!(
        output.contains("No child 9 in this run's roster (launched: 1)"),
        "{output}"
    );
}

#[tokio::test]
async fn status_adopts_a_dead_planners_still_running_children() {
    // A planner turn that begins after its predecessor died must see the wave
    // that is still working instead of an empty board it would respawn from
    // zero.
    let orchestrator = StatusOrchestrator::new(2);
    let mut adopted = live_child();
    adopted.child_index = 3;
    adopted.task = "land the parser fix".to_string();
    adopted.tool_calls = 9;
    orchestrator.set_adopted(vec![adopted]);
    let output = SwarmStatusTool
        .execute(
            context(Arc::clone(&orchestrator) as Arc<dyn tools::SwarmOrchestrator>),
            serde_json::json!({}),
        )
        .await
        .expect("a status with adopted children reports")
        .output;
    assert!(
        output.contains("Still running from an earlier planner turn on this session (1)"),
        "{output}"
    );
    assert!(output.contains("task: land the parser fix"), "{output}");
    assert!(output.contains("9 tool call(s)"), "{output}");
    assert!(output.contains("do not respawn it"), "{output}");
}

#[tokio::test]
async fn status_hands_over_a_result_that_landed_after_this_turn_began() {
    // The other half of adoption: a seat from an earlier planner turn that
    // FINISHED after this planner began carries its answer into this turn's
    // context instead of leaving it on the operator's board.
    let orchestrator = StatusOrchestrator::new(0);
    let mut finished = live_child();
    finished.child_index = 2;
    finished.status = "completed".to_string();
    finished.task = "land the parser fix".to_string();
    finished.final_answer = Some("Parser fix landed; 3 tests added.".to_string());
    orchestrator.set_adopted(vec![finished]);
    let output = SwarmStatusTool
        .execute(
            context(Arc::clone(&orchestrator) as Arc<dyn tools::SwarmOrchestrator>),
            serde_json::json!({}),
        )
        .await
        .expect("a status with an inherited result reports")
        .output;
    assert!(
        output.contains("Finished on an earlier planner turn, after this turn began (1)"),
        "{output}"
    );
    assert!(output.contains("ended `completed`"), "{output}");
    assert!(
        output.contains("final answer: Parser fix landed; 3 tests added."),
        "{output}"
    );
    assert!(output.contains("resume one"), "{output}");
}

#[tokio::test]
async fn status_without_a_swarm_binding_explains_itself() {
    let mut ctx = context(StatusOrchestrator::new(0) as Arc<dyn tools::SwarmOrchestrator>);
    ctx.orchestrator = None;
    let error = SwarmStatusTool
        .execute(ctx, serde_json::json!({}))
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("swarm_status is not available"), "{error}");
}

#[test]
fn the_wave_family_registers_spawn_status_steer_apply_and_channel() {
    // Registration is the authority the agent crate's gate list is
    // drift-guarded against — a status/steer tool the surface cannot admit
    // would be a dead schema.
    let with_channel = swarm_tools(true);
    let names: Vec<&str> = with_channel.iter().map(|tool| tool.name()).collect();
    assert_eq!(
        names,
        vec![
            "swarm_spawn",
            "swarm_status",
            "swarm_steer",
            "swarm_apply",
            "swarm_channel"
        ]
    );
    let without_channel_tools = swarm_tools(false);
    let without_channel: Vec<&str> = without_channel_tools
        .iter()
        .map(|tool| tool.name())
        .collect();
    assert_eq!(
        without_channel,
        vec!["swarm_spawn", "swarm_status", "swarm_steer", "swarm_apply"]
    );
}

/// Mock for the steer tool: records what reached the orchestrator and answers
/// with a fixed count, so the tool's own validation and wording are what the
/// tests pin.
#[derive(Debug)]
struct SteeringOrchestrator {
    ctx: SwarmRunContext,
    landed: usize,
    cancelled: usize,
    rejections: Vec<String>,
    notes: Mutex<Vec<(Option<usize>, String)>>,
    stops: Mutex<Vec<Option<usize>>>,
}

impl SteeringOrchestrator {
    fn new(landed: usize, cancelled: usize) -> Arc<Self> {
        Arc::new(Self {
            ctx: test_run_context(2),
            landed,
            cancelled,
            rejections: Vec::new(),
            notes: Mutex::new(Vec::new()),
            stops: Mutex::new(Vec::new()),
        })
    }

    /// A live board that refused the note — the cap-rejection shape.
    fn refusing(reason: &str) -> Arc<Self> {
        let orchestrator = Self::new(0, 0);
        Arc::new(Self {
            ctx: orchestrator.ctx.clone(),
            landed: 0,
            cancelled: 0,
            rejections: vec![reason.to_string()],
            notes: Mutex::new(Vec::new()),
            stops: Mutex::new(Vec::new()),
        })
    }
}

#[async_trait]
impl tools::SwarmOrchestrator for SteeringOrchestrator {
    fn run_context(&self) -> SwarmRunContext {
        self.ctx.clone()
    }

    fn for_run(&self, ctx: SwarmRunContext) -> Arc<dyn tools::SwarmOrchestrator> {
        Arc::new(Self {
            ctx,
            landed: self.landed,
            cancelled: self.cancelled,
            rejections: self.rejections.clone(),
            notes: Mutex::new(Vec::new()),
            stops: Mutex::new(Vec::new()),
        })
    }

    async fn swarm_spawn(&self, _request: SwarmSpawnRequest) -> Result<SwarmSpawnOutcome> {
        Err(Error::Tool("mock does not launch waves".to_string()))
    }

    async fn grug_agent(
        &self,
        _request: shared::swarm::GrugAgentRequest,
    ) -> Result<shared::swarm::GrugAgentOutcome> {
        Err(Error::Tool("mock does not run subagents".to_string()))
    }

    async fn apply_child(
        &self,
        _workspace: &std::path::Path,
        _child_index: usize,
    ) -> Result<shared::swarm::ApplyOutcome> {
        Ok(shared::swarm::ApplyOutcome::Rejected {
            reason: "mock".to_string(),
        })
    }

    async fn steer_children(
        &self,
        child_index: Option<usize>,
        message: &str,
    ) -> shared::swarm::SteerOutcome {
        self.notes
            .lock()
            .unwrap()
            .push((child_index, message.to_string()));
        shared::swarm::SteerOutcome {
            landed: self.landed,
            rejections: self.rejections.clone(),
        }
    }

    fn cancel_children(&self, child_index: Option<usize>) -> usize {
        self.stops.lock().unwrap().push(child_index);
        self.cancelled
    }
}

#[test]
fn the_wave_family_stays_inside_the_armed_wire_budget() {
    // The family is held off an ordinary chat wire (the agent's swarm gate),
    // and when the Subagents pill or a swarm launch arms it most members ride
    // DISTILLED — a one-line summary plus the parameter shape (the agent crate
    // picks the curated full-contract pair). So the family's real wire cost is
    // (name + distilled line + parameters) per tool, and that is what this
    // pins: growth has to be a deliberate trim, not a slow leak.
    const PER_TOOL_BUDGET_BYTES: usize = 2_500;
    const FAMILY_BUDGET_BYTES: usize = 5_000;
    let mut total = 0usize;
    for tool in swarm_tools(true) {
        let schema = tool.schema();
        let distilled = schema
            .short_description
            .unwrap_or_else(|| schema.description.lines().next().unwrap_or_default());
        assert!(
            distilled.len() <= tools::SHORT_LINE_MAX,
            "`{}`'s distilled line is {} bytes; the wire carries it verbatim (budget {})",
            schema.name,
            distilled.len(),
            tools::SHORT_LINE_MAX
        );
        let bytes = serde_json::to_string(&serde_json::json!({
            "name": schema.name,
            "description": distilled,
            "parameters": schema.parameters,
        }))
        .unwrap_or_default()
        .len();
        total += bytes;
        assert!(
            bytes <= PER_TOOL_BUDGET_BYTES,
            "`{}` costs {bytes} wire bytes distilled (budget {PER_TOOL_BUDGET_BYTES}) — \
             shrink the schema before the prose",
            schema.name
        );
    }
    println!("wave family distilled wire bytes: {total}");
    assert!(
        total <= FAMILY_BUDGET_BYTES,
        "the armed wave family costs {total} wire bytes distilled (budget \
         {FAMILY_BUDGET_BYTES}) — trim before adding another tool"
    );
}

#[tokio::test]
async fn steer_posts_a_note_and_names_its_target() {
    let orchestrator = SteeringOrchestrator::new(1, 0);
    let result = SwarmSteerTool
        .execute(
            context(Arc::clone(&orchestrator) as Arc<dyn tools::SwarmOrchestrator>),
            serde_json::json!({"child_index": 2, "message": "keep off src/render/"}),
        )
        .await
        .expect("a note needs no approval");
    assert_eq!(
        *orchestrator.notes.lock().unwrap(),
        vec![(Some(2), "keep off src/render/".to_string())]
    );
    assert!(result.output.contains("child 2"), "{}", result.output);
    assert!(result.output.contains("broadcast"), "{}", result.output);
}

#[tokio::test]
async fn steer_reports_an_unreachable_note_instead_of_failing() {
    let orchestrator = SteeringOrchestrator::new(0, 0);
    let result = SwarmSteerTool
        .execute(
            context(Arc::clone(&orchestrator) as Arc<dyn tools::SwarmOrchestrator>),
            serde_json::json!({"action": "note", "message": "wrap up"}),
        )
        .await
        .expect("no live board is not an error");
    assert!(
        result
            .output
            .contains("No live wave board accepted the steer"),
        "{}",
        result.output
    );
}

#[tokio::test]
async fn steer_names_a_refused_note_as_a_refusal_not_a_dead_wave() {
    // A live board that refused the note must not read as "no live board":
    // the planner's corrective steer is capped, the wave is alive, and the
    // "wave has finished" text is what sent it off to stop a running wave.
    let orchestrator = SteeringOrchestrator::refusing(
        "swarm_channel: note exceeds the 4000-character cap — post the short \
         version and point siblings at the file",
    );
    let error = SwarmSteerTool
        .execute(
            context(Arc::clone(&orchestrator) as Arc<dyn tools::SwarmOrchestrator>),
            serde_json::json!({"child_index": 2, "message": "a very long corrective brief"}),
        )
        .await
        .expect_err("a refused note is a tool error the planner must react to");
    let text = error.to_string();
    assert!(
        text.contains("refused the note") && text.contains("4000-character cap"),
        "the board's own reason must surface: {text}"
    );
    assert!(
        !text.contains("No live wave board"),
        "a refusal must not read as an absent wave: {text}"
    );
}

#[tokio::test]
async fn a_top_level_access_reaches_an_explicit_task_list() {
    // The planner passed `access: "workspace_write"` beside an explicit
    // `tasks` list. The field only applied to the batch form, so the wave
    // silently inherited the session tier — asked for workspace_write, ran
    // full_access (2027-01-01). It must land on every task that did not name
    // its own tier, and a task's own tier must still win.
    #[derive(Debug)]
    struct AccessOrchestrator {
        ctx: SwarmRunContext,
        seen: Mutex<Vec<Vec<Option<SwarmTaskAccess>>>>,
    }

    #[async_trait]
    impl tools::SwarmOrchestrator for AccessOrchestrator {
        fn run_context(&self) -> SwarmRunContext {
            self.ctx.clone()
        }

        fn for_run(&self, ctx: SwarmRunContext) -> Arc<dyn tools::SwarmOrchestrator> {
            Arc::new(Self {
                ctx,
                seen: Mutex::new(Vec::new()),
            })
        }

        async fn swarm_spawn(&self, request: SwarmSpawnRequest) -> Result<SwarmSpawnOutcome> {
            self.seen
                .lock()
                .unwrap()
                .push(request.tasks.iter().map(|task| task.access).collect());
            let results = request
                .tasks
                .iter()
                .map(|_| result(GrubRunStatus::Completed))
                .collect();
            Ok(SwarmSpawnOutcome::Completed { results })
        }

        async fn grug_agent(
            &self,
            _request: shared::swarm::GrugAgentRequest,
        ) -> Result<shared::swarm::GrugAgentOutcome> {
            Err(Error::Tool("mock does not run subagents".to_string()))
        }

        async fn apply_child(
            &self,
            _workspace: &std::path::Path,
            _child_index: usize,
        ) -> Result<shared::swarm::ApplyOutcome> {
            Ok(shared::swarm::ApplyOutcome::Rejected {
                reason: "mock".to_string(),
            })
        }
    }

    let orchestrator = Arc::new(AccessOrchestrator {
        ctx: test_run_context(2),
        seen: Mutex::new(Vec::new()),
    });
    SwarmSpawnTool
        .execute(
            context(Arc::clone(&orchestrator) as Arc<dyn tools::SwarmOrchestrator>),
            serde_json::json!({
                "access": "workspace_write",
                "tasks": [
                    {"task": "fix the loader"},
                    {"task": "audit the writer", "access": "read_only"}
                ]
            }),
        )
        .await
        .expect("both tasks are under the cap");
    assert_eq!(
        *orchestrator.seen.lock().unwrap(),
        vec![vec![
            Some(SwarmTaskAccess::WorkspaceWrite),
            Some(SwarmTaskAccess::ReadOnly),
        ]],
        "the top-level tier reaches an access-less task; a task's own tier wins"
    );
}

#[tokio::test]
async fn steer_validates_action_shapes_before_reaching_the_orchestrator() {
    let orchestrator = SteeringOrchestrator::new(1, 1);
    let ctx = context(Arc::clone(&orchestrator) as Arc<dyn tools::SwarmOrchestrator>);

    let missing = SwarmSteerTool
        .execute(ctx.clone(), serde_json::json!({"action": "note"}))
        .await
        .unwrap_err()
        .to_string();
    assert!(missing.contains("needs a message"), "{missing}");

    let zero = SwarmSteerTool
        .execute(
            ctx.clone(),
            serde_json::json!({"action": "stop", "child_index": 0}),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(zero.contains("1-based"), "{zero}");

    let chatty_stop = SwarmSteerTool
        .execute(
            ctx,
            serde_json::json!({"action": "stop", "child_index": 1, "message": "please stop"}),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(chatty_stop.contains("takes no message"), "{chatty_stop}");
    assert!(orchestrator.stops.lock().unwrap().is_empty());
}

#[tokio::test]
async fn steer_stops_one_child_or_the_whole_wave() {
    let orchestrator = SteeringOrchestrator::new(0, 3);
    let ctx = context(Arc::clone(&orchestrator) as Arc<dyn tools::SwarmOrchestrator>);
    let one = SwarmSteerTool
        .execute(
            ctx.clone(),
            serde_json::json!({"action": "stop", "child_index": 3}),
        )
        .await
        .expect("a stop reports, it does not fail");
    assert!(one.output.contains("3 child run(s)"), "{}", one.output);
    let all = SwarmSteerTool
        .execute(ctx, serde_json::json!({"action": "stop"}))
        .await
        .expect("stopping the wave reports too");
    assert!(all.output.contains("the whole wave"), "{}", all.output);
    assert_eq!(*orchestrator.stops.lock().unwrap(), vec![Some(3), None]);
}

#[tokio::test]
async fn steer_says_so_when_nothing_matches() {
    let orchestrator = SteeringOrchestrator::new(0, 0);
    let result = SwarmSteerTool
        .execute(
            context(Arc::clone(&orchestrator) as Arc<dyn tools::SwarmOrchestrator>),
            serde_json::json!({"action": "stop", "child_index": 4}),
        )
        .await
        .expect("an already-finished seat is not an error");
    assert!(
        result.output.contains("No live child to stop"),
        "{}",
        result.output
    );
}

#[tokio::test]
async fn spawn_announces_the_swarm() {
    // The operator asked for the delegation to be legible in the transcript:
    // every launch opens with "Big Brain launching a Small Brain swarm".
    let orchestrator = Arc::new(RecordingOrchestrator {
        ctx: test_run_context(2),
        spawn_calls: Mutex::new(Vec::new()),
        resumes_seen: Mutex::new(Vec::new()),
        background_seen: Mutex::new(Vec::new()),
    });
    let launched = SwarmSpawnTool
        .execute(
            context(orchestrator as Arc<dyn tools::SwarmOrchestrator>),
            serde_json::json!({"tasks": [{"task": "audit the loader", "access": "read_only"}]}),
        )
        .await
        .expect("one task spawns");
    assert!(
        launched
            .output
            .starts_with("Big Brain launching a Small Brain swarm"),
        "{}",
        launched.output
    );
    assert!(launched.output.contains("wave 1"), "{}", launched.output);
}

#[test]
fn a_subagent_seat_detaches_by_default_except_where_it_writes_this_tree() {
    // Detach seats that cannot touch the parent's tree by default.
    // Seats that write this tree stay synchronous.
    use shared::swarm::SwarmTaskAccess as Access;
    assert!(background_default(Access::ReadOnly, None));
    assert!(background_default(Access::WorkspaceWrite, None));
    assert!(background_default(Access::WorkspaceWrite, Some(true)));
    assert!(!background_default(Access::FullAccess, None));
    assert!(!background_default(Access::WorkspaceWrite, Some(false)));
}

#[test]
fn an_omitted_background_argument_resolves_to_the_seat_default() {
    // Absent → the seat's default; an explicit `false` still wins for the
    // planner that truly needs the child's result next.
    use shared::swarm::SwarmTaskAccess as Access;
    let omitted: GrugAgentArgs = serde_json::from_value(serde_json::json!({
        "prompt": "audit the config loader — done when the findings are listed"
    }))
    .unwrap();
    assert!(omitted.background.is_none());
    assert!(
        omitted.access.is_none(),
        "an omitted access inherits the parent's seat"
    );
    assert!(omitted.background.unwrap_or_else(|| background_default(
        omitted.access.unwrap_or(Access::ReadOnly),
        omitted.worktree
    )));

    let explicit: GrugAgentArgs = serde_json::from_value(serde_json::json!({
        "prompt": "audit the config loader — done when the findings are listed",
        "background": false
    }))
    .unwrap();
    assert!(!explicit.background.unwrap_or_else(|| background_default(
        explicit.access.unwrap_or(Access::ReadOnly),
        explicit.worktree
    )));
}

#[tokio::test]
async fn status_reports_the_wave_worker_slots() {
    // The planner can only plan a wave against the real per-wave cap if the
    // status report names it — otherwise the cap surfaces only as a rejected
    // spawn.
    let orchestrator = StatusOrchestrator::new(0);
    let output = SwarmStatusTool
        .execute(
            context(Arc::clone(&orchestrator) as Arc<dyn tools::SwarmOrchestrator>),
            serde_json::json!({}),
        )
        .await
        .expect("status reports")
        .output;
    assert!(
        output.starts_with("Worker slots: 4 "),
        "the report leads with the slot budget: {output}"
    );
    assert!(
        output.contains("at most 4 task(s)/resume(s)"),
        "the per-wave cap rides the same line: {output}"
    );
}

#[tokio::test]
async fn status_roster_names_an_unset_clock_instead_of_leaving_a_blank() {
    // A planner that read an elapsed time with no clock word assumed the child
    // ran on the parent's watchdog and stopped steering it: the absence is
    // stated instead of left blank.
    let orchestrator = StatusOrchestrator::new(1);
    orchestrator.set_roster(vec![live_child()]);
    let output = SwarmStatusTool
        .execute(
            context(Arc::clone(&orchestrator) as Arc<dyn tools::SwarmOrchestrator>),
            serde_json::json!({}),
        )
        .await
        .expect("a live roster reports")
        .output;
    assert!(
        output.contains("clock: none (unbounded)"),
        "the roster line names the absence: {output}"
    );
}

#[tokio::test]
async fn status_deep_read_reports_a_clock_that_is_actually_armed() {
    // The other half of the same contract: when a seat does carry a clock the
    // receipt states it as a bound the host enforces, not as "none".
    let mut child = live_child();
    child.wall_clock_seconds = Some(900);
    let orchestrator = StatusOrchestrator::new(1);
    orchestrator.set_roster(vec![child]);
    let output = SwarmStatusTool
        .execute(
            context(Arc::clone(&orchestrator) as Arc<dyn tools::SwarmOrchestrator>),
            serde_json::json!({"child_index": 1}),
        )
        .await
        .expect("a deep read reports")
        .output;
    assert!(output.contains("wall-clock limit: 15m"), "{output}");
    assert!(
        output.contains("the host fails it when the limit passes"),
        "{output}"
    );
    assert!(
        !output.contains("no clock bounds this seat"),
        "an armed clock must not be described as absent: {output}"
    );
}
