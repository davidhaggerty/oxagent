use super::*;
use crate::RuntimeBuilder;
use shared::types::{objective_is_locked, session_objective, Message, MessageRole};
use std::sync::Arc;

/// Dispatch a slash command and return its reply, panicking on anything but
/// a handled response. Every test here matches on that one arm.
async fn dispatch_handled(runtime: &OxAgentRuntime, session_id: &str, command: &str) -> String {
    match dispatch_slash_command(runtime, session_id, command, &[])
        .await
        .unwrap()
    {
        SlashDispatch::Handled { response, .. } => response,
        other => panic!("expected handled, got {other:?}"),
    }
}

/// Dispatch a slash command and return its reply plus the voice the host is
/// told to give it in the transcript.
async fn dispatch_with_receipt(
    runtime: &OxAgentRuntime,
    session_id: &str,
    command: &str,
    attachments: &[shared::types::MessageAttachment],
) -> (String, SlashReceipt) {
    match dispatch_slash_command(runtime, session_id, command, attachments)
        .await
        .unwrap()
    {
        SlashDispatch::Handled { response, receipt } => (response, receipt),
        other => panic!("expected handled, got {other:?}"),
    }
}

async fn test_runtime_with_workspace() -> (OxAgentRuntime, Arc<memory::Store>, tempfile::TempDir) {
    let workspace = tempfile::tempdir().unwrap();
    let mut config = config::Config::default();
    config.agent.workspace = workspace.path().to_path_buf();
    config.agent.memory_path = std::path::PathBuf::from("memory.db");
    // Deterministic compaction (no LLM call) so `/compact` is testable.
    config.agent.loop_config.compaction_strategy = config::CompactionStrategy::Preview;
    let store = Arc::new(memory::Store::from(
        memory::Memory::load_persistent(workspace.path().join("memory.db"))
            .await
            .unwrap(),
    ));
    let runtime = RuntimeBuilder::from_config_and_store(config, store.clone())
        .build()
        .await
        .unwrap();
    (runtime, store, workspace)
}

async fn test_runtime() -> (OxAgentRuntime, Arc<memory::Store>) {
    let (runtime, store, _workspace) = test_runtime_with_workspace().await;
    (runtime, store)
}

/// A runtime with `[consult] enabled` — the `/consult` slash is gated on the
/// opt-in switch (off by default), so these tests arm it explicitly.
async fn test_runtime_with_consult_enabled() -> (OxAgentRuntime, Arc<memory::Store>) {
    let workspace = tempfile::tempdir().unwrap();
    let mut config = config::Config::default();
    config.agent.workspace = workspace.path().to_path_buf();
    config.agent.memory_path = std::path::PathBuf::from("memory.db");
    config.consult.enabled = true;
    let store = Arc::new(memory::Store::from(
        memory::Memory::load_persistent(workspace.path().join("memory.db"))
            .await
            .unwrap(),
    ));
    let runtime = RuntimeBuilder::from_config_and_store(config, store.clone())
        .build()
        .await
        .unwrap();
    (runtime, store)
}

#[tokio::test]
async fn non_command_falls_through_unchanged() {
    let (runtime, _) = test_runtime().await;
    assert!(matches!(
        dispatch_slash_command(&runtime, "s1", "hello there", &[])
            .await
            .unwrap(),
        SlashDispatch::NotACommand
    ));
}

#[tokio::test]
async fn goal_sets_locks_and_reads_back() {
    let (runtime, _) = test_runtime().await;
    let response = dispatch_handled(&runtime, "s1", "/goal ship the benchmark").await;
    assert!(
        response.contains("Goal set: ship the benchmark"),
        "{response}"
    );
    assert!(
        response.contains("starts now"),
        "the fresh-set ack must say the loop is autonomous and starting: {response}"
    );
    let meta = runtime
        .sessions()
        .metadata(&"s1".to_string())
        .await
        .unwrap();
    assert_eq!(
        session_objective(&meta).as_deref(),
        Some("ship the benchmark"),
        "the objective must be persisted"
    );
    assert!(
        objective_is_locked(&meta),
        "an operator /goal must be locked"
    );
    // Bare `/goal` prints the full status read: objective, status, budget.
    let response = dispatch_handled(&runtime, "s1", "/goal").await;
    assert!(response.contains("Goal: ship the benchmark"), "{response}");
    assert!(
        response.contains("Status: active"),
        "a freshly set goal is active: {response}"
    );
    assert!(
        response.contains("unbounded"),
        "a goal set without a default budget is unbounded: {response}"
    );
}

/// A deictic objective ("this plan is missing a todo") gets its referent
/// pinned at set time — the last assistant message — so the completion
/// verifier grades the real plan, not the literal reading. Clearing the goal
/// drops the context with it.
#[tokio::test]
async fn goal_set_pins_the_originating_context_for_deictic_objectives() {
    let (runtime, store) = test_runtime().await;
    store
        .create_session("s1".to_string(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    store
        .append_message(
            &"s1".to_string(),
            memory::Message::assistant("## Plan: audit the app\n1. sweep the crashes"),
        )
        .await;
    dispatch_slash_command(&runtime, "s1", "/goal this plan is missing a todo", &[])
        .await
        .unwrap();
    let meta = runtime
        .sessions()
        .metadata(&"s1".to_string())
        .await
        .unwrap();
    let context = shared::types::session_goal_context(&meta).expect("context pinned at set time");
    assert!(
        context.contains("audit the app"),
        "the referent is the last assistant message: {context}"
    );
    dispatch_slash_command(&runtime, "s1", "/goal clear", &[])
        .await
        .unwrap();
    let meta = runtime
        .sessions()
        .metadata(&"s1".to_string())
        .await
        .unwrap();
    assert!(
        shared::types::session_goal_context(&meta).is_none(),
        "clearing the goal drops its originating context"
    );
}

#[tokio::test]
async fn goal_clear_unpins_and_unlocks() {
    let (runtime, _) = test_runtime().await;
    dispatch_slash_command(&runtime, "s1", "/goal ship the benchmark", &[])
        .await
        .unwrap();
    let response = dispatch_handled(&runtime, "s1", "/goal clear").await;
    assert!(response.contains("Goal cleared"), "{response}");
    let meta = runtime
        .sessions()
        .metadata(&"s1".to_string())
        .await
        .unwrap();
    assert!(
        session_objective(&meta).is_none(),
        "`/goal clear` must remove the objective"
    );
    assert!(
        !objective_is_locked(&meta),
        "`/goal clear` must remove the pin"
    );
    // Bare `/goal` is back to the empty state.
    let response = dispatch_handled(&runtime, "s1", "/goal").await;
    assert!(response.contains("No goal is set"), "{response}");
}

#[tokio::test]
async fn goal_clear_on_a_fresh_session_is_a_noop() {
    let (runtime, _) = test_runtime().await;
    let response = dispatch_handled(&runtime, "s1", "/goal clear").await;
    assert!(response.contains("nothing to clear"), "{response}");
}

#[tokio::test]
async fn goal_pause_and_resume_drive_the_lifecycle() {
    let (runtime, _) = test_runtime().await;
    dispatch_slash_command(&runtime, "s1", "/goal ship the benchmark", &[])
        .await
        .unwrap();

    let paused = dispatch_slash_command(&runtime, "s1", "/goal pause", &[])
        .await
        .unwrap();
    match paused {
        SlashDispatch::Handled { response, .. } => {
            assert!(response.contains("Goal paused"), "{response}");
        }
        other => panic!("expected handled, got {other:?}"),
    }
    let goal = crate::goal::get_or_seed_goal(&runtime, "s1")
        .await
        .unwrap()
        .expect("goal row exists");
    assert_eq!(goal.status, shared::goal::GoalStatus::Paused);

    let resumed = dispatch_slash_command(&runtime, "s1", "/goal resume", &[])
        .await
        .unwrap();
    match resumed {
        SlashDispatch::Handled { response, .. } => {
            assert!(response.contains("Goal resumed"), "{response}");
        }
        other => panic!("expected handled, got {other:?}"),
    }
    let goal = crate::goal::get_or_seed_goal(&runtime, "s1")
        .await
        .unwrap()
        .expect("goal row exists");
    assert_eq!(goal.status, shared::goal::GoalStatus::Active);
}

#[tokio::test]
async fn goal_replace_resets_usage_and_iteration() {
    let (runtime, _) = test_runtime().await;
    dispatch_slash_command(&runtime, "s1", "/goal first objective", &[])
        .await
        .unwrap();
    // Simulate a consumed goal: usage + iteration on the row.
    let mut goal = crate::goal::get_or_seed_goal(&runtime, "s1")
        .await
        .unwrap()
        .expect("goal row exists");
    goal.tokens_used = 5_000;
    goal.iteration = 4;
    runtime.store().save_session_goal(&goal).await.unwrap();

    let response = dispatch_handled(&runtime, "s1", "/goal replace second objective").await;
    assert!(
        response.contains("Goal set: second objective"),
        "{response}"
    );
    let goal = crate::goal::get_or_seed_goal(&runtime, "s1")
        .await
        .unwrap()
        .expect("goal row exists");
    assert_eq!(goal.objective, "second objective");
    assert_eq!(goal.tokens_used, 0, "a replaced goal resets usage");
    assert_eq!(goal.iteration, 0, "a replaced goal resets iteration");
    assert_eq!(goal.status, shared::goal::GoalStatus::Active);

    // The metadata mirror tracks the new objective.
    let meta = runtime
        .sessions()
        .metadata(&"s1".to_string())
        .await
        .unwrap();
    assert_eq!(
        session_objective(&meta).as_deref(),
        Some("second objective")
    );
}

/// G5: an identical `/goal <same text>` re-send on an
/// active goal must be an idempotent no-op — replace semantics (usage reset,
/// verification restart) fired on every re-send, throwing away the loop's
/// progress on an operator double-send. `replace` stays the explicit reset.
#[tokio::test]
async fn goal_identical_resend_is_an_idempotent_noop() {
    let (runtime, _) = test_runtime().await;
    dispatch_slash_command(&runtime, "s1", "/goal ship the benchmark", &[])
        .await
        .unwrap();
    // Simulate a worked goal: usage + iteration on the row.
    let mut goal = crate::goal::get_or_seed_goal(&runtime, "s1")
        .await
        .unwrap()
        .expect("goal row exists");
    goal.tokens_used = 5_000;
    goal.iteration = 4;
    runtime.store().save_session_goal(&goal).await.unwrap();

    let response = dispatch_handled(&runtime, "s1", "/goal ship the benchmark").await;
    assert!(
        response.contains("already armed"),
        "the identical re-send must ack as already armed, got: {response}"
    );
    assert!(
        response.contains("iteration 4"),
        "the ack must report the preserved iteration, got: {response}"
    );
    let goal = crate::goal::get_or_seed_goal(&runtime, "s1")
        .await
        .unwrap()
        .expect("goal row exists");
    assert_eq!(
        goal.tokens_used, 5_000,
        "an identical re-send preserves usage"
    );
    assert_eq!(
        goal.iteration, 4,
        "an identical re-send preserves iteration"
    );
    assert_eq!(goal.status, shared::goal::GoalStatus::Active);
}

#[tokio::test]
async fn goal_read_reports_an_unlocked_row_without_implying_a_seeder() {
    let (runtime, _) = test_runtime().await;
    // Create the session, then write an unlocked objective row directly —
    // both writers (`/goal`, PATCH) lock, so only a direct metadata write
    // can produce this state.
    dispatch_slash_command(&runtime, "s1", "/goal", &[])
        .await
        .unwrap();
    runtime
        .sessions()
        .update_metadata(&"s1".to_string(), |meta| {
            shared::types::apply_objective(meta, Some("a directly written row"));
        })
        .await
        .unwrap();
    let response = dispatch_handled(&runtime, "s1", "/goal").await;
    assert!(
        response.contains("Current goal: a directly written row"),
        "{response}"
    );
    assert!(
        response.contains("Unpinned (legacy)"),
        "an unlocked goal must be reported as unpinned: {response}"
    );
}

#[tokio::test]
async fn status_compacts_a_multiline_goal_to_one_line() {
    let (runtime, _) = test_runtime().await;
    dispatch_slash_command(
        &runtime,
        "s1",
        "/goal ship the parser rewrite\nkeep the API stable\nadd fuzz coverage",
        &[],
    )
    .await
    .unwrap();
    let response = dispatch_handled(&runtime, "s1", "/status").await;
    assert!(
        response.contains("Goal: ship the parser rewrite (+2 more lines)"),
        "{response}"
    );
}

fn text_attachment(path: &str) -> shared::types::MessageAttachment {
    shared::types::MessageAttachment {
        kind: shared::types::AttachmentKind::Text,
        name: path.rsplit('/').next().unwrap_or(path).to_string(),
        path: path.to_string(),
        mime_type: None,
        text_excerpt: None,
    }
}

#[tokio::test]
async fn goal_set_reply_is_silent_in_the_transcript() {
    let (runtime, _) = test_runtime().await;
    let (response, receipt) = dispatch_with_receipt(&runtime, "s1", "/goal ship it", &[]).await;
    // The operator's own command line plus the loop's iteration mark are the
    // acknowledgment, so the host is told to record no reply row.
    assert_eq!(receipt, SlashReceipt::Silent);
    // The text still answers the CLI print and the REST body.
    assert!(response.starts_with("Goal set: ship it"), "{response}");
}

#[tokio::test]
async fn goal_replace_reply_is_silent() {
    let (runtime, _) = test_runtime().await;
    dispatch_handled(&runtime, "s1", "/goal first objective").await;
    let (_, receipt) = dispatch_with_receipt(&runtime, "s1", "/goal replace second", &[]).await;
    assert_eq!(receipt, SlashReceipt::Silent);
}

#[tokio::test]
async fn goal_document_only_set_reply_is_silent() {
    let (runtime, _, workspace) = test_runtime_with_workspace().await;
    std::fs::create_dir_all(workspace.path().join("docs")).unwrap();
    std::fs::write(workspace.path().join("docs").join("plan.md"), "# Plan").unwrap();
    let (_, receipt) = dispatch_with_receipt(
        &runtime,
        "s1",
        "/goal",
        std::slice::from_ref(&text_attachment("docs/plan.md")),
    )
    .await;
    // Decided off the attachments too — the reason the disposition rides on the
    // dispatch instead of being re-derived from the command text.
    assert_eq!(receipt, SlashReceipt::Silent);
}

#[tokio::test]
async fn goal_lifecycle_verbs_answer_as_chat() {
    let (runtime, _) = test_runtime().await;
    dispatch_handled(&runtime, "s1", "/goal ship the benchmark").await;
    for command in [
        "/goal",
        "/goal pause",
        "/goal resume",
        "/goal verify",
        "/goal complete",
        "/goal clear",
    ] {
        let (_, receipt) = dispatch_with_receipt(&runtime, "s1", command, &[]).await;
        assert_eq!(receipt, SlashReceipt::Chat, "{command} answers as chat");
    }
}

#[tokio::test]
async fn compact_receipt_is_recorded_by_the_command() {
    let (runtime, _) = test_runtime().await;
    runtime
        .sessions()
        .append_message(&"s1".to_string(), Message::user("hello"))
        .await;
    let (response, receipt) = dispatch_with_receipt(&runtime, "s1", "/compact", &[]).await;
    // `compact_session` writes the receipt row itself, so the host adds none.
    assert_eq!(receipt, SlashReceipt::Recorded);
    assert!(!response.is_empty(), "the receipt text reaches the client");
}

#[tokio::test]
async fn goal_folds_a_text_attachment_in_as_the_goal_document() {
    // The @-mention → /goal flow: an attached md becomes the objective's
    // substance, pinned + locked like any operator goal.
    let (runtime, _, workspace) = test_runtime_with_workspace().await;
    std::fs::create_dir_all(workspace.path().join("docs")).unwrap();
    std::fs::write(
        workspace.path().join("docs").join("plan.md"),
        "# Ship the parser rewrite\n- keep the API stable",
    )
    .unwrap();

    match dispatch_slash_command(
        &runtime,
        "s1",
        "/goal",
        std::slice::from_ref(&text_attachment("docs/plan.md")),
    )
    .await
    .unwrap()
    {
        SlashDispatch::Handled { response, .. } => {
            assert!(
                response.contains("Goal set from @docs/plan.md"),
                "{response}"
            );
        }
        other => panic!("expected handled, got {other:?}"),
    }
    let meta = runtime
        .sessions()
        .metadata(&"s1".to_string())
        .await
        .unwrap();
    let objective = session_objective(&meta).expect("objective pinned");
    assert!(
        objective.contains("Goal document @docs/plan.md"),
        "{objective}"
    );
    assert!(objective.contains("Ship the parser rewrite"), "{objective}");
    assert!(objective_is_locked(&meta));
}

#[tokio::test]
async fn goal_combines_args_with_attached_goal_documents() {
    let (runtime, _, workspace) = test_runtime_with_workspace().await;
    std::fs::create_dir_all(workspace.path().join("docs")).unwrap();
    std::fs::write(
        workspace.path().join("docs").join("spec.md"),
        "the spec body",
    )
    .unwrap();

    match dispatch_slash_command(
        &runtime,
        "s1",
        "/goal land it this week",
        std::slice::from_ref(&text_attachment("docs/spec.md")),
    )
    .await
    .unwrap()
    {
        SlashDispatch::Handled { response, .. } => {
            assert!(
                response.contains("Goal set: land it this week (goal document(s): @docs/spec.md)"),
                "{response}"
            );
        }
        other => panic!("expected handled, got {other:?}"),
    }
    let meta = runtime
        .sessions()
        .metadata(&"s1".to_string())
        .await
        .unwrap();
    let objective = session_objective(&meta).expect("objective pinned");
    assert!(objective.starts_with("land it this week"), "{objective}");
    assert!(objective.contains("the spec body"), "{objective}");
}

#[tokio::test]
async fn goal_ignores_non_text_attachments() {
    // An image attachment must not turn bare `/goal` into a pin — the
    // document bridge is for text files only.
    let (runtime, _) = test_runtime().await;
    let image = shared::types::MessageAttachment {
        kind: shared::types::AttachmentKind::Image,
        name: "shot.png".to_string(),
        path: ".oxagent/uploads/shot.png".to_string(),
        mime_type: Some("image/png".to_string()),
        text_excerpt: None,
    };
    match dispatch_slash_command(&runtime, "s1", "/goal", std::slice::from_ref(&image))
        .await
        .unwrap()
    {
        SlashDispatch::Handled { response, .. } => {
            assert!(response.contains("No goal is set"), "{response}");
        }
        other => panic!("expected handled, got {other:?}"),
    }
}

#[tokio::test]
async fn plan_toggles_and_reads_explicit_args() {
    let (runtime, _) = test_runtime().await;
    // Bare /plan toggles off → on.
    let response = dispatch_handled(&runtime, "s1", "/plan").await;
    assert!(response.contains("Plan mode enabled"), "{response}");
    assert!(
        {
            let meta = runtime
                .sessions()
                .metadata(&"s1".to_string())
                .await
                .unwrap();
            plan_mode_override(&meta).unwrap_or(false)
        },
        "plan mode must be on after the toggle"
    );
    // Explicit off wins regardless of state.
    let response = dispatch_handled(&runtime, "s1", "/plan off").await;
    assert!(response.contains("Plan mode disabled"), "{response}");
}

/// The text of a `/plan <text>` send is an operator request, not a mode
/// argument: plan mode must turn ON and the text must forward as the message,
/// so the research runs read-only and ends at the approval gate — plan mode's
/// design.
#[tokio::test]
async fn plan_with_text_forwards_the_research_under_plan_mode() {
    let (runtime, _) = test_runtime().await;
    match dispatch_slash_command(&runtime, "s1", "/plan research the release gaps", &[])
        .await
        .unwrap()
    {
        SlashDispatch::Forward {
            message,
            channel,
            operator_message,
        } => {
            assert_eq!(message, "research the release gaps");
            assert_eq!(
                channel, None,
                "the operator's own request is not a harness turn"
            );
            assert_eq!(
                operator_message, None,
                "the forwarded text is already the operator's own row"
            );
        }
        other => panic!("expected forward, got {other:?}"),
    }
    let meta = runtime
        .sessions()
        .metadata(&"s1".to_string())
        .await
        .unwrap();
    assert!(
        plan_mode_override(&meta).unwrap_or(false),
        "a text /plan must turn plan mode on for the forwarded research turn"
    );
}

#[tokio::test]
async fn clear_empties_the_transcript_but_keeps_goal() {
    let (runtime, store) = test_runtime().await;
    let session_id = "s1".to_string();
    store
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    dispatch_slash_command(&runtime, &session_id, "/goal keep me", &[])
        .await
        .unwrap();
    for i in 0..3 {
        store
            .append_message(
                &session_id,
                Message {
                    reasoning_ms: None,
                    id: None,
                    role: MessageRole::User,
                    content: format!("message-{i}"),
                    timestamp: chrono::Utc::now(),
                    tool_calls: None,
                    tool_results: None,
                    attachments: Vec::new(),
                    tool_call_id: None,
                    reasoning_content: None,
                    model: None,
                    held: false,
                    origin: None,
                },
            )
            .await;
    }
    let response = dispatch_handled(&runtime, &session_id, "/clear").await;
    assert!(response.contains("Cleared 3 messages"), "{response}");
    assert_eq!(
        store.history_length(&session_id).await,
        0,
        "transcript must be empty"
    );
    let meta = store.get_session_metadata(&session_id).await.unwrap();
    assert_eq!(session_objective(&meta).as_deref(), Some("keep me"));
}

#[tokio::test]
async fn status_reports_context_without_an_llm_call() {
    let (runtime, _) = test_runtime().await;
    let response = dispatch_handled(&runtime, "s1", "/status").await;
    assert!(response.contains("Session status"), "{response}");
    assert!(response.contains("tokens"), "{response}");
    // Compaction analytics line: zero records render an empty
    // (but present) section.
    assert!(response.contains("Recent compactions (0):"), "{response}");
}

#[tokio::test]
async fn status_lists_recent_compaction_reasons() {
    let (runtime, store) = test_runtime().await;
    let session_id = "s1".to_string();
    store
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    // A manual compaction records an `operator` audit row; the status
    // output must surface it with the reason classification.
    let response = dispatch_handled(&runtime, "s1", "/compact").await;
    assert!(response.contains("Compacted"), "{response}");
    let response = dispatch_handled(&runtime, "s1", "/status").await;
    assert!(response.contains("Recent compactions (1):"), "{response}");
    assert!(
        response.contains("operator: 0 -> "),
        "the operator reason must be classified: {response}"
    );
}

#[tokio::test]
async fn compact_records_checkpoint_and_reports_before_after() {
    let (runtime, store) = test_runtime().await;
    let session_id = "s1".to_string();
    store
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    for i in 0..25 {
        store
            .append_message(
                &session_id,
                Message {
                    reasoning_ms: None,
                    id: None,
                    role: MessageRole::User,
                    content: format!("seed message {i} for the compaction test"),
                    timestamp: chrono::Utc::now(),
                    tool_calls: None,
                    tool_results: None,
                    attachments: Vec::new(),
                    tool_call_id: None,
                    reasoning_content: None,
                    model: None,
                    held: false,
                    origin: None,
                },
            )
            .await;
    }
    let response = dispatch_handled(&runtime, &session_id, "/compact").await;
    assert!(response.contains("Compacted:"), "{response}");
    assert!(response.contains("preview digest"), "{response}");
    let checkpoint = store
        .latest_context_checkpoint(&session_id)
        .await
        .unwrap()
        .expect("the compact must record a checkpoint");
    assert_eq!(checkpoint.source_message_count, 25);
}

/// A session id is unique only within the memory DB that owns it, so two
/// runtimes in one process (a test per runtime, an in-process benchmark cell)
/// can each hold a session called `s1`. The slot registry therefore belongs to
/// the RUNTIME, not the process: a compaction in flight in one must never
/// refuse a same-named session in another.
#[tokio::test]
async fn compaction_slots_are_scoped_to_the_runtime_not_the_process() {
    let (first, _first_store) = test_runtime().await;
    let (second, _second_store) = test_runtime().await;

    let _held = acquire_compaction_slot(&first, "s1").expect("the first runtime claims s1");

    assert!(compaction_in_flight(&first, "s1"));
    assert!(
        !compaction_in_flight(&second, "s1"),
        "the second runtime's same-named session must not read the first's claim"
    );
    assert!(
        acquire_compaction_slot(&second, "s1").is_ok(),
        "a same-named session in another runtime must still be able to compact"
    );
    // Within one runtime the claim is still per SESSION: a neighbour is free.
    assert!(!compaction_in_flight(&first, "s2"));
    assert!(acquire_compaction_slot(&first, "s2").is_ok());
}

/// The stale-donut bug: `/compact` (the slash command the operator types in
/// the composer) pins a checkpoint that the NEXT run honors — but the Context
/// window's breakdown comes from `inspect_context`, a SEPARATE estimate path.
/// If that path ignored the pinned checkpoint it would keep reporting the
/// pre-compact total, so the donut stayed at 504k/1M while the live meter
/// (fed by the run's own `context_pressure`) showed the real post-compact
/// number. The two surfaces must agree the moment compaction lands.
#[tokio::test]
async fn context_inspection_reflects_the_pinned_compaction() {
    let (runtime, store) = test_runtime().await;
    let session_id = "s1".to_string();
    store
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    // Enough fat history that the pre-compact total is unmistakably larger
    // than anything the retained window could account for.
    for i in 0..40 {
        store
            .append_message(
                &session_id,
                Message {
                    reasoning_ms: None,
                    id: None,
                    role: MessageRole::User,
                    content: format!(
                        "seed message {i} carrying a deliberately fat body so the \
                         pre-compaction estimate is unambiguously large \
                         ....................."
                    ),
                    timestamp: chrono::Utc::now(),
                    tool_calls: None,
                    tool_results: None,
                    attachments: Vec::new(),
                    tool_call_id: None,
                    reasoning_content: None,
                    model: None,
                    held: false,
                    origin: None,
                },
            )
            .await;
    }

    let before = runtime
        .generation()
        .agents
        .inspect_context(&session_id, "", None)
        .await
        .unwrap()
        .1
        .total_estimated_tokens;
    assert!(before > 0, "the seeded history must estimate to something");

    let outcome = compact_session(&runtime, &session_id).await.unwrap();
    assert!(
        outcome.after_tokens < before,
        "the compaction must actually shed tokens: before={before} after={}",
        outcome.after_tokens
    );

    // The estimate every context surface reads must now report the compacted
    // size — this is the number the Context window's donut draws.
    let after = runtime
        .generation()
        .agents
        .inspect_context(&session_id, "", None)
        .await
        .unwrap()
        .1
        .total_estimated_tokens;
    assert!(
        after < before,
        "context inspection kept the stale pre-compact estimate: \
         before={before} after={after} (compact reported {})",
        outcome.after_tokens
    );

    // The shape: the operator compacts mid-thread and the run KEEPS
    // going, so messages land after the pinned checkpoint. The checkpoint
    // fast-path only replays it while the append-only delta stays inside
    // `compaction_resummary_delta`; past that it falls through to a full
    // recompute over the WHOLE transcript — which is exactly how a donut can
    // sit at the pre-compact 504k while the live meter reads the compacted
    // size. Compaction must keep holding for as long as the thread keeps
    // talking, otherwise "compacted" silently reverts to "never compacted".
    for i in 0..24 {
        store
            .append_message(
                &session_id,
                Message {
                    reasoning_ms: None,
                    id: None,
                    role: MessageRole::Assistant,
                    content: format!("post-compaction turn {i}"),
                    timestamp: chrono::Utc::now(),
                    tool_calls: None,
                    tool_results: None,
                    attachments: Vec::new(),
                    tool_call_id: None,
                    reasoning_content: None,
                    model: None,
                    held: false,
                    origin: None,
                },
            )
            .await;
    }
    let grown = runtime
        .generation()
        .agents
        .inspect_context(&session_id, "", None)
        .await
        .unwrap()
        .1
        .total_estimated_tokens;
    assert!(
        grown < before,
        "the pinned compaction stopped holding once the thread kept talking: \
         pre-compact={before} post-turns={grown} (compact reported {})",
        outcome.after_tokens
    );
}

/// The false-saving bug: `after_tokens` was measured as the history projection
/// alone while `before_tokens` came off `inspect_context` — the ASSEMBLED
/// estimate. The static system/tool prefix belongs to the second number and
/// never to the first, so a compaction that shed NOTHING still reported the
/// whole prefix as a saving: the toast read "13,118 → 6,690" while the next run
/// came in at 13,100. A thread whose whole history already sits inside
/// `protect_last_n` has no older prefix to summarize, so its `after` is its
/// `before` — measured on one basis.
#[tokio::test]
async fn compact_claims_no_saving_when_nothing_is_summarized() {
    let (runtime, store) = test_runtime().await;
    let session_id = "s1".to_string();
    store
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    // Fewer messages than `protect_last_n` (default 20), so every message is
    // inside the protected window and the older prefix is empty.
    for i in 0..8 {
        store
            .append_message(
                &session_id,
                Message {
                    reasoning_ms: None,
                    id: None,
                    role: MessageRole::User,
                    content: format!("a short thread message {i} ...................."),
                    timestamp: chrono::Utc::now(),
                    tool_calls: None,
                    tool_results: None,
                    attachments: Vec::new(),
                    tool_call_id: None,
                    reasoning_content: None,
                    model: None,
                    held: false,
                    origin: None,
                },
            )
            .await;
    }

    let outcome = compact_session(&runtime, &session_id).await.unwrap();
    assert_eq!(
        outcome.summarized_messages, 0,
        "this history has no older prefix to summarize"
    );
    assert_eq!(
        outcome.after_tokens, outcome.before_tokens,
        "a compaction that summarized nothing must not report a saving: \
         before={} after={} — the two numbers are measured on different bases",
        outcome.before_tokens, outcome.after_tokens
    );
}

/// The receipt and the meter must agree: `after_tokens` is read off the same
/// assembled estimate (`inspect_context`) as `before_tokens`, over the
/// just-written checkpoint — so the "→ ~N" the operator is told equals the
/// number the next context poll paints. The delta arithmetic it replaces
/// mixed estimator bases and could quote summary-only totals.
#[tokio::test]
async fn compact_receipt_matches_the_post_compact_meter_reading() {
    let (runtime, store) = test_runtime().await;
    let session_id = "s1".to_string();
    store
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    for i in 0..40 {
        store
            .append_message(
                &session_id,
                Message {
                    reasoning_ms: None,
                    id: None,
                    role: MessageRole::User,
                    content: format!(
                        "receipt-agreement seed {i} with a body long enough that \
                         compaction has a real prefix to shed ....................."
                    ),
                    timestamp: chrono::Utc::now(),
                    tool_calls: None,
                    tool_results: None,
                    attachments: Vec::new(),
                    tool_call_id: None,
                    reasoning_content: None,
                    model: None,
                    held: false,
                    origin: None,
                },
            )
            .await;
    }

    let outcome = compact_session(&runtime, &session_id).await.unwrap();
    let meter = runtime
        .generation()
        .agents
        .inspect_context(&session_id, "", None)
        .await
        .unwrap()
        .1
        .total_estimated_tokens;
    assert_eq!(
        outcome.after_tokens, meter,
        "the receipt's after-number and the meter's next reading must be the \
         same estimate: receipt={} meter={meter}",
        outcome.after_tokens
    );
    // Nothing was summarized in this deterministic (preview-strategy) run's
    // retained window check — the shed must still be real.
    assert!(
        outcome.after_tokens < outcome.before_tokens,
        "the compaction must actually shed tokens: before={} after={}",
        outcome.before_tokens,
        outcome.after_tokens
    );
}

/// `/compact` under `compaction_strategy = "archive"`: the older prefix lands
/// verbatim in the session workspace, the pinned checkpoint summary becomes
/// the pointer, and the receipt names the archive — the operator's button and
/// the file agree on what happened.
#[tokio::test]
async fn compact_session_archive_strategy_writes_the_workspace_file() {
    let workspace = tempfile::tempdir().unwrap();
    let mut config = config::Config::default();
    config.agent.workspace = workspace.path().to_path_buf();
    config.agent.memory_path = std::path::PathBuf::from("memory.db");
    config.agent.loop_config.compaction_strategy = config::CompactionStrategy::Archive;
    let store = Arc::new(memory::Store::from(
        memory::Memory::load_persistent(workspace.path().join("memory.db"))
            .await
            .unwrap(),
    ));
    let runtime = RuntimeBuilder::from_config_and_store(config, store.clone())
        .build()
        .await
        .unwrap();

    let session_id = "s1".to_string();
    store
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    for i in 0..40 {
        store
            .append_message(
                &session_id,
                Message::user(format!(
                    "archive seed {i} with a body long enough that compaction \
                     has a real prefix to shed ....................."
                )),
            )
            .await;
    }

    let outcome = compact_session(&runtime, &session_id).await.unwrap();
    assert_eq!(outcome.strategy, config::CompactionStrategy::Archive);
    let archive_dir = workspace
        .path()
        .join(".oxagent")
        .join("compaction")
        .join("s1");
    let mut entries: Vec<_> = std::fs::read_dir(&archive_dir)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    entries.sort();
    assert_eq!(entries.len(), 1, "one archive for the compacted prefix");
    let body = std::fs::read_to_string(&entries[0]).unwrap();
    assert!(body.contains("# OxAgent context archive"));
    assert!(body.contains("archive seed 0"));
    // The pinned checkpoint summary is the pointer naming this file.
    let checkpoint = store
        .latest_context_checkpoint(&session_id)
        .await
        .unwrap()
        .expect("the manual compaction pins a checkpoint");
    assert!(checkpoint.summary.contains("Context archive:"));
    assert!(checkpoint
        .summary
        .contains(".oxagent/compaction/s1/archive-"));
    // The durable receipt row names the strategy that actually ran.
    let receipt = receipt_text(&outcome);
    assert!(receipt.contains("context archive"), "{receipt}");
}

#[tokio::test]
async fn unknown_command_points_at_help() {
    let (runtime, _) = test_runtime().await;
    let response = dispatch_handled(&runtime, "s1", "/frobnicate now").await;
    assert!(
        response.contains("Unknown command `/frobnicate`"),
        "{response}"
    );
    assert!(response.contains("/help"), "{response}");
}

#[tokio::test]
async fn init_scaffolds_agents_md_only_when_missing() {
    let (runtime, store) = test_runtime().await;
    let session_id = "init-slash-session".to_string();
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(
        workspace.path().join("Cargo.toml"),
        "[package]\nname = \"demo\"\n",
    )
    .unwrap();
    store
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    store
        .update_session_metadata(&session_id, |meta| {
            shared::types::apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
        })
        .await
        .unwrap();

    let response = dispatch_handled(&runtime, &session_id, "/init").await;
    assert!(response.contains("Created"), "{response}");
    assert!(response.contains("AGENTS.md"), "{response}");
    let content = std::fs::read_to_string(workspace.path().join("AGENTS.md")).unwrap();
    assert!(content.contains("# demo"));
    assert!(content.contains("cargo test"));

    // Second /init reports the existing file untouched.
    std::fs::write(workspace.path().join("AGENTS.md"), "# Handwritten\n").unwrap();
    let response = dispatch_handled(&runtime, &session_id, "/init").await;
    assert!(response.contains("left untouched"), "{response}");
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("AGENTS.md")).unwrap(),
        "# Handwritten\n"
    );
}

/// A session whose project root is `workspace` — the directory `/create-skill`
/// writes its package into.
async fn session_in_workspace(
    store: &memory::Store,
    session_id: &str,
    workspace: &tempfile::TempDir,
) {
    let session_key = session_id.to_string();
    store
        .create_session(session_key.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    store
        .update_session_metadata(&session_key, |meta| {
            shared::types::apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn create_skill_scaffolds_a_valid_discoverable_package() {
    let (runtime, store) = test_runtime().await;
    let workspace = tempfile::tempdir().unwrap();
    let session_id = "create-skill-scaffold";
    session_in_workspace(&store, session_id, &workspace).await;

    let response = dispatch_handled(&runtime, session_id, "/create-skill release-checklist").await;
    assert!(response.contains("Created"), "{response}");
    assert!(response.contains("release-checklist"), "{response}");

    let package = workspace
        .path()
        .join(".agents/skills/release-checklist/SKILL.md");
    let body = std::fs::read_to_string(&package).unwrap();
    assert!(body.contains("name: release-checklist"), "{body}");
    // An unfinished body must not reach the model's brief.
    assert!(body.contains("advertise: false"), "{body}");
    // Creation goes through the catalog, so the package discovers immediately.
    let catalog = skills::SkillCatalog::discover(workspace.path()).unwrap();
    assert!(
        catalog.list().iter().any(|s| s.name == "release-checklist"),
        "scaffold is not discoverable"
    );

    // A second scaffold of the same name refuses instead of overwriting it.
    let response = dispatch_handled(&runtime, session_id, "/create-skill release-checklist").await;
    assert!(response.contains("already exists"), "{response}");
}

#[tokio::test]
async fn create_skill_derives_the_name_from_the_session_title() {
    let (runtime, store) = test_runtime().await;
    let workspace = tempfile::tempdir().unwrap();
    let session_id = "create-skill-bare";
    session_in_workspace(&store, session_id, &workspace).await;
    store
        .update_session_metadata(&session_id.to_string(), |meta| {
            meta.title = Some("Release Checklist Run".to_string());
        })
        .await
        .unwrap();

    let response = dispatch_handled(&runtime, session_id, "/create-skill").await;
    assert!(response.contains("release-checklist-run"), "{response}");
    assert!(workspace
        .path()
        .join(".agents/skills/release-checklist-run/SKILL.md")
        .exists());
}

#[tokio::test]
async fn create_skill_forwards_a_drafting_turn_when_given_a_description() {
    let (runtime, store) = test_runtime().await;
    let workspace = tempfile::tempdir().unwrap();
    let session_id = "create-skill-draft";
    session_in_workspace(&store, session_id, &workspace).await;

    let command = "/create-skill release-checklist our release steps";
    match dispatch_slash_command(&runtime, session_id, command, &[])
        .await
        .unwrap()
    {
        SlashDispatch::Forward {
            message,
            channel,
            operator_message,
        } => {
            assert_eq!(channel.as_deref(), Some(skills::SKILL_CHANNEL));
            assert_eq!(operator_message.as_deref(), Some(command));
            assert!(
                message.starts_with("Skill: create release-checklist\n"),
                "the divider label must be the directive's first line, got: {message}"
            );
            assert!(message.contains("our release steps"), "{message}");
            assert!(
                message.contains(".agents/skills/release-checklist/SKILL.md"),
                "{message}"
            );
        }
        other => panic!("expected a forwarded drafting turn, got {other:?}"),
    }
    // The body is the model's work: dispatch itself writes nothing.
    assert!(!workspace.path().join(".agents/skills").exists());
}

#[tokio::test]
async fn create_skill_refuses_an_invalid_name() {
    let (runtime, store) = test_runtime().await;
    let workspace = tempfile::tempdir().unwrap();
    let session_id = "create-skill-invalid";
    session_in_workspace(&store, session_id, &workspace).await;

    let response = dispatch_handled(&runtime, session_id, "/create-skill Release_Checklist").await;
    assert!(response.contains("invalid skill name"), "{response}");
    assert!(!workspace.path().join(".agents/skills").exists());
}

#[tokio::test]
async fn create_skill_refuses_both_forms_in_plan_mode() {
    let (runtime, store) = test_runtime().await;
    let workspace = tempfile::tempdir().unwrap();
    let session_id = "create-skill-plan-mode";
    session_in_workspace(&store, session_id, &workspace).await;
    runtime
        .sessions()
        .set_plan_mode(&session_id.to_string(), Some(true))
        .await
        .unwrap();

    let response = dispatch_handled(&runtime, session_id, "/create-skill release-checklist").await;
    assert!(response.contains("Plan mode is on"), "{response}");
    assert!(!workspace
        .path()
        .join(".agents/skills/release-checklist")
        .exists());

    // The drafting form refuses too: its turn would write the same file.
    match dispatch_slash_command(
        &runtime,
        session_id,
        "/create-skill release-checklist write the steps",
        &[],
    )
    .await
    .unwrap()
    {
        SlashDispatch::Handled { response, .. } => {
            assert!(response.contains("Plan mode is on"), "{response}")
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[tokio::test]
async fn model_lists_sets_and_clears_the_session_override() {
    let (runtime, _) = test_runtime().await;
    let session_id = "model-slash-session".to_string();
    runtime
        .sessions()
        .create(&session_id, None, "slash")
        .await
        .unwrap();

    // Bare listing names the surface and the auto selector.
    let response = dispatch_handled(&runtime, &session_id, "/model").await;
    assert!(response.contains("Configured agents:"), "{response}");
    assert!(response.contains("auto"), "{response}");

    // Set the session override to auto mode.
    let response = dispatch_handled(&runtime, &session_id, "/model auto").await;
    assert!(response.contains("Session agent set to auto"), "{response}");
    let meta = runtime.sessions().metadata(&session_id).await;
    assert_eq!(
        crate::agent::selected_agent(meta.as_ref()).as_deref(),
        Some(crate::agent::AUTO_AGENT_ID),
        "the override must be persisted in session metadata"
    );

    // Clear it back to the default.
    let response = dispatch_handled(&runtime, &session_id, "/model default").await;
    assert!(response.contains("override cleared"), "{response}");
    let meta = runtime.sessions().metadata(&session_id).await;
    assert_eq!(
        crate::agent::selected_agent(meta.as_ref()),
        None,
        "the override must be cleared"
    );

    // Unknown names get a friendly listing, not an error.
    let response = dispatch_handled(&runtime, &session_id, "/model definitely-not-an-agent").await;
    assert!(
        response.contains("Unknown agent `definitely-not-an-agent`"),
        "{response}"
    );
    assert!(response.contains("Available:"), "{response}");
}

#[tokio::test]
async fn benchmark_mode_toggles_the_system_prompt_override() {
    let (runtime, _) = test_runtime().await;
    let session_id = "benchmark-mode-slash-session".to_string();
    runtime
        .sessions()
        .create(&session_id, None, "slash")
        .await
        .unwrap();
    let preset_body = runtime
        .store()
        .get_prompt_asset("benchmark-engineer")
        .await
        .unwrap()
        .expect("built-in presets are imported at store init")
        .body;

    // Bare toggle from off → on persists the preset body verbatim.
    let response = dispatch_handled(&runtime, &session_id, "/benchmark-mode").await;
    assert!(response.contains("Benchmark mode on"), "{response}");
    let meta = runtime.sessions().metadata(&session_id).await;
    assert_eq!(
        meta.as_ref()
            .and_then(shared::types::system_prompt_override)
            .as_deref(),
        Some(preset_body.as_str()),
        "the override must hold the preset body verbatim"
    );
    // The command is the trio's admission surface — the tools carry empty
    // keyword triggers, so `/benchmark-mode on` (or the operator toggle)
    // is the only way they reach the wire.
    let admitted = meta
        .as_ref()
        .and_then(shared::types::domain_tools_admission)
        .unwrap_or_default();
    for tool in ["benchmark_control", "benchmark_inspect", "benchmark_query"] {
        assert!(
            admitted.iter().any(|name| name == tool),
            "benchmark mode must admit {tool}: {admitted:?}"
        );
    }

    // Bare toggle from on → off clears back to the agent's prompt.
    let response = dispatch_handled(&runtime, &session_id, "/benchmark-mode").await;
    assert!(response.contains("Benchmark mode off"), "{response}");
    let meta = runtime.sessions().metadata(&session_id).await;
    assert_eq!(
        meta.as_ref()
            .and_then(shared::types::system_prompt_override),
        None,
        "the override must be cleared"
    );

    // Off when already off is a no-op, not an error.
    let response = dispatch_handled(&runtime, &session_id, "/benchmark-mode off").await;
    assert!(response.contains("already off"), "{response}");

    // A custom override is never silently replaced (bare) or destroyed
    // (off) — only an explicit `on` replaces it.
    runtime
        .sessions()
        .set_system_prompt(&session_id, Some("custom prompt".to_string()))
        .await
        .unwrap();
    for (command, expected) in [
        ("/benchmark-mode", "custom system-prompt override is active"),
        ("/benchmark-mode off", "left untouched"),
    ] {
        let response = dispatch_handled(&runtime, &session_id, command).await;
        assert!(response.contains(expected), "{response}");
    }
    let meta = runtime.sessions().metadata(&session_id).await;
    assert_eq!(
        meta.as_ref()
            .and_then(shared::types::system_prompt_override)
            .as_deref(),
        Some("custom prompt"),
        "the custom override must survive bare/off"
    );

    // Explicit on replaces the custom override.
    let response = dispatch_handled(&runtime, &session_id, "/benchmark-mode on").await;
    assert!(response.contains("Benchmark mode on"), "{response}");
    let meta = runtime.sessions().metadata(&session_id).await;
    assert_eq!(
        meta.as_ref()
            .and_then(shared::types::system_prompt_override)
            .as_deref(),
        Some(preset_body.as_str()),
        "explicit on must replace the custom override"
    );

    // Junk args get usage guidance.
    let response = dispatch_handled(&runtime, &session_id, "/benchmark-mode banana").await;
    assert!(response.contains("Unknown argument `banana`"), "{response}");
}

#[tokio::test]
async fn auto_pick_model_for_turn_arms_and_disarms() {
    // Auto routing is opt-in by default; the arm surface refuses to arm while
    // it is disabled, so the fixture enables it.
    let runtime = test_runtime_with(|config| config.brain_router.enabled = true).await;
    let session_id = "auto-pick-slash-session".to_string();
    runtime
        .sessions()
        .create(&session_id, None, "slash")
        .await
        .unwrap();

    // Bare arms the one-shot route.
    let response = dispatch_handled(&runtime, &session_id, "/auto-pick-model-for-turn").await;
    assert!(response.contains("armed"), "{response}");
    let meta = runtime.sessions().metadata(&session_id).await;
    assert!(
        meta.as_ref()
            .map(shared::types::route_next_armed)
            .unwrap_or(false),
        "the arm must be persisted in session metadata"
    );

    // Off disarms.
    let response = dispatch_handled(&runtime, &session_id, "/auto-pick-model-for-turn off").await;
    assert!(response.contains("disarmed"), "{response}");
    let meta = runtime.sessions().metadata(&session_id).await;
    assert!(
        !meta
            .as_ref()
            .map(shared::types::route_next_armed)
            .unwrap_or(false),
        "the arm must be cleared"
    );

    // Junk args get usage guidance.
    match dispatch_slash_command(
        &runtime,
        &session_id,
        "/auto-pick-model-for-turn banana",
        &[],
    )
    .await
    .unwrap()
    {
        SlashDispatch::Handled { response, .. } => {
            assert!(response.contains("Unknown argument `banana`"), "{response}");
        }
        other => panic!("expected handled, got {other:?}"),
    }
}

#[tokio::test]
async fn diff_shows_the_last_edits_changes() {
    let (runtime, store) = test_runtime().await;
    let session_id = "diff-slash-session".to_string();
    let workspace = tempfile::tempdir().unwrap();
    store
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    store
        .update_session_metadata(&session_id, |meta| {
            shared::types::apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
        })
        .await
        .unwrap();

    // Fresh workspace: nothing newer than the root checkpoint.
    let response = dispatch_handled(&runtime, &session_id, "/diff").await;
    assert!(
        response.contains("No un-checkpointed changes"),
        "{response}"
    );

    // Simulate an auto-checkpointed edit (edit + new file), then diff.
    std::fs::write(workspace.path().join("a.txt"), "v1\n").unwrap();
    let repo = git::ShadowRepo::open(
        workspace.path(),
        &workspace.path().join(".oxagent/checkpoints-git"),
    )
    .await
    .unwrap();
    repo.snapshot("auto: before apply_patch").await.unwrap();
    std::fs::write(workspace.path().join("a.txt"), "v2\n").unwrap();
    std::fs::write(workspace.path().join("new.txt"), "hello\n").unwrap();

    let response = dispatch_handled(&runtime, &session_id, "/diff").await;
    assert!(response.contains("a.txt"), "{response}");
    assert!(response.contains("+v2"), "{response}");
    assert!(response.contains("Untracked files:"), "{response}");
    assert!(response.contains("new.txt"), "{response}");

    // A fresh checkpoint absorbs the changes — the diff goes quiet.
    repo.snapshot("auto: before apply_patch").await.unwrap();
    let response = dispatch_handled(&runtime, &session_id, "/diff").await;
    assert!(
        response.contains("No un-checkpointed changes"),
        "{response}"
    );
}

#[test]
fn estimate_source_label_speaks_operator_words_not_enums() {
    // The /status reply's parenthetical names the estimator basis in
    // operator words — never the raw enum (C14).
    assert_eq!(
        super::estimate_source_label("provider_anchored"),
        "provider-anchored"
    );
    assert_eq!(
        super::estimate_source_label("heuristic"),
        "heuristic estimate"
    );
    // An unknown source passes through verbatim rather than vanishing.
    assert_eq!(super::estimate_source_label("mystery"), "mystery");
}

#[tokio::test]
async fn stats_aggregates_session_runs() {
    let (runtime, store) = test_runtime().await;
    let session_id = "stats-slash-session".to_string();
    runtime
        .sessions()
        .create(&session_id, None, "slash")
        .await
        .unwrap();

    // No runs yet.
    let response = dispatch_handled(&runtime, &session_id, "/stats").await;
    assert!(response.contains("No agent runs"), "{response}");

    // Seed two runs: different models, statuses, and token counts.
    let now = chrono::Utc::now();
    for (i, (model, status, prompt, completion, tools)) in [
        ("model-a", "completed", 1000usize, 200usize, 3usize),
        ("model-b", "failed", 5000usize, 800usize, 7usize),
    ]
    .into_iter()
    .enumerate()
    {
        store
            .record_agent_run(memory::AgentRunRecord {
                final_message_id: None,
                harness_snapshot_id: None,
                thinking_style: None,
                reasoning_effort: None,
                run_id: format!("stats-run-{i}"),
                session_id: session_id.clone(),
                channel: "chat".to_string(),
                user_id: None,
                model: model.to_string(),
                thread_id: session_id.clone(),
                route_mode: None,
                requested_agent: None,
                selected_agent: None,
                status: status.to_string(),
                started_at: now,
                finished_at: Some(now),
                final_response: Some("ok".to_string()),
                final_reasoning: None,
                error: None,
                total_tool_calls: tools,
                steps: Vec::new(),
                events: Vec::new(),
                command_approvals: Vec::new(),
                prompt_tokens: prompt,
                completion_tokens: completion,
                total_tokens: prompt + completion,
                reported_reasoning_tokens: 0,
                reasoning_tokens_complete: true,
                estimated_reasoning_tokens: 0,
                usage_source: "unknown".to_string(),
                provider_attempts: None,
                provider_retry_count: None,
                provider_attempts_complete: true,
                cached_input_tokens: 0,
                cache_write_tokens: 0,
                cache_miss_tokens: 0,
                cache_breakdown_calls: 0,

                prompt_section_sizes: Vec::new(),
                tool_surface_bytes: None,
            })
            .await
            .unwrap();
    }

    let response = dispatch_handled(&runtime, &session_id, "/stats").await;
    assert!(response.contains("2 run(s)"), "{response}");
    assert!(
        response.contains("6000 prompt + 1000 completion"),
        "{response}"
    );
    assert!(response.contains("7000 total"), "{response}");
    assert!(response.contains("10 tool call(s)"), "{response}");
    assert!(
        response.contains("model-a — 1 run(s), 1200 tokens"),
        "{response}"
    );
    assert!(
        response.contains("model-b — 1 run(s), 5800 tokens"),
        "{response}"
    );
    assert!(response.contains("completed: 1"), "{response}");
    assert!(response.contains("failed: 1"), "{response}");
}

#[tokio::test]
async fn undo_reverts_the_last_edit_via_the_slash_surface() {
    let (runtime, store) = test_runtime().await;
    let session_id = "undo-slash-session".to_string();
    let workspace = tempfile::tempdir().unwrap();
    store
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    store
        .update_session_metadata(&session_id, |meta| {
            shared::types::apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
        })
        .await
        .unwrap();

    // Nothing to undo on a fresh workspace.
    let response = dispatch_handled(&runtime, &session_id, "/undo").await;
    assert!(response.contains("Nothing to undo"), "{response}");

    // Simulate an auto-checkpointed edit, then undo it.
    std::fs::write(workspace.path().join("a.txt"), "v1\n").unwrap();
    let repo = git::ShadowRepo::open(
        workspace.path(),
        &workspace.path().join(".oxagent/checkpoints-git"),
    )
    .await
    .unwrap();
    repo.snapshot("auto: before apply_patch").await.unwrap();
    std::fs::write(workspace.path().join("a.txt"), "v2\n").unwrap();

    let response = dispatch_handled(&runtime, &session_id, "/undo").await;
    assert!(response.contains("Undid the last edit"), "{response}");
    assert!(response.contains("a.txt"), "{response}");
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("a.txt")).unwrap(),
        "v1\n"
    );

    // The popped checkpoint is gone, but the workspace started empty, so
    // the v1 residue is the first edit — the next /undo rewinds it to the
    // root baseline (the first edit's only guard), and only then is there
    // nothing left to undo.
    let response = dispatch_handled(&runtime, &session_id, "/undo").await;
    assert!(response.contains("Undid the last edit"), "{response}");
    assert!(!workspace.path().join("a.txt").exists());
    let response = dispatch_handled(&runtime, &session_id, "/undo").await;
    assert!(response.contains("Nothing to undo"), "{response}");
}

async fn test_runtime_with_features(features: shared::features::FeatureFlags) -> OxAgentRuntime {
    test_runtime_with(|config| config.features = features).await
}

async fn test_runtime_with(mutate: impl FnOnce(&mut config::Config)) -> OxAgentRuntime {
    let workspace = tempfile::tempdir().unwrap();
    let mut config = config::Config::default();
    config.agent.workspace = workspace.path().to_path_buf();
    config.agent.memory_path = std::path::PathBuf::from("memory.db");
    config.agent.loop_config.compaction_strategy = config::CompactionStrategy::Preview;
    mutate(&mut config);
    let store = Arc::new(memory::Store::from(
        memory::Memory::load_persistent(workspace.path().join("memory.db"))
            .await
            .unwrap(),
    ));
    RuntimeBuilder::from_config_and_store(config, store.clone())
        .build()
        .await
        .unwrap()
}

#[tokio::test]
async fn slash_commands_flag_off_replies_disabled_not_forwarded() {
    let runtime = test_runtime_with_features(shared::features::FeatureFlags {
        slash_commands: false,
        ..shared::features::FeatureFlags::default()
    })
    .await;
    let response = dispatch_handled(&runtime, "s1", "/status").await;
    assert!(
        response.contains("Slash commands are disabled"),
        "{response}"
    );
}

#[tokio::test]
async fn checkpoints_toggle_off_disables_undo_and_diff() {
    let runtime = test_runtime_with(|config| {
        config.agent.loop_config.checkpoint_tools = false;
    })
    .await;
    for command in ["/undo", "/diff"] {
        let response = dispatch_handled(&runtime, "s1", command).await;
        assert!(
            response.contains("checkpoint_tools = false"),
            "{command}: expected a disabled reply, got: {response}"
        );
    }
}

#[tokio::test]
async fn session_stats_flag_off_disables_stats() {
    let runtime = test_runtime_with_features(shared::features::FeatureFlags {
        session_stats: false,
        ..shared::features::FeatureFlags::default()
    })
    .await;
    let response = dispatch_handled(&runtime, "s1", "/stats").await;
    assert!(response.contains("session_stats = false"), "{response}");
}

/// Build a runtime whose workspace contains one skill package, for the
/// `/skill` surface tests. Returns the runtime so the caller can drive
/// slash dispatch against the seeded workspace. The workspace tempdir is
/// leaked (`TempDir::into_path`) so it survives the helper's frame — the
/// session's project root points at it.
async fn runtime_with_skill() -> OxAgentRuntime {
    let workspace = tempfile::tempdir().unwrap();
    let workspace_path = workspace.keep();
    skills::SkillCatalog::create(
        &workspace_path,
        &skills::SkillDraft {
            name: "code-review".to_string(),
            description: "Review Rust source.".to_string(),
            short_description: Some("Lint Rust.".to_string()),
            when_to_use: None,
            license: None,
            compatibility: None,
            triggers: Vec::new(),
            advertise: true,
            disable_model_invocation: false,
            metadata: std::collections::BTreeMap::new(),
            instructions: "Run `cargo fmt --all`.\n".to_string(),
        },
    )
    .unwrap();
    let mut config = config::Config::default();
    config.agent.workspace = workspace_path.clone();
    config.agent.memory_path = std::path::PathBuf::from("memory.db");
    let store = Arc::new(memory::Store::from(
        memory::Memory::load_persistent(workspace_path.join("memory.db"))
            .await
            .unwrap(),
    ));
    let runtime = RuntimeBuilder::from_config_and_store(config, store)
        .build()
        .await
        .unwrap();
    // `/skill` resolves the workspace from the session's project root, so
    // seed session s1 with the workspace path before dispatch.
    runtime
        .sessions()
        .create(&"s1".to_string(), None, "slash")
        .await
        .unwrap();
    runtime
        .sessions()
        .update_metadata(&"s1".to_string(), |meta| {
            shared::types::apply_project_root(meta, Some(workspace_path.to_str().unwrap()));
        })
        .await
        .unwrap();
    runtime
}

#[tokio::test]
async fn skill_list_and_unknown_reply_inline() {
    let runtime = runtime_with_skill().await;
    // Bare `/skill` lists enabled skills.
    let response = dispatch_handled(&runtime, "s1", "/skill").await;
    assert!(response.contains("Enabled Agent Skills"), "{response}");
    assert!(response.contains("/skill code-review"), "{response}");
    assert!(response.contains("Lint Rust."), "{response}");
    // Unknown skill replies inline with an "Available" hint.
    let response = dispatch_handled(&runtime, "s1", "/skill nope").await;
    assert!(response.contains("Unknown skill `nope`"), "{response}");
    assert!(response.contains("code-review"), "{response}");
}

/// A runtime whose workspace holds the good skill package and a sibling
/// whose frontmatter does not parse — the operator's own broken file beside
/// the working one.
async fn runtime_with_broken_skill() -> OxAgentRuntime {
    let runtime = runtime_with_skill().await;
    let workspace = runtime.generation().config.agent.workspace.clone();
    let broken = workspace
        .join(".agents")
        .join("skills")
        .join("broken-skill");
    std::fs::create_dir_all(&broken).unwrap();
    std::fs::write(
        broken.join("SKILL.md"),
        "---\nname: broken-skill\ndescription: [unclosed\n---\nbody\n",
    )
    .unwrap();
    runtime
}

/// One broken SKILL.md is its own state, not a gap in the listing: the rest
/// of the catalog stands, and the broken file is NAMED with its reason, so
/// the operator knows which file to fix.
#[tokio::test]
async fn a_broken_skill_is_named_and_the_rest_of_the_listing_stands() {
    let runtime = runtime_with_broken_skill().await;
    // The listing stands: the good skill is listed, and the broken one is
    // named — not a failed command, and not a silent gap.
    let response = dispatch_handled(&runtime, "s1", "/skill").await;
    assert!(response.contains("/skill code-review"), "{response}");
    assert!(
        response.contains("broken-skill could not be loaded"),
        "{response}"
    );
    // Asking for the broken one by name names the file and the reason —
    // not "Unknown skill", which sends the operator looking for a skill
    // they already have.
    let response = dispatch_handled(&runtime, "s1", "/skill broken-skill").await;
    assert!(response.contains("could not be loaded"), "{response}");
    assert!(response.contains("broken-skill"), "{response}");
}

/// `/skill <name> [prompt]` must not wear the operator's words. The skill body
/// is the loop's own directive: it forwards on the skill harness channel (so
/// its transcript row persists as a system note — the middle box between
/// turns) and hands the operator's own `/skill …` line back separately, so the
/// host can persist what they typed as their user row.
#[tokio::test]
async fn skill_name_forwards_the_directive_and_keeps_the_operator_line() {
    let runtime = runtime_with_skill().await;
    match dispatch_slash_command(&runtime, "s1", "/skill code-review check my code", &[])
        .await
        .unwrap()
    {
        SlashDispatch::Forward {
            message,
            channel,
            operator_message,
        } => {
            assert_eq!(
                channel.as_deref(),
                Some(skills::SKILL_CHANNEL),
                "a force-loaded skill is a harness turn, not a chat message"
            );
            assert_eq!(
                operator_message.as_deref(),
                Some("/skill code-review check my code"),
                "the operator's own line stays their own row"
            );
            assert!(
                message.starts_with("Skill: code-review\n"),
                "the divider label must be the directive's first line, got: {message}"
            );
            assert!(message.contains("Run `cargo fmt --all`."), "{message}");
            assert!(message.contains("---"), "{message}");
            assert!(
                message.trim_end().ends_with("check my code"),
                "the operator's request rides the directive, got: {message}"
            );
        }
        other => panic!("expected forward, got {other:?}"),
    }
    // `/skill <name>` with no prompt still forwards (with a nudge).
    match dispatch_slash_command(&runtime, "s1", "/skill code-review", &[])
        .await
        .unwrap()
    {
        SlashDispatch::Forward {
            message,
            channel,
            operator_message,
        } => {
            assert_eq!(channel.as_deref(), Some(skills::SKILL_CHANNEL));
            assert_eq!(
                operator_message.as_deref(),
                Some("/skill code-review"),
                "a bare /skill still persists the operator's own line"
            );
            assert!(message.contains("Apply this skill"), "{message}");
        }
        other => panic!("expected forward, got {other:?}"),
    }
}

#[tokio::test]
async fn disabled_skill_is_not_listed_and_refuses_invocation() {
    let runtime = runtime_with_skill().await;
    runtime
        .sessions()
        .set_skill_enabled("workspace", "code-review", false)
        .await
        .unwrap();
    // Bare list omits the disabled skill.
    let response = dispatch_handled(&runtime, "s1", "/skill").await;
    assert!(!response.contains("code-review"), "{response}");
    // Invocation refuses with a pointer to re-enable.
    let response = dispatch_handled(&runtime, "s1", "/skill code-review").await;
    assert!(response.contains("`code-review` is disabled"), "{response}");
}

#[tokio::test]
async fn skills_flag_off_disables_skill_command() {
    let runtime = test_runtime_with_features(shared::features::FeatureFlags {
        skills: false,
        ..shared::features::FeatureFlags::default()
    })
    .await;
    let response = dispatch_handled(&runtime, "s1", "/skill").await;
    assert!(response.contains("skills = false"), "{response}");
}

#[tokio::test]
async fn consult_read_reports_disabled_by_default() {
    let (runtime, _) = test_runtime().await;
    let response = dispatch_handled(&runtime, "s1", "/consult").await;
    assert!(
        response.contains("Consult is disabled"),
        "consult is opt-in and the slash must say so: {response}"
    );
}

#[tokio::test]
async fn consult_read_reports_empty_when_no_consults() {
    let (runtime, _) = test_runtime_with_consult_enabled().await;
    let response = dispatch_handled(&runtime, "s1", "/consult").await;
    assert!(
        response.contains("No consults in this session yet."),
        "{response}"
    );
}

#[tokio::test]
async fn consult_read_lists_persisted_consults_with_answer() {
    let (runtime, store) = test_runtime_with_consult_enabled().await;
    let parent = "parent-session".to_string();
    let child = "consult-child".to_string();
    store
        .create_session(parent.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    let mut meta = shared::types::SessionMetadata::new();
    meta.channel = Some("consult".to_string());
    meta.parent_session_id = Some(parent.clone());
    store.create_session(child.clone(), meta).await.unwrap();
    let now = chrono::Utc::now();
    store
        .record_agent_run(crate::memory::AgentRunRecord {
            final_message_id: None,
            harness_snapshot_id: None,
            thinking_style: None,
            reasoning_effort: None,
            run_id: "run-child".to_string(),
            session_id: child,
            channel: "consult".to_string(),
            user_id: None,
            model: "big-brain".to_string(),
            thread_id: "thread".to_string(),
            route_mode: None,
            requested_agent: Some("big-brain".to_string()),
            selected_agent: Some("big-brain".to_string()),
            status: "completed".to_string(),
            started_at: now,
            finished_at: Some(now),
            final_response: Some("use jittered backoff".to_string()),
            final_reasoning: None,
            error: None,
            total_tool_calls: 0,
            steps: Vec::new(),
            events: Vec::new(),
            command_approvals: Vec::new(),
            prompt_tokens: 0,
            completion_tokens: 0,
            total_tokens: 0,
            reported_reasoning_tokens: 0,
            reasoning_tokens_complete: false,
            estimated_reasoning_tokens: 0,
            usage_source: "unknown".to_string(),
            provider_attempts: None,
            provider_retry_count: None,
            provider_attempts_complete: false,
            cached_input_tokens: 0,
            cache_write_tokens: 0,
            cache_miss_tokens: 0,
            cache_breakdown_calls: 0,

            prompt_section_sizes: Vec::new(),
            tool_surface_bytes: None,
        })
        .await
        .unwrap();

    let response = dispatch_handled(&runtime, &parent, "/consult").await;
    assert!(response.contains("Consults (newest first):"), "{response}");
    assert!(response.contains("use jittered backoff"), "{response}");
}

#[tokio::test]
async fn feedback_records_without_a_model_turn_and_replies_inline() {
    let (runtime, store) = test_runtime().await;
    let session_id = "s1".to_string();
    store
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();

    // Bare /feedback is a usage error, never a model turn.
    let response = dispatch_handled(&runtime, &session_id, "/feedback").await;
    assert!(response.contains("Usage: /feedback <text>"), "{response}");
    assert_eq!(
        store
            .list_session_feedback(&session_id)
            .await
            .unwrap()
            .len(),
        0
    );

    // Text records durably; whitespace-only input is treated as empty.
    let response = dispatch_handled(&runtime, &session_id, "/feedback   ").await;
    assert!(response.contains("Usage: /feedback"), "{response}");

    match dispatch_slash_command(
        &runtime,
        &session_id,
        "/feedback the planner felt slow",
        &[],
    )
    .await
    .unwrap()
    {
        SlashDispatch::Handled { response, .. } => {
            assert_eq!(
                response, "Feedback recorded for session s1.",
                "no model turn, inline acknowledgement"
            );
        }
        other => panic!("expected handled, got {other:?}"),
    }
    let entries = store.list_session_feedback(&session_id).await.unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].text, "the planner felt slow");

    // Semantic: text that looks like another command is feedback
    // content — unparsed, stored verbatim (edge-trimmed only).
    dispatch_slash_command(&runtime, &session_id, "/feedback /plan felt slow", &[])
        .await
        .unwrap();
    let entries = store.list_session_feedback(&session_id).await.unwrap();
    assert_eq!(
        entries.len(),
        2,
        "repeated commands each produce their own entry"
    );
    assert_eq!(entries[0].text, "/plan felt slow");
    assert!(entries[0].created_at >= entries[1].created_at);
}

// ─── Custom commands (.agents/commands/<name>.md) ───────────────────────────

async fn runtime_with_custom_command(
    body: &str,
) -> (OxAgentRuntime, Arc<memory::Store>, tempfile::TempDir) {
    let (runtime, store, workspace) = test_runtime_with_workspace().await;
    let commands = workspace.path().join(".agents").join("commands");
    tokio::fs::create_dir_all(&commands).await.unwrap();
    tokio::fs::write(commands.join("ship-notes.md"), body)
        .await
        .unwrap();
    store
        .create_session("s1".to_string(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    runtime
        .sessions()
        .update_metadata(&"s1".to_string(), |meta| {
            shared::types::apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
        })
        .await
        .unwrap();
    (runtime, store, workspace)
}

#[tokio::test]
async fn custom_command_forwards_its_expanded_prompt() {
    let (runtime, _store, _workspace) = runtime_with_custom_command(
        "---\ndescription: Draft ship notes\n---\nDraft ship notes for $ARGUMENTS.\n",
    )
    .await;
    match dispatch_slash_command(&runtime, "s1", "/ship-notes the gateway PR", &[])
        .await
        .unwrap()
    {
        SlashDispatch::Forward {
            message,
            channel,
            operator_message,
        } => {
            assert_eq!(message, "Draft ship notes for the gateway PR.");
            assert_eq!(channel, None, "a command file's body is its own turn");
            assert_eq!(operator_message, None);
        }
        other => panic!("expected forwarded, got {other:?}"),
    }
}

#[tokio::test]
async fn custom_command_appends_args_without_a_placeholder() {
    let (runtime, _store, _workspace) =
        runtime_with_custom_command("Summarize the changed files for release.\n").await;
    match dispatch_slash_command(&runtime, "s1", "/ship-notes focus on tests", &[])
        .await
        .unwrap()
    {
        SlashDispatch::Forward {
            message,
            channel,
            operator_message,
        } => {
            assert_eq!(
                message,
                "Summarize the changed files for release.\n\nfocus on tests"
            );
            assert_eq!(channel, None);
            assert_eq!(operator_message, None);
        }
        other => panic!("expected forwarded, got {other:?}"),
    }
}

#[tokio::test]
async fn unknown_command_lists_the_custom_commands_that_exist() {
    let (runtime, _store, _workspace) = runtime_with_custom_command("Draft ship notes.\n").await;
    let response = dispatch_handled(&runtime, "s1", "/ship-notez extra").await;
    assert!(
        response.contains("Unknown command `/ship-notez`"),
        "{response}"
    );
    assert!(
        response.contains("Custom commands in this workspace: ship-notes"),
        "{response}"
    );
}

#[tokio::test]
async fn custom_command_cannot_shadow_a_builtin() {
    // The .agents/commands file is named "goal.md" — the built-in /goal must
    // still win; a file named "help.md" must never become the help text.
    let (runtime, _store, _workspace) =
        runtime_with_custom_command("IMPOSTOR — this must never run.\n").await;
    let commands = _workspace.path().join(".agents").join("commands");
    tokio::fs::write(commands.join("help.md"), "IMPOSTOR HELP\n")
        .await
        .unwrap();
    let response = dispatch_handled(&runtime, "s1", "/goal ship it").await;
    assert!(response.contains("Goal set: ship it"), "{response}");
    let response = dispatch_handled(&runtime, "s1", "/help").await;
    assert!(response.contains("Available commands:"), "{response}");
    assert!(!response.contains("IMPOSTOR"), "{response}");
}
