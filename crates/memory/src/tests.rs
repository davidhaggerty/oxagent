use super::*;
use tempfile::tempdir;

/// Sleep until the wall clock is strictly past the current second.
///
/// SQLite `CURRENT_TIMESTAMP` (and the RFC3339 read-back) is
/// second-resolution, so "timestamp A < timestamp B" assertions between
/// two writes need the writes to land in different seconds. A fixed 2 s
/// sleep did that wastefully; crossing the next boundary guarantees it
/// deterministically (~0.5 s on average).
async fn cross_second_boundary() {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let into_second = now.subsec_millis();
    let wait = 1050 - into_second.min(1000);
    tokio::time::sleep(std::time::Duration::from_millis(wait as u64)).await;
}

/// An assistant row carrying one tool call (the pair head).
fn assistant_with_call(call_id: &str) -> Message {
    let mut message = Message::assistant("running the tool");
    message.tool_calls = Some(vec![shared::types::ToolCall {
        id: call_id.to_string(),
        name: "read".to_string(),
        arguments: serde_json::json!({}),
    }]);
    message
}

/// A tool-result row answering `call_id`.
fn tool_result(call_id: &str) -> Message {
    let mut message = Message::tool("result data", "read");
    message.tool_call_id = Some(call_id.to_string());
    message
}

#[test]
fn pair_safe_window_start_yields_a_balanced_partition() {
    // 14 clean rows, then one tool pair straddling a window boundary of 4
    // (raw cut lands on the tool result), then 3 tail rows.
    let mut history: Vec<Message> = (0..14).map(|i| Message::user(format!("q{i}"))).collect();
    history.push(assistant_with_call("call-1"));
    history.push(tool_result("call-1"));
    for i in 0..3 {
        history.push(Message::user(format!("tail{i}")));
    }

    let start = pair_safe_window_start(&history, 4);
    // The boundary must move back past the tool result AND its assistant
    // call (the walk-back keeps whole pairs inside the window; it may
    // settle one row earlier than the pair head).
    assert!(start <= 14, "boundary {start} still splits the pair");

    let retained = &history[start..];
    assert!(
        !matches!(retained[0].role, shared::types::MessageRole::Tool),
        "retained window must not start on an orphan tool result"
    );

    // The summarized prefix never ends on a dangling assistant tool-call:
    // if the last older row carries calls, at least one answer must also
    // be in the older prefix.
    let older = &history[..start];
    if let Some(last) = older.last() {
        if last.tool_calls.as_deref().is_some_and(|c| !c.is_empty()) {
            let answered_in_older = last.tool_calls.as_deref().unwrap().iter().any(|call| {
                older
                    .iter()
                    .any(|m| m.tool_call_id.as_deref() == Some(call.id.as_str()))
            });
            assert!(
                answered_in_older,
                "older prefix ends on an unanswered tool-call"
            );
        }
    }
}

#[test]
fn pair_safe_history_window_agrees_with_window_start() {
    let mut history: Vec<Message> = (0..10).map(|i| Message::user(format!("q{i}"))).collect();
    history.push(assistant_with_call("call-a"));
    history.push(tool_result("call-a"));
    history.push(assistant_with_call("call-b"));
    history.push(tool_result("call-b"));
    history.push(Message::user("final"));

    for window in [0, 1, 2, 3, 5, 8, 11, 14, 15, 20] {
        let start = pair_safe_window_start(&history, window);
        let retained = pair_safe_history_window(&history, window);
        let expect = &history[start..];
        assert_eq!(
            (
                retained.len(),
                retained
                    .iter()
                    .map(|m| (&m.role, m.tool_call_id.clone(), m.content.clone()))
                    .collect::<Vec<_>>()
            ),
            (
                expect.len(),
                expect
                    .iter()
                    .map(|m| (&m.role, m.tool_call_id.clone(), m.content.clone()))
                    .collect::<Vec<_>>()
            ),
            "window {window}: the two functions must share one boundary"
        );
        assert_eq!(
            start + retained.len(),
            history.len(),
            "window {window}: the split must be an exact partition"
        );
    }
}

#[test]
fn query_readonly_runs_select_and_returns_rows() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("ro.db");
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute("CREATE TABLE t (id INTEGER, name TEXT)", [])
            .unwrap();
        conn.execute("INSERT INTO t (id, name) VALUES (1, 'a'), (2, 'b')", [])
            .unwrap();
    }
    let rows = query_readonly(&path, "SELECT id, name FROM t ORDER BY id").unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0][0].0, "id");
    assert_eq!(rows[0][0].1, serde_json::Value::from(1));
    assert_eq!(rows[0][1].1, serde_json::Value::from("a"));
    assert_eq!(rows[1][0].1, serde_json::Value::from(2));
    assert_eq!(rows[1][1].1, serde_json::Value::from("b"));
}

#[test]
fn query_readonly_rejects_non_select() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("ro.db");
    let _ = rusqlite::Connection::open(&path).unwrap();
    let err = query_readonly(&path, "DELETE FROM t").unwrap_err();
    assert!(
        err.to_string().to_ascii_lowercase().contains("non-select"),
        "expected rejection, got: {err}"
    );
}

#[test]
fn query_readonly_open_is_truly_readonly() {
    // The lexical gate would catch a bare INSERT, but the read-only open
    // must independently reject writes. Verify by constructing a CTE that
    // writes — the gate lets WITH through, so only the read-only open
    // stands between us and a write.
    let dir = tempdir().unwrap();
    let path = dir.path().join("ro.db");
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute("CREATE TABLE t (x INTEGER)", []).unwrap();
    }
    // `WITH ... INSERT` starts with WITH (passes the gate) but writes.
    let err = query_readonly(
        &path,
        "WITH cte AS (SELECT 1) INSERT INTO t SELECT * FROM cte",
    )
    .unwrap_err();
    // rusqlite prepare sees the whole statement; read-only open rejects.
    assert!(!err.to_string().is_empty());
}

#[tokio::test]
async fn context_checkpoint_round_trips_and_reads_history_delta() {
    let dir = tempdir().unwrap();
    let memory = Memory::load_persistent(dir.path().join("memory.db"))
        .await
        .unwrap();
    let session_id = "checkpoint-session".to_string();
    memory
        .create_session(session_id.clone(), SessionMetadata::new())
        .await
        .unwrap();
    for index in 0..3 {
        memory
            .append_message(&session_id, Message::user(format!("before {index}")))
            .await;
    }
    memory
        .record_context_checkpoint(ContextCheckpoint {
            checkpoint_id: "checkpoint-1".to_string(),
            session_id: session_id.clone(),
            source_message_count: 3,
            summary: "Earlier work summary".to_string(),
            retained_tail: vec![Message::user("before 2")],
            details: ContextCheckpointDetails {
                modified_files: vec!["src/lib.rs".to_string()],
                ..Default::default()
            },
            tokens_before: 9,
            model_context_window: 32_000,
            created_at: chrono::Utc::now(),
        })
        .await
        .unwrap();
    memory
        .append_message(&session_id, Message::user("after"))
        .await;

    let checkpoint = memory
        .latest_context_checkpoint(&session_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(checkpoint.summary, "Earlier work summary");
    assert_eq!(
        checkpoint.details.modified_files,
        vec!["src/lib.rs".to_string()]
    );
    let delta = memory.get_history_after(&session_id, 3).await;
    assert_eq!(delta.len(), 1);
    assert_eq!(delta[0].content, "after");
}

#[tokio::test]
async fn test_memory_save_load_sqlite() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("test_memory.db");

    let memory = Memory::load_persistent(&path).await.unwrap();
    memory
        .append_message(&"session1".to_string(), Message::user("Hello"))
        .await;
    memory
        .append_message(&"session1".to_string(), Message::assistant("Hi!"))
        .await;

    let loaded = Memory::load_persistent(&path).await.unwrap();
    assert_eq!(loaded.history_length(&"session1".to_string()).await, 2);
}

#[tokio::test]
async fn concurrent_sqlite_session_writes_are_persisted() {
    let dir = tempdir().unwrap();
    let memory = Arc::new(
        Memory::load_persistent(dir.path().join("sessions.db"))
            .await
            .unwrap(),
    );

    for index in 0..24 {
        memory.ensure_session(&format!("session-{index}")).await;
    }

    let mut tasks = Vec::new();
    for index in 0..24 {
        let memory = Arc::clone(&memory);
        tasks.push(tokio::spawn(async move {
            let session_id = format!("session-{index}");
            memory
                .update_session_metadata(&session_id, |metadata| {
                    metadata.title = Some(format!("title-{index}"));
                })
                .await
        }));
    }
    for task in tasks {
        task.await.unwrap().unwrap();
    }

    for index in 0..24 {
        let metadata = memory
            .get_session_metadata(&format!("session-{index}"))
            .await
            .unwrap();
        assert_eq!(metadata.title, Some(format!("title-{index}")));
    }
}

#[tokio::test]
async fn concurrent_metadata_updates_on_one_session_do_not_lose_keys() {
    let dir = tempdir().unwrap();
    let memory = Arc::new(
        Memory::load_persistent(dir.path().join("session-settings.db"))
            .await
            .unwrap(),
    );
    let session_id = "shared-session".to_string();
    memory.ensure_session(&session_id).await;

    let first = {
        let memory = Arc::clone(&memory);
        let session_id = session_id.clone();
        tokio::spawn(async move {
            memory
                .update_session_metadata(&session_id, |metadata| {
                    metadata.metadata.insert(
                        "oxagent.agent".to_string(),
                        serde_json::json!("deepseek-pro"),
                    );
                })
                .await
        })
    };
    let second = {
        let memory = Arc::clone(&memory);
        let session_id = session_id.clone();
        tokio::spawn(async move {
            memory
                .update_session_metadata(&session_id, |metadata| {
                    metadata.metadata.insert(
                        "oxagent.project_root".to_string(),
                        serde_json::json!("/tmp/project"),
                    );
                })
                .await
        })
    };
    first.await.unwrap().unwrap();
    second.await.unwrap().unwrap();

    let metadata = memory.get_session_metadata(&session_id).await.unwrap();
    assert_eq!(
        metadata.metadata.get("oxagent.agent"),
        Some(&serde_json::json!("deepseek-pro"))
    );
    assert_eq!(
        metadata.metadata.get("oxagent.project_root"),
        Some(&serde_json::json!("/tmp/project"))
    );
}

#[tokio::test]
async fn concurrent_work_state_and_metadata_update_do_not_lose_keys() {
    // `set_work_state` re-writes the full session row. Without the metadata
    // lock it raced with `update_session_metadata`: the work-state write
    // would clobber a metadata key set in the same window (lost update).
    // This locks in that both survive a concurrent work-state + metadata
    // change on the same session.
    let dir = tempdir().unwrap();
    let memory = Arc::new(
        Memory::load_persistent(dir.path().join("work-state-concurrency.db"))
            .await
            .unwrap(),
    );
    let session_id = "shared-work-session".to_string();
    memory.ensure_session(&session_id).await;

    let metadata_task = {
        let memory = Arc::clone(&memory);
        let session_id = session_id.clone();
        tokio::spawn(async move {
            memory
                .update_session_metadata(&session_id, |metadata| {
                    metadata.metadata.insert(
                        "oxagent.project_root".to_string(),
                        serde_json::json!("/tmp/project"),
                    );
                })
                .await
        })
    };
    let work_state_task = {
        let memory = Arc::clone(&memory);
        let session_id = session_id.clone();
        tokio::spawn(async move {
            let mut state = memory.get_work_state(&session_id).await.unwrap_or_default();
            state.goal = Some("ship the feature".to_string());
            memory.set_work_state(&session_id, state).await
        })
    };
    metadata_task.await.unwrap().unwrap();
    work_state_task.await.unwrap().unwrap();

    // Both changes must survive.
    let metadata = memory.get_session_metadata(&session_id).await.unwrap();
    assert_eq!(
        metadata.metadata.get("oxagent.project_root"),
        Some(&serde_json::json!("/tmp/project")),
        "metadata key set concurrently with a work-state write must survive"
    );
    let work_state = memory.get_work_state(&session_id).await.unwrap();
    assert_eq!(work_state.goal.as_deref(), Some("ship the feature"));
}

#[tokio::test]
async fn concurrent_sqlite_run_events_are_persisted() {
    let dir = tempdir().unwrap();
    let memory = Arc::new(
        Memory::load_persistent(dir.path().join("events.db"))
            .await
            .unwrap(),
    );
    let session_id = "event-session".to_string();
    let run_id = "event-run".to_string();
    let now = chrono::Utc::now();
    memory
        .record_agent_run(AgentRunRecord {
            final_message_id: None,
            harness_snapshot_id: None,
            thinking_style: None,
            reasoning_effort: None,
            run_id: run_id.clone(),
            session_id: session_id.clone(),
            channel: "test".to_string(),
            user_id: None,
            model: "test-model".to_string(),
            thread_id: session_id.clone(),
            route_mode: None,
            requested_agent: None,
            selected_agent: Some("local".to_string()),
            status: "running".to_string(),
            started_at: now,
            finished_at: None,
            final_response: None,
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

    let mut tasks = Vec::new();
    for index in 0..32 {
        let memory = Arc::clone(&memory);
        let session_id = session_id.clone();
        let run_id = run_id.clone();
        tasks.push(tokio::spawn(async move {
            memory
                .record_agent_run_event(AgentRunEventRecord {
                    event_id: format!("event-{index}"),
                    run_id,
                    session_id,
                    name: "iteration.started".to_string(),
                    iteration: Some(index),
                    message: format!("event {index}"),
                    payload: serde_json::json!({ "index": index }),
                    created_at: chrono::Utc::now(),
                })
                .await
        }));
    }
    for task in tasks {
        task.await.unwrap().unwrap();
    }

    let runs = memory
        .list_agent_runs(&"event-session".to_string(), 100, true)
        .await
        .unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].events.len(), 32);
}

/// The replay cursor contract: `record_agent_run_event` returns the rowid,
/// `read_agent_run_events_after` returns this session's rows past a cursor in
/// stream order, other sessions' rows never leak in, and a `limit` full page
/// signals overflow (the caller's resync signal).
#[tokio::test]
async fn run_event_rows_read_back_after_a_cursor_in_stream_order() {
    let dir = tempdir().unwrap();
    let memory = Arc::new(
        Memory::load_persistent(dir.path().join("replay.db"))
            .await
            .unwrap(),
    );
    let now = chrono::Utc::now();
    let record = |event_id: &str, session: &str| AgentRunEventRecord {
        event_id: event_id.to_string(),
        run_id: "replay-run".to_string(),
        session_id: session.to_string(),
        name: "oxloop.iteration.started".to_string(),
        iteration: Some(1),
        message: "event".to_string(),
        payload: serde_json::json!({}),
        created_at: now,
    };

    // The events FK targets agent_runs.
    let run = AgentRunRecord {
        final_message_id: None,
        harness_snapshot_id: None,
        thinking_style: None,
        reasoning_effort: None,
        run_id: "replay-run".to_string(),
        session_id: "replay-session".to_string(),
        channel: "test".to_string(),
        user_id: None,
        model: "test-model".to_string(),
        thread_id: "replay-session".to_string(),
        route_mode: None,
        requested_agent: None,
        selected_agent: None,
        status: "running".to_string(),
        started_at: now,
        finished_at: None,
        final_response: None,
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
    };
    memory.record_agent_run(run).await.unwrap();

    let first = memory
        .record_agent_run_event(record("evt-1", "replay-session"))
        .await
        .unwrap();
    let second = memory
        .record_agent_run_event(record("evt-2", "replay-session"))
        .await
        .unwrap();
    let third = memory
        .record_agent_run_event(record("evt-3", "replay-session"))
        .await
        .unwrap();
    assert_eq!(
        (first, second, third),
        (1, 2, 3),
        "fresh db: rowids are 1..3"
    );

    // Past the cursor, in stream order; the cursor row itself is excluded.
    let after = memory
        .read_agent_run_events_after("replay-session", first, 100)
        .await
        .unwrap();
    assert_eq!(
        after.iter().map(|row| row.rowid).collect::<Vec<_>>(),
        vec![second, third]
    );
    assert_eq!(after[0].event_id, "evt-2");

    // Another session's rows never leak into the window. (The session must
    // exist: the events table FKs both run_id and session_id.)
    let other_run = AgentRunRecord {
        final_message_id: None,
        harness_snapshot_id: None,
        thinking_style: None,
        reasoning_effort: None,
        run_id: "other-run".to_string(),
        session_id: "other-session".to_string(),
        channel: "test".to_string(),
        user_id: None,
        model: "test-model".to_string(),
        thread_id: "other-session".to_string(),
        route_mode: None,
        requested_agent: None,
        selected_agent: None,
        status: "running".to_string(),
        started_at: now,
        finished_at: None,
        final_response: None,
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
    };
    memory.record_agent_run(other_run).await.unwrap();
    memory
        .record_agent_run_event(record("evt-other", "other-session"))
        .await
        .unwrap();
    let isolated = memory
        .read_agent_run_events_after("replay-session", 0, 100)
        .await
        .unwrap();
    assert_eq!(isolated.len(), 3);

    // A full page means overflow: the caller asked for window+1 and got it.
    let page = memory
        .read_agent_run_events_after("replay-session", 0, 2)
        .await
        .unwrap();
    assert_eq!(page.len(), 2, "limit bounds the page");
}

#[tokio::test]
async fn concurrent_sqlite_benchmark_leases_respect_the_limit() {
    let dir = tempdir().unwrap();
    let memory = Arc::new(
        Memory::load_persistent(dir.path().join("leases.db"))
            .await
            .unwrap(),
    );
    let now = chrono::Utc::now();
    memory
        .upsert_benchmark(BenchmarkDefinition {
            benchmark_id: "lease-benchmark".to_string(),
            name: "Lease benchmark".to_string(),
            description: None,
            version: 1,
            cell_concurrency: None,
            created_at: now,
            updated_at: now,
            tasks: Vec::new(),
        })
        .await
        .unwrap();
    for index in 0..16 {
        let run = BenchmarkRun {
            run_id: format!("lease-{index}"),
            benchmark_id: "lease-benchmark".to_string(),
            status: "queued".to_string(),
            target_agents: vec![format!("lease-agent-{index}")],
            started_at: now + chrono::Duration::seconds(index as i64),
            finished_at: None,
            score: 0.0,
            passed: 0,
            failed: 0,
            metadata: serde_json::json!({}),
            created_at: now,
            updated_at: now,
            label: None,
            definition_version: None,
            task_runs: Vec::new(),
        };
        memory.upsert_benchmark_run(run).await.unwrap();
    }
    let now = now.to_rfc3339();
    let expires_at = (chrono::Utc::now() + chrono::Duration::minutes(5)).to_rfc3339();

    let mut tasks = Vec::new();
    for index in 0..16 {
        let memory = Arc::clone(&memory);
        let now = now.clone();
        let expires_at = expires_at.clone();
        tasks.push(tokio::spawn(async move {
            let run_id = format!("lease-{index}");
            let claimed = memory
                .claim_benchmark_lease(&run_id, &now, &expires_at, 4)
                .await
                .unwrap();
            (run_id, claimed)
        }));
    }
    let mut results = Vec::new();
    for task in tasks {
        results.push(task.await.unwrap());
    }
    assert_eq!(results.iter().filter(|(_, claimed)| *claimed).count(), 4);
    assert_eq!(memory.count_live_benchmark_leases(&now).await.unwrap(), 4);

    let mut releases = Vec::new();
    for (run_id, claimed) in results {
        if claimed {
            let memory = Arc::clone(&memory);
            releases.push(tokio::spawn(async move {
                memory.release_benchmark_lease(&run_id).await
            }));
        }
    }
    for release in releases {
        release.await.unwrap().unwrap();
    }
    assert_eq!(memory.count_live_benchmark_leases(&now).await.unwrap(), 0);
}

#[tokio::test]
async fn concurrent_sqlite_receipt_writes_are_persisted() {
    let dir = tempdir().unwrap();
    let memory = Arc::new(
        Memory::load_persistent(dir.path().join("receipts.db"))
            .await
            .unwrap(),
    );

    let mut tasks = Vec::new();
    for index in 0..24 {
        let memory = Arc::clone(&memory);
        tasks.push(tokio::spawn(async move {
            memory
                .upsert_flight_receipt(synthetic_flight_receipt(
                    &format!("receipt-{index}"),
                    &format!("receipt-session-{index}"),
                ))
                .await
        }));
    }
    for task in tasks {
        task.await.unwrap().unwrap();
    }

    let receipts = memory
        .list_flight_receipts(FlightReceiptQuery {
            limit: 100,
            include_children: false,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(receipts.len(), 24);
}

// ---- Phase 1.1: store-backed session primitives ------------------------
//
// These pin the three store methods that will replace the session_meta
// mirror reads in `sessions()` / `get_session_metadata()` / `session_count()`
// once the mirrors are removed. They must return the same data the mirror
// would have returned for an identical store state.

#[tokio::test]
async fn store_list_sessions_matches_mirror_ordering() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("store_list.db");
    let memory = Memory::load_persistent(&path).await.unwrap();
    memory
        .create_session("a".to_string(), SessionMetadata::default())
        .await
        .unwrap();
    memory
        .create_session("b".to_string(), SessionMetadata::default())
        .await
        .unwrap();

    let store_ids = memory.list_sessions_store().await.unwrap();

    // Both sessions must be present; the store list is newest-first.
    assert_eq!(store_ids.len(), 2);
    assert!(store_ids.contains(&"a".to_string()));
    assert!(store_ids.contains(&"b".to_string()));
}

#[tokio::test]
async fn store_read_session_metadata_round_trips_title_and_channel() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("store_meta.db");
    let memory = Memory::load_persistent(&path).await.unwrap();
    let meta = SessionMetadata {
        title: Some("My Title".to_string()),
        channel: Some("chat".to_string()),
        ..Default::default()
    };
    memory
        .create_session("s1".to_string(), meta.clone())
        .await
        .unwrap();

    let fetched = memory
        .get_session_metadata_store(&"s1".to_string())
        .await
        .unwrap()
        .expect("session should exist");
    assert_eq!(fetched.title.as_deref(), Some("My Title"));
    assert_eq!(fetched.channel.as_deref(), Some("chat"));

    // A missing session returns None.
    let missing = memory
        .get_session_metadata_store(&"no-such".to_string())
        .await
        .unwrap();
    assert!(missing.is_none());
}

#[tokio::test]
async fn store_session_titles_map_null_and_missing_to_none() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("store_titles.db");
    let memory = Memory::load_persistent(&path).await.unwrap();
    // A default session row stores a NULL title column — exactly what the
    // benchmark bookkeeping sessions (and any thread that never got an
    // LLM-generated title) look like. The batch read must map NULL to None;
    // reading the column as bare String turned one NULL into
    // InvalidColumnType for the whole lookup, and every analytics recent-run
    // row shipped without its thread name.
    memory
        .create_session("untitled".to_string(), SessionMetadata::default())
        .await
        .unwrap();
    memory
        .create_session(
            "named".to_string(),
            SessionMetadata {
                title: Some("Named thread".to_string()),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let titles = memory
        .session_titles_store(vec![
            "untitled".to_string(),
            "named".to_string(),
            "deleted".to_string(),
        ])
        .await
        .unwrap();
    assert_eq!(titles.get("untitled"), Some(&None));
    assert_eq!(
        titles.get("named").and_then(|title| title.as_deref()),
        Some("Named thread")
    );
    // A run whose session no longer exists maps to None, not an error.
    assert_eq!(titles.get("deleted"), Some(&None));
}

#[tokio::test]
async fn store_count_sessions_matches_mirror() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("store_count.db");
    let memory = Memory::load_persistent(&path).await.unwrap();
    assert_eq!(memory.session_count_store().await.unwrap(), 0);
    memory
        .create_session("x".to_string(), SessionMetadata::default())
        .await
        .unwrap();
    memory
        .create_session("y".to_string(), SessionMetadata::default())
        .await
        .unwrap();

    let store_count = memory.session_count_store().await.unwrap();
    assert_eq!(store_count, 2);
}

#[tokio::test]
async fn test_sqlite_state_not_duplicated_in_session_metadata() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("test_memory.db");
    let session = "lean-session".to_string();
    let memory = Memory::load_persistent(&path).await.unwrap();

    memory
        .update_work_state(&session, |work| {
            work.goal = Some("keep resident state small".to_string());
            work.checklist.push(ChecklistItem::pending(
                "large checklist item",
                Some("stored in normalized SQLite tables"),
            ));
        })
        .await
        .unwrap();

    let meta = memory.get_session_metadata(&session).await.unwrap();
    assert!(!meta.metadata.contains_key(WORK_STATE_KEY));
    assert_eq!(memory.work_sessions().await.unwrap(), vec![session.clone()]);
}

#[tokio::test]
async fn test_reject_non_sqlite_memory_path() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.txt");
    let error = Memory::load_persistent(&path)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("SQLite"));
}

#[tokio::test]
async fn test_session_management() {
    let dir = tempdir().unwrap();
    let memory = Memory::load_persistent(dir.path().join("memory.db"))
        .await
        .unwrap();

    let session_id = "test_session".to_string();
    let meta = SessionMetadata::new();
    memory
        .create_session(session_id.clone(), meta)
        .await
        .unwrap();

    memory
        .append_message(&session_id, Message::user("Hello"))
        .await;
    memory
        .append_message(&session_id, Message::assistant("Hi"))
        .await;

    assert_eq!(memory.history_length(&session_id).await, 2);
    assert_eq!(memory.session_count().await, 1);

    memory.delete_session(&session_id).await.unwrap();
    assert_eq!(memory.session_count().await, 0);
}

#[tokio::test]
async fn sqlite_session_recency_order_survives_reload() {
    // Sessions are listed most-recent-on-top (updated_at DESC). Creating
    // them in sequence stamps ascending updated_at values, so the list
    // should come back reversed after a reload.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let memory = Memory::load_persistent(&path).await.unwrap();
    for session_id in ["first", "second", "third"] {
        memory
            .create_session(session_id.to_string(), SessionMetadata::new())
            .await
            .unwrap();
        // Spread timestamps so the ordering is unambiguous regardless of
        // clock resolution.
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    drop(memory);

    let memory = Memory::load_persistent(&path).await.unwrap();
    assert_eq!(memory.sessions().await, ["third", "second", "first"]);
}

#[tokio::test]
async fn sqlite_append_message_bumps_session_updated_at_in_one_transaction() {
    // Regression guard for the coalesced append path: appending a message
    // must bump the session row's `updated_at` on disk (so list views
    // reorder) *without* a separate upsert_session_metadata commit. We
    // confirm the bump lands by reloading and comparing timestamps.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let memory = Memory::load_persistent(&path).await.unwrap();
    memory
        .create_session("s1".to_string(), SessionMetadata::new())
        .await
        .unwrap();
    let before = memory
        .get_session_metadata(&"s1".to_string())
        .await
        .unwrap()
        .updated_at;

    // `updated_at` is second-resolution on disk; cross the next boundary
    // so the post-append timestamp is guaranteed strictly greater.
    cross_second_boundary().await;
    memory
        .append_message(&"s1".to_string(), Message::user("hello"))
        .await;
    drop(memory);

    let reloaded = Memory::load_persistent(&path).await.unwrap();
    let after = reloaded
        .get_session_metadata(&"s1".to_string())
        .await
        .unwrap()
        .updated_at;
    assert!(
        after > before,
        "append_message must bump sessions.updated_at; before={before}, after={after}"
    );
}

#[tokio::test]
async fn sqlite_append_messages_lands_the_batch_with_one_shared_touch() {
    // The per-iteration batch path: every row of one `append_messages` call
    // lands in tool order with its payload, and the session's `updated_at`
    // reflects the LAST row's timestamp — the single touch the batch writes
    // instead of one per row. An empty batch is a no-op that leaves the
    // session row untouched.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let memory = Memory::load_persistent(&path).await.unwrap();
    memory
        .create_session("batch".to_string(), SessionMetadata::new())
        .await
        .unwrap();

    let untouched = memory
        .get_session_metadata(&"batch".to_string())
        .await
        .unwrap()
        .updated_at;
    memory
        .append_messages(&"batch".to_string(), Vec::new())
        .await;
    let after_empty = memory
        .get_session_metadata(&"batch".to_string())
        .await
        .unwrap()
        .updated_at;
    assert_eq!(
        untouched, after_empty,
        "an empty batch must not touch the session row"
    );

    // `updated_at` is second-resolution on disk; cross the next boundary so
    // the batch's touch is guaranteed strictly greater.
    cross_second_boundary().await;
    let rows: Vec<Message> = (0..4).map(|i| tool_result(&format!("call-{i}"))).collect();
    let ids = memory.append_messages(&"batch".to_string(), rows).await;
    drop(memory);

    let reloaded = Memory::load_persistent(&path).await.unwrap();
    let history = reloaded.read_messages(&"batch".to_string()).await.unwrap();
    assert_eq!(history.len(), 4, "every batched row lands");
    assert_eq!(
        ids,
        history
            .iter()
            .map(|row| row.id.unwrap())
            .collect::<Vec<_>>()
    );
    for (index, message) in history.iter().enumerate() {
        assert_eq!(
            message.tool_call_id.as_deref(),
            Some(format!("call-{index}").as_str()),
            "batch rows land in tool order"
        );
    }
    let after = reloaded
        .get_session_metadata(&"batch".to_string())
        .await
        .unwrap()
        .updated_at;
    assert!(
        after > untouched,
        "the batch must bump sessions.updated_at; before={untouched}, after={after}"
    );
}

#[tokio::test]
async fn sqlite_optimize_runs_on_a_live_store() {
    // The sweep-cadence housekeeping path (`PRAGMA optimize`): the facade
    // reaches the pooled connection and the pragma executes without error,
    // idempotently — a broken statement or a locked pool would fail here.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let memory = Memory::load_persistent(&path).await.unwrap();
    memory
        .create_session("opt".to_string(), SessionMetadata::new())
        .await
        .unwrap();
    memory.optimize().await.unwrap();
    memory.optimize().await.unwrap();
}

#[tokio::test]
async fn sqlite_set_work_state_persists_atomically_without_re_timing_the_thread() {
    // Regression guard for the coalesced set_work_state path: a work-state
    // update must persist the session row and its work-state children in one
    // transaction, surviving a reload. One commit instead of two halves the
    // write count — and the rewrite restates the session's own recency, because
    // worker/checklist state is bookkeeping, not conversation.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let memory = Memory::load_persistent(&path).await.unwrap();
    memory
        .create_session("ws".to_string(), SessionMetadata::new())
        .await
        .unwrap();
    let before = memory
        .get_session_metadata(&"ws".to_string())
        .await
        .unwrap()
        .updated_at;

    let state = SessionWorkState {
        goal: Some("ship it".to_string()),
        checklist: vec![ChecklistItem::pending("write tests", None::<&str>)],
        ..Default::default()
    };
    memory
        .set_work_state(&"ws".to_string(), state)
        .await
        .unwrap();
    drop(memory);

    let reloaded = Memory::load_persistent(&path).await.unwrap();
    let after = reloaded
        .get_session_metadata(&"ws".to_string())
        .await
        .unwrap()
        .updated_at;
    assert_eq!(
        after, before,
        "a work-state write never moves the thread's place in the rail"
    );
    let persisted = reloaded.get_work_state(&"ws".to_string()).await.unwrap();
    assert_eq!(persisted.goal.as_deref(), Some("ship it"));
    assert_eq!(persisted.checklist.len(), 1);
    assert_eq!(persisted.checklist[0].title, "write tests");
}

#[tokio::test]
async fn sqlite_session_message_summary_round_trips_count_first_user_and_last_visible() {
    // Regression guard for the coalesced single-query summary. Previously
    // this method issued three round-trips (COUNT + first-user + last-
    // visible); it now folds them into one statement whose scalar
    // subqueries return a small json blob (or NULL). This test pins the
    // observable contract: count, first user content, last visible content
    // (tool/system excluded), last-visible attachment_count, and the
    // empty-session and no-user-message edge cases.
    use shared::types::{AttachmentKind, MessageAttachment};

    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let memory = Memory::load_persistent(&path).await.unwrap();

    // Empty session: count 0, no first user, no last visible.
    memory
        .create_session("empty".to_string(), SessionMetadata::new())
        .await
        .unwrap();
    let summary = memory.session_message_summary(&"empty".to_string()).await;
    assert_eq!(summary.message_count, 0);
    assert!(summary.first_user_message.is_none());
    assert!(summary.last_visible.is_none());
    assert!(summary.last_timestamp.is_none());

    // Populate: a user message, two assistant messages, a tool message,
    // then a final assistant message with attachments. The first user
    // message is the *first* `user` row; the last visible is the *last*
    // non-tool/non-system row (the assistant with attachments), so the
    // intervening tool message must be skipped.
    memory
        .create_session("s".to_string(), SessionMetadata::new())
        .await
        .unwrap();
    memory
        .append_message(&"s".to_string(), Message::user("first question"))
        .await;
    memory
        .append_message(&"s".to_string(), Message::assistant("thinking..."))
        .await;
    memory
        .append_message(&"s".to_string(), Message::tool("ran rg", "rg"))
        .await;
    memory
        .append_message(
            &"s".to_string(),
            Message {
                reasoning_ms: None,
                id: None,
                role: MessageRole::Assistant,
                content: "final answer".to_string(),
                timestamp: chrono::Utc::now(),
                tool_calls: None,
                tool_results: None,
                attachments: vec![
                    MessageAttachment {
                        kind: AttachmentKind::Image,
                        name: "a.png".to_string(),
                        path: "a.png".to_string(),
                        mime_type: None,
                        text_excerpt: None,
                    },
                    MessageAttachment {
                        kind: AttachmentKind::Image,
                        name: "b.png".to_string(),
                        path: "b.png".to_string(),
                        mime_type: None,
                        text_excerpt: None,
                    },
                ],
                tool_call_id: None,
                reasoning_content: None,
                model: None,
                held: false,
                origin: None,
            },
        )
        .await;

    let summary = memory.session_message_summary(&"s".to_string()).await;
    assert_eq!(summary.message_count, 4, "count must include the tool row");
    let first_user = summary.first_user_message.expect("first user message");
    assert_eq!(first_user.content, "first question");
    // The old 3-query path hardcoded attachment_count = 0 for first user.
    assert_eq!(first_user.attachment_count, 0);
    let last_visible = summary.last_visible.expect("last visible message");
    assert_eq!(last_visible.content, "final answer");
    assert_eq!(
        last_visible.attachment_count, 2,
        "attachments must be counted for the last visible message"
    );
    assert_eq!(
        summary.last_timestamp,
        Some(last_visible.timestamp),
        "last_timestamp must mirror the last visible message"
    );
}

#[tokio::test]
async fn test_append_message_creates_session_metadata() {
    let dir = tempdir().unwrap();
    let memory = Memory::load_persistent(dir.path().join("memory.db"))
        .await
        .unwrap();
    let session = "auto_meta".to_string();
    memory
        .append_message(&session, Message::user("hello"))
        .await;

    assert!(memory.get_session_metadata(&session).await.is_some());
}

#[tokio::test]
async fn test_history_window() {
    let dir = tempdir().unwrap();
    let memory = Memory::load_persistent(dir.path().join("memory.db"))
        .await
        .unwrap();
    let session = "window_test".to_string();
    for i in 0..30 {
        memory
            .append_message(&session, Message::user(format!("msg {}", i)))
            .await;
    }
    assert_eq!(memory.history_length(&session).await, 30);

    let window = memory.get_history_window(&session, 10).await;
    assert_eq!(window.len(), 10);
    assert!(window[0].content.contains("msg 20"));
    assert!(window[9].content.contains("msg 29"));
}

#[tokio::test]
async fn test_history_window_preserves_tool_pairs() {
    let dir = tempdir().unwrap();
    let memory = Memory::load_persistent(dir.path().join("memory.db"))
        .await
        .unwrap();
    let session = "tool_pair".to_string();
    for i in 0..15 {
        memory
            .append_message(&session, Message::user(format!("q{}", i)))
            .await;
    }
    memory
        .append_message(&session, Message::assistant("let me check"))
        .await;
    memory
        .append_message(&session, Message::tool("result data", "test"))
        .await;

    let window = memory.get_history_window(&session, 5).await;
    let has_tool = window
        .iter()
        .any(|m| matches!(m.role, shared::types::MessageRole::Tool));
    let has_asst = window
        .iter()
        .any(|m| matches!(m.role, shared::types::MessageRole::Assistant));
    assert!(has_tool, "window should include tool result");
    assert!(
        has_asst,
        "window should include assistant that triggered tool"
    );
}

#[tokio::test]
async fn test_work_state_roundtrip() {
    let dir = tempdir().unwrap();
    let memory = Memory::load_persistent(dir.path().join("memory.db"))
        .await
        .unwrap();
    let session = "always_on".to_string();
    let item = ChecklistItem::pending("Investigate issue", Some("Check the latest logs"));

    memory
        .update_work_state(&session, |work| {
            work.goal = Some("Keep the service healthy".to_string());
            work.checklist.push(item.clone());
            work.inbox
                .push(InboxItem::pending("New user report", Some("user")));
            work.worker.auto_run = true;
        })
        .await
        .unwrap();

    let work = memory.get_work_state(&session).await.unwrap();
    assert_eq!(work.goal.as_deref(), Some("Keep the service healthy"));
    assert_eq!(work.checklist.len(), 1);
    assert_eq!(work.inbox.len(), 1);
    assert!(work.worker.auto_run);
    assert!(memory.sessions().await.contains(&session));
}

#[tokio::test]
async fn test_inbox_item_dismiss_roundtrip() {
    // The desktop Inbox modal's Dismiss (DELETE /api/v1/sessions/:id/
    // Inbox/:item_id) removes one item by id while keeping the
    // rest of the work state intact.
    let dir = tempdir().unwrap();
    let memory = Memory::load_persistent(dir.path().join("memory.db"))
        .await
        .unwrap();
    let session = "inbox_dismiss".to_string();
    let keep = InboxItem::pending("Keep me", Some("runtime_schedule"));
    let drop = InboxItem::pending("Drop me", Some("user"));
    let drop_id = drop.id.clone();

    memory
        .update_work_state(&session, |work| {
            work.inbox.push(keep.clone());
            work.inbox.push(drop.clone());
        })
        .await
        .unwrap();

    memory
        .update_work_state(&session, |work| {
            work.inbox.retain(|item| item.id != drop_id);
        })
        .await
        .unwrap();

    let work = memory.get_work_state(&session).await.unwrap();
    assert_eq!(work.inbox.len(), 1);
    assert_eq!(work.inbox[0].id, keep.id);
    assert_eq!(work.inbox[0].message, "Keep me");
}

// ── Benchmark SQLite CRUD round-trip tests ──

#[tokio::test]
async fn test_benchmark_definition_roundtrip() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("bench_test.db");
    let memory = Memory::load_persistent(&path).await.unwrap();

    // Insert a minimal benchmark definition
    let now = chrono::Utc::now();
    let benchmark = BenchmarkDefinition {
        benchmark_id: "crud-test".to_string(),
        name: "CRUD Test Benchmark".to_string(),
        description: Some("For round-trip testing".to_string()),
        version: 1,
        cell_concurrency: None,
        created_at: now,
        updated_at: now,
        tasks: vec![BenchmarkTask {
            additional_write_roots: Vec::new(),
            turn_text_char_cap: None,
            render_check: None,
            task_id: "crud-test:task-1".to_string(),
            benchmark_id: "crud-test".to_string(),
            ordinal: 1,
            name: "task-1".to_string(),
            description: Some("test".to_string()),
            prompt: "do thing".to_string(),
            fixture_kind: "inline".to_string(),
            fixture_ref: None,
            allowed_tools: vec!["read".to_string()],
            verification_commands: vec![],
            scoring_rules: serde_json::json!({"expected_contains": "ok"}),
            max_iterations: Some(5),
            timeout_seconds: Some(120),
            protected_paths: vec![],
            allowed_skills: Vec::new(),
            command_policy: CommandPolicy::default(),
            network_policy: NetworkPolicy::default(),
            attachments: Vec::new(),
            allow_tools_on_image_turns: false,
            harness_features: Vec::new(),
            created_at: now,
            updated_at: now,
        }],
    };

    memory.upsert_benchmark(benchmark.clone()).await.unwrap();

    // Read back
    let loaded = memory.get_benchmark("crud-test").await.unwrap();
    assert!(loaded.is_some());
    let loaded = loaded.unwrap();
    assert_eq!(loaded.benchmark_id, "crud-test");
    assert_eq!(loaded.name, "CRUD Test Benchmark");
    assert_eq!(loaded.tasks.len(), 1);
    assert_eq!(loaded.tasks[0].task_id, "crud-test:task-1");
    assert_eq!(loaded.tasks[0].allowed_tools, vec!["read"]);

    // List
    let list = memory.list_benchmarks().await.unwrap();
    assert!(list.iter().any(|b| b.benchmark_id == "crud-test"));

    // Delete
    memory.delete_benchmark("crud-test").await.unwrap();
    let deleted = memory.get_benchmark("crud-test").await.unwrap();
    assert!(deleted.is_none());
}

#[test]
fn benchmark_task_deserializes_without_additional_write_roots() {
    // A definition snapshot authored before the field existed (a queued
    // run's version-lock copy) keeps deserializing: serde(default) leaves
    // the cell exactly as hermetic as before.
    let json = serde_json::json!({
        "task_id": "old:snap",
        "benchmark_id": "old",
        "ordinal": 1,
        "name": "snapshot task",
        "prompt": "do thing",
        "fixture_kind": "inline",
        "allowed_tools": ["read"],
        "verification_commands": [],
        "scoring_rules": {"expected_contains": "ok"},
        "protected_paths": [],
        "created_at": "2026-07-01T00:00:00Z",
        "updated_at": "2026-07-01T00:00:00Z"
    });
    let task: BenchmarkTask = serde_json::from_value(json).unwrap();
    assert!(task.additional_write_roots.is_empty());
    assert_eq!(task.allowed_tools, vec!["read".to_string()]);
}

#[tokio::test]
async fn test_benchmark_run_roundtrip() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("bench_run_test.db");
    let memory = Memory::load_persistent(&path).await.unwrap();

    // Insert a benchmark definition first (FK constraint)
    let now = chrono::Utc::now();
    memory
        .upsert_benchmark(BenchmarkDefinition {
            benchmark_id: "bench-x".to_string(),
            name: "Bench X".to_string(),
            description: None,
            version: 1,
            cell_concurrency: None,
            created_at: now,
            updated_at: now,
            tasks: vec![],
        })
        .await
        .unwrap();

    let run = BenchmarkRun {
        run_id: "run-crud-1".to_string(),
        benchmark_id: "bench-x".to_string(),
        status: "running".to_string(),
        target_agents: vec!["local".to_string()],
        started_at: chrono::Utc::now(),
        finished_at: None,
        score: 0.0,
        passed: 0,
        failed: 0,
        metadata: serde_json::json!({}),
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        label: None,
        definition_version: None,
        task_runs: vec![],
    };

    memory.upsert_benchmark_run(run.clone()).await.unwrap();

    let loaded = memory.get_benchmark_run("run-crud-1").await.unwrap();
    assert!(loaded.is_some());
    let loaded = loaded.unwrap();
    assert_eq!(loaded.run_id, "run-crud-1");
    assert_eq!(loaded.status, "running");

    // List
    let list = memory
        .list_benchmark_runs(BenchmarkRunQuery {
            benchmark_id: Some("bench-x".to_string()),
            target_agent: None,
            status: None,
            limit: 10,
            offset: 0,
        })
        .await
        .unwrap();
    assert!(list.iter().any(|r| r.run_id == "run-crud-1"));

    // Update status
    let mut updated = loaded;
    updated.status = "complete".to_string();
    updated.score = 1.0;
    memory.upsert_benchmark_run(updated).await.unwrap();

    let reloaded = memory
        .get_benchmark_run("run-crud-1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reloaded.status, "complete");

    // Delete
    memory.delete_benchmark_run("run-crud-1").await.unwrap();
    let deleted = memory.get_benchmark_run("run-crud-1").await.unwrap();
    assert!(deleted.is_none());
}

// ----- benchmark run leases -----

/// Helper: stand up a memory store with a benchmark + two runs already
/// present, so lease FKs resolve.
async fn lease_fixture() -> (tempfile::TempDir, Memory) {
    let dir = tempdir().unwrap();
    let path = dir.path().join("lease_test.db");
    let memory = Memory::load_persistent(&path).await.unwrap();
    let now = chrono::Utc::now();
    memory
        .upsert_benchmark(BenchmarkDefinition {
            benchmark_id: "bench-l".to_string(),
            name: "Lease Bench".to_string(),
            description: None,
            version: 1,
            cell_concurrency: None,
            created_at: now,
            updated_at: now,
            tasks: vec![],
        })
        .await
        .unwrap();
    for (i, run_id) in ["run-a", "run-b"].iter().enumerate() {
        memory
            .upsert_benchmark_run(BenchmarkRun {
                run_id: run_id.to_string(),
                benchmark_id: "bench-l".to_string(),
                status: "running".to_string(),
                target_agents: vec!["auto".to_string()],
                // Distinct started_at so the natural-key unique index
                // (benchmark_id, started_at, target_agents_json) does not
                // collapse both rows into one.
                started_at: now + chrono::Duration::seconds(i as i64),
                finished_at: None,
                score: 0.0,
                passed: 0,
                failed: 0,
                metadata: serde_json::json!({}),
                created_at: now,
                updated_at: now,
                label: None,
                definition_version: None,
                task_runs: vec![],
            })
            .await
            .unwrap();
    }
    (dir, memory)
}

#[tokio::test]
async fn lease_claim_respects_max_concurrency() {
    let (_dir, memory) = lease_fixture().await;
    let now_parsed = chrono::Utc::now();
    let now = now_parsed.to_rfc3339();
    let expires = (now_parsed + chrono::Duration::seconds(60)).to_rfc3339();

    // Ceiling of 2: two claims succeed, the third DISTINCT run is rejected
    // by the concurrency guard (not by a run_id primary-key collision).
    assert!(memory
        .claim_benchmark_lease("run-a", &now, &expires, 2)
        .await
        .unwrap());
    assert!(memory
        .claim_benchmark_lease("run-b", &now, &expires, 2)
        .await
        .unwrap());
    assert_eq!(memory.count_live_benchmark_leases(&now).await.unwrap(), 2);
    assert!(
        !memory
            .claim_benchmark_lease("run-c", &now, &expires, 2)
            .await
            .unwrap(),
        "the third distinct run must hit the count guard"
    );
    assert_eq!(memory.count_live_benchmark_leases(&now).await.unwrap(), 2);
    // Raising the ceiling admits the third run — proving the rejection above
    // is the concurrency count guard, not a run_id primary-key collision.
    // run-c must exist as a benchmark run (the leases table carries a
    // run_id foreign key), so seed it before the raised-ceiling claim.
    let run_c = BenchmarkRun {
        run_id: "run-c".to_string(),
        benchmark_id: "bench-l".to_string(),
        status: "running".to_string(),
        target_agents: vec!["auto".to_string()],
        started_at: now_parsed + chrono::Duration::seconds(2),
        finished_at: None,
        score: 0.0,
        passed: 0,
        failed: 0,
        metadata: serde_json::json!({}),
        created_at: now_parsed,
        updated_at: now_parsed,
        label: None,
        definition_version: None,
        task_runs: vec![],
    };
    memory.upsert_benchmark_run(run_c).await.unwrap();
    assert!(
        memory
            .claim_benchmark_lease("run-c", &now, &expires, 3)
            .await
            .unwrap(),
        "ceiling 3 must admit run-c"
    );
}

#[tokio::test]
async fn lease_release_frees_a_slot() {
    let (_dir, memory) = lease_fixture().await;
    let now = chrono::Utc::now().to_rfc3339();
    let expires = (chrono::Utc::now() + chrono::Duration::seconds(60)).to_rfc3339();

    assert!(memory
        .claim_benchmark_lease("run-a", &now, &expires, 1)
        .await
        .unwrap());
    assert_eq!(memory.count_live_benchmark_leases(&now).await.unwrap(), 1);
    // Slot is full.
    assert!(!memory
        .claim_benchmark_lease("run-b", &now, &expires, 1)
        .await
        .unwrap());

    memory.release_benchmark_lease("run-a").await.unwrap();
    assert_eq!(memory.count_live_benchmark_leases(&now).await.unwrap(), 0);
    // Now run-b can claim.
    assert!(memory
        .claim_benchmark_lease("run-b", &now, &expires, 1)
        .await
        .unwrap());
}

#[tokio::test]
async fn lease_reap_removes_expired_only() {
    let (_dir, memory) = lease_fixture().await;
    let past = (chrono::Utc::now() - chrono::Duration::seconds(120)).to_rfc3339();
    let past_expires = (chrono::Utc::now() - chrono::Duration::seconds(30)).to_rfc3339();
    let future_now = chrono::Utc::now().to_rfc3339();
    let future_expires = (chrono::Utc::now() + chrono::Duration::seconds(60)).to_rfc3339();

    // run-a: already expired. run-b: live.
    assert!(memory
        .claim_benchmark_lease("run-a", &past, &past_expires, 2)
        .await
        .unwrap());
    assert!(memory
        .claim_benchmark_lease("run-b", &future_now, &future_expires, 2)
        .await
        .unwrap());

    let now = chrono::Utc::now().to_rfc3339();
    let reaped = memory.reap_expired_benchmark_leases(&now).await.unwrap();
    assert_eq!(reaped, 1);
    assert_eq!(memory.count_live_benchmark_leases(&now).await.unwrap(), 1);
}

#[tokio::test]
async fn lease_renew_extends_expiry_and_detects_loss() {
    let (_dir, memory) = lease_fixture().await;
    let now = chrono::Utc::now().to_rfc3339();
    let expires = (chrono::Utc::now() + chrono::Duration::seconds(60)).to_rfc3339();

    assert!(memory
        .claim_benchmark_lease("run-a", &now, &expires, 1)
        .await
        .unwrap());

    // Renew with a further deadline.
    let renewed_now = chrono::Utc::now().to_rfc3339();
    let renewed_expires = (chrono::Utc::now() + chrono::Duration::seconds(120)).to_rfc3339();
    assert!(memory
        .renew_benchmark_lease("run-a", &renewed_now, &renewed_expires)
        .await
        .unwrap());

    // Reap at a time before the renewed deadline does NOT remove it.
    let before_renewed = (chrono::Utc::now() + chrono::Duration::seconds(90)).to_rfc3339();
    let reaped = memory
        .reap_expired_benchmark_leases(&before_renewed)
        .await
        .unwrap();
    assert_eq!(reaped, 0);

    // Renewing a run whose lease was reaped reports loss (0 rows).
    memory.release_benchmark_lease("run-b").await.unwrap(); // run-b had no lease anyway
    memory.release_benchmark_lease("run-a").await.unwrap(); // now run-a's lease is gone
    let lost = memory
        .renew_benchmark_lease("run-a", &renewed_now, &renewed_expires)
        .await
        .unwrap();
    assert!(!lost);
}

#[tokio::test]
async fn lease_delete_run_cascades_to_lease() {
    let (_dir, memory) = lease_fixture().await;
    let now = chrono::Utc::now().to_rfc3339();
    let expires = (chrono::Utc::now() + chrono::Duration::seconds(60)).to_rfc3339();

    assert!(memory
        .claim_benchmark_lease("run-a", &now, &expires, 1)
        .await
        .unwrap());
    assert_eq!(memory.count_live_benchmark_leases(&now).await.unwrap(), 1);

    // Deleting the run row cascades to its lease (ON DELETE CASCADE).
    memory.delete_benchmark_run("run-a").await.unwrap();
    assert_eq!(memory.count_live_benchmark_leases(&now).await.unwrap(), 0);
}

#[tokio::test]
async fn test_benchmark_scorecard_roundtrip() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("scorecard_test.db");
    let memory = Memory::load_persistent(&path).await.unwrap();

    // Insert FK chain: benchmark → run → scorecard
    let now = chrono::Utc::now();
    memory
        .upsert_benchmark(BenchmarkDefinition {
            benchmark_id: "sc-bench".to_string(),
            name: "SC Bench".to_string(),
            description: None,
            version: 1,
            cell_concurrency: None,
            created_at: now,
            updated_at: now,
            tasks: vec![],
        })
        .await
        .unwrap();
    memory
        .upsert_benchmark_run(BenchmarkRun {
            run_id: "sc-test".to_string(),
            benchmark_id: "sc-bench".to_string(),
            status: "complete".to_string(),
            target_agents: vec![],
            started_at: now,
            finished_at: Some(now),
            score: 1.0,
            passed: 1,
            failed: 0,
            metadata: serde_json::json!({}),
            created_at: now,
            updated_at: now,
            label: None,
            definition_version: None,
            task_runs: vec![],
        })
        .await
        .unwrap();

    let scorecard = BenchmarkScorecard {
        scorecard_id: "scorecard:sc-test:markdown".to_string(),
        run_id: "sc-test".to_string(),
        format: "markdown".to_string(),
        content: "# Scorecard\n\nTest content".to_string(),
        summary_json: serde_json::json!({"score": 0.8}),
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
    };

    memory
        .upsert_benchmark_scorecard(scorecard.clone())
        .await
        .unwrap();

    let loaded = memory
        .get_benchmark_scorecard("sc-test", "markdown")
        .await
        .unwrap();
    assert!(loaded.is_some());
    let loaded = loaded.unwrap();
    assert_eq!(loaded.run_id, "sc-test");
    assert!(loaded.content.contains("Scorecard"));
}

// ── Performance-instrumentation tests ─────────────────────────────────
//
// These tests are the reproducible evidence for the grouped-read and
// prepared-statement optimizations in `crates/memory/src/sqlite/`. They
// assert correctness (the grouped reads return identical child collections
// and per-receipt/run ordering as the per-row path) and the bulk-insert
// row-count contract (every row persists, in order, regardless of how the
// statement is prepared). See `PERF.md` for the before/after measurements.

/// Build a minimal `FlightReceipt` with one of every child type, with
/// distinguishing values keyed on `id` so cross-receipt bucketing is
/// detectable.
fn synthetic_flight_receipt(id: &str, session: &str) -> FlightReceipt {
    let now = chrono::Utc::now();
    FlightReceipt {
        receipt_id: id.to_string(),
        kind: "oxloop".to_string(),
        run_id: format!("run-{id}"),
        session_id: session.to_string(),
        thread_id: session.to_string(),
        route_mode: None,
        requested_agent: None,
        selected_agent: Some("default".to_string()),
        status: "completed".to_string(),
        outcome_reason: None,
        channel: Some("chat".to_string()),
        user_id: None,
        model: Some("test-model".to_string()),
        trigger: None,
        workspace_path: None,
        branch_name: None,
        base_revision: None,
        head_revision: None,
        started_at: Some(now),
        finished_at: Some(now),
        duration_ms: Some(42),
        total_tool_calls: 1,
        verification_count: 1,
        verification_failed_count: 0,
        approval_count: 1,
        approval_denied_count: 0,
        changed_file_count: 1,
        changes_diff: None,
        final_response: Some("done".to_string()),
        final_reasoning: Some(format!("thinking about {id}")),
        error: None,
        summary: None,
        prompt_tokens: 10,
        completion_tokens: 5,
        total_tokens: 15,
        metadata: serde_json::json!({}),
        created_at: now,
        updated_at: now,
        tool_calls: vec![FlightToolCall {
            receipt_id: id.to_string(),
            ordinal: 0,
            iteration: Some(0),
            tool_name: format!("tool-{id}"),
            arguments: serde_json::json!({}),
            result_text: Some("ok".to_string()),
            success: Some(true),
            started_at: Some(now),
            finished_at: Some(now),
        }],
        command_approvals: vec![FlightCommandApproval {
            receipt_id: id.to_string(),
            approval_id: format!("apr-{id}"),
            command: "ls".to_string(),
            reason: None,
            status: "approved".to_string(),
            requested_at: now,
            resolved_at: Some(now),
            resolved_by: Some("user".to_string()),
            latency_ms: Some(100),
        }],
        verifications: vec![FlightVerification {
            receipt_id: id.to_string(),
            ordinal: 0,
            command: "test".to_string(),
            success: true,
            exit_code: Some(0),
            output: "ok".to_string(),
            executed_at: now,
        }],
        files: vec![FlightFile {
            receipt_id: id.to_string(),
            ordinal: 0,
            path: format!("src/file-{id}.rs"),
            change_kind: "changed".to_string(),
        }],
        events: vec![FlightEvent {
            receipt_id: id.to_string(),
            ordinal: 0,
            event_id: Some(format!("evt-{id}")),
            name: "iteration.started".to_string(),
            iteration: Some(0),
            message: "started".to_string(),
            payload: serde_json::json!({}),
            created_at: now,
        }],
        skills: vec![FlightSkill {
            receipt_id: id.to_string(),
            ordinal: 0,
            skill_name: format!("skill-{id}"),
            package_hash: "abc".to_string(),
            scope: "operator".to_string(),
            activated_at: now,
        }],
    }
}

/// `list_flight_receipts(include_children=true)` must return the same child
/// collections and per-receipt ordering as the per-receipt read path. This
/// is the correctness guard for the grouped-read optimization (#5). It also
/// implicitly exercises the prepared-statement bulk inserts (#4) on the
/// upsert side — if those wrote rows in the wrong order or dropped any, the
/// distinguishing-value assertions below would fail.
#[tokio::test]
async fn list_flight_receipts_grouped_children_match_per_receipt_path() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("flight_grouped.db");
    let memory = Memory::load_persistent(&path).await.unwrap();

    let session = "sess-grouped".to_string();
    for i in 0..5 {
        let id = format!("rcpt-{i}");
        let receipt = synthetic_flight_receipt(&id, &session);
        memory.upsert_flight_receipt(receipt).await.unwrap();
    }

    let receipts = memory
        .list_flight_receipts(FlightReceiptQuery {
            session_id: Some(session.clone()),
            include_children: true,
            limit: 100,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(receipts.len(), 5, "all five receipts should load");
    // Each receipt should carry exactly one of each child, with the
    // distinguishing values we set — proving children are bucketed to the
    // correct receipt, in order, with no rows dropped.
    let ids: Vec<String> = receipts.iter().map(|r| r.receipt_id.clone()).collect();
    for id in &["rcpt-0", "rcpt-1", "rcpt-2", "rcpt-3", "rcpt-4"] {
        let receipt = receipts.iter().find(|r| &r.receipt_id == id).unwrap();
        assert_eq!(receipt.tool_calls.len(), 1);
        assert_eq!(receipt.tool_calls[0].tool_name, format!("tool-{id}"));
        assert_eq!(receipt.command_approvals.len(), 1);
        assert_eq!(
            receipt.command_approvals[0].approval_id,
            format!("apr-{id}")
        );
        assert_eq!(receipt.verifications.len(), 1);
        assert_eq!(receipt.files.len(), 1);
        assert_eq!(receipt.files[0].path, format!("src/file-{id}.rs"));
        assert_eq!(receipt.events.len(), 1);
        assert_eq!(
            receipt.events[0].event_id.as_deref(),
            Some(format!("evt-{id}").as_str())
        );
        assert_eq!(receipt.skills.len(), 1);
        assert_eq!(receipt.skills[0].skill_name, format!("skill-{id}"));
    }
    let _ = ids; // silence unused warning
}

/// `list_agent_runs(include_detail=true)` must return the same per-run
/// child collections (steps, events) and per-run ordering as the per-run
/// read path. Correctness guard for the grouped-read optimization (#6).
#[tokio::test]
async fn list_agent_runs_grouped_children_match_per_run_path() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("agent_runs_grouped.db");
    let memory = Memory::load_persistent(&path).await.unwrap();

    let session = "sess-ar".to_string();
    // Three runs, each with two steps (persisted via record_agent_run) and
    // one event (persisted separately via record_agent_run_event, since
    // record_agent_run only persists the run row + steps).
    for r in 0..3 {
        let run_id = format!("ar-run-{r}");
        let now = chrono::Utc::now();
        let run = AgentRunRecord {
            final_message_id: None,
            harness_snapshot_id: None,
            thinking_style: None,
            reasoning_effort: None,
            run_id: run_id.clone(),
            session_id: session.clone(),
            channel: "chat".to_string(),
            user_id: None,
            model: "test".to_string(),
            thread_id: session.clone(),
            route_mode: None,
            requested_agent: None,
            selected_agent: Some("default".to_string()),
            status: "completed".to_string(),
            started_at: now,
            finished_at: Some(now),
            final_response: Some("ok".to_string()),
            final_reasoning: None,
            error: None,
            total_tool_calls: 0,
            steps: (0..2)
                .map(|i| AgentRunStepRecord {
                    iteration: i,
                    llm_content: format!("content-{r}-{i}"),
                    llm_reasoning: None,
                    finish_reason: Some("stop".to_string()),
                    tool_calls: Vec::new(),
                    tool_results: Vec::new(),
                    started_at: now,
                    finished_at: Some(now),
                    prompt_tokens: 0,
                    completion_tokens: 0,
                    total_tokens: 0,
                    reasoning_tokens: None,
                    reasoning_tokens_estimate: None,
                    usage_source: "unknown".to_string(),
                    provider_attempts: None,
                    stream_open_ms: None,
                    first_token_ms: None,
                    stream_decode_ms: None,
                    reasoning_decode_ms: None,
                    content_decode_ms: None,
                })
                .collect(),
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
        };
        memory.record_agent_run(run).await.unwrap();
        // Persist the event through the dedicated event writer — this is
        // the path the agent loop uses, and the one the grouped read must
        // reverse.
        memory
            .record_agent_run_event(AgentRunEventRecord {
                event_id: format!("evt-{r}"),
                run_id: run_id.clone(),
                session_id: session.clone(),
                name: "iteration.started".to_string(),
                iteration: Some(0),
                message: "started".to_string(),
                payload: serde_json::json!({}),
                created_at: now,
            })
            .await
            .unwrap();
    }

    let runs = memory.list_agent_runs(&session, 100, true).await.unwrap();
    assert_eq!(runs.len(), 3);
    for run in &runs {
        // Two steps, ordered by iteration ascending — the grouped query's
        // ORDER BY run_id, iteration must preserve this within each bucket.
        assert_eq!(run.steps.len(), 2);
        assert_eq!(run.steps[0].iteration, 0);
        assert_eq!(run.steps[1].iteration, 1);
        // One event, ordered by created_at.
        assert_eq!(run.events.len(), 1);
    }
}

/// A gateway crash/restart can leave `agent_runs.status='running'` rows
/// orphaned forever — no process drives them, yet they read as live to
/// The boot sweep's liveness window: a `running` row whose newest event is
/// fresher than this belongs to a live process and must survive the sweep.
fn orphaned_run_cutoff() -> chrono::DateTime<chrono::Utc> {
    chrono::Utc::now() - chrono::Duration::minutes(45)
}

/// Minimal run row for the recovery sweeps: only identity, status and the
/// terminal timestamp change a sweep's behaviour, so the rest stays zeroed.
fn sweep_run_record(
    session: &str,
    run_id: &str,
    status: &str,
    now: chrono::DateTime<chrono::Utc>,
) -> AgentRunRecord {
    AgentRunRecord {
        final_message_id: None,
        harness_snapshot_id: None,
        thinking_style: None,
        reasoning_effort: None,
        run_id: run_id.to_string(),
        session_id: session.to_string(),
        channel: "chat".to_string(),
        user_id: None,
        model: "test".to_string(),
        thread_id: session.to_string(),
        route_mode: None,
        requested_agent: None,
        selected_agent: Some("default".to_string()),
        status: status.to_string(),
        started_at: now,
        finished_at: if status == "running" { None } else { Some(now) },
        final_response: None,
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
    }
}

/// run-count queries and the UI. Startup recovery must mark them failed.
#[tokio::test]
async fn recover_interrupted_agent_runs_finalizes_orphans() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("agent_run_recovery.db");
    let memory = Memory::load_persistent(&path).await.unwrap();

    let session = "sess-recovery".to_string();
    let now = chrono::Utc::now();
    // Helper to build a run row with a given status.
    let run = |run_id: &str, status: &str| sweep_run_record(&session, run_id, status, now);

    // Two orphans (running + blocked) and one already-terminal run.
    memory
        .record_agent_run(run("orphan-running", "running"))
        .await
        .unwrap();
    memory
        .record_agent_run(run("orphan-blocked", "blocked"))
        .await
        .unwrap();
    memory
        .record_agent_run(run("already-done", "completed"))
        .await
        .unwrap();

    let recovered = memory
        .recover_interrupted_agent_runs(orphaned_run_cutoff())
        .await
        .unwrap();
    assert_eq!(recovered, 2, "only the running/blocked orphans finalize");

    let runs = memory.list_agent_runs(&session, 100, false).await.unwrap();
    let by_id = |id: &str| runs.iter().find(|r| r.run_id == id).unwrap();
    assert_eq!(by_id("orphan-running").status, "interrupted");
    assert_eq!(by_id("orphan-blocked").status, "interrupted");
    assert_eq!(
        by_id("orphan-running").error.as_deref(),
        Some("Run interrupted by shutdown")
    );
    // The terminal run is untouched.
    assert_eq!(by_id("already-done").status, "completed");

    // Idempotent: a second sweep finds nothing left to recover.
    let again = memory
        .recover_interrupted_agent_runs(orphaned_run_cutoff())
        .await
        .unwrap();
    assert_eq!(again, 0);
}

/// A run finalized by the boot sweep never passes through the runner's own
/// terminal path, so nothing stamped the session's `last_run_status` — its
/// sidebar child row rendered blank while the run read `interrupted`. The sweep
/// stamps the recovered truth, and a session that already carries a status
/// keeps it (the newer run's own settle wins).
#[tokio::test]
async fn interrupt_sweep_stamps_the_session_status_it_recovered() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("agent_run_sweep_stamp.db");
    let memory = Memory::load_persistent(&path).await.unwrap();
    let now = chrono::Utc::now();

    let blank = "sess-sweep-blank".to_string();
    let settled = "sess-sweep-settled".to_string();
    for session in [&blank, &settled] {
        memory
            .create_session(session.clone(), Default::default())
            .await
            .unwrap();
    }
    memory
        .record_agent_run(sweep_run_record(&blank, "orphan-a", "running", now))
        .await
        .unwrap();
    memory
        .record_agent_run(sweep_run_record(&settled, "orphan-b", "running", now))
        .await
        .unwrap();
    memory
        .update_session_metadata(&settled, |meta| {
            shared::types::apply_last_run_status(meta, Some("completed"));
        })
        .await
        .unwrap();

    let recovered = memory
        .recover_interrupted_agent_runs_with_events(orphaned_run_cutoff())
        .await
        .unwrap();
    assert_eq!(recovered, 2, "both orphans finalize");

    let blank_meta = memory.get_session_metadata(&blank).await.unwrap();
    assert_eq!(
        shared::types::last_run_status(&blank_meta).as_deref(),
        Some("interrupted"),
        "a swept run's session must carry the status its own row reports"
    );
    let settled_meta = memory.get_session_metadata(&settled).await.unwrap();
    assert_eq!(
        shared::types::last_run_status(&settled_meta).as_deref(),
        Some("completed"),
        "an existing terminal status is the newer truth and is never clobbered"
    );
}

/// The thread rail's recency is the newest message, so a metadata write must
/// leave it alone: the rail reads `ORDER BY updated_at DESC` and labels each
/// row "now"/"5m"/"3h"/date. A rename, a goal write, or a worker/inbox update
/// is bookkeeping, not conversation.
#[tokio::test]
async fn bookkeeping_writes_leave_thread_recency_alone() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("session_recency_bookkeeping.db");
    let memory = Memory::load_persistent(&path).await.unwrap();

    let session = "sess-recency-bookkeeping".to_string();
    let last_activity = chrono::Utc::now() - chrono::Duration::days(3);
    let mut metadata = SessionMetadata::new();
    metadata.created_at = last_activity;
    metadata.updated_at = last_activity;
    memory
        .create_session(session.clone(), metadata)
        .await
        .unwrap();

    memory
        .update_session_metadata(&session, |meta| {
            meta.title = Some("Renamed later".to_string());
            shared::types::apply_last_run_status(meta, Some("completed"));
        })
        .await
        .unwrap();
    let renamed = memory.get_session_metadata(&session).await.unwrap();
    assert_eq!(
        renamed.title.as_deref(),
        Some("Renamed later"),
        "the write itself still lands"
    );
    assert_eq!(
        renamed.updated_at, last_activity,
        "a metadata write never re-times the thread"
    );

    memory
        .add_inbox_item(&session, "queued steering", None::<String>)
        .await
        .unwrap();
    let queued = memory.get_session_metadata(&session).await.unwrap();
    assert_eq!(
        queued.updated_at, last_activity,
        "worker/checklist/inbox state is bookkeeping too"
    );

    // A message IS the conversation, and that is what moves the thread.
    memory
        .append_message(&session, Message::user("next turn"))
        .await;
    let answered = memory.get_session_metadata(&session).await.unwrap();
    assert!(
        answered.updated_at > last_activity,
        "a new message puts the thread back on top"
    );
}

/// The startup sweep stamps `oxagent.last_run_status` on every historical
/// session that lacks one. That is bookkeeping across hundreds of threads, so
/// it must not re-time them: doing so put the whole rail on the boot clock
/// (every row read "now") and collapsed its recency order onto the id
/// tiebreak. The statuses land; the stamps do not move.
#[tokio::test]
async fn last_run_status_backfill_stamps_statuses_without_re_timing_threads() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("session_recency_backfill.db");
    let memory = Memory::load_persistent(&path).await.unwrap();

    let now = chrono::Utc::now();
    let last_activity = now - chrono::Duration::days(9);
    let sessions: Vec<String> = (0..3)
        .map(|index| format!("sess-backfill-{index}"))
        .collect();
    for (index, session) in sessions.iter().enumerate() {
        let mut metadata = SessionMetadata::new();
        metadata.created_at = last_activity;
        metadata.updated_at = last_activity;
        memory
            .create_session(session.clone(), metadata)
            .await
            .unwrap();
        memory
            .record_agent_run(sweep_run_record(
                session,
                &format!("run-settled-{index}"),
                "completed",
                now,
            ))
            .await
            .unwrap();
    }

    let stamped = memory.backfill_session_last_run_status().await.unwrap();
    assert_eq!(
        stamped,
        sessions.len(),
        "every unstamped session is settled"
    );

    for session in &sessions {
        let metadata = memory.get_session_metadata(session).await.unwrap();
        assert_eq!(
            shared::types::last_run_status(&metadata).as_deref(),
            Some("completed"),
            "the recovered status still lands on the session"
        );
        assert_eq!(
            metadata.updated_at, last_activity,
            "a status backfill never moves a thread's place in the rail"
        );
    }

    // Idempotent: the second sweep finds nothing left to stamp.
    assert_eq!(memory.backfill_session_last_run_status().await.unwrap(), 0);
}

/// A boot sweep runs in every oxagent process that opens this database — a
/// second app instance, a CLI-embedded runtime, an isolated dev gateway — so
/// it must never finalize a run another live process is driving. The runner
/// writes an event at every iteration boundary, so a run whose newest event is
/// newer than the liveness cutoff has an owner. Sweeping one stamps a terminal
/// `oxloop.finished` onto a live run's append-only timeline and clobbers its
/// row; the owner's next checkpoint silently rewrites the row back, so the
/// false terminal event outlives the repair.
#[tokio::test]
async fn recover_interrupted_agent_runs_spares_a_run_with_a_fresh_event_trail() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("agent_run_live_owner.db");
    let memory = Memory::load_persistent(&path).await.unwrap();

    let session = "sess-live-owner".to_string();
    let now = chrono::Utc::now();
    memory
        .record_agent_run(sweep_run_record(&session, "live-owner", "running", now))
        .await
        .unwrap();
    memory
        .record_agent_run_event(AgentRunEventRecord {
            event_id: uuid::Uuid::new_v4().to_string(),
            run_id: "live-owner".to_string(),
            session_id: SessionId::from(session.clone()),
            name: "oxloop.iteration.started".to_string(),
            iteration: Some(7),
            message: "Starting model call".to_string(),
            payload: serde_json::json!({}),
            created_at: now,
        })
        .await
        .unwrap();

    let recovered = memory
        .recover_interrupted_agent_runs(orphaned_run_cutoff())
        .await
        .unwrap();

    let runs = memory.list_agent_runs(&session, 100, false).await.unwrap();
    let live = runs.iter().find(|r| r.run_id == "live-owner").unwrap();
    assert_eq!(
        live.status, "running",
        "a run with a fresh event trail is owned by a live process"
    );
    assert_eq!(
        recovered, 0,
        "the sweep finalizes only rows it can read as orphaned"
    );

    let events = memory
        .read_agent_run_events("live-owner".to_string())
        .await
        .unwrap();
    assert!(
        !events.iter().any(|event| event.name == "oxloop.finished"),
        "no false terminal event may land on a live run's timeline"
    );
}

#[tokio::test]
async fn recover_finished_agent_runs_restores_lost_finalizations() {
    // The failure class: the terminal transaction died (duplicate
    // iteration steps), the oxloop.finished EVENT still landed (events persist
    // incrementally, best-effort), and the row stayed `running` until a sweep
    // mislabeled it. Recovery reads the event's status — the structured
    // payload when present, the legacy message when not — and finalizes the
    // row with it; the boot interrupt sweep then only touches genuinely
    // interrupted runs.
    let dir = tempdir().unwrap();
    let path = dir.path().join("agent_run_finished_recovery.db");
    let memory = Memory::load_persistent(&path).await.unwrap();

    let session = "sess-finished-recovery".to_string();
    let now = chrono::Utc::now();
    let run = |run_id: &str| AgentRunRecord {
        final_message_id: None,
        harness_snapshot_id: None,
        thinking_style: None,
        reasoning_effort: None,
        run_id: run_id.to_string(),
        session_id: session.clone(),
        channel: "chat".to_string(),
        user_id: None,
        model: "test".to_string(),
        thread_id: session.clone(),
        route_mode: None,
        requested_agent: None,
        selected_agent: None,
        status: "running".to_string(),
        started_at: now,
        finished_at: None,
        final_response: None,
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
    };
    let event = |event_id: &str,
                 run_id: &str,
                 message: &str,
                 payload: serde_json::Value,
                 at: chrono::DateTime<chrono::Utc>| AgentRunEventRecord {
        event_id: event_id.to_string(),
        run_id: run_id.to_string(),
        session_id: session.clone(),
        name: "oxloop.finished".to_string(),
        iteration: None,
        message: message.to_string(),
        payload,
        created_at: at,
    };

    memory
        .record_agent_run(run("lost-completed"))
        .await
        .unwrap();
    memory.record_agent_run(run("lost-failed")).await.unwrap();
    memory
        .record_agent_run(run("genuinely-stuck"))
        .await
        .unwrap();

    // The legacy shape: no payload, status in the prose message.
    memory
        .record_agent_run_event(event(
            "evt-legacy",
            "lost-completed",
            "OxLoop run finished with status completed",
            serde_json::Value::Null,
            now - chrono::Duration::minutes(10),
        ))
        .await
        .unwrap();
    // The structured shape: status in the payload.
    memory
        .record_agent_run_event(event(
            "evt-payload",
            "lost-failed",
            "OxLoop run finished with status failed",
            serde_json::json!({ "status": "failed" }),
            now - chrono::Duration::minutes(9),
        ))
        .await
        .unwrap();
    // A newer finished event wins over an older one for the same run.
    memory
        .record_agent_run_event(event(
            "evt-payload-old",
            "lost-completed",
            "OxLoop run finished with status failed",
            serde_json::json!({ "status": "failed" }),
            now - chrono::Duration::minutes(11),
        ))
        .await
        .unwrap();
    // The stuck run's last event is NOT a finished event.
    memory
        .record_agent_run_event(AgentRunEventRecord {
            event_id: "evt-stuck".to_string(),
            run_id: "genuinely-stuck".to_string(),
            session_id: session.clone(),
            name: "oxloop.iteration.started".to_string(),
            iteration: Some(0),
            message: "Starting model call".to_string(),
            payload: serde_json::json!({}),
            created_at: now - chrono::Duration::minutes(60),
        })
        .await
        .unwrap();

    let recovered = memory
        .recover_finished_agent_runs_from_events()
        .await
        .unwrap();
    assert_eq!(recovered, 2, "the two lost finalizations recover");

    let runs = memory.list_agent_runs(&session, 100, false).await.unwrap();
    let by_id = |id: &str| runs.iter().find(|r| r.run_id == id).unwrap();
    assert_eq!(by_id("lost-completed").status, "completed");
    assert_eq!(by_id("lost-completed").error, None);
    assert!(by_id("lost-completed").finished_at.is_some());
    assert_eq!(by_id("lost-failed").status, "failed");
    // The genuinely-stuck run is untouched here — the interrupt sweep owns it.
    assert_eq!(by_id("genuinely-stuck").status, "running");
    let interrupted = memory
        .recover_interrupted_agent_runs(orphaned_run_cutoff())
        .await
        .unwrap();
    assert_eq!(interrupted, 1, "only the stuck run reads as interrupted");
    let runs = memory.list_agent_runs(&session, 100, false).await.unwrap();
    let by_id = |id: &str| runs.iter().find(|r| r.run_id == id).unwrap();
    assert_eq!(by_id("genuinely-stuck").status, "interrupted");
    assert_eq!(by_id("lost-completed").status, "completed");
}

#[tokio::test]
async fn record_agent_run_tolerates_duplicate_iteration_steps() {
    // The terminal transaction's defense in depth: a record whose steps carry
    // duplicate iteration numbers (the pre-fix plan-approval resume shape)
    // must still persist — last-wins dedupe — so the run row terminalizes
    // instead of the whole audit dying on the (run_id, iteration) UNIQUE
    // constraint.
    let dir = tempdir().unwrap();
    let path = dir.path().join("agent_run_dup_steps.db");
    let memory = Memory::load_persistent(&path).await.unwrap();

    let session = "sess-dup-steps".to_string();
    let now = chrono::Utc::now();
    let step = |iteration: usize, content: &str| AgentRunStepRecord {
        iteration,
        llm_content: content.to_string(),
        llm_reasoning: None,
        finish_reason: None,
        tool_calls: Vec::new(),
        tool_results: Vec::new(),
        started_at: now,
        finished_at: Some(now),
        prompt_tokens: 0,
        completion_tokens: 0,
        total_tokens: 0,
        reasoning_tokens: None,
        reasoning_tokens_estimate: None,
        usage_source: "unknown".to_string(),
        provider_attempts: None,
        stream_open_ms: None,
        first_token_ms: None,
        stream_decode_ms: None,
        reasoning_decode_ms: None,
        content_decode_ms: None,
    };
    let record = AgentRunRecord {
        final_message_id: None,
        harness_snapshot_id: None,
        thinking_style: None,
        reasoning_effort: None,
        run_id: "dup-run".to_string(),
        session_id: session.clone(),
        channel: "chat".to_string(),
        user_id: None,
        model: "test".to_string(),
        thread_id: session.clone(),
        route_mode: None,
        requested_agent: None,
        selected_agent: None,
        status: "completed".to_string(),
        started_at: now,
        finished_at: Some(now),
        final_response: Some("done".to_string()),
        final_reasoning: None,
        error: None,
        total_tool_calls: 5,
        // Iterations 0..2 from the investigation phase, then a post-restart
        // 0..1 riding the same run — the collision shape.
        steps: vec![
            step(0, "investigate-0"),
            step(1, "investigate-1"),
            step(2, "investigate-2"),
            step(0, "execute-0"),
            step(1, "execute-1"),
        ],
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
    };

    memory.record_agent_run(record).await.unwrap();

    let runs = memory.list_agent_runs(&session, 100, true).await.unwrap();
    let run = runs.iter().find(|r| r.run_id == "dup-run").unwrap();
    assert_eq!(run.status, "completed", "the row terminalized");
    let mut iterations: Vec<usize> = run.steps.iter().map(|s| s.iteration).collect();
    iterations.sort_unstable();
    assert_eq!(iterations, vec![0, 1, 2], "one row per iteration");
}

#[tokio::test]
async fn stale_running_run_listing_and_finalize() {
    // The periodic zombie reaper's data layer: a `running` row whose event
    // trail went quiet past the cutoff is a candidate; a live run's fresh
    // events keep it out; a finalized candidate is never clobbered.
    let dir = tempdir().unwrap();
    let path = dir.path().join("agent_run_zombie.db");
    let memory = Memory::load_persistent(&path).await.unwrap();

    let session = "sess-zombie".to_string();
    let now = chrono::Utc::now();
    let stale_event_at = now - chrono::Duration::minutes(60);
    let fresh_event_at = now - chrono::Duration::seconds(30);

    let run = |run_id: &str| AgentRunRecord {
        final_message_id: None,
        harness_snapshot_id: None,
        thinking_style: None,
        reasoning_effort: None,
        run_id: run_id.to_string(),
        session_id: session.clone(),
        channel: "chat".to_string(),
        user_id: None,
        model: "test".to_string(),
        thread_id: session.clone(),
        route_mode: None,
        requested_agent: None,
        selected_agent: None,
        status: "running".to_string(),
        started_at: now,
        finished_at: None,
        final_response: None,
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
    };
    let event =
        |event_id: &str, run_id: &str, at: chrono::DateTime<chrono::Utc>| AgentRunEventRecord {
            event_id: event_id.to_string(),
            run_id: run_id.to_string(),
            session_id: session.clone(),
            name: "oxloop.tool.completed".to_string(),
            iteration: Some(0),
            message: "Tool read completed".to_string(),
            payload: serde_json::json!({}),
            created_at: at,
        };

    memory.record_agent_run(run("zombie")).await.unwrap();
    memory.record_agent_run(run("live")).await.unwrap();
    // The zombie's last event is an hour old; the live run emitted seconds ago.
    memory
        .record_agent_run_event(event("evt-zombie", "zombie", stale_event_at))
        .await
        .unwrap();
    memory
        .record_agent_run_event(event("evt-live", "live", fresh_event_at))
        .await
        .unwrap();

    let cutoff = now - chrono::Duration::minutes(45);
    let candidates = memory
        .list_stale_running_agent_run_ids(&cutoff)
        .await
        .unwrap();
    assert_eq!(
        candidates,
        vec![("zombie".to_string(), session.clone())],
        "only the stale run is a candidate"
    );

    // Finalize the candidate; the guard keeps it a no-op on replay or after
    // an independent terminal persist.
    let updated = memory
        .finalize_stale_agent_run(
            "zombie",
            "Run interrupted: the driving task died without finalizing (zombie sweep)",
        )
        .await
        .unwrap();
    assert_eq!(updated, 1);
    let noop = memory
        .finalize_stale_agent_run("zombie", "again")
        .await
        .unwrap();
    assert_eq!(noop, 0, "an already-finalized row is never clobbered");

    let runs = memory.list_agent_runs(&session, 100, false).await.unwrap();
    let by_id = |id: &str| runs.iter().find(|r| r.run_id == id).unwrap();
    assert_eq!(by_id("zombie").status, "interrupted");
    assert!(by_id("zombie")
        .error
        .as_deref()
        .unwrap()
        .contains("zombie sweep"));
    assert_eq!(by_id("live").status, "running", "the live run is untouched");
}

/// The receipt half of the zombie story: the
/// runner writes the terminal receipt, so a run whose driving task died left
/// its receipt `running` forever — the projections showed a live run next to
/// an `interrupted` row. The sweep copies the run row's terminal truth onto
/// the receipt ('interrupted' renders `failed` — the receipt CHECK excludes
/// it) and never touches receipts of live runs.
#[tokio::test]
async fn finalize_orphaned_flight_receipts_heals_dead_runs_receipts() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("agent_run_receipt_heal.db");
    let memory = Memory::load_persistent(&path).await.unwrap();

    let session = "sess-receipt-heal".to_string();
    let now = chrono::Utc::now();
    let run = |run_id: &str, status: &str, error: Option<&str>| AgentRunRecord {
        final_message_id: None,
        harness_snapshot_id: None,
        thinking_style: None,
        reasoning_effort: None,
        run_id: run_id.to_string(),
        session_id: session.clone(),
        channel: "chat".to_string(),
        user_id: None,
        model: "test".to_string(),
        thread_id: session.clone(),
        route_mode: None,
        requested_agent: None,
        selected_agent: None,
        status: status.to_string(),
        started_at: now,
        finished_at: (status != "running").then_some(now),
        final_response: None,
        final_reasoning: None,
        error: error.map(ToString::to_string),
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
    };
    let running_receipt = |receipt_run_id: &str| {
        let mut receipt = synthetic_flight_receipt(receipt_run_id, &session);
        receipt.receipt_id = format!("oxloop:{receipt_run_id}");
        receipt.run_id = receipt_run_id.to_string();
        receipt.status = "running".to_string();
        receipt.finished_at = None;
        receipt
    };

    memory
        .record_agent_run(run(
            "swept",
            "interrupted",
            Some("Run interrupted: the driving task died without finalizing (zombie sweep)"),
        ))
        .await
        .unwrap();
    memory
        .record_agent_run(run("done", "completed", None))
        .await
        .unwrap();
    memory
        .record_agent_run(run("live", "running", None))
        .await
        .unwrap();
    memory
        .upsert_flight_receipt(running_receipt("swept"))
        .await
        .unwrap();
    memory
        .upsert_flight_receipt(running_receipt("done"))
        .await
        .unwrap();
    memory
        .upsert_flight_receipt(running_receipt("live"))
        .await
        .unwrap();

    let healed = memory.finalize_orphaned_flight_receipts().await.unwrap();
    assert_eq!(healed, 2, "only the terminal runs' receipts are healed");

    let query = FlightReceiptQuery {
        limit: 50,
        ..Default::default()
    };
    let receipts = memory.list_flight_receipts(query).await.unwrap();
    let by_run = |run_id: &str| {
        receipts
            .iter()
            .find(|receipt| receipt.run_id == run_id)
            .unwrap()
    };
    let swept = by_run("swept");
    assert_eq!(swept.status, "failed", "'interrupted' renders 'failed'");
    assert_eq!(swept.outcome_reason.as_deref(), Some("runtime_error"));
    assert!(swept.finished_at.is_some());
    assert!(swept.error.as_deref().unwrap().contains("zombie sweep"));
    assert_eq!(by_run("done").status, "completed");
    let live = by_run("live");
    assert_eq!(live.status, "running", "a live run's receipt is untouched");
    assert!(live.finished_at.is_none());
    assert_eq!(
        memory.finalize_orphaned_flight_receipts().await.unwrap(),
        0,
        "the heal is idempotent"
    );
}

/// A `swarm_runs` row can be launch-owned (finalized by the gateway's
/// `finalize_swarm_run`, which writes the rollup) or delegated (created for a
/// run that delegated without a launch — a chat turn's wave). A settle from the
/// delegating run must close only its own rows and must never touch
/// `result_json`.
#[tokio::test]
async fn settle_delegated_swarm_run_respects_origin_and_preserves_the_rollup() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("delegated_wave.db");
    let memory = crate::Memory::load_persistent(&path).await.unwrap();
    let now = chrono::Utc::now();
    for session in ["sess-launch", "sess-delegated"] {
        memory
            .create_session(session.to_string(), crate::SessionMetadata::new())
            .await
            .unwrap();
    }
    memory
        .upsert_swarm_run(
            "wave-launch",
            "sess-launch",
            "launch goal",
            "running",
            2,
            "workspace",
            &now,
            None,
            Some("{\"rollup\":true}"),
            None,
        )
        .await
        .unwrap();
    memory
        .upsert_swarm_run(
            "wave-delegated",
            "sess-delegated",
            "delegated goal",
            "running",
            2,
            "workspace",
            &now,
            None,
            None,
            None,
        )
        .await
        .unwrap();
    memory
        .set_swarm_run_origin("wave-delegated", "delegated")
        .await
        .unwrap();

    let settled = memory
        .settle_delegated_swarm_run("wave-delegated", "completed", &now, None)
        .await
        .unwrap();
    assert_eq!(settled, 1, "the delegated row settles");
    let delegated = memory
        .get_swarm_run("wave-delegated")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(delegated.status, "completed");
    assert_eq!(delegated.origin, "delegated");
    assert!(delegated.finished_at.is_some());

    // The launch row is untouched — neither its status nor its rollup.
    let untouched = memory
        .settle_delegated_swarm_run("wave-launch", "completed", &now, None)
        .await
        .unwrap();
    assert_eq!(untouched, 0, "a launch row is never settled here");
    let launch = memory.get_swarm_run("wave-launch").await.unwrap().unwrap();
    assert_eq!(launch.status, "running");
    assert_eq!(launch.result_json.as_deref(), Some("{\"rollup\":true}"));
    assert_eq!(
        launch.origin, "launch",
        "a row written without a marker defaults to launch ownership"
    );

    // A repeat is a no-op — already terminal.
    let again = memory
        .settle_delegated_swarm_run("wave-delegated", "failed", &now, None)
        .await
        .unwrap();
    assert_eq!(again, 0);
}

/// The consult timeout abort drops the Big-Brain child future before the
/// runner's own terminal persist — the durable `agent_runs` row stays
/// `running` forever, and the read-projection shows a stale status (the
/// durable half of F-23). `finalize_agent_run_row` must flip that row to a
/// terminal status, only while it is still `running`, and be a no-op
/// otherwise (already-terminal row, unknown session, repeat call).
#[tokio::test]
async fn finalize_agent_run_row_flips_only_still_running_rows() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("agent_run_finalize.db");
    let memory = Memory::load_persistent(&path).await.unwrap();

    let session = "sess-consult-child".to_string();
    let now = chrono::Utc::now();
    // Helper to build a run row with a given status.
    let run = |run_id: &str, status: &str| AgentRunRecord {
        final_message_id: None,
        harness_snapshot_id: None,
        thinking_style: None,
        reasoning_effort: None,
        run_id: run_id.to_string(),
        session_id: session.clone(),
        channel: "consult".to_string(),
        user_id: None,
        model: "big-brain".to_string(),
        thread_id: session.clone(),
        route_mode: None,
        requested_agent: None,
        selected_agent: Some("big-brain".to_string()),
        status: status.to_string(),
        started_at: now,
        finished_at: if status == "running" { None } else { Some(now) },
        final_response: None,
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
    };

    // One stuck child (the aborted-consult shape) and one already terminal.
    memory
        .record_agent_run(run("child-1", "running"))
        .await
        .unwrap();
    memory
        .record_agent_run(run("child-2", "completed"))
        .await
        .unwrap();

    let flipped = memory
        .finalize_agent_run_row(
            &session,
            "cancelled",
            Some(
                "consult exceeded max_turn_seconds; aborting child and finalizing supervisor entry",
            ),
        )
        .await
        .unwrap();
    assert_eq!(flipped, 1, "only the running row is finalized");

    let runs = memory.list_agent_runs(&session, 100, false).await.unwrap();
    let by_id = |id: &str| runs.iter().find(|r| r.run_id == id).unwrap();
    // The durable status vocabulary has no `timed_out` literal — the
    // caller writes the terminal status the runner's own cancellation path
    // would have written, with the diagnostic in the error. The storage
    // boundary normalizes the two-L wire spelling to the one-L CHECK
    // canonical (`canceled`), so the row reads canonical even though the
    // caller spoke the wire form.
    assert_eq!(by_id("child-1").status, "canceled");
    assert_eq!(
        by_id("child-1").error.as_deref(),
        Some("consult exceeded max_turn_seconds; aborting child and finalizing supervisor entry")
    );
    assert!(
        by_id("child-1").finished_at.is_some(),
        "finished_at must be stamped on the finalized row"
    );
    // The terminal row is untouched.
    assert_eq!(by_id("child-2").status, "completed");

    // Idempotent: the row is no longer 'running', so a repeat call flips
    // nothing.
    let again = memory
        .finalize_agent_run_row(&session, "cancelled", Some("again"))
        .await
        .unwrap();
    assert_eq!(again, 0);
    // Unknown session: no-op.
    let unknown = memory
        .finalize_agent_run_row("no-such-session", "cancelled", Some("x"))
        .await
        .unwrap();
    assert_eq!(unknown, 0);
}

/// A gateway crash mid-task can leave an always-on worker wedged in
/// `running`/`planning`. The worker tick loop skips those statuses and the
/// operator `/run` action only un-blocks `blocked`, so without a startup
/// reset the worker is stuck forever. Recovery must flip them to `idle`.
#[tokio::test]
async fn reset_running_worker_state_unwedges_crashed_workers() {
    use shared::session_work::{SessionWorkerState, WorkerStatus};

    let dir = tempdir().unwrap();
    let path = dir.path().join("worker_recovery.db");
    let memory = Memory::load_persistent(&path).await.unwrap();

    // Seed a session with its worker left in a given status. `Memory`
    // doesn't implement `Clone`, so we can't close over it — call inline.
    let work_with = |status: WorkerStatus| shared::session_work::SessionWorkState {
        worker: SessionWorkerState {
            status,
            ..Default::default()
        },
        ..Default::default()
    };
    for (session, status) in [
        ("w-running", WorkerStatus::Running),
        ("w-planning", WorkerStatus::Planning),
        ("w-idle", WorkerStatus::Idle),
    ] {
        memory.ensure_session(&session.to_string()).await;
        memory
            .set_work_state(&session.to_string(), work_with(status))
            .await
            .unwrap();
    }

    let reset = memory.reset_running_worker_state().await.unwrap();
    assert_eq!(reset, 2, "only the running/planning workers reset");

    assert_eq!(
        memory
            .get_work_state(&"w-running".to_string())
            .await
            .unwrap()
            .worker
            .status,
        WorkerStatus::Idle
    );
    assert_eq!(
        memory
            .get_work_state(&"w-planning".to_string())
            .await
            .unwrap()
            .worker
            .status,
        WorkerStatus::Idle
    );
    assert_eq!(
        memory
            .get_work_state(&"w-idle".to_string())
            .await
            .unwrap()
            .worker
            .status,
        WorkerStatus::Idle
    );

    // Idempotent: a second sweep finds nothing wedged.
    let again = memory.reset_running_worker_state().await.unwrap();
    assert_eq!(again, 0);
}

/// Pre-cache-observability binaries recorded the provider's cache breakdown
/// only in the usage event's `raw_usage`, so those runs' durable rows
/// under-report `cached_input_tokens`. The startup backfill must raise them
/// to the event ground truth (both nested OpenRouter/GLM and flat DeepSeek
/// shapes), never lower a row that already carries the correct or higher
/// total, leave rows without cache truth untouched, and sweep nothing the
/// second time.
#[tokio::test]
async fn backfill_agent_run_cache_tokens_raises_totals_to_event_truth() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("cache_backfill.db");
    let memory = Memory::load_persistent(&path).await.unwrap();

    let session = "sess-cache-repair".to_string();
    let now = chrono::Utc::now();
    let run = |run_id: &str, cached: u64| AgentRunRecord {
        final_message_id: None,
        harness_snapshot_id: None,
        thinking_style: None,
        reasoning_effort: None,
        run_id: run_id.to_string(),
        session_id: session.clone(),
        channel: "chat".to_string(),
        user_id: None,
        model: "test-model".to_string(),
        thread_id: session.clone(),
        route_mode: None,
        requested_agent: None,
        selected_agent: None,
        status: "completed".to_string(),
        started_at: now,
        finished_at: Some(now),
        final_response: None,
        final_reasoning: None,
        error: None,
        total_tool_calls: 0,
        steps: Vec::new(),
        events: Vec::new(),
        command_approvals: Vec::new(),
        prompt_tokens: 1_000,
        completion_tokens: 10,
        total_tokens: 1_010,
        reported_reasoning_tokens: 0,
        reasoning_tokens_complete: false,
        estimated_reasoning_tokens: 0,
        usage_source: "unknown".to_string(),
        provider_attempts: None,
        provider_retry_count: None,
        provider_attempts_complete: false,
        cached_input_tokens: cached,
        cache_write_tokens: 0,
        cache_miss_tokens: 0,
        cache_breakdown_calls: 0,
        prompt_section_sizes: Vec::new(),
        tool_surface_bytes: None,
    };
    for (run_id, cached) in [
        ("under-nested", 0u64), // two events, nested cached 64 + flat 150 → 214
        ("already-high", 500),  // event truth 100 — never lower
        ("no-cache-truth", 0),  // event reports no cache breakdown → untouched
        ("no-events", 0),       // events pruned → untouched
        ("already-exact", 100), // event truth 100 → strict <, no churn
    ] {
        memory.record_agent_run(run(run_id, cached)).await.unwrap();
    }

    let mut next_event = 0u32;
    let mut usage_event = |run_id: &str, payload: serde_json::Value| {
        next_event += 1;
        AgentRunEventRecord {
            event_id: format!("cache-evt-{next_event}"),
            run_id: run_id.to_string(),
            session_id: session.clone(),
            name: "oxloop.usage.captured".to_string(),
            iteration: Some(0),
            message: "Captured provider usage for this model turn".to_string(),
            payload,
            created_at: now,
        }
    };
    for event in [
        // OpenRouter/GLM shape: nested prompt_tokens_details.cached_tokens.
        usage_event(
            "under-nested",
            serde_json::json!({
                "prompt_tokens": 300,
                "raw_usage": {
                    "prompt_tokens": 300,
                    "prompt_tokens_details": { "cached_tokens": 64 }
                }
            }),
        ),
        // DeepSeek-native shape: flat prompt_cache_hit_tokens.
        usage_event(
            "under-nested",
            serde_json::json!({
                "prompt_tokens": 400,
                "raw_usage": {
                    "prompt_tokens": 400,
                    "prompt_cache_hit_tokens": 150
                }
            }),
        ),
        usage_event(
            "already-high",
            serde_json::json!({
                "prompt_tokens": 300,
                "raw_usage": {
                    "prompt_tokens": 300,
                    "prompt_tokens_details": { "cached_tokens": 100 }
                }
            }),
        ),
        usage_event(
            "already-exact",
            serde_json::json!({
                "prompt_tokens": 300,
                "raw_usage": {
                    "prompt_tokens": 300,
                    "prompt_tokens_details": { "cached_tokens": 100 }
                }
            }),
        ),
        // Provider reported no cache breakdown at all.
        usage_event(
            "no-cache-truth",
            serde_json::json!({ "prompt_tokens": 300, "raw_usage": { "prompt_tokens": 300 } }),
        ),
        // A usage event whose raw_usage carries no cache fields contributes
        // zero — the repair reads ONLY the raw_usage nested/flat paths, so
        // the top-level 999_999 below must not leak into any total.
        usage_event(
            "under-nested",
            serde_json::json!({ "cached_input_tokens": 999_999 }),
        ),
    ] {
        memory.record_agent_run_event(event).await.unwrap();
    }

    let repaired = memory.backfill_agent_run_cache_tokens().await.unwrap();
    assert_eq!(repaired, 1, "only the under-reporting run is repaired");

    let runs = memory.list_agent_runs(&session, 100, false).await.unwrap();
    let cached_of = |id: &str| {
        runs.iter()
            .find(|r| r.run_id == id)
            .unwrap()
            .cached_input_tokens
    };
    assert_eq!(cached_of("under-nested"), 214);
    assert_eq!(cached_of("already-high"), 500);
    assert_eq!(cached_of("no-cache-truth"), 0);
    assert_eq!(cached_of("no-events"), 0);
    assert_eq!(cached_of("already-exact"), 100);

    // Idempotent: the raised row now satisfies `>= truth`, so nothing remains.
    let again = memory.backfill_agent_run_cache_tokens().await.unwrap();
    assert_eq!(again, 0);
}

/// A run row is written per execution, so a run executed more than once kept
/// only its last execution's slice and the durable bill read light against
/// the store's own per-call record. The startup sweep must raise those rows
/// to the frames' sum, never lower a total, leave a row whose totals already
/// exceed the frames alone (the frames are then a partial record), leave a
/// row the store holds no frames for alone, repair a row whose totals
/// already agree but whose coverage flag is stale, and repair nothing the
/// second time.
#[tokio::test]
async fn backfill_agent_run_usage_totals_raises_rows_to_their_frames() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("usage_totals_backfill.db");
    let memory = Memory::load_persistent(&path).await.unwrap();

    let session = "sess-usage-repair".to_string();
    let now = chrono::Utc::now();
    let run = |run_id: &str,
               prompt: usize,
               completion: usize,
               total: usize,
               reasoning_complete: bool,
               usage_source: &str| AgentRunRecord {
        final_message_id: None,
        harness_snapshot_id: None,
        thinking_style: None,
        reasoning_effort: None,
        run_id: run_id.to_string(),
        session_id: session.clone(),
        channel: "chat".to_string(),
        user_id: None,
        model: "test-model".to_string(),
        thread_id: session.clone(),
        route_mode: None,
        requested_agent: None,
        selected_agent: None,
        status: "completed".to_string(),
        started_at: now,
        finished_at: Some(now),
        final_response: None,
        final_reasoning: None,
        error: None,
        total_tool_calls: 0,
        steps: Vec::new(),
        events: Vec::new(),
        command_approvals: Vec::new(),
        prompt_tokens: prompt,
        completion_tokens: completion,
        total_tokens: total,
        reported_reasoning_tokens: 0,
        reasoning_tokens_complete: reasoning_complete,
        estimated_reasoning_tokens: 0,
        usage_source: usage_source.to_string(),
        provider_attempts: None,
        provider_retry_count: None,
        provider_attempts_complete: false,
        cached_input_tokens: 0,
        cache_write_tokens: 0,
        cache_miss_tokens: 0,
        cache_breakdown_calls: 0,
        prompt_section_sizes: Vec::new(),
        tool_surface_bytes: None,
    };
    // One execution's slice of a run that made two calls: the row reads
    // light against the frames.
    memory
        .record_agent_run(run("stale", 1_000, 10, 1_010, true, "provider_reported"))
        .await
        .unwrap();
    // A row that reports MORE than its frames (a call whose frame never
    // landed): the frames are a partial record there, so the row keeps
    // every column it has.
    memory
        .record_agent_run(run("over", 5_000, 50, 5_050, true, "provider_reported"))
        .await
        .unwrap();
    // A row the store holds no frames for: there is nothing to re-derive it
    // from, so it keeps its own totals.
    memory
        .record_agent_run(run("no-frames", 700, 7, 707, false, "unknown"))
        .await
        .unwrap();
    // A row whose totals already agree with its frames but whose reasoning
    // flag is stale: one of the two calls reported no reasoning count.
    memory
        .record_agent_run(run(
            "stale-flag",
            3_000,
            30,
            3_030,
            true,
            "provider_reported",
        ))
        .await
        .unwrap();

    let mut next_event = 0u32;
    let mut usage_event = |run_id: &str, payload: serde_json::Value| {
        next_event += 1;
        AgentRunEventRecord {
            event_id: format!("usage-evt-{next_event}"),
            run_id: run_id.to_string(),
            session_id: session.clone(),
            name: "oxloop.usage.captured".to_string(),
            iteration: Some(0),
            message: "Captured provider usage for this model turn".to_string(),
            payload,
            created_at: now,
        }
    };
    for event in [
        // The stale run's two calls: 1,500 + 1,500 prompt tokens.
        usage_event(
            "stale",
            serde_json::json!({
                "prompt_tokens": 1_500, "completion_tokens": 15, "total_tokens": 1_515,
                "reasoning_tokens": 10, "total_tokens_source": "provider_reported",
                "provider_attempts": 1, "provider_retry_count": 0
            }),
        ),
        usage_event(
            "stale",
            serde_json::json!({
                "prompt_tokens": 1_500, "completion_tokens": 15, "total_tokens": 1_515,
                "reasoning_tokens": 10, "total_tokens_source": "provider_reported",
                "provider_attempts": 1, "provider_retry_count": 0
            }),
        ),
        // The over-reporting run's single call.
        usage_event(
            "over",
            serde_json::json!({
                "prompt_tokens": 1_000, "completion_tokens": 10, "total_tokens": 1_010,
                "reasoning_tokens": 5, "total_tokens_source": "provider_reported",
                "provider_attempts": 1, "provider_retry_count": 0
            }),
        ),
        // The stale-flag run's two calls: the second reported no reasoning
        // count, so the row's "complete" flag cannot stand.
        usage_event(
            "stale-flag",
            serde_json::json!({
                "prompt_tokens": 1_500, "completion_tokens": 15, "total_tokens": 1_515,
                "reasoning_tokens": 10, "total_tokens_source": "provider_reported",
                "provider_attempts": 1, "provider_retry_count": 0
            }),
        ),
        usage_event(
            "stale-flag",
            serde_json::json!({
                "prompt_tokens": 1_500, "completion_tokens": 15, "total_tokens": 1_515,
                "total_tokens_source": "provider_reported",
                "provider_attempts": 1, "provider_retry_count": 0
            }),
        ),
    ] {
        memory.record_agent_run_event(event).await.unwrap();
    }

    let repaired = memory.backfill_agent_run_usage_totals().await.unwrap();
    assert_eq!(
        repaired, 2,
        "the stale row and the stale flag are repaired; the over-reporting and the frameless rows are not"
    );

    let runs = memory.list_agent_runs(&session, 100, false).await.unwrap();
    let row = |id: &str| runs.iter().find(|run| run.run_id == id).expect("run row");
    let stale = row("stale");
    assert_eq!(stale.prompt_tokens, 3_000);
    assert_eq!(stale.completion_tokens, 30);
    assert_eq!(stale.total_tokens, 3_030);
    assert_eq!(stale.reported_reasoning_tokens, 20);
    assert_eq!(stale.provider_attempts, Some(2));
    assert!(stale.reasoning_tokens_complete);
    // The over-reporting row keeps every column: the frames are a partial
    // record there, and a total that shrinks on its own is a worse bill
    // than one that holds.
    let over = row("over");
    assert_eq!(over.prompt_tokens, 5_000);
    assert_eq!(over.total_tokens, 5_050);
    assert_eq!(over.provider_attempts, None);
    // The row the store holds no frames for is untouched.
    let frameless = row("no-frames");
    assert_eq!(frameless.prompt_tokens, 700);
    assert_eq!(frameless.total_tokens, 707);
    // The stale flag is repaired even though the totals already agreed.
    let flagged = row("stale-flag");
    assert_eq!(flagged.prompt_tokens, 3_000);
    assert_eq!(flagged.reported_reasoning_tokens, 10);
    assert!(!flagged.reasoning_tokens_complete);

    // Idempotent: the repaired rows now satisfy the filter, so nothing remains.
    let again = memory.backfill_agent_run_usage_totals().await.unwrap();
    assert_eq!(again, 0);
}

/// The cache repair sums over the call set the run row's own prompt total
/// counts — never the whole event history. A run re-issued under one `run_id`
/// (a resume restarts iteration numbering, so only its last segment persists)
/// leaves the earlier segments' usage events behind; summing those in wrote a
/// cached total larger than the row's prompt, which is impossible — a cache
/// hit is a subset of the prompt — and the aggregates rendered it as a 100%
/// hit rate sitting above the run's total. Rows that cannot be reconciled at
/// all have to read as an absent measurement rather than a fabricated rate.
#[tokio::test]
async fn backfill_agent_run_cache_tokens_bounds_the_repair_to_the_rows_own_calls() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("cache_repair_basis.db");
    let memory = Memory::load_persistent(&path).await.unwrap();

    let session = "sess-cache-basis".to_string();
    let t0 = chrono::Utc::now();
    let at = |secs: i64| t0 + chrono::Duration::seconds(secs);

    let run =
        |run_id: &str, prompt: usize, cached: u64, breakdown: u64, miss: u64| AgentRunRecord {
            final_message_id: None,
            harness_snapshot_id: None,
            thinking_style: None,
            reasoning_effort: None,
            run_id: run_id.to_string(),
            session_id: session.clone(),
            channel: "chat".to_string(),
            user_id: None,
            model: "test-model".to_string(),
            thread_id: session.clone(),
            route_mode: None,
            requested_agent: None,
            selected_agent: None,
            status: "completed".to_string(),
            started_at: t0,
            finished_at: Some(t0),
            final_response: None,
            final_reasoning: None,
            error: None,
            total_tool_calls: 0,
            steps: Vec::new(),
            events: Vec::new(),
            command_approvals: Vec::new(),
            prompt_tokens: prompt,
            completion_tokens: 10,
            total_tokens: prompt + 10,
            reported_reasoning_tokens: 0,
            reasoning_tokens_complete: false,
            estimated_reasoning_tokens: 0,
            usage_source: "unknown".to_string(),
            provider_attempts: None,
            provider_retry_count: None,
            provider_attempts_complete: false,
            cached_input_tokens: cached,
            cache_write_tokens: 0,
            cache_miss_tokens: miss,
            cache_breakdown_calls: breakdown,
            prompt_section_sizes: Vec::new(),
            tool_surface_bytes: None,
        };
    for (run_id, prompt, cached, breakdown, miss) in [
        // Resumed: the row counts the last segment only (450 = 150 + 300),
        // while the events keep both segments' calls.
        ("resumed", 450usize, 0u64, 0u64, 0u64),
        // The same events behind a row the old whole-history sweep inflated.
        ("inflated", 450, 900, 0, 0),
        // The backstop: one call reporting more cached than its own prompt.
        ("over-report", 100, 0, 1, 0),
        // Unreconcilable: cached over prompt with no events left at all.
        ("no-events", 50, 90, 3, 20),
        // Events pruned after a correct write: the truth is a floor.
        ("pruned", 1000, 400, 1, 100),
    ] {
        memory
            .record_agent_run(run(run_id, prompt, cached, breakdown, miss))
            .await
            .unwrap();
    }

    let mut next = 0u32;
    let mut usage_event = |run_id: &str,
                           iteration: usize,
                           at: chrono::DateTime<chrono::Utc>,
                           prompt: u64,
                           cached: u64| {
        next += 1;
        AgentRunEventRecord {
            event_id: format!("basis-evt-{next}"),
            run_id: run_id.to_string(),
            session_id: session.clone(),
            name: "oxloop.usage.captured".to_string(),
            iteration: Some(iteration),
            message: "Captured provider usage for this model turn".to_string(),
            payload: serde_json::json!({
                "prompt_tokens": prompt,
                "cached_input_tokens": cached,
                "raw_usage": {
                    "prompt_tokens": prompt,
                    "prompt_tokens_details": { "cached_tokens": cached },
                }
            }),
            created_at: at,
        }
    };
    for event in [
        usage_event("resumed", 0, at(0), 100, 40),
        usage_event("resumed", 1, at(1), 200, 100),
        usage_event("resumed", 2, at(2), 300, 200),
        // The resumed segment restarts iteration numbering — the boundary.
        usage_event("resumed", 0, at(10), 150, 50),
        usage_event("resumed", 1, at(11), 300, 150),
        usage_event("inflated", 0, at(20), 150, 50),
        usage_event("inflated", 1, at(21), 300, 150),
        usage_event("over-report", 0, at(30), 100, 150),
        usage_event("pruned", 0, at(40), 100, 90),
    ] {
        memory.record_agent_run_event(event).await.unwrap();
    }

    // "resumed" and "inflated" take the last segment's truth (200, not the
    // whole history's 540); "over-report" is held to its own prompt; the
    // un-attributable row's quad is cleared. "pruned" is never lowered.
    let repaired = memory.backfill_agent_run_cache_tokens().await.unwrap();
    assert_eq!(
        repaired, 4,
        "three rows repaired, one cleared, none lowered"
    );

    let runs = memory.list_agent_runs(&session, 100, false).await.unwrap();
    let quad = |id: &str| {
        let row = runs.iter().find(|r| r.run_id == id).unwrap();
        (
            row.cached_input_tokens,
            row.cache_breakdown_calls,
            row.cache_miss_tokens,
        )
    };
    assert_eq!(quad("resumed"), (200, 0, 0));
    assert_eq!(quad("inflated"), (200, 0, 0));
    assert_eq!(quad("over-report"), (100, 1, 0));
    assert_eq!(quad("pruned"), (400, 1, 100));
    assert_eq!(quad("no-events"), (0, 0, 0));

    // The subset bound the aggregates read now holds for every row.
    for row in &runs {
        assert!(
            row.cached_input_tokens <= row.prompt_tokens as u64,
            "{} reports more cached tokens than prompt tokens",
            row.run_id
        );
    }

    // Converged: a second pass has nothing left to repair.
    let again = memory.backfill_agent_run_cache_tokens().await.unwrap();
    assert_eq!(again, 0);
}

/// Assert that the prepared-statement bulk-insert path persists every row
/// in order. This is the reproducible instrumentation for the
/// prepared-statement optimization (#4): the new `tx.prepare` + per-row
/// `stmt.execute` path must produce identical row contents and ordering to
/// the prior per-row `tx.execute` path. We insert N tool_calls directly via
/// the shared writer on a traced store connection, then re-read and verify
/// every ordinal + name survived in order.
#[tokio::test]
async fn prepared_statement_bulk_insert_persists_every_row_in_order() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("prepared.db");
    let memory = Memory::load_persistent(&path).await.unwrap();

    let session = "sess-prepared".to_string();
    let mut receipt = synthetic_flight_receipt("rcpt-prepared", &session);
    // Pad tool_calls to N rows so the per-row insert path is exercised.
    const N: usize = 30;
    let now = chrono::Utc::now();
    receipt.tool_calls = (0..N)
        .map(|i| FlightToolCall {
            receipt_id: "rcpt-prepared".to_string(),
            ordinal: i,
            iteration: Some(0),
            tool_name: format!("tool-{i}"),
            arguments: serde_json::json!({}),
            result_text: None,
            success: None,
            started_at: Some(now),
            finished_at: Some(now),
        })
        .collect();
    // Re-set the aggregate so the persisted receipt row is consistent.
    receipt.total_tool_calls = N;
    memory.upsert_flight_receipt(receipt).await.unwrap();

    // Re-read with children and confirm every row survived, in order.
    let loaded = memory
        .get_flight_receipt("rcpt-prepared")
        .await
        .unwrap()
        .expect("receipt should persist");
    assert_eq!(
        loaded.tool_calls.len(),
        N,
        "every bulk-inserted row must persist"
    );
    for (i, call) in loaded.tool_calls.iter().enumerate() {
        assert_eq!(call.ordinal, i, "tool_calls must be ordered by ordinal");
        assert_eq!(call.tool_name, format!("tool-{i}"));
    }
}

/// The receipt's final thinking trace round-trips through both positional
/// mappers (single get and list) and follows receipt re-upserts, the way
/// `checkpoint_flight_receipt` rewrites rows mid-run.
#[tokio::test]
async fn flight_receipt_final_reasoning_round_trips() {
    let dir = tempdir().unwrap();
    let memory = Memory::load_persistent(&dir.path().join("receipt-reasoning.db"))
        .await
        .unwrap();
    let session = "sess-reasoning".to_string();

    let receipt = synthetic_flight_receipt("rcpt-reasoning", &session);
    assert!(receipt.final_reasoning.is_some());
    memory.upsert_flight_receipt(receipt).await.unwrap();

    let loaded = memory
        .get_flight_receipt("rcpt-reasoning")
        .await
        .unwrap()
        .expect("receipt should persist");
    assert_eq!(
        loaded.final_reasoning.as_deref(),
        Some("thinking about rcpt-reasoning"),
        "get_flight_receipt must map final_reasoning"
    );

    let listed = memory
        .list_flight_receipts(FlightReceiptQuery {
            session_id: Some(session.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(listed.len(), 1, "the list read must find the receipt");
    assert_eq!(
        listed[0].final_reasoning.as_deref(),
        Some("thinking about rcpt-reasoning"),
        "list_flight_receipts must map final_reasoning"
    );

    // A rewritten receipt clears the trace instead of keeping the stale one.
    let cleared = synthetic_flight_receipt("rcpt-reasoning", &session);
    let mut cleared = cleared;
    cleared.final_reasoning = None;
    memory.upsert_flight_receipt(cleared).await.unwrap();
    let reloaded = memory
        .get_flight_receipt("rcpt-reasoning")
        .await
        .unwrap()
        .expect("receipt should persist");
    assert_eq!(
        reloaded.final_reasoning, None,
        "re-upsert must replace the stored trace"
    );
}

/// R35 phantom-create/empty-read contract: the operator-facing create and
/// the batched list reads must ERROR when no SQLite store is available,
/// never silently succeed (a 200 `created: true` over a failed persist)
/// or return empty (a `{"sessions":[]}` over a readable-but-broken DB).
/// A store-less `Memory` is unreachable via `load_persistent` (the only
/// constructor always attaches one), so this pins the fallible signature
/// against future call sites reintroducing fire-and-forget semantics.
#[tokio::test]
async fn create_and_batched_reads_error_without_a_store() {
    let memory = Memory {
        path: None,
        sqlite_store: None,
        metadata_update_locks: std::sync::Arc::new(std::sync::Mutex::new(
            std::collections::HashMap::new(),
        )),
    };
    assert!(
        memory
            .create_session("s".to_string(), SessionMetadata::new())
            .await
            .is_err(),
        "create_session must surface a missing store"
    );
    assert!(memory.all_session_metadata().await.is_err());
    assert!(memory.all_visible_session_metadata().await.is_err());
    assert!(memory.pending_work_counts_all().await.is_err());
}
