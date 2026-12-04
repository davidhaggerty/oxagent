use super::*;

fn run_row(session_id: &str, run_id: &str, status: &str, tokens: usize) -> AgentRunRecord {
    AgentRunRecord {
        final_message_id: None,
        harness_snapshot_id: None,
        run_id: run_id.to_string(),
        session_id: session_id.to_string(),
        // The drain's normal shape: a goal-channel continuation. Tests
        // that need an operator-driven turn set another channel
        // explicitly.
        channel: goal::GOAL_CHANNEL.to_string(),
        user_id: None,
        model: "test-model".to_string(),
        thread_id: session_id.to_string(),
        route_mode: None,
        requested_agent: None,
        selected_agent: None,
        status: status.to_string(),
        started_at: chrono::Utc::now(),
        finished_at: Some(chrono::Utc::now()),
        final_response: Some("done".to_string()),
        final_reasoning: None,
        error: None,
        total_tool_calls: 1,
        steps: Vec::new(),
        events: Vec::new(),
        command_approvals: Vec::new(),
        prompt_tokens: tokens / 2,
        completion_tokens: tokens / 2,
        total_tokens: tokens,
        reported_reasoning_tokens: 0,
        reasoning_tokens_complete: true,
        estimated_reasoning_tokens: 0,
        usage_source: "provider_reported".to_string(),
        provider_attempts: None,
        provider_retry_count: None,
        provider_attempts_complete: true,
        cached_input_tokens: 0,
        cache_write_tokens: 0,
        cache_miss_tokens: 0,
        cache_breakdown_calls: 0,

        prompt_section_sizes: Vec::new(),
        tool_surface_bytes: None,
        reasoning_effort: None,
        thinking_style: None,
    }
}

async fn test_runtime(goal_continuation: bool) -> (crate::OxAgentRuntime, Arc<memory::Store>) {
    test_runtime_with(goal_continuation, |_| {}).await
}

async fn test_runtime_with(
    goal_continuation: bool,
    configure: impl FnOnce(&mut config::Config),
) -> (crate::OxAgentRuntime, Arc<memory::Store>) {
    let workspace = tempfile::tempdir().unwrap();
    let mut config = config::Config::default();
    config.agent.workspace = workspace.path().to_path_buf();
    config.agent.memory_path = std::path::PathBuf::from("memory.db");
    config.goal.continuation_enabled = goal_continuation;
    // Hermetic: the default config ships an ambient localhost provider
    // profile that verifier resolution falls back to. Repoint it at a
    // closed local port with retries off so the fallback fails instantly
    // in-process instead of dialing the operator's default endpoint.
    if let Some(local) = config.multi_agent.agents.get_mut("local") {
        local.provider.base_url = "http://127.0.0.1:9/v1".to_string();
        local.provider.max_retries = 0;
        local.provider.timeout_seconds = 1;
    }
    configure(&mut config);
    let store = Arc::new(memory::Store::from(
        memory::Memory::load_persistent(workspace.path().join("memory.db"))
            .await
            .unwrap(),
    ));
    let runtime = crate::RuntimeBuilder::from_config_and_store(config, store.clone())
        .build()
        .await
        .unwrap();
    (runtime, store)
}

async fn seed_goal(store: &memory::Store, session_id: &str, status: GoalStatus) -> SessionGoal {
    store
        .create_session(
            session_id.to_string(),
            shared::types::SessionMetadata::new(),
        )
        .await
        .unwrap();
    let now = chrono::Utc::now();
    let goal = SessionGoal {
        session_id: session_id.to_string(),
        objective: "ship it".to_string(),
        title: None,
        status,
        token_budget: Some(1_000),
        tokens_used: 0,
        time_used_seconds: 0,
        iteration: 0,
        last_run_id: None,
        last_run_status: None,
        last_accounted_run_id: None,
        consecutive_failures: 0,
        consecutive_verifier_failures: 0,
        consecutive_verdict_rejects: 0,
        consecutive_window_cycles: 0,
        paused_reason: None,
        paused_detail: None,
        paused_at: None,
        iteration_ceiling: None,
        resume_count: 0,
        auto_resume_count: 0,
        created_at: now,
        updated_at: now,
    };
    store.save_session_goal(&goal).await.unwrap();
    goal
}

async fn set_todos(runtime: &crate::OxAgentRuntime, session_id: &str, items: Vec<(&str, &str)>) {
    let todos: Vec<shared::types::TodoItem> = items
        .into_iter()
        .map(|(title, status)| shared::types::TodoItem {
            title: title.to_string(),
            status: status.to_string(),
            note: None,
        })
        .collect();
    runtime
        .sessions()
        .update_metadata(&session_id.to_string(), |meta| {
            shared::types::apply_todos(meta, &todos);
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn drain_is_a_noop_while_continuation_is_disabled() {
    // The explicit opt-out: `[goal] continuation_enabled = false` — a
    // goal sits active with an unaccounted terminal run and nothing moves.
    let (runtime, store) = test_runtime(false).await;
    seed_goal(&store, "s1", GoalStatus::Active).await;
    store
        .record_agent_run(run_row("s1", "r1", "completed", 900))
        .await
        .unwrap();
    drain_once(&runtime).await.unwrap();
    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(goal.tokens_used, 0, "no accounting without the worker");
    assert_eq!(goal.status, GoalStatus::Active);
}

#[tokio::test]
async fn view_seed_lands_paused_and_cannot_auto_launch() {
    // The month-old-thread footgun: a session whose only goal is a locked
    // objective in metadata (no goal row yet). Merely READING the goal
    // surface seeds the row — so the seed must land dormant. A read that
    // armed an Active goal let the drain launch an autonomous run on a
    // thread nobody was working (the operator stopped one that had been
    // idle since August). The card's Resume is the explicit arm.
    let (runtime, store) = test_runtime(true).await;
    store
        .create_session("s1".to_string(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    runtime
        .sessions()
        .update_metadata(&"s1".to_string(), |meta| {
            shared::types::apply_objective(meta, Some("Build and verify FocusFlow"));
            shared::types::set_objective_locked(meta, true);
        })
        .await
        .unwrap();

    let goal = crate::goal::get_or_seed_goal(&runtime, "s1")
        .await
        .unwrap()
        .expect("locked objective seeds a row");
    assert_eq!(goal.status, GoalStatus::Paused, "a view never arms a goal");
    assert!(matches!(goal.paused_reason, Some(GoalParkReason::Seeded)));
    // And the drain agrees: only Active goals continue (its first guard),
    // so the seeded row stays dormant until the operator resumes it.
    assert_ne!(goal.status, GoalStatus::Active);
}

#[tokio::test]
async fn drain_accounts_usage_and_flips_budget_limited() {
    let (runtime, store) = test_runtime(true).await;
    seed_goal(&store, "s1", GoalStatus::Active).await;
    store
        .record_agent_run(run_row("s1", "r1", "completed", 1_200))
        .await
        .unwrap();
    drain_once(&runtime).await.unwrap();
    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(goal.tokens_used, 1_200, "run tokens fold into the row");
    assert_eq!(goal.last_accounted_run_id.as_deref(), Some("r1"));
    assert_eq!(
        goal.status,
        GoalStatus::BudgetLimited,
        "1200 >= 1000 crosses the budget"
    );
}

#[tokio::test]
async fn drain_accounts_exactly_once_per_run() {
    let (runtime, store) = test_runtime(true).await;
    seed_goal(&store, "s1", GoalStatus::Active).await;
    store
        .record_agent_run(run_row("s1", "r1", "completed", 400))
        .await
        .unwrap();
    drain_once(&runtime).await.unwrap();
    // A second sweep over the same terminal run must not double-count.
    drain_once(&runtime).await.unwrap();
    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(goal.tokens_used, 400);
}

#[tokio::test]
async fn cancelled_run_pauses_the_goal() {
    let (runtime, store) = test_runtime(true).await;
    seed_goal(&store, "s1", GoalStatus::Active).await;
    store
        .record_agent_run(run_row("s1", "r1", "cancelled", 100))
        .await
        .unwrap();
    drain_once(&runtime).await.unwrap();
    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        goal.status,
        GoalStatus::Paused,
        "operator stop pauses the goal"
    );
    let events = store.goal_events(&"s1".to_string(), 50).await.unwrap();
    assert!(events.iter().any(|e| e.kind == "usage_accounted"));
    assert!(
        events.iter().any(|e| {
            e.kind == "status_updated" && e.payload_json.contains("operator stopped the run")
        }),
        "the pause names the stop as its reason: {events:?}"
    );
}

#[tokio::test]
async fn verify_disabled_checklist_completes_the_goal() {
    // Verifier off: the finished checklist is the only end-of-goal
    // signal, so it completes the goal — and leaves the completion
    // divider in the transcript.
    let (runtime, store) = test_runtime_with(true, |config| {
        config.goal.verify_enabled = false;
    })
    .await;
    seed_goal(&store, "s1", GoalStatus::Active).await;
    set_todos(
        &runtime,
        "s1",
        vec![
            ("plan the work", "done"),
            ("do the work", "done"),
            ("verify the work", "done"),
        ],
    )
    .await;
    store
        .record_agent_run(run_row("s1", "r1", "completed", 400))
        .await
        .unwrap();
    drain_once(&runtime).await.unwrap();
    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        goal.status,
        GoalStatus::Complete,
        "a finished checklist completes the goal — it never parks"
    );
    let events = store.goal_events(&"s1".to_string(), 50).await.unwrap();
    assert!(
        events
            .iter()
            .any(|e| e.kind == "status_updated"
                && e.payload_json.contains("goal checklist complete")),
        "{events:?}"
    );
    assert!(
        !events.iter().any(|e| e.kind == "auto_paused"),
        "completion is not a pause: {events:?}"
    );
    // The basis is recorded: a finished checklist is not a machine
    // verdict, and the audit table (and the card) say so.
    let verdict = store
        .latest_goal_verification(&"s1".to_string())
        .await
        .unwrap()
        .expect("the checklist writes its own verdict row");
    assert_eq!(
        verdict.source,
        shared::goal::GoalVerificationSource::Checklist
    );
    assert_eq!(verdict.run_id, None);
    let history = runtime.sessions().history(&"s1".to_string()).await;
    assert!(
        history
            .iter()
            .any(|m| m.role == shared::types::MessageRole::System
                && m.content.starts_with("Goal complete · ")),
        "the completion divider lands in the transcript: {history:?}"
    );
}

#[tokio::test]
async fn done_checklist_rides_the_verdict_with_verify_on() {
    // Verifier on (the default): a finished checklist does NOT complete
    // the goal by itself — the verdict decides. When the verifier cannot
    // answer (infra failure, the test env's dead probe port), the goal
    // stays ACTIVE — never parked by the checklist, never silently done.
    let (runtime, store) = test_runtime(true).await;
    seed_goal(&store, "s1", GoalStatus::Active).await;
    set_todos(&runtime, "s1", vec![("the only task", "done")]).await;
    store
        .record_agent_run(run_row("s1", "r1", "completed", 400))
        .await
        .unwrap();
    drain_once(&runtime).await.unwrap();
    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        goal.status,
        GoalStatus::Active,
        "the verifier decides; the checklist alone does not"
    );
}

#[tokio::test]
async fn claim_spin_over_a_done_checklist_still_auto_pauses_bounded() {
    // The claim-spin bound holds even over a finished checklist: a
    // zero-tool-call "already done" claim is not progress, and without a
    // verifier verdict to honor it the threshold still parks the goal —
    // bounded, named, operator-resumable (never a silent hot loop).
    let (runtime, store) = test_runtime(true).await;
    let mut goal = seed_goal(&store, "s1", GoalStatus::Active).await;
    goal.consecutive_failures = 2;
    store.save_session_goal(&goal).await.unwrap();
    set_todos(&runtime, "s1", vec![("the only task", "done")]).await;
    let mut claim = run_row("s1", "r1", "completed", 120);
    claim.total_tool_calls = 0;
    claim.channel = crate::goal::GOAL_CHANNEL.to_string();
    store.record_agent_run(claim).await.unwrap();
    drain_once(&runtime).await.unwrap();
    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(goal.status, GoalStatus::Paused, "{goal:?}");
    let events = store.goal_events(&"s1".to_string(), 50).await.unwrap();
    assert!(events.iter().any(|e| e.kind == "auto_paused"), "{events:?}");
}

#[tokio::test]
async fn open_checklist_items_do_not_complete_the_goal() {
    let (runtime, store) = test_runtime(true).await;
    seed_goal(&store, "s1", GoalStatus::Active).await;
    set_todos(
        &runtime,
        "s1",
        vec![("done part", "done"), ("still open", "in_progress")],
    )
    .await;
    store
        .record_agent_run(run_row("s1", "r1", "completed", 400))
        .await
        .unwrap();
    drain_once(&runtime).await.unwrap();
    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_ne!(
        goal.status,
        GoalStatus::Complete,
        "open items keep the verifier authoritative"
    );
}

#[tokio::test]
async fn empty_checklist_never_completes_the_goal() {
    // A goal whose agent never planned (no todos at all) keeps the
    // verifier as the only completion path.
    let (runtime, store) = test_runtime(true).await;
    seed_goal(&store, "s1", GoalStatus::Active).await;
    store
        .record_agent_run(run_row("s1", "r1", "completed", 400))
        .await
        .unwrap();
    drain_once(&runtime).await.unwrap();
    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_ne!(goal.status, GoalStatus::Complete);
}

#[tokio::test]
async fn three_consecutive_failures_auto_pause() {
    let (runtime, store) = test_runtime(true).await;
    let mut goal = seed_goal(&store, "s1", GoalStatus::Active).await;
    goal.consecutive_failures = 2;
    store.save_session_goal(&goal).await.unwrap();
    store
        .record_agent_run(run_row("s1", "r1", "failed", 100))
        .await
        .unwrap();
    drain_once(&runtime).await.unwrap();
    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(goal.consecutive_failures, 3);
    assert_eq!(
        goal.status,
        GoalStatus::Paused,
        "the failure threshold auto-pauses"
    );
    let events = store.goal_events(&"s1".to_string(), 50).await.unwrap();
    assert!(events.iter().any(|e| e.kind == "auto_paused"), "{events:?}");
}

#[tokio::test]
async fn auto_resume_rides_out_a_failure_park_on_an_autonomous_session() {
    // The storm shape: every roster member 429ing parked the
    // goal (`failure_threshold`) and it sat until the operator noticed.
    // An autonomous session's park is a cool-down, not a stop.
    let (runtime, store) = test_runtime(true).await;
    // seed_goal creates the session row; the autonomous flag goes on AFTER,
    // or the fresh seed metadata would wipe it.
    let mut goal = seed_goal(&store, "s1", GoalStatus::Paused).await;
    runtime
        .sessions()
        .update_metadata(&"s1".to_string(), |meta| {
            shared::types::apply_autonomous(meta, true);
        })
        .await
        .unwrap();
    goal.park(
        GoalParkReason::FailureThreshold,
        "3 consecutive failed or no-progress runs",
    );
    goal.paused_at = Some(chrono::Utc::now() - chrono::Duration::hours(2));
    goal.consecutive_failures = 3;
    store.save_session_goal(&goal).await.unwrap();

    drain_once(&runtime).await.unwrap();

    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(goal.status, GoalStatus::Active, "the park is cleared");
    assert_eq!(goal.paused_reason, None);
    assert_eq!(goal.consecutive_failures, 0, "the storm streak is spent");
    assert_eq!(goal.auto_resume_count, 1, "one ride consumed");
    let events = store.goal_events(&"s1".to_string(), 50).await.unwrap();
    assert!(
        events.iter().any(|e| e.kind == "auto_resumed"),
        "{events:?}"
    );
}

#[tokio::test]
async fn attended_failure_parks_stay_operator_owned() {
    // No `oxagent.autonomous`: the park is operator surface — the card and
    // its Resume button. The sweep must not flip it behind their back.
    let (runtime, store) = test_runtime(true).await;
    let mut goal = seed_goal(&store, "s1", GoalStatus::Paused).await;
    goal.park(
        GoalParkReason::FailureThreshold,
        "3 consecutive failed or no-progress runs",
    );
    goal.paused_at = Some(chrono::Utc::now() - chrono::Duration::hours(2));
    store.save_session_goal(&goal).await.unwrap();

    drain_once(&runtime).await.unwrap();

    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(goal.status, GoalStatus::Paused);
    assert_eq!(goal.auto_resume_count, 0);
}

#[tokio::test]
async fn auto_resume_respects_the_cool_down_and_the_cap() {
    let (runtime, store) = test_runtime(true).await;
    // seed_goal creates the session row; the autonomous flag goes on AFTER,
    // or the fresh seed metadata would wipe it.
    let mut goal = seed_goal(&store, "s1", GoalStatus::Paused).await;
    runtime
        .sessions()
        .update_metadata(&"s1".to_string(), |meta| {
            shared::types::apply_autonomous(meta, true);
        })
        .await
        .unwrap();
    goal.park(
        GoalParkReason::FailureThreshold,
        "3 consecutive failed or no-progress runs",
    );
    goal.paused_at = Some(chrono::Utc::now() - chrono::Duration::minutes(2));
    store.save_session_goal(&goal).await.unwrap();
    drain_once(&runtime).await.unwrap();
    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(goal.status, GoalStatus::Paused, "cool-down still running");

    // Budget spent: three rides consumed with no productive continuation
    // since — the operator's resume is the next move.
    let mut goal = goal;
    goal.paused_at = Some(chrono::Utc::now() - chrono::Duration::hours(2));
    goal.auto_resume_count = 3;
    store.save_session_goal(&goal).await.unwrap();
    drain_once(&runtime).await.unwrap();
    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(goal.status, GoalStatus::Paused, "the auto-resume cap binds");
}

#[tokio::test]
async fn a_productive_continuation_refills_the_auto_resume_budget() {
    // Survival is the proof the storm ended: a completed, tool-carrying
    // continuation zeroes the counter, so the NEXT outage gets a full set
    // of rides instead of inheriting the spent one.
    let (runtime, store) = test_runtime(true).await;
    let mut goal = seed_goal(&store, "s1", GoalStatus::Active).await;
    goal.auto_resume_count = 2;
    store.save_session_goal(&goal).await.unwrap();
    store
        .record_agent_run(run_row("s1", "r1", "completed", 900))
        .await
        .unwrap();
    drain_once(&runtime).await.unwrap();
    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(goal.auto_resume_count, 0, "the budget refilled");
    assert_eq!(goal.consecutive_failures, 0);
}

#[test]
fn continuation_backoff_windows_are_exponential_and_capped() {
    let seconds = |failures: i32| continuation_backoff(failures).num_seconds();
    assert_eq!(seconds(0), 30, "a zero/first failure waits one base window");
    assert_eq!(seconds(1), 30);
    assert_eq!(seconds(2), 60);
    assert_eq!(seconds(3), 120);
    assert_eq!(seconds(9), 600, "the cap binds at 10 minutes");
    assert_eq!(
        seconds(50),
        600,
        "the cap stays bound past the cap exponent"
    );
}

#[tokio::test]
async fn failed_continuation_backs_off_the_next_tick() {
    // The drain re-dials seconds after a 17-minute llm_error run and fails
    // again. A failed run parks the NEXT attempt for
    // the backoff window instead of re-dialing on the tick.
    let (runtime, store) = test_runtime(true).await;
    seed_goal(&store, "s1", GoalStatus::Active).await;
    store
        .record_agent_run(run_row("s1", "r1", "llm_error", 100))
        .await
        .unwrap();
    drain_once(&runtime).await.unwrap();
    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(goal.consecutive_failures, 1, "the failure is accounted");
    assert_eq!(
        goal.iteration, 0,
        "no continuation fires inside the backoff window"
    );
    assert_eq!(goal.status, GoalStatus::Active, "backoff is not a park");
}

#[tokio::test]
async fn backoff_expires_and_the_loop_resumes() {
    // A failed run older than its backoff window no longer blocks: the
    // next sweep fires the continuation (self-clearing, no operator
    // action).
    let (runtime, store) = test_runtime(true).await;
    seed_goal(&store, "s1", GoalStatus::Active).await;
    let mut row = run_row("s1", "r1", "llm_error", 100);
    row.finished_at = Some(chrono::Utc::now() - chrono::Duration::seconds(31));
    store.record_agent_run(row).await.unwrap();
    drain_once(&runtime).await.unwrap();
    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(goal.iteration, 1, "the window passed; the loop resumed");
}

#[tokio::test]
async fn completed_runs_are_never_backed_off() {
    // The backoff is a failed-run rule only: a completed run must
    // continue on the normal cadence.
    let (runtime, store) = test_runtime(true).await;
    seed_goal(&store, "s1", GoalStatus::Active).await;
    store
        .record_agent_run(run_row("s1", "r1", "completed", 100))
        .await
        .unwrap();
    drain_once(&runtime).await.unwrap();
    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(goal.iteration, 1);
}

#[tokio::test]
async fn goal_continuation_serves_the_session_pinned_agent() {
    // The routing contract (fleet/routing.rs): a thread pin must win over
    // silent re-routing. The composer's model picker writes the session
    // pin and operator sends honor it; the drain's launches are the send
    // path that must read it too.
    let listener = serve_one_verdict(verdict_body(true));
    let port = listener.local_addr().unwrap().port();
    let (runtime, store) = test_runtime_with(true, |config| {
        let mut flash = config.multi_agent.agents["local"].clone();
        flash.provider.base_url = format!("http://127.0.0.1:{port}/v1");
        flash.provider.model = "flash-model".to_string();
        flash.provider.max_retries = 0;
        flash.provider.timeout_seconds = 30;
        config.multi_agent.agents.insert("flash".to_string(), flash);
        // `local` (the global default) keeps its closed-port URL: a turn
        // on the default brain fails instantly, so the row's selected
        // agent is unambiguous.
    })
    .await;
    let _keep_listener_alive = listener;
    seed_goal(&store, "s1", GoalStatus::Active).await;
    runtime
        .sessions()
        .update_metadata(&"s1".to_string(), |meta| {
            agent::apply_selected_agent(meta, Some("flash"));
        })
        .await
        .unwrap();
    store
        .record_agent_run(run_row("s1", "r1", "completed", 400))
        .await
        .unwrap();

    let row = continuation_row_for(&runtime, &store, "s1")
        .await
        .expect("the fired goal run row");
    assert_eq!(
        row.requested_agent.as_deref(),
        Some("flash"),
        "the session pin rides the launch as requested: {:?}",
        (row.requested_agent.clone(), row.selected_agent.clone())
    );
    assert_eq!(
        row.selected_agent.as_deref(),
        Some("flash"),
        "the pinned profile serves the iteration: {:?}",
        (row.requested_agent.clone(), row.selected_agent.clone())
    );
}

#[tokio::test]
async fn goal_continuation_falls_through_a_deleted_pin_profile() {
    // A pin naming a since-deleted profile must not strand the drain:
    // `execution_candidates` errors before any run row records, so a
    // resolution failure would refire every tick without ever landing
    // the llm_error row the backoff and failure auto-pause key on. The
    // stale pin falls through to the default chain instead (the same
    // stale-value filter `project_default_for_kind` applies).
    let (runtime, store) = test_runtime(true).await;
    seed_goal(&store, "s1", GoalStatus::Active).await;
    runtime
        .sessions()
        .update_metadata(&"s1".to_string(), |meta| {
            agent::apply_selected_agent(meta, Some("ghost"));
        })
        .await
        .unwrap();
    store
        .record_agent_run(run_row("s1", "r1", "completed", 400))
        .await
        .unwrap();

    let row = continuation_row_for(&runtime, &store, "s1")
        .await
        .expect("the fired goal run row — a stale pin must not strand the drain");
    assert_eq!(
        row.selected_agent.as_deref(),
        Some("local"),
        "the deleted-pin fallthrough lands on the default chain: {:?}",
        (row.requested_agent.clone(), row.selected_agent.clone())
    );
}

#[tokio::test]
async fn window_cycling_soft_parks_after_threshold() {
    // F10: a max_iterations window "succeeds", so the failure streak
    // never trips; the window-cycle streak is the counter that sees an
    // unbudgeted goal cycling windows. Two prior windows + a third in
    // the ledger parks with the visible reason; resume clears it.
    let (runtime, store) = test_runtime(true).await;
    let mut goal = seed_goal(&store, "s1", GoalStatus::Active).await;
    goal.consecutive_window_cycles = 2;
    store.save_session_goal(&goal).await.unwrap();
    store
        .record_agent_run(run_row("s1", "r1", "max_iterations", 900))
        .await
        .unwrap();
    drain_once(&runtime).await.unwrap();
    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(goal.consecutive_window_cycles, 3);
    assert_eq!(
        goal.status,
        GoalStatus::Paused,
        "the window-cycle threshold soft-parks"
    );
    assert_eq!(
        goal.paused_reason,
        Some(GoalParkReason::WindowCycling),
        "the card can name the cycling instead of a generic pause"
    );

    // A completed window resets the streak (the productive path).
    let (runtime, store) = test_runtime(true).await;
    let mut goal = seed_goal(&store, "s1", GoalStatus::Active).await;
    goal.consecutive_window_cycles = 2;
    store.save_session_goal(&goal).await.unwrap();
    store
        .record_agent_run(run_row("s1", "r1", "completed", 4_000_000))
        .await
        .unwrap();
    drain_once(&runtime).await.unwrap();
    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(goal.consecutive_window_cycles, 0);
}

#[tokio::test]
async fn children_and_benchmark_sessions_never_drain() {
    let (runtime, store) = test_runtime(true).await;
    // A swarm/consult child: parent_session_id set.
    let mut child_meta = shared::types::SessionMetadata::new();
    child_meta.parent_session_id = Some("parent".to_string());
    store
        .create_session("child".to_string(), child_meta)
        .await
        .unwrap();
    let now = chrono::Utc::now();
    store
        .save_session_goal(&SessionGoal {
            session_id: "child".to_string(),
            objective: "child goal".to_string(),
            title: None,
            status: GoalStatus::Active,
            token_budget: None,
            tokens_used: 0,
            time_used_seconds: 0,
            iteration: 0,
            last_run_id: None,
            last_run_status: None,
            last_accounted_run_id: None,
            consecutive_failures: 0,
            consecutive_verifier_failures: 0,
            consecutive_verdict_rejects: 0,
            consecutive_window_cycles: 0,
            paused_reason: None,
            paused_detail: None,
            paused_at: None,
            iteration_ceiling: None,
            resume_count: 0,
            auto_resume_count: 0,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    // A benchmark bookkeeping session.
    store
        .create_session(
            "benchmark:run-1".to_string(),
            shared::types::SessionMetadata::new(),
        )
        .await
        .unwrap();
    store
        .save_session_goal(&SessionGoal {
            session_id: "benchmark:run-1".to_string(),
            objective: "bench goal".to_string(),
            title: None,
            status: GoalStatus::Active,
            token_budget: None,
            tokens_used: 0,
            time_used_seconds: 0,
            iteration: 0,
            last_run_id: None,
            last_run_status: None,
            last_accounted_run_id: None,
            consecutive_failures: 0,
            consecutive_verifier_failures: 0,
            consecutive_verdict_rejects: 0,
            consecutive_window_cycles: 0,
            paused_reason: None,
            paused_detail: None,
            paused_at: None,
            iteration_ceiling: None,
            resume_count: 0,
            auto_resume_count: 0,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    drain_once(&runtime).await.unwrap();

    for session in ["child", "benchmark:run-1"] {
        let goal = store
            .session_goal(&session.to_string())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(goal.iteration, 0, "{session} must not iterate");
        assert_eq!(
            goal.status,
            GoalStatus::Active,
            "{session} must stay active"
        );
    }
}

#[test]
fn boundary_pressure_uses_the_amber_fraction() {
    // 80% of a 100k budget triggers; just under does not; a zero budget
    // can never trigger (nothing to overflow).
    assert!(pressure_at_amber(80_000, 100_000));
    assert!(!pressure_at_amber(79_999, 100_000));
    assert!(!pressure_at_amber(80_000, 0));
}

#[test]
fn verifier_prompt_ingests_declared_blockers() {
    // Harness review item 4: the reviewed verifier demanded evidence the
    // sandbox forbade and never saw the agent's own documented blocker
    // (it sat in a done item). The prompt must carry blockers regardless
    // of todo status, alongside the open items.
    let todos = vec![
        shared::types::TodoItem {
            title: "render the UI".to_string(),
            status: "done".to_string(),
            note: None,
        },
        shared::types::TodoItem {
            title: "BLOCKER: sandbox has only python3+git; node/npm absent".to_string(),
            status: "done".to_string(),
            note: None,
        },
        shared::types::TodoItem {
            title: "ship it".to_string(),
            status: "in_progress".to_string(),
            note: None,
        },
    ];
    let prompt = verifier_user_prompt("objective", "digest", &todos, None);
    assert!(prompt.contains("Declared blockers"), "{prompt}");
    assert!(prompt.contains("BLOCKER: sandbox"), "{prompt}");
    // The full checklist is structured evidence now — done items included.
    assert!(prompt.contains("Session checklist"), "{prompt}");
    assert!(prompt.contains("- [done] render the UI"), "{prompt}");
    assert!(prompt.contains("2/3 done"), "{prompt}");
    let blockerless = verifier_user_prompt("objective", "digest", &[todos[2].clone()], None);
    assert!(
        !blockerless.contains("Declared blockers"),
        "no blocker section without blocker items: {blockerless}"
    );
}

#[test]
fn verifier_prompt_resolves_deictic_objectives_with_originating_context() {
    // "this plan is missing a todo" cannot be graded from its text — the
    // referent must ride the prompt when one was pinned at set time.
    let prompt = verifier_user_prompt(
        "this plan is missing a todo, add that then implement",
        "digest",
        &[],
        Some("## Plan\n1. audit the app\n2. fix the crashes\n3. ship"),
    );
    assert!(prompt.contains("Originating context"), "{prompt}");
    assert!(prompt.contains("1. audit the app"), "{prompt}");
    let contextless = verifier_user_prompt("objective", "digest", &[], None);
    assert!(
        !contextless.contains("Originating context"),
        "{contextless}"
    );
}

#[test]
fn verifier_system_prompt_grades_artifacts_first_and_forbids_invented_requirements() {
    let system = verifier_system_prompt();
    assert!(system.contains("STRUCTURED ARTIFACTS FIRST"), "{system}");
    // The environment-blocker clause rides the same prompt.
    assert!(system.contains("environment blocker"), "{system}");
    assert!(system.contains("this environment can produce"), "{system}");
    assert!(
        system.contains("which requirement OF THE OBJECTIVE"),
        "{system}"
    );
}

#[test]
fn reject_disjointness_separates_whipsaw_from_agreement() {
    // Three rejects: unrelated readings of one objective.
    let first = "digest never explicitly identifies a missing todo in the narrative";
    let second = "plan and todo still omit BUILD_NOTES.md from the checklist";
    let third = "run only performed unrelated work on the repository";
    assert!(
        reject_reasons_are_disjoint(first, second),
        "the whipsaw pair shares no subject"
    );
    assert!(
        reject_reasons_are_disjoint(first, third),
        "the second whipsaw pair shares no subject"
    );
    // Two rejects about the SAME missing piece are agreement, not
    // whipsaw — the streak policy owns those.
    let repeat = "the missing todo checklist is still absent from the session";
    assert!(
        !reject_reasons_are_disjoint(first, repeat),
        "rationales sharing 'checklist'-class subjects must not read as whipsaw"
    );
    assert!(
        !reject_reasons_are_disjoint(second, repeat),
        "the BUILD_NOTES reject and its repeat share subjects"
    );
}

#[tokio::test]
async fn goal_replace_clears_stale_todos_and_narrates() {
    // Harness review items 5+6: replacing a goal left the old run's
    // checklist frozen in the Progress panel (a green N/N beside a
    // failing verification) and the transcript jumped from "Goal
    // complete" to "verification failed" with nothing between. Replace
    // now clears the checklist and lands one system divider.
    let (runtime, store) = test_runtime(true).await;
    crate::goal::set_goal(&runtime, "s1", "first objective", None)
        .await
        .unwrap();
    set_todos(&runtime, "s1", vec![("old work", "done")]).await;

    crate::goal::set_goal(&runtime, "s1", "second objective", None)
        .await
        .unwrap();

    let todos = runtime
        .sessions()
        .metadata(&"s1".to_string())
        .await
        .map(|meta| shared::types::session_todos(&meta))
        .unwrap_or_default();
    assert!(todos.is_empty(), "stale checklist must go: {todos:?}");
    let history = runtime.sessions().history(&"s1".to_string()).await;
    assert!(
        history.iter().any(|message| {
            message.role == shared::types::MessageRole::System
                && message.content.contains("Goal replaced ·")
        }),
        "the replace divider must land in the transcript: {history:?}"
    );
    let _ = store.session_goal(&"s1".to_string()).await;
}

#[tokio::test]
async fn verifier_reject_seeds_the_next_iteration_todos() {
    // The frozen-checklist fix on the relaunch side: a reject seeds the
    // verdict's next_action as the fresh in-progress item, so the
    // Progress badge shows the work that is actually left instead of the
    // rejected run's green all-done list.
    let (runtime, store) = test_runtime(true).await;
    let mut seeded = seed_goal(&store, "s1", GoalStatus::Active).await;
    seeded.token_budget = None;
    store.save_session_goal(&seeded).await.unwrap();
    set_todos(&runtime, "s1", vec![("stale done work", "done")]).await;
    store
        .record_agent_run(run_row("s1", "r1", "completed", 400))
        .await
        .unwrap();
    // The verdict the verifier would have recorded for r1.
    store
        .record_goal_verification(&shared::goal::SessionGoalVerification {
            id: "v1".to_string(),
            session_id: "s1".to_string(),
            iteration: 0,
            run_id: Some("r1".to_string()),
            passed: false,
            reason: "the work is not demonstrated".to_string(),
            next_action: Some("show the evidence".to_string()),
            source: GoalVerificationSource::Verifier,
            created_at: chrono::Utc::now(),
        })
        .await
        .unwrap();

    drain_once(&runtime).await.unwrap();

    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(goal.iteration, 1, "the pass fired a continuation: {goal:?}");
    let todos = runtime
        .sessions()
        .metadata(&"s1".to_string())
        .await
        .map(|meta| shared::types::session_todos(&meta))
        .unwrap_or_default();
    assert_eq!(
        todos.len(),
        1,
        "next_action seeds the fresh list: {todos:?}"
    );
    assert_eq!(todos[0].title, "show the evidence");
    assert_eq!(todos[0].status, "in_progress");
}

#[tokio::test]
async fn pending_operator_input_preempts_the_loop() {
    let (runtime, store) = test_runtime(true).await;
    seed_goal(&store, "s1", GoalStatus::Active).await;
    store
        .record_agent_run(run_row("s1", "r1", "completed", 100))
        .await
        .unwrap();
    // A queued operator message (steer/followup) is the next turn — the
    // loop must not fire a continuation over it.
    runtime
        .sessions()
        .add_inbox_item(
            &"s1".to_string(),
            "actually also fix the tests",
            Some("followup"),
        )
        .await
        .unwrap();

    drain_once(&runtime).await.unwrap();

    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        goal.iteration, 0,
        "no continuation over pending operator input"
    );
    let events = store.goal_events(&"s1".to_string(), 50).await.unwrap();
    assert!(
        !events.iter().any(|e| e.kind == "run_started"),
        "no run_started while operator input is queued: {events:?}"
    );
    // Accounting still ran (bookkeeping is not continuation).
    assert_eq!(goal.last_accounted_run_id.as_deref(), Some("r1"));

    // Once the input clears, the loop proceeds.
    runtime
        .sessions()
        .update_work_state(&"s1".to_string(), |work| {
            for item in &mut work.inbox {
                if item.status == shared::types::InboxStatus::Pending {
                    item.status = shared::types::InboxStatus::Processed;
                }
            }
        })
        .await
        .unwrap();
    drain_once(&runtime).await.unwrap();
    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(goal.iteration, 1, "the loop fires once the inbox drains");
    let events = store.goal_events(&"s1".to_string(), 50).await.unwrap();
    assert!(events.iter().any(|e| e.kind == "run_started"), "{events:?}");
}

#[tokio::test]
async fn goal_run_publishes_activity_to_the_event_hub() {
    // A runtime-launched goal run must stream: the launch installs the
    // hub activity sink, so RunStarted (emitted before the provider call
    // — it lands even though the hermetic provider is a closed port)
    // reaches hub subscribers and the desktop's attach stream can render
    // live thinking/tools. Without the sink, no envelope ever arrives.
    let (runtime, store) = test_runtime(true).await;
    seed_goal(&store, "s1", GoalStatus::Active).await;
    store
        .record_agent_run(run_row("s1", "r1", "completed", 100))
        .await
        .unwrap();
    let mut hub = runtime.events().subscribe();
    drain_once(&runtime).await.unwrap();
    let mut saw_activity = false;
    for _ in 0..100 {
        match hub.try_recv() {
            Ok(event) => {
                if matches!(
                    event.payload,
                    shared::events::RuntimeEventPayload::AgentActivity(_)
                ) {
                    saw_activity = true;
                    break;
                }
            }
            Err(tokio::sync::broadcast::error::TryRecvError::Empty) => {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            Err(_) => break,
        }
    }
    assert!(
        saw_activity,
        "goal runs must publish agent activity to the event hub"
    );
}

#[tokio::test]
async fn continuation_send_persists_as_a_system_marker() {
    // The iteration boundary is harness text, not operator words: the
    // send persists as a system note (the desktop's iteration divider),
    // never as a chat message from the user.
    let (runtime, store) = test_runtime(true).await;
    seed_goal(&store, "s1", GoalStatus::Active).await;
    store
        .record_agent_run(run_row("s1", "r1", "completed", 100))
        .await
        .unwrap();
    drain_once(&runtime).await.unwrap();
    // The launch is detached; the marker row lands within the spawn's
    // first ticks.
    let mut marker = None;
    for _ in 0..60 {
        let history = runtime.sessions().history(&"s1".to_string()).await;
        if let Some(row) = history
            .iter()
            .find(|m| m.role == shared::types::MessageRole::System)
        {
            marker = Some(row.content.clone());
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let marker = marker.expect("the continuation marker row persists");
    assert!(
        marker.starts_with("Iteration 1 · working toward the goal"),
        "{marker}"
    );
    let history = runtime.sessions().history(&"s1".to_string()).await;
    assert!(
        !history
            .iter()
            .any(|m| m.role == shared::types::MessageRole::User),
        "a goal continuation never lands as a user chat row: {history:?}"
    );
}

#[tokio::test]
async fn single_active_run_blocks_continuation() {
    let (runtime, store) = test_runtime(true).await;
    seed_goal(&store, "s1", GoalStatus::Active).await;
    store
        .record_agent_run(run_row("s1", "r1", "completed", 100))
        .await
        .unwrap();

    // An operator send is live (supervisor ticket registered): the
    // single-active-run guard parks the loop entirely — no accounting,
    // no continuation.
    let ticket = RunTicket {
        run_id: "live-run".to_string(),
        session_id: Some("s1".to_string()),
        kind: RunKind::Chat,
        parent_run_id: None,
        generation_id: runtime.generation().id,
        created_at: chrono::Utc::now(),
    };
    runtime.runs().register(ticket).await.unwrap();
    drain_once(&runtime).await.unwrap();
    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(goal.iteration, 0, "no continuation while a run is live");
    assert_eq!(
        goal.last_accounted_run_id, None,
        "the live run's session is not settled underneath the operator"
    );

    // When the run clears (terminal transition, then removal — the same
    // lifecycle every run path uses), the loop resumes on the next sweep.
    runtime
        .runs()
        .transition("live-run", RunStatus::Cancelled)
        .await
        .unwrap();
    runtime.runs().remove("live-run").await.unwrap();
    drain_once(&runtime).await.unwrap();
    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(goal.iteration, 1);
}

#[tokio::test]
async fn verifier_infra_failure_is_fail_closed_for_completion() {
    // No provider resolves in the test runtime → the verifier pass hits
    // its infrastructure path: log + change-log event, NO verdict row,
    // goal stays active — the goal never silently completes because the
    // verifier was down.
    let (runtime, store) = test_runtime(true).await;
    let mut goal = seed_goal(&store, "s1", GoalStatus::Active).await;
    let run = run_row("s1", "r1", "completed", 100);

    let verified = verify_run(&runtime, "s1", &mut goal, &run).await.unwrap();

    assert!(
        !verified,
        "an infra failure must not report a recorded verdict"
    );
    assert_eq!(
        goal.status,
        GoalStatus::Active,
        "an infra failure must not complete the goal"
    );
    assert!(
        store
            .latest_goal_verification(&"s1".to_string())
            .await
            .unwrap()
            .is_none(),
        "no verdict row may be recorded for an infra failure"
    );
    let events = store.goal_events(&"s1".to_string(), 50).await.unwrap();
    let infra = events
        .iter()
        .find(|e| e.kind == "verification")
        .expect("the infra failure is logged to the change log");
    assert!(
        infra.payload_json.contains("infra_error"),
        "{:?}",
        infra.payload_json
    );
}

#[tokio::test]
async fn verifier_outage_auto_pauses_at_the_failure_threshold() {
    // A hard-down verifier (404ing model slug) must
    // not spin paid continuations forever. Each accounted completed run
    // is one verifier infra failure; at the failure threshold the drain
    // auto-pauses the goal instead of re-firing it.
    let (runtime, store) = test_runtime(true).await;
    seed_goal(&store, "s1", GoalStatus::Active).await;
    // Queued operator input parks the continuation arm — only the
    // accounting + verification bookkeeping runs.
    runtime
        .sessions()
        .add_inbox_item(&"s1".to_string(), "hold on", Some("followup"))
        .await
        .unwrap();

    for run_index in 1..=3 {
        store
            .record_agent_run(run_row("s1", &format!("r{run_index}"), "completed", 100))
            .await
            .unwrap();
        drain_once(&runtime).await.unwrap();
    }

    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(goal.consecutive_verifier_failures, 3);
    assert_eq!(
        goal.status,
        GoalStatus::Paused,
        "the verifier outage auto-pauses"
    );
    let events = store.goal_events(&"s1".to_string(), 50).await.unwrap();
    assert!(
        events.iter().any(|e| {
            e.kind == "auto_paused" && e.payload_json.contains("completion verifier unavailable")
        }),
        "{events:?}"
    );
}

#[tokio::test]
async fn noop_goal_claims_do_not_reset_the_failure_streak() {
    // A goal-channel continuation that completes with zero tool calls is
    // a completion *claim*, not progress — three in a row must trip the
    // failure auto-pause instead of looping on "already done" answers.
    // Verification is off here so the claim path is isolated: with it on,
    // a dead verifier would (correctly) win the race to the pause.
    let (runtime, store) = test_runtime_with(true, |config| {
        config.goal.verify_enabled = false;
    })
    .await;
    seed_goal(&store, "s1", GoalStatus::Active).await;
    runtime
        .sessions()
        .add_inbox_item(&"s1".to_string(), "hold on", Some("followup"))
        .await
        .unwrap();

    for run_index in 1..=3 {
        let mut row = run_row("s1", &format!("r{run_index}"), "completed", 100);
        row.channel = crate::goal::GOAL_CHANNEL.to_string();
        row.total_tool_calls = 0;
        store.record_agent_run(row).await.unwrap();
        drain_once(&runtime).await.unwrap();
    }

    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(goal.consecutive_failures, 3, "claims count as no-progress");
    assert_eq!(goal.status, GoalStatus::Paused);
    let events = store.goal_events(&"s1".to_string(), 50).await.unwrap();
    assert!(
        events
            .iter()
            .any(|e| { e.kind == "auto_paused" && e.payload_json.contains("no-progress runs") }),
        "{events:?}"
    );
}

#[tokio::test]
async fn operator_turns_and_working_continuations_reset_the_streak() {
    // The no-progress rule is scoped to goal-channel continuations: a
    // tool-free operator turn on the session is still a reset, and so is
    // a goal continuation that actually called tools.
    let (runtime, store) = test_runtime_with(true, |config| {
        config.goal.verify_enabled = false;
    })
    .await;
    seed_goal(&store, "s1", GoalStatus::Active).await;
    runtime
        .sessions()
        .add_inbox_item(&"s1".to_string(), "hold on", Some("followup"))
        .await
        .unwrap();

    let mut claim = run_row("s1", "r1", "completed", 100);
    claim.channel = crate::goal::GOAL_CHANNEL.to_string();
    claim.total_tool_calls = 0;
    store.record_agent_run(claim).await.unwrap();
    drain_once(&runtime).await.unwrap();
    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(goal.consecutive_failures, 1, "the claim counts");

    // A tool-free operator turn (different channel) resets the streak.
    let mut operator_turn = run_row("s1", "r2", "completed", 100);
    operator_turn.channel = "api".to_string();
    operator_turn.total_tool_calls = 0;
    store.record_agent_run(operator_turn).await.unwrap();
    drain_once(&runtime).await.unwrap();
    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        goal.consecutive_failures, 0,
        "operator turns are not claims"
    );

    // A goal continuation that actually worked resets it too.
    let mut worked = run_row("s1", "r3", "completed", 100);
    worked.channel = crate::goal::GOAL_CHANNEL.to_string();
    store.record_agent_run(worked).await.unwrap();
    drain_once(&runtime).await.unwrap();
    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(goal.consecutive_failures, 0);
}

#[tokio::test]
async fn spawn_returns_none_while_continuation_is_disabled() {
    let (runtime, _store) = test_runtime(false).await;
    let cancellation = tokio_util::sync::CancellationToken::new();
    assert!(spawn(&runtime, cancellation).is_none());
}

#[tokio::test]
async fn replacing_a_goal_clears_recorded_verdicts() {
    // Verdicts are session-keyed but goal-scoped in meaning: after a
    // replace the previous goal's verdict must not surface as the new
    // goal's `latest_verification` (overlay) nor feed the next
    // continuation message (stale "verification failed" marker).
    let (runtime, store) = test_runtime(true).await;
    crate::goal::set_goal(&runtime, "s1", "first objective", None)
        .await
        .unwrap();
    let mut goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    crate::goal::record_verification(
        &runtime,
        "s1",
        &mut goal,
        Some("r1".to_string()),
        shared::goal::GoalVerificationSource::Verifier,
        &shared::goal::GoalVerificationVerdict {
            passed: false,
            reason: "only shipped controls".to_string(),
            next_action: Some("add the units".to_string()),
        },
    )
    .await
    .unwrap();
    assert!(
        store
            .latest_goal_verification(&"s1".to_string())
            .await
            .unwrap()
            .is_some(),
        "precondition: the first goal has a verdict"
    );

    crate::goal::set_goal(&runtime, "s1", "second objective", None)
        .await
        .unwrap();

    assert!(
        store
            .latest_goal_verification(&"s1".to_string())
            .await
            .unwrap()
            .is_none(),
        "a replaced goal starts unverified"
    );
    let message = continuation_message(&runtime, "s1", 1).await;
    assert!(
        !message.contains("verification failed"),
        "a fresh goal's first continuation never rides a stale verdict: {message}"
    );
    assert!(
        message.starts_with("Iteration 1 · working toward the goal"),
        "{message}"
    );
    // The audit trail survives in the change log.
    let events = store.goal_events(&"s1".to_string(), 50).await.unwrap();
    assert!(
        events.iter().any(|e| e.kind == "verification"),
        "{events:?}"
    );
}

#[tokio::test]
async fn continuation_message_requires_a_todo_rebaseline_when_a_list_persists() {
    let (runtime, _store) = test_runtime(true).await;
    crate::goal::set_goal(&runtime, "s1", "objective", None)
        .await
        .unwrap();
    runtime
        .sessions()
        .update_metadata(&"s1".to_string(), |meta| {
            shared::types::apply_todos(
                meta,
                &[
                    shared::types::TodoItem {
                        title: "ship the halo fix".to_string(),
                        status: "done".to_string(),
                        note: None,
                    },
                    shared::types::TodoItem {
                        title: "re-run the suites".to_string(),
                        status: "in_progress".to_string(),
                        note: None,
                    },
                    shared::types::TodoItem {
                        title: "bump the patch".to_string(),
                        status: "pending".to_string(),
                        note: None,
                    },
                ],
            )
        })
        .await
        .unwrap();

    let message = continuation_message(&runtime, "s1", 2).await;

    assert!(
        message.contains("Checklist re-baseline: 1/3"),
        "the directive carries the done/total counts: {message}"
    );
    assert!(
        message.contains("ONE `todo` call"),
        "the continuation requires one todo call before new work: {message}"
    );
    assert!(
        message.contains("The item in flight is: \"re-run the suites\""),
        "the live item is restated: {message}"
    );
    // The re-baseline rides the STANDING message, after the marker — it
    // must not displace the iteration divider or the base directive.
    assert!(
        message.starts_with("Iteration 2 · working toward the goal"),
        "{message}"
    );
}

#[tokio::test]
async fn continuation_message_skips_the_rebaseline_without_a_todo_list() {
    let (runtime, _store) = test_runtime(true).await;
    crate::goal::set_goal(&runtime, "s1", "objective", None)
        .await
        .unwrap();

    let message = continuation_message(&runtime, "s1", 1).await;

    assert!(
        !message.contains("Checklist re-baseline"),
        "no persisted list ⇒ no directive: {message}"
    );
}

#[tokio::test]
async fn continuation_message_skips_the_rebaseline_on_evidence_scope_turns() {
    // A rejected verdict makes the boundary path re-seed the todo list
    // from the verdict's next action — the list is fresh by construction,
    // and the evidence-only scope must not also demand bookkeeping.
    let (runtime, store) = test_runtime(true).await;
    crate::goal::set_goal(&runtime, "s1", "objective", None)
        .await
        .unwrap();
    let mut goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    crate::goal::record_verification(
        &runtime,
        "s1",
        &mut goal,
        Some("r1".to_string()),
        shared::goal::GoalVerificationSource::Verifier,
        &shared::goal::GoalVerificationVerdict {
            passed: false,
            reason: "no proof".to_string(),
            next_action: Some("attach the screenshot".to_string()),
        },
    )
    .await
    .unwrap();

    let message = continuation_message(&runtime, "s1", 3).await;

    assert!(
        !message.contains("Checklist re-baseline"),
        "evidence-scope turns stand the re-baseline down: {message}"
    );
    assert!(
        message.contains("verification failed"),
        "the nudge still fires: {message}"
    );
}

#[tokio::test]
async fn get_or_seed_upgrades_a_locked_objective_in_place() {
    let (runtime, store) = test_runtime(false).await;
    store
        .create_session("legacy".to_string(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    runtime
        .sessions()
        .update_metadata(&"legacy".to_string(), |meta| {
            shared::types::apply_objective(meta, Some("pre-goal-mode pin"));
            shared::types::set_objective_locked(meta, true);
        })
        .await
        .unwrap();
    let goal = crate::goal::get_or_seed_goal(&runtime, "legacy")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(goal.objective, "pre-goal-mode pin");
    // A view-triggered seed lands paused (the card's Resume is the
    // explicit arm) — a read must never wake the drain on a thread
    // nobody is working.
    assert_eq!(goal.status, GoalStatus::Paused);
    assert_eq!(goal.paused_reason, Some(GoalParkReason::Seeded));
    assert_eq!(goal.iteration, 0);
    // Idempotent: a second read returns the same row, no duplicate event.
    crate::goal::get_or_seed_goal(&runtime, "legacy")
        .await
        .unwrap()
        .unwrap();
    let events = store.goal_events(&"legacy".to_string(), 50).await.unwrap();
    assert_eq!(events.iter().filter(|e| e.kind == "set").count(), 1);
}

#[tokio::test]
async fn operator_completion_writes_an_acceptance_and_the_divider() {
    // The operator can see the work is finished while the verifier cannot
    // confirm it: Mark complete is the verb, and its basis is recorded as
    // an operator acceptance — never as a machine verification.
    let (runtime, store) = test_runtime(true).await;
    let mut goal = seed_goal(&store, "s1", GoalStatus::Active).await;
    goal.iteration = 4;
    store.save_session_goal(&goal).await.unwrap();
    crate::goal::park_goal(
        &runtime,
        "s1",
        GoalParkReason::VerifierUnavailable,
        "completion verifier unavailable (3 consecutive failures)",
        None,
    )
    .await
    .unwrap();

    let completed = crate::goal::complete_from_operator(
        &runtime,
        "s1",
        Some("shipped and hand-checked".to_string()),
    )
    .await
    .unwrap();
    assert_eq!(completed.status, GoalStatus::Complete);
    // The park fields are cleared: a stale reason must not ride a
    // completed goal.
    assert_eq!(completed.paused_reason, None);
    assert_eq!(completed.paused_at, None);

    let verdict = store
        .latest_goal_verification(&"s1".to_string())
        .await
        .unwrap()
        .expect("acceptance recorded");
    assert!(verdict.passed);
    assert_eq!(
        verdict.source,
        shared::goal::GoalVerificationSource::Operator
    );
    assert_eq!(verdict.reason, "shipped and hand-checked");
    assert_eq!(verdict.run_id, None, "an acceptance names no run");
    assert_eq!(verdict.iteration, 4);

    // The transcript keeps the completion divider (the desktop renders
    // persisted system notes as dividers).
    let history = store.get_history(&"s1".to_string()).await;
    assert!(history
        .iter()
        .any(|message| message.role == shared::MessageRole::System
            && message.content == "Goal complete · shipped and hand-checked"));

    // Idempotent: completing an already-complete goal changes nothing.
    let again = crate::goal::complete_from_operator(&runtime, "s1", None)
        .await
        .unwrap();
    assert_eq!(again.status, GoalStatus::Complete);
    assert_eq!(
        store
            .goal_events(&"s1".to_string(), 50)
            .await
            .unwrap()
            .iter()
            .filter(|event| event.kind == "verification")
            .count(),
        1,
        "a second Mark complete must not record a second acceptance"
    );
}

#[tokio::test]
async fn operator_completion_defaults_the_acceptance_note() {
    let (runtime, store) = test_runtime(true).await;
    seed_goal(&store, "s1", GoalStatus::BudgetLimited).await;
    let completed = crate::goal::complete_from_operator(&runtime, "s1", None)
        .await
        .unwrap();
    assert_eq!(completed.status, GoalStatus::Complete);
    let verdict = store
        .latest_goal_verification(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(verdict.reason, crate::goal::OPERATOR_ACCEPTANCE_NOTE);
}

#[tokio::test]
async fn park_goal_stamps_the_reason_and_dedupes_the_same_park() {
    let (runtime, store) = test_runtime(true).await;
    seed_goal(&store, "s1", GoalStatus::Active).await;

    let parked = crate::goal::park_goal(
        &runtime,
        "s1",
        GoalParkReason::OperatorStop,
        "operator stopped the run",
        None,
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(parked.status, GoalStatus::Paused);
    assert_eq!(parked.paused_reason, Some(GoalParkReason::OperatorStop));
    assert_eq!(
        parked.paused_detail.as_deref(),
        Some("operator stopped the run")
    );
    assert!(parked.paused_at.is_some());

    // The cancel route and the accounting pass both observe the same stop:
    // the second park must not append a duplicate change-log entry.
    let events_before = store.goal_events(&"s1".to_string(), 50).await.unwrap();
    crate::goal::park_goal(
        &runtime,
        "s1",
        GoalParkReason::OperatorStop,
        "operator stopped the run",
        None,
    )
    .await
    .unwrap();
    let events_after = store.goal_events(&"s1".to_string(), 50).await.unwrap();
    assert_eq!(events_before.len(), events_after.len());

    // A different reason re-stamps without flipping the status again.
    let reparked = crate::goal::park_goal(
        &runtime,
        "s1",
        GoalParkReason::IterationCap,
        "reached the continuation cap (25 iterations)",
        None,
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(reparked.paused_reason, Some(GoalParkReason::IterationCap));
    assert_eq!(reparked.status, GoalStatus::Paused);
}

#[tokio::test]
async fn resuming_a_parked_goal_clears_the_park_reason() {
    let (runtime, store) = test_runtime(true).await;
    seed_goal(&store, "s1", GoalStatus::Active).await;
    crate::goal::park_goal(
        &runtime,
        "s1",
        GoalParkReason::FailureThreshold,
        "3 consecutive failed or no-progress runs",
        None,
    )
    .await
    .unwrap();
    crate::goal::patch_goal(
        &runtime,
        "s1",
        shared::goal::SessionGoalPatch {
            status: Some(GoalStatus::Active),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(goal.status, GoalStatus::Active);
    assert_eq!(goal.paused_reason, None);
    assert_eq!(goal.paused_detail, None);
    assert_eq!(goal.paused_at, None);
}

#[tokio::test]
async fn an_operator_pause_records_the_operator_reason() {
    let (runtime, store) = test_runtime(true).await;
    seed_goal(&store, "s1", GoalStatus::Active).await;
    crate::goal::patch_goal(
        &runtime,
        "s1",
        shared::goal::SessionGoalPatch {
            status: Some(GoalStatus::Paused),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(goal.paused_reason, Some(GoalParkReason::Operator));
    assert_eq!(goal.paused_detail.as_deref(), Some("operator patch"));
}

async fn resume(runtime: &crate::OxAgentRuntime) -> crate::goal::GoalPatchOutcome {
    crate::goal::patch_goal(
        runtime,
        "s1",
        shared::goal::SessionGoalPatch {
            status: Some(GoalStatus::Active),
            ..Default::default()
        },
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn resume_grants_a_new_window_and_clears_the_streaks() {
    // Resuming a cap-parked goal grants a new window, clears the streaks,
    // and records the grant.
    let (runtime, store) = test_runtime_with(true, |config| config.goal.max_iterations = 25).await;
    let mut goal = seed_goal(&store, "s1", GoalStatus::Active).await;
    goal.iteration = 25;
    goal.consecutive_failures = 2;
    goal.consecutive_verifier_failures = 1;
    store.save_session_goal(&goal).await.unwrap();
    crate::goal::park_goal(
        &runtime,
        "s1",
        GoalParkReason::IterationCap,
        "reached the continuation cap (25 iterations)",
        None,
    )
    .await
    .unwrap();

    let outcome = resume(&runtime).await;
    assert!(outcome.changed);
    assert_eq!(outcome.granted_iterations, Some(25));
    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(goal.status, GoalStatus::Active);
    assert_eq!(
        goal.iteration_ceiling,
        Some(50),
        "another window is granted"
    );
    assert_eq!(goal.consecutive_failures, 0);
    assert_eq!(goal.consecutive_verifier_failures, 0);
    assert_eq!(goal.resume_count, 1);
    assert_eq!(goal.paused_reason, None);
    let events = store.goal_events(&"s1".to_string(), 50).await.unwrap();
    let resumed = events
        .iter()
        .find(|event| event.kind == "resumed")
        .expect("the grant is recorded");
    assert!(
        resumed.payload_json.contains("\"granted_iterations\":25"),
        "{}",
        resumed.payload_json
    );
}

#[tokio::test]
async fn resume_without_a_cap_park_grants_nothing() {
    // A goal parked by an operator stop is not at the cap: resuming it
    // must not silently extend the iteration budget.
    let (runtime, store) = test_runtime(true).await;
    seed_goal(&store, "s1", GoalStatus::Active).await;
    crate::goal::park_goal(
        &runtime,
        "s1",
        GoalParkReason::OperatorStop,
        "operator stopped the run",
        None,
    )
    .await
    .unwrap();

    let outcome = resume(&runtime).await;
    assert!(outcome.changed);
    assert_eq!(outcome.granted_iterations, None);
    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(goal.iteration_ceiling, None);
    assert_eq!(goal.resume_count, 1);
}

#[tokio::test]
async fn resume_of_an_active_goal_reports_no_change() {
    // The identity patch used to return a silent 200 the client toasted
    // as "Goal resumed"; the effect contract now says it changed nothing.
    let (runtime, store) = test_runtime(true).await;
    seed_goal(&store, "s1", GoalStatus::Active).await;
    let outcome = resume(&runtime).await;
    assert!(!outcome.changed);
    assert_eq!(outcome.granted_iterations, None);
    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(goal.resume_count, 0, "an identity patch is not a resume");
}

#[tokio::test]
async fn exhausted_budget_resume_refuses_without_writing() {
    let (runtime, store) = test_runtime(true).await;
    let mut goal = seed_goal(&store, "s1", GoalStatus::BudgetLimited).await;
    goal.tokens_used = 1_000;
    store.save_session_goal(&goal).await.unwrap();

    let error = crate::goal::patch_goal(
        &runtime,
        "s1",
        shared::goal::SessionGoalPatch {
            status: Some(GoalStatus::Active),
            ..Default::default()
        },
    )
    .await
    .expect_err("an exhausted budget cannot be resumed");
    let message = error.to_string();
    assert!(
        message.contains(shared::goal::GOAL_BUDGET_EXHAUSTED),
        "{message}"
    );
    let row = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        row.status,
        GoalStatus::BudgetLimited,
        "the refusal wrote nothing"
    );
    assert_eq!(row.resume_count, 0);
}

#[tokio::test]
async fn continuation_disabled_resume_refuses_with_its_code() {
    let (runtime, store) = test_runtime(false).await;
    seed_goal(&store, "s1", GoalStatus::Active).await;
    crate::goal::park_goal(
        &runtime,
        "s1",
        GoalParkReason::FailureThreshold,
        "3 consecutive failed or no-progress runs",
        None,
    )
    .await
    .unwrap();
    let error = crate::goal::patch_goal(
        &runtime,
        "s1",
        shared::goal::SessionGoalPatch {
            status: Some(GoalStatus::Active),
            ..Default::default()
        },
    )
    .await
    .expect_err("nothing would start");
    assert!(
        error
            .to_string()
            .contains(shared::goal::GOAL_CONTINUATION_DISABLED),
        "{error}"
    );
}

#[tokio::test]
async fn verification_retries_an_unverified_run_without_a_new_turn() {
    // §3.6 of the parked-goal investigation: verification was welded to
    // the accounting pass, so a run whose single attempt hit an
    // infrastructure failure was never verified again — a fresh paid
    // continuation was the only way to buy another try. Verification is
    // now its own watermark.
    let (runtime, store) = test_runtime(true).await;
    seed_goal(&store, "s1", GoalStatus::Active).await;
    // Queued operator input parks the continuation arm — only the
    // bookkeeping runs, so no new run is recorded.
    runtime
        .sessions()
        .add_inbox_item(&"s1".to_string(), "hold on", Some("followup"))
        .await
        .unwrap();
    store
        .record_agent_run(run_row("s1", "r1", "completed", 100))
        .await
        .unwrap();

    drain_once(&runtime).await.unwrap();
    assert_eq!(
        store
            .session_goal(&"s1".to_string())
            .await
            .unwrap()
            .unwrap()
            .consecutive_verifier_failures,
        1
    );

    drain_once(&runtime).await.unwrap();
    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        goal.consecutive_verifier_failures, 2,
        "the same unverified run is re-verified on the next pass"
    );
    let events = store.goal_events(&"s1".to_string(), 50).await.unwrap();
    let attempts = events
        .iter()
        .filter(|event| event.kind == "verification")
        .count();
    assert_eq!(attempts, 2, "two attempts, both for the same run");
    assert_eq!(
        store
            .list_agent_runs(&"s1".to_string(), 10, false)
            .await
            .unwrap()
            .len(),
        1,
        "re-verification spends no turn"
    );
}

#[tokio::test]
async fn operator_channel_runs_are_not_verification_candidates() {
    // An operator-driven send is a turn the operator asked for (a commit,
    // a question), not goal work claiming completion — grading it as a
    // verification iteration rejects real work on the operator's own
    // request. Only goal-channel continuations earn verdicts.
    let (runtime, store) = test_runtime(true).await;
    seed_goal(&store, "s1", GoalStatus::Active).await;
    runtime
        .sessions()
        .add_inbox_item(&"s1".to_string(), "hold on", Some("followup"))
        .await
        .unwrap();
    let mut operator_run = run_row("s1", "r1", "completed", 100);
    operator_run.channel = "api".to_string();
    store.record_agent_run(operator_run).await.unwrap();

    drain_once(&runtime).await.unwrap();
    let events = store.goal_events(&"s1".to_string(), 50).await.unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == "verification")
            .count(),
        0,
        "an operator-channel run never reaches the verifier"
    );
}

#[tokio::test]
async fn the_cap_guard_honors_the_granted_ceiling() {
    // A resume of a cap-parked goal grants a window; the drain's cap guard
    // must read the per-goal ceiling, or that grant is decoration and the
    // very next pass parks the goal again (§3.2 of the investigation).
    let (runtime, store) = test_runtime_with(true, |config| config.goal.max_iterations = 25).await;
    let mut goal = seed_goal(&store, "s1", GoalStatus::Active).await;
    goal.iteration = goal.iteration_cap(25);
    store.save_session_goal(&goal).await.unwrap();

    // At the configured cap: the pass parks.
    drain_once(&runtime).await.unwrap();
    let parked = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(parked.status, GoalStatus::Paused);
    assert_eq!(parked.paused_reason, Some(GoalParkReason::IterationCap));

    // With a granted ceiling above the configured cap: the pass fires.
    let mut goal = parked;
    goal.status = GoalStatus::Active;
    goal.iteration_ceiling = Some(30);
    goal.clear_park();
    store.save_session_goal(&goal).await.unwrap();
    drain_once(&runtime).await.unwrap();
    let after = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        after.status,
        GoalStatus::Active,
        "a granted window keeps the goal running"
    );
    assert_eq!(after.iteration, 26, "the pass fired a continuation");
}

#[tokio::test]
async fn a_recorded_verdict_ends_the_verification_retry() {
    let (runtime, store) = test_runtime(true).await;
    seed_goal(&store, "s1", GoalStatus::Active).await;
    runtime
        .sessions()
        .add_inbox_item(&"s1".to_string(), "hold on", Some("followup"))
        .await
        .unwrap();
    store
        .record_agent_run(run_row("s1", "r1", "completed", 100))
        .await
        .unwrap();
    let mut goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    crate::goal::record_verification(
        &runtime,
        "s1",
        &mut goal,
        Some("r1".to_string()),
        shared::goal::GoalVerificationSource::Verifier,
        &shared::goal::GoalVerificationVerdict {
            passed: false,
            reason: "the suite never ran".to_string(),
            next_action: Some("run it".to_string()),
        },
    )
    .await
    .unwrap();

    drain_once(&runtime).await.unwrap();
    let goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        goal.consecutive_verifier_failures, 0,
        "a verified run is not re-verified"
    );
    let events = store.goal_events(&"s1".to_string(), 50).await.unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == "verification")
            .count(),
        1,
        "the verdict is the watermark"
    );
}

#[tokio::test]
async fn drain_wake_runs_a_pass_without_waiting_for_the_tick() {
    // An operator resume asks for a pass immediately; the tick stays the
    // safety net (CLI-embedded runs never touch a gateway finalize path).
    let (runtime, store) = test_runtime(true).await;
    seed_goal(&store, "s1", GoalStatus::Active).await;
    let worker = spawn(&runtime, CancellationToken::new());
    assert!(worker.is_some());
    let before = store
        .goal_events(&"s1".to_string(), 50)
        .await
        .unwrap()
        .len();
    // A freshly set goal with no run fires its first continuation on the
    // next pass; the wake must be what summoned it, so the wall stays
    // inside the tick — a pass credited to the interval would pass this
    // test with the wake broken. The wake is RE-ASKED rather than slept
    // on: it is process-wide and `notify_one` wakes one waiter, so in the
    // shared test binary another parked worker can take the permit.
    let wall = std::time::Duration::from_secs(2);
    let deadline = tokio::time::Instant::now() + wall;
    let mut after;
    loop {
        after = store.goal_events(&"s1".to_string(), 50).await.unwrap();
        if after.len() > before && after.iter().any(|event| event.kind == "run_started") {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            break;
        }
        crate::goal_drain::wake();
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(
        after.len() > before && after.iter().any(|event| event.kind == "run_started"),
        "the wake fired a pass within {wall:?}, inside the {}s tick: {after:?}",
        super::DRAIN_INTERVAL.as_secs()
    );
    if let Some(worker) = worker {
        worker.abort();
    }
}

#[tokio::test]
async fn the_stop_park_stamps_the_run_it_is_about() {
    // The receipt is what makes the once-only stop work: the park must
    // name the in-flight run, read from the run table (the route's only
    // input), so the pass that later folds that run's usage in can tell an
    // honored stop from a fresh one.
    let (runtime, store) = test_runtime(true).await;
    seed_goal(&store, "s1", GoalStatus::Active).await;
    let mut running = run_row("s1", "r-live", "running", 0);
    running.finished_at = None;
    store.record_agent_run(running).await.unwrap();

    let parked = crate::goal::park_for_operator_stop(&runtime, "s1")
        .await
        .unwrap()
        .expect("the goal parks");
    assert_eq!(parked.status, GoalStatus::Paused);
    assert_eq!(parked.paused_reason, Some(GoalParkReason::OperatorStop));
    assert_eq!(
        parked.last_run_id.as_deref(),
        Some("r-live"),
        "the park carries the run the stop is about"
    );

    // With the receipt in place the same run is not re-parked on a later
    // pass — that is the whole point of stamping it.
    let mut finished = run_row("s1", "r-live", "cancelled", 25);
    finished.finished_at = Some(chrono::Utc::now());
    store.record_agent_run(finished).await.unwrap();
    let mut goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    goal.consecutive_failures = 0;
    store.save_session_goal(&goal).await.unwrap();
    crate::goal::patch_goal(
        &runtime,
        "s1",
        shared::goal::SessionGoalPatch {
            status: Some(GoalStatus::Active),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    drain_once(&runtime).await.unwrap();
    let after = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        after.status,
        GoalStatus::Active,
        "an honored stop must not be replayed after a resume"
    );
}

#[tokio::test]
async fn a_resume_survives_an_already_honored_stop() {
    let (runtime, store) = test_runtime(true).await;
    let mut goal = seed_goal(&store, "s1", GoalStatus::Active).await;
    goal.consecutive_failures = 0;
    store.save_session_goal(&goal).await.unwrap();
    // A cancelled run, then the route's park (the operator's Stop): the
    // route stamps the run it cancelled as the honored one.
    store
        .record_agent_run(run_row("s1", "r-cancel", "cancelled", 25))
        .await
        .unwrap();
    crate::goal::park_goal(
        &runtime,
        "s1",
        GoalParkReason::OperatorStop,
        "operator stopped the run",
        Some("r-cancel"),
    )
    .await
    .unwrap();
    // The operator resumes.
    let outcome = resume(&runtime).await;
    assert!(outcome.changed);
    drain_once(&runtime).await.unwrap();
    let after = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        after.status,
        GoalStatus::Active,
        "a resume must not be undone by accounting an already-honored stop"
    );
}

#[tokio::test]
async fn retry_verification_clears_the_outage_streak_and_wakes() {
    // A verifier outage parks a goal with nothing wrong with the work: the
    // recovery verb must clear the outage counter and ask for a pass, not
    // spend a turn.
    let (runtime, store) = test_runtime(true).await;
    let mut goal = seed_goal(&store, "s1", GoalStatus::Active).await;
    goal.consecutive_verifier_failures = 2;
    goal.last_run_id = Some("r1".to_string());
    store.save_session_goal(&goal).await.unwrap();

    let after = crate::goal::retry_verification(&runtime, "s1")
        .await
        .unwrap()
        .expect("the goal survives");
    assert_eq!(after.status, GoalStatus::Active);
    assert_eq!(after.consecutive_verifier_failures, 0);
    let events = store.goal_events(&"s1".to_string(), 50).await.unwrap();
    assert!(
        events
            .iter()
            .any(|event| event.kind == "verification"
                && event.payload_json.contains("retry_requested")),
        "{events:?}"
    );
}

#[tokio::test]
async fn retry_verification_resumes_a_parked_goal_and_reports_the_refusal() {
    let (runtime, store) = test_runtime(true).await;
    seed_goal(&store, "s1", GoalStatus::Active).await;
    crate::goal::park_goal(
        &runtime,
        "s1",
        GoalParkReason::VerifierUnavailable,
        "completion verifier unavailable (3 consecutive failures)",
        None,
    )
    .await
    .unwrap();
    let resumed = crate::goal::retry_verification(&runtime, "s1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resumed.status, GoalStatus::Active);

    // The refusal path is the resume preflight's: a spent budget cannot be
    // retried into working either.
    let mut goal = store
        .session_goal(&"s1".to_string())
        .await
        .unwrap()
        .unwrap();
    goal.status = GoalStatus::BudgetLimited;
    goal.token_budget = Some(100);
    goal.tokens_used = 100;
    store.save_session_goal(&goal).await.unwrap();
    let error = crate::goal::retry_verification(&runtime, "s1")
        .await
        .expect_err("nothing would verify or run");
    assert!(
        error
            .to_string()
            .contains(shared::goal::GOAL_BUDGET_EXHAUSTED),
        "{error}"
    );
}

#[tokio::test]
async fn goal_block_reports_the_guard_and_a_verdict_ends_it() {
    // The read must agree with the loop: these are the guard predicates the
    // drain returns on, evaluated outside it.
    let (runtime, store) = test_runtime_with(true, |config| config.goal.max_iterations = 25).await;
    let mut goal = seed_goal(&store, "s1", GoalStatus::Active).await;
    // Nothing in the way: the next pass fires.
    assert_eq!(crate::goal::goal_block(&runtime, "s1", &goal).await, None);

    // Queued operator input outranks the loop.
    runtime
        .sessions()
        .add_inbox_item(&"s1".to_string(), "hold on", Some("followup"))
        .await
        .unwrap();
    assert_eq!(
        crate::goal::goal_block(&runtime, "s1", &goal).await,
        Some(crate::goal::GoalBlock::PendingOperatorInput)
    );

    // The cap is a block the operator resume can clear; a spent budget is
    // not (the preflight refuses it).
    goal.iteration = goal.iteration_cap(25);
    assert_eq!(
        crate::goal::goal_block(&runtime, "s1", &goal).await,
        Some(crate::goal::GoalBlock::IterationCeiling)
    );
    assert!(crate::goal::GoalBlock::IterationCeiling.clearable_by_resume());
    goal.token_budget = Some(10);
    goal.tokens_used = 10;
    assert_eq!(
        crate::goal::goal_block(&runtime, "s1", &goal).await,
        Some(crate::goal::GoalBlock::Budget)
    );
    assert!(!crate::goal::GoalBlock::Budget.clearable_by_resume());
}

#[tokio::test]
async fn a_schedule_delivered_inbox_item_does_not_hold_the_goal_loop() {
    // The guard is "queued *operator* input", not "anything pending": a
    // schedule- or worker-delivered item is another driver's work, and counting
    // it let an item nothing would ever launch hold the loop forever
    // (`waiting on: pending operator input` at window 0, indefinitely).
    let (runtime, store) = test_runtime_with(true, |config| config.goal.max_iterations = 25).await;
    let goal = seed_goal(&store, "s1", GoalStatus::Active).await;
    runtime
        .sessions()
        .add_inbox_item(
            &"s1".to_string(),
            "scheduled sweep",
            Some("runtime_schedule"),
        )
        .await
        .unwrap();
    assert_eq!(crate::goal::goal_block(&runtime, "s1", &goal).await, None);

    // A steer/followup item is the operator's own next turn, and does hold it.
    runtime
        .sessions()
        .add_inbox_item(&"s1".to_string(), "actually do this first", Some("inject"))
        .await
        .unwrap();
    assert_eq!(
        crate::goal::goal_block(&runtime, "s1", &goal).await,
        Some(crate::goal::GoalBlock::PendingOperatorInput)
    );
}

#[tokio::test]
async fn a_skipped_pass_emits_goal_blocked_only_when_the_guard_changes() {
    // The event exists so a live card can explain a stalled goal without
    // polling; firing it per tick would be noise.
    let (runtime, store) = test_runtime(true).await;
    // Its own session: the emitted-guard registry is process-wide, so a
    // shared id would make this test order-dependent.
    let session = "s-block-events";
    seed_goal(&store, session, GoalStatus::Active).await;
    let mut bus = runtime.events().subscribe();
    runtime
        .sessions()
        .add_inbox_item(&session.to_string(), "hold on", Some("followup"))
        .await
        .unwrap();
    let goal = store
        .session_goal(&session.to_string())
        .await
        .unwrap()
        .unwrap();
    let block = crate::goal::goal_block(&runtime, session, &goal)
        .await
        .unwrap();

    for _ in 0..2 {
        note_pass(
            &runtime,
            session,
            Some(&goal),
            block.as_str(),
            "queued operator input is the next turn",
            Some(block),
        )
        .await;
    }
    let mut blocked = 0;
    while let Ok(message) = bus.try_recv() {
        if let shared::events::RuntimeEventPayload::GoalEvent(event) = &message.payload {
            if event.kind == "blocked" {
                blocked += 1;
                assert_eq!(event.blocked_by.as_deref(), Some(block.as_str()));
            }
        }
    }
    assert_eq!(blocked, 1, "one event per change, not per pass");
}

/// A localhost HTTP server answering OpenAI-shape chat-completions
/// requests with `body` — the verifier candidate the test runtime
/// resolves (`local`, repointed at the mock). Proper keep-alive HTTP/1.1
/// with per-connection threads: the provider's reqwest client is shared
/// between pool-construction probes and the verifier call, so a served
/// connection must stay healthy — a closed idle socket in the client's
/// pool turns the next POST into an instant "error sending request".
fn serve_one_verdict(body: String) -> std::net::TcpListener {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let accepted = listener.try_clone().unwrap();
    std::thread::spawn(move || {
        for _ in 0..8 {
            let Ok((stream, _)) = accepted.accept() else {
                break;
            };
            let body = body.clone();
            std::thread::spawn(move || {
                let Ok(mut write_half) = stream.try_clone() else {
                    return;
                };
                let _ = write_half.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                let Ok(reader) = stream.try_clone() else {
                    return;
                };
                let mut reader = BufReader::new(reader);
                loop {
                    let mut content_length = 0usize;
                    let request_ended = loop {
                        let mut line = String::new();
                        match reader.read_line(&mut line) {
                            Ok(0) => return,
                            Ok(_) => {
                                let trimmed = line.trim();
                                if trimmed.is_empty() {
                                    break true;
                                }
                                if let Some(value) =
                                    trimmed.to_ascii_lowercase().strip_prefix("content-length:")
                                {
                                    content_length = value.trim().parse().unwrap_or(0);
                                }
                            }
                            Err(_) => return,
                        }
                    };
                    if !request_ended {
                        return;
                    }
                    if content_length > 0 {
                        let mut sink = vec![0u8; content_length];
                        let _ = reader.read_exact(&mut sink);
                    }
                    // The provider client asks for a stream on every
                    // translating wire now (the non-streaming total deadline
                    // is what benchmark cells died on), so the mock answers
                    // in SSE framing the assembler can eat.
                    let response = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\
                         content-length: {}\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    if write_half.write_all(response.as_bytes()).is_err()
                        || write_half.flush().is_err()
                    {
                        return;
                    }
                }
            });
        }
    });
    listener
}

fn verdict_body(passed: bool) -> String {
    let verdict = if passed {
        r#"{"passed": true, "reason": "verified", "next_action": null}"#
    } else {
        r#"{"passed": false, "reason": "the work is not demonstrated", "next_action": "show the evidence"}"#
    };
    // SSE framing: the verifier call rides the streaming wire (stream+assemble
    // on every translating route), so the mock's body is an event stream.
    format!(
        "data: {{\"choices\":[{{\"index\":0,\"delta\":{{\"role\":\"assistant\",\"content\":{}}},\"finish_reason\":null}}]}}\n\n\
         data: {{\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\n\
         data: [DONE]\n\n",
        serde_json::to_string(verdict).unwrap()
    )
}

#[tokio::test]
async fn verifier_reject_streak_auto_pauses() {
    // The bound the failure streak cannot provide: a productive run
    // resets `consecutive_failures`, so a reject → relaunch → reject
    // loop on an unsatisfiable goal is bounded only by the verdict
    // reject counter. One rejecting verdict at threshold 1 parks the
    // goal with the reject reason — before any continuation fires.
    let listener = serve_one_verdict(verdict_body(false));
    let port = listener.local_addr().unwrap().port();
    let (runtime, store) = test_runtime_with(true, |config| {
        config.goal.reject_pause_threshold = 1;
        if let Some(local) = config.multi_agent.agents.get_mut("local") {
            local.provider.base_url = format!("http://127.0.0.1:{port}/v1");
            local.provider.max_retries = 0;
            local.provider.timeout_seconds = 30;
        }
    })
    .await;
    let _keep_listener_alive = listener;
    let mut seeded = seed_goal(&store, "s1", GoalStatus::Active).await;
    seeded.token_budget = None;
    store.save_session_goal(&seeded).await.unwrap();
    store
        .record_agent_run(run_row("s1", "r1", "completed", 400))
        .await
        .unwrap();

    // A transient verifier outage infra-fails a pass without recording a
    // verdict — the fail-open contract — so retry the drain until the
    // verdict lands rather than racing this environment's loopback.
    let goal = drain_until(&runtime, &store, "s1", |goal| {
        goal.consecutive_verdict_rejects >= 1
    })
    .await;
    assert_eq!(goal.consecutive_verdict_rejects, 1, "{goal:?}");
    assert_eq!(goal.status, GoalStatus::Paused, "{goal:?}");
    assert_eq!(goal.paused_reason, Some(GoalParkReason::RejectStreak));
    assert!(
        goal.paused_detail
            .as_deref()
            .is_some_and(|detail| detail.contains("verifier rejects")),
        "{goal:?}"
    );
}

/// A goal-channel run that called `tool` on its way to a completion claim —
/// the record shape the reject accounting reads for "this cycle landed
/// work". `run_row` carries no steps, so it stands in for an evidence-only
/// turn.
fn run_row_with_tool(session_id: &str, run_id: &str, tool: &str) -> AgentRunRecord {
    let mut row = run_row(session_id, run_id, "completed", 400);
    row.steps.push(memory::AgentRunStepRecord {
        iteration: 1,
        llm_content: String::new(),
        llm_reasoning: None,
        finish_reason: Some("tool_calls".to_string()),
        tool_calls: vec![shared::types::ToolCall {
            id: "call-1".to_string(),
            name: tool.to_string(),
            arguments: serde_json::json!({}),
        }],
        tool_results: Vec::new(),
        started_at: chrono::Utc::now(),
        finished_at: Some(chrono::Utc::now()),
        prompt_tokens: 0,
        completion_tokens: 0,
        total_tokens: 0,
        reasoning_tokens: None,
        reasoning_tokens_estimate: None,
        usage_source: "provider_reported".to_string(),
        provider_attempts: None,
        stream_open_ms: None,
        first_token_ms: None,
        stream_decode_ms: None,
        reasoning_decode_ms: None,
        content_decode_ms: None,
    });
    row
}

#[test]
fn landing_tools_separate_work_from_evidence_gathering() {
    // The reject accounting asks one question of a run record — did this
    // cycle change anything — and it can only read tool names.
    let written = run_row_with_tool("s1", "r1", "write");
    assert!(landed_work_in(&written.steps));
    let edited = run_row_with_tool("s1", "r2", "edit");
    assert!(landed_work_in(&edited.steps));
    // Reads, greps, and shell commands are the evidence-turn shape: a
    // `sed -i` and a `git status` are the same tool name.
    for tool in ["read", "grep", "glob", "process_exec", "todo"] {
        let evidence = run_row_with_tool("s1", "r3", tool);
        assert!(!landed_work_in(&evidence.steps), "{tool} landed no work");
    }
    assert!(!landed_work_in(
        &run_row("s1", "r4", "completed", 100).steps
    ));
}

#[tokio::test]
async fn verifier_reject_after_landed_work_restarts_the_streak() {
    // The parked-at-three complaint: a goal with several must-haves is
    // rejected once per must-have as each lands, and every one of those
    // cycles changed files. Those are requirements, not a stall — the
    // streak restarts at 1 instead of parking the loop.
    let listener = serve_one_verdict(verdict_body(false));
    let port = listener.local_addr().unwrap().port();
    let (runtime, store) = test_runtime_with(true, |config| {
        config.goal.reject_pause_threshold = 3;
        if let Some(local) = config.multi_agent.agents.get_mut("local") {
            local.provider.base_url = format!("http://127.0.0.1:{port}/v1");
            local.provider.max_retries = 0;
            local.provider.timeout_seconds = 30;
        }
    })
    .await;
    let _keep_listener_alive = listener;
    let mut seeded = seed_goal(&store, "s1", GoalStatus::Active).await;
    seeded.token_budget = None;
    seeded.consecutive_verdict_rejects = 2;
    store.save_session_goal(&seeded).await.unwrap();
    store
        .record_agent_run(run_row_with_tool("s1", "r1", "edit"))
        .await
        .unwrap();

    let goal = drain_until(&runtime, &store, "s1", |goal| {
        goal.consecutive_verdict_rejects == 1
    })
    .await;
    assert_eq!(goal.consecutive_verdict_rejects, 1, "{goal:?}");
    assert_ne!(
        goal.status,
        GoalStatus::Paused,
        "a cycle that landed work must not park the goal: {goal:?}"
    );
    assert_ne!(goal.paused_reason, Some(GoalParkReason::RejectStreak));
}

#[tokio::test]
async fn verifier_whipsaw_needs_a_stalled_cycle_to_park() {
    // Two rejects with nothing in common read as whipsaw only when neither
    // cycle landed work. A reject that names the next unmet requirement
    // after an edit is disjoint from the one before it by construction.
    let listener = serve_one_verdict(verdict_body(false));
    let port = listener.local_addr().unwrap().port();
    let (runtime, store) = test_runtime_with(true, |config| {
        // Far above the streak, so only the whipsaw guard can park here.
        config.goal.reject_pause_threshold = 50;
        if let Some(local) = config.multi_agent.agents.get_mut("local") {
            local.provider.base_url = format!("http://127.0.0.1:{port}/v1");
            local.provider.max_retries = 0;
            local.provider.timeout_seconds = 30;
        }
    })
    .await;
    let _keep_listener_alive = listener;
    let mut seeded = seed_goal(&store, "s1", GoalStatus::Active).await;
    seeded.token_budget = None;
    store.save_session_goal(&seeded).await.unwrap();
    // The prior verdict, about an unrelated subject.
    crate::goal::record_verification(
        &runtime,
        "s1",
        &mut seeded,
        None,
        GoalVerificationSource::Verifier,
        &shared::goal::GoalVerificationVerdict {
            passed: false,
            reason: "digest never explicitly identifies a missing todo".to_string(),
            next_action: Some("identify the missing todo".to_string()),
        },
    )
    .await
    .unwrap();
    store
        .record_agent_run(run_row_with_tool("s1", "r1", "write"))
        .await
        .unwrap();

    let goal = drain_until(&runtime, &store, "s1", |goal| {
        goal.consecutive_verdict_rejects >= 1
    })
    .await;
    assert_ne!(
        goal.status,
        GoalStatus::Paused,
        "the cycle landed work, so this is progress, not whipsaw: {goal:?}"
    );
}

#[tokio::test]
async fn reject_pause_threshold_zero_disables_the_park() {
    // `0` is the documented off switch, matching the window-cycle park:
    // the iteration cap and the token budget stay the hard fronts.
    let listener = serve_one_verdict(verdict_body(false));
    let port = listener.local_addr().unwrap().port();
    let (runtime, store) = test_runtime_with(true, |config| {
        config.goal.reject_pause_threshold = 0;
        if let Some(local) = config.multi_agent.agents.get_mut("local") {
            local.provider.base_url = format!("http://127.0.0.1:{port}/v1");
            local.provider.max_retries = 0;
            local.provider.timeout_seconds = 30;
        }
    })
    .await;
    let _keep_listener_alive = listener;
    let mut seeded = seed_goal(&store, "s1", GoalStatus::Active).await;
    seeded.token_budget = None;
    seeded.consecutive_verdict_rejects = 9;
    store.save_session_goal(&seeded).await.unwrap();
    store
        .record_agent_run(run_row("s1", "r1", "completed", 400))
        .await
        .unwrap();

    let goal = drain_until(&runtime, &store, "s1", |goal| {
        goal.consecutive_verdict_rejects >= 10
    })
    .await;
    assert!(goal.consecutive_verdict_rejects >= 10, "{goal:?}");
    assert_ne!(
        goal.status,
        GoalStatus::Paused,
        "a disabled guard never parks: {goal:?}"
    );
}

#[tokio::test]
async fn verifier_pass_clears_the_reject_streak() {
    // A pass must zero the streak — rejects below the threshold are a
    // nudge, not a permanent record; a goal that eventually verifies is
    // not one rejection away from parking again.
    let listener = serve_one_verdict(verdict_body(true));
    let port = listener.local_addr().unwrap().port();
    let (runtime, store) = test_runtime_with(true, |config| {
        config.goal.reject_pause_threshold = 3;
        if let Some(local) = config.multi_agent.agents.get_mut("local") {
            local.provider.base_url = format!("http://127.0.0.1:{port}/v1");
            local.provider.max_retries = 0;
            local.provider.timeout_seconds = 30;
        }
    })
    .await;
    let _keep_listener_alive = listener;
    let mut seeded = seed_goal(&store, "s1", GoalStatus::Active).await;
    seeded.token_budget = None;
    seeded.consecutive_verdict_rejects = 2;
    store.save_session_goal(&seeded).await.unwrap();
    store
        .record_agent_run(run_row("s1", "r1", "completed", 400))
        .await
        .unwrap();

    let goal = drain_until(&runtime, &store, "s1", |goal| {
        goal.status == GoalStatus::Complete
    })
    .await;
    assert_eq!(goal.status, GoalStatus::Complete, "{goal:?}");
    assert_eq!(
        goal.consecutive_verdict_rejects, 0,
        "the pass clears the streak"
    );
}

/// Fire one sweep, then poll for the detached continuation's run row
/// (the launch is spawned, so the sweep returns before the turn
/// records). Skips the seeded history row and in-flight rows so only a
/// terminal turn matches; the poll never re-fires the drain.
async fn continuation_row_for(
    runtime: &crate::OxAgentRuntime,
    store: &memory::Store,
    session_id: &str,
) -> Option<AgentRunRecord> {
    let session = session_id.to_string();
    drain_once(runtime).await.unwrap();
    for _ in 0..50 {
        let rows = store.list_agent_runs(&session, 10, false).await.unwrap();
        if let Some(row) = rows
            .iter()
            .find(|row| row.run_id != "r1" && row.status != "running")
        {
            return Some(row.clone());
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    None
}

/// Drain until `predicate` holds on the session's goal row (or a bounded
/// retry budget is spent, returning the last row). Verification passes
/// are the only completion path here, so the predicate converges once
/// the mock's verdict is recorded.
async fn drain_until(
    runtime: &crate::OxAgentRuntime,
    store: &memory::Store,
    session_id: &str,
    mut predicate: impl FnMut(&SessionGoal) -> bool,
) -> SessionGoal {
    let session = session_id.to_string();
    for _ in 0..10 {
        drain_once(runtime).await.unwrap();
        let goal = store
            .session_goal(&session)
            .await
            .unwrap()
            .expect("seeded goal row");
        if predicate(&goal) {
            return goal;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    store
        .session_goal(&session)
        .await
        .unwrap()
        .expect("seeded goal row")
}

async fn admitted_tools(runtime: &crate::OxAgentRuntime, session_id: &str) -> Vec<String> {
    runtime
        .sessions()
        .metadata(&session_id.to_string())
        .await
        .and_then(|meta| shared::types::domain_tools_admission(&meta))
        .unwrap_or_default()
}

#[tokio::test]
async fn set_goal_leaves_the_domain_admission_alone() {
    let (runtime, store) = test_runtime(false).await;
    store
        .create_session("s".to_string(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    // `todo` rides every default wire, so the goal stamps no admission of
    // its own — and the operator's pre-existing admissions are none of
    // the goal's business, at set, complete, or clear.
    runtime
        .sessions()
        .update_metadata(&"s".to_string(), |meta| {
            shared::types::apply_domain_tools_admission(meta, &["canvas".to_string()]);
        })
        .await
        .unwrap();
    crate::goal::set_goal(&runtime, "s", "ship it", None)
        .await
        .unwrap();
    assert_eq!(
        admitted_tools(&runtime, "s").await,
        vec!["canvas".to_string()]
    );
    crate::goal::complete_from_operator(&runtime, "s", None)
        .await
        .unwrap();
    assert_eq!(
        admitted_tools(&runtime, "s").await,
        vec!["canvas".to_string()]
    );
    crate::goal::clear_goal(&runtime, "s").await.unwrap();
    assert_eq!(
        admitted_tools(&runtime, "s").await,
        vec!["canvas".to_string()]
    );
}

#[tokio::test]
async fn chat_run_terminal_emits_the_event_the_title_watcher_waits_on() {
    let (runtime, _store) = test_runtime(false).await;
    let mut events = runtime.events().subscribe();
    emit_chat_run_terminal(&runtime, "s", "run-1", "completed", None, 1_500);
    // The hub may carry unrelated events; wait for OUR run's terminal
    // with a bounded timeout so a missing emission fails fast.
    let event = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let event = events.recv().await.expect("hub live");
            if event.run_id.as_deref() == Some("run-1") {
                return event;
            }
        }
    })
    .await
    .expect("RunTerminal emitted");
    assert_eq!(event.session_id.as_deref(), Some("s"));
    let shared::events::RuntimeEventPayload::RunTerminal(terminal) = &event.payload else {
        panic!("expected a RunTerminal payload");
    };
    assert_eq!(terminal.kind, "chat");
    assert_eq!(terminal.status, "completed");
    assert_eq!(terminal.duration_ms, 1_500);
}
