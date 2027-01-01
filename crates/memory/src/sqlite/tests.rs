use tempfile::tempdir;

use super::*;
use crate::{Message, SessionWorkState};
use shared::command_policy::{CommandPolicy, NetworkPolicy};

#[test]
fn cached_reads_return_live_data_after_a_write() {
    // The pool wires rusqlite's prepared-statement cache via `with_init`;
    // this test also proves the cache stores compiled plans, never data
    // snapshots (the deleted `pooled_connection_has_prepared_statement_cache_enabled`
    // checked only that a cached statement could round-trip — subsumed here).
    // The central "no stale reads" guarantee for the prepared-statement
    // cache: a statement cached via `prepare_cached` stores only the
    // compiled query plan, never result data, so a read reusing a cached
    // plan must reflect rows committed after the plan was first prepared.
    // This exercises that property end-to-end through the store's own
    // `prepare_cached` read path (`read_messages`).
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let session = "live-reads".to_string();
    store
        .upsert_session_metadata(&session, &SessionMetadata::new())
        .unwrap();

    // First read prepares + caches the `read_messages` plan and sees 0 rows.
    let before = store.read_messages(&session).unwrap();
    assert!(before.is_empty(), "session should start empty");

    // Append a message after the plan was cached.
    store
        .append_message(&session, &Message::user("hello after cache"))
        .unwrap();

    // The cached plan must observe the newly committed row — proving the
    // cache serves live data, not a stale snapshot.
    let after = store.read_messages(&session).unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].content, "hello after cache");
}

#[test]
fn batched_session_message_summaries_match_per_session_results() {
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();

    // Two sessions, one with messages and one message-less, to prove the
    // driver table yields a row per session regardless of message count.
    let with_msgs = "session-with-msgs".to_string();
    let empty = "session-empty".to_string();
    for session_id in [&with_msgs, &empty] {
        store
            .upsert_session_metadata(session_id, &SessionMetadata::new())
            .unwrap();
    }
    store
        .append_message(&with_msgs, &Message::user("first user turn"))
        .unwrap();
    store
        .append_message(&with_msgs, &Message::assistant("reply"))
        .unwrap();

    let batched = store.session_message_summaries_all().unwrap();
    // One row per session in the driver table.
    assert_eq!(batched.len(), 2);

    for session_id in [&with_msgs, &empty] {
        let single = store.session_message_summary(session_id).unwrap();
        let batched_entry = batched.get(session_id).expect("batched row present");
        assert_eq!(
            batched_entry.message_count, single.message_count,
            "message_count mismatch for {session_id}"
        );
        assert_eq!(
            batched_entry
                .first_user_message
                .as_ref()
                .map(|m| &m.content),
            single.first_user_message.as_ref().map(|m| &m.content),
            "first_user mismatch for {session_id}"
        );
        assert_eq!(
            batched_entry.last_visible.as_ref().map(|m| &m.content),
            single.last_visible.as_ref().map(|m| &m.content),
            "last_visible mismatch for {session_id}"
        );
    }

    // The populated session reflects its messages.
    let populated = &batched[&with_msgs];
    assert_eq!(populated.message_count, 2);
    assert_eq!(
        populated.first_user_message.as_ref().unwrap().content,
        "first user turn"
    );
    assert_eq!(populated.last_visible.as_ref().unwrap().content, "reply");
    // The empty session reports zero messages and no visible content.
    let empty_row = &batched[&empty];
    assert_eq!(empty_row.message_count, 0);
    assert!(empty_row.first_user_message.is_none());
    assert!(empty_row.last_visible.is_none());
}

#[test]
fn read_all_session_metadata_returns_every_session_in_one_round_trip() {
    // Locks in the batched session-list read: one round-trip returns every
    // session's metadata (no per-session N+1), and each entry matches the
    // single-session read for the same id.
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();

    let mut alpha_meta = SessionMetadata::new();
    alpha_meta.title = Some("alpha session".to_string());
    let mut beta_meta = SessionMetadata::new();
    beta_meta.channel = Some("swarm_task".to_string());
    store
        .upsert_session_metadata(&"alpha".to_string(), &alpha_meta)
        .unwrap();
    store
        .upsert_session_metadata(&"beta".to_string(), &beta_meta)
        .unwrap();

    let all = store.read_all_session_metadata().unwrap();
    assert_eq!(all.len(), 2, "every session appears exactly once");
    // Each batched entry matches the single-session read.
    assert_eq!(all["alpha"].title.as_deref(), Some("alpha session"));
    assert_eq!(all["beta"].channel.as_deref(), Some("swarm_task"));
    assert_eq!(
        all["alpha"].created_at,
        store
            .read_session_metadata(&"alpha".to_string())
            .unwrap()
            .unwrap()
            .created_at
    );
}

#[test]
fn v77_event_name_indexes_and_fts_chat_role_restriction() {
    // v76 → v77 (F-DP-33): the event-name read indexes exist after migration,
    // and messages_fts stops indexing (and evicts already-indexed) tool/system
    // rows — both search queries filter non-chat roles out after the match,
    // so the index entries were pure cost. The migrated database must answer
    // identically: chat content still found, tool content never found.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    // Simulate a real v76 database: old unguarded triggers, no v77 indexes,
    // version pinned at 76.
    conn.execute_batch("DROP INDEX IF EXISTS idx_agent_run_events_session_name_created;")
        .unwrap();
    conn.execute_batch("DROP INDEX IF EXISTS idx_agent_run_events_name_created;")
        .unwrap();
    conn.execute_batch("DROP TRIGGER IF EXISTS messages_fts_insert;")
        .unwrap();
    conn.execute_batch("DROP TRIGGER IF EXISTS messages_fts_update;")
        .unwrap();
    conn.execute_batch("DROP TRIGGER IF EXISTS messages_fts_delete;")
        .unwrap();
    conn.execute_batch(
        "CREATE TRIGGER messages_fts_insert
        AFTER INSERT ON messages BEGIN
            INSERT INTO messages_fts(rowid, content) VALUES (new.id, new.content);
        END;",
    )
    .unwrap();
    conn.execute_batch(
        "CREATE TRIGGER messages_fts_delete
        AFTER DELETE ON messages BEGIN
            INSERT INTO messages_fts(messages_fts, rowid, content)
                VALUES ('delete', old.id, old.content);
        END;",
    )
    .unwrap();
    conn.execute("DELETE FROM schema_migrations", []).unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![76])
        .unwrap();
    // Seed under v76 rules: the chat row AND the tool row land in the index
    // (the unguarded insert trigger), so the migration has eviction work to
    // do; events rows back the index-plan assertions.
    conn.execute_batch(
        "INSERT INTO sessions (id, created_at, updated_at) VALUES ('s-v77', '2026-09-24T00:00:00Z', '2026-09-24T00:00:00Z');
         INSERT INTO messages (session_id, role, content, timestamp)
            VALUES ('s-v77', 'user', 'chatrowuniquetoken deadlock', '2026-09-24T00:00:01Z');
         INSERT INTO messages (session_id, role, content, timestamp, tool_call_id)
            VALUES ('s-v77', 'tool', 'toolrowuniquetoken output', '2026-09-24T00:00:02Z', 'call-1');",
    )
    .unwrap();
    // Both are searchable before the migration — the tool row really was
    // indexed (and really was discarded by the role filter post-match).
    let indexed_before: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM messages_fts WHERE messages_fts MATCH 'toolrowuniquetoken'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(indexed_before, 1, "v76 indexed the tool row");
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    for index in [
        "idx_agent_run_events_session_name_created",
        "idx_agent_run_events_name_created",
    ] {
        let present: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = ?1",
                params![index],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(present, 1, "{index} missing after migration");
    }
    // The prefix-check read seeks the (session_id, name, created_at) index —
    // no session scan, no TEMP B-TREE sort (the per-run-start baseline).
    let plan: String = conn
        .query_row(
            "EXPLAIN QUERY PLAN SELECT event_id FROM agent_run_events
             WHERE session_id = 's-v77' AND name = 'oxloop.prefix.start' AND run_id != 'other'
             ORDER BY created_at DESC, rowid DESC LIMIT 1",
            [],
            |row| row.get(3),
        )
        .unwrap();
    assert!(
        plan.contains("idx_agent_run_events_session_name_created"),
        "prefix-check plan must use the v77 index: {plan}"
    );
    // The index supplies the created-at order itself — the TEMP B-TREE sort
    // is gone (the per-run-start cost was seek + sort on every run).
    assert!(
        !plan.contains("TEMP B-TREE"),
        "index must serve the ORDER BY, no sort: {plan}"
    );
    // Search results are identical after the migration: the chat row hits,
    // the (now evicted) tool row does not.
    let hits = store.search_messages("chatrowuniquetoken", 10).unwrap();
    assert_eq!(hits.len(), 1, "chat content still searchable");
    assert!(
        store
            .search_messages("toolrowuniquetoken", 10)
            .unwrap()
            .is_empty(),
        "evicted tool content stays unfindable"
    );
    // The guarded triggers keep the index honest on new writes: a fresh tool
    // row is never indexed, and deleting the chat row removes its entry
    // (the FTS index keeps no match rows for deleted content).
    store
        .append_message(
            &"s-v77".to_string(),
            &Message::tool("newtoolrowtoken output", "read"),
        )
        .unwrap();
    assert!(store
        .search_messages("newtoolrowtoken", 10)
        .unwrap()
        .is_empty());
    store
        .append_message(
            &"s-v77".to_string(),
            &Message::assistant("secondchatrowtoken here"),
        )
        .unwrap();
    assert_eq!(
        store
            .search_messages("secondchatrowtoken", 10)
            .unwrap()
            .len(),
        1
    );
    // Deleting the session cascades the message delete; the guarded delete
    // trigger evicts the indexed entries (no orphan matches).
    store.delete_session(&"s-v77".to_string()).unwrap();
    assert!(store
        .search_messages("chatrowuniquetoken", 10)
        .unwrap()
        .is_empty());
    assert!(store
        .search_messages("secondchatrowtoken", 10)
        .unwrap()
        .is_empty());
}

#[test]
fn agent_event_name_counts_group_by_run_and_name() {
    // F-DP-33: the analytics aggregate's store input is one grouped row per
    // (run, event name) with a count — full event rows (payload/message
    // text) never materialize for the dashboard.
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    store
        .upsert_session_metadata(&"s-counts".to_string(), &SessionMetadata::new())
        .unwrap();
    let now = chrono::Utc::now();
    let event = |event_id: &str, run_id: &str, name: &str| AgentRunEventRecord {
        event_id: event_id.to_string(),
        run_id: run_id.to_string(),
        session_id: "s-counts".to_string(),
        name: name.to_string(),
        iteration: Some(1),
        message: "m".to_string(),
        payload: serde_json::json!({}),
        created_at: now,
    };
    let run_record = |run_id: &str, events: Vec<AgentRunEventRecord>| AgentRunRecord {
        final_message_id: None,
        harness_snapshot_id: None,
        thinking_style: None,
        reasoning_effort: None,
        run_id: run_id.to_string(),
        session_id: "s-counts".to_string(),
        channel: "chat".to_string(),
        user_id: None,
        model: "test-model".to_string(),
        thread_id: "s-counts".to_string(),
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
        events,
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
    store
        .record_agent_run(&run_record("r1", Vec::new()))
        .unwrap();
    store
        .record_agent_run(&run_record("r2", Vec::new()))
        .unwrap();
    // Events persist through their own API (the runner writes them
    // incrementally) — r1: retry×2 + recovery×1; r2: retry×1.
    for event in [
        event("e1", "r1", "oxloop.empty_response.retry"),
        event("e2", "r1", "oxloop.empty_response.retry"),
        event("e3", "r1", "oxloop.recovery"),
        event("e4", "r2", "oxloop.empty_response.retry"),
    ] {
        store.record_agent_run_event(&event).unwrap();
    }

    let counts = store
        .agent_event_name_counts_grouped(&["r1".to_string(), "r2".to_string()])
        .unwrap();
    let mut r1 = counts["r1"].clone();
    r1.sort();
    assert_eq!(
        r1,
        vec![
            ("oxloop.empty_response.retry".to_string(), 2),
            ("oxloop.recovery".to_string(), 1),
        ]
    );
    assert_eq!(
        counts["r2"],
        vec![("oxloop.empty_response.retry".to_string(), 1)]
    );
    // No requested runs → no groups (the aggregate over an empty window).
    assert!(store
        .agent_event_name_counts_grouped(&[])
        .unwrap()
        .is_empty());
}

#[test]
fn agent_step_stream_timings_group_by_run() {
    // F-DP-33: the analytics aggregate's latency input is one lean row per
    // step — the timing columns plus the decode denominator, never
    // llm_content/tool text. NULL timings survive as `None` so coverage
    // counting stays the reader's job; ordering follows (run_id, iteration).
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    store
        .upsert_session_metadata(&"s-timings".to_string(), &SessionMetadata::new())
        .unwrap();
    let now = chrono::Utc::now();
    let step = |iteration: usize, open: Option<u64>, first: Option<u64>, decode: Option<u64>| {
        AgentRunStepRecord {
            iteration,
            llm_content: format!("content-{iteration}"),
            llm_reasoning: None,
            finish_reason: Some("stop".to_string()),
            tool_calls: Vec::new(),
            tool_results: Vec::new(),
            started_at: now,
            finished_at: Some(now),
            prompt_tokens: 0,
            completion_tokens: 100,
            total_tokens: 100,
            reasoning_tokens: None,
            reasoning_tokens_estimate: None,
            usage_source: "unknown".to_string(),
            provider_attempts: None,
            stream_open_ms: open,
            first_token_ms: first,
            stream_decode_ms: decode,
            reasoning_decode_ms: None,
            content_decode_ms: None,
        }
    };
    let run_record = |run_id: &str, steps: Vec<AgentRunStepRecord>| AgentRunRecord {
        final_message_id: None,
        harness_snapshot_id: None,
        thinking_style: None,
        reasoning_effort: None,
        run_id: run_id.to_string(),
        session_id: "s-timings".to_string(),
        channel: "chat".to_string(),
        user_id: None,
        model: "test-model".to_string(),
        thread_id: "s-timings".to_string(),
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
        steps,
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
    store
        .record_agent_run(&run_record(
            "r1",
            vec![
                step(1, Some(40), Some(100), Some(1000)),
                step(2, Some(60), Some(300), None),
                // Whole-turn response: nothing streamed, nothing measured.
                step(3, None, None, None),
            ],
        ))
        .unwrap();
    store
        .record_agent_run(&run_record("r2", vec![step(1, None, None, None)]))
        .unwrap();

    let timings = store
        .agent_step_stream_timings_for_runs(&["r1".to_string(), "r2".to_string(), "r3".to_string()])
        .unwrap();
    let r1 = &timings["r1"];
    assert_eq!(r1.len(), 3);
    assert_eq!(r1[0].stream_open_ms, Some(40));
    assert_eq!(r1[0].first_token_ms, Some(100));
    assert_eq!(r1[0].stream_decode_ms, Some(1000));
    assert_eq!(r1[0].completion_tokens, 100);
    assert_eq!(r1[1].first_token_ms, Some(300));
    assert_eq!(r1[1].stream_decode_ms, None);
    assert_eq!(r1[2].first_token_ms, None);
    assert_eq!(timings["r2"][0].stream_open_ms, None);
    // A run with no steps has no bucket — the aggregate reads coverage, not
    // absence.
    assert!(!timings.contains_key("r3"));
    // No requested runs → no groups (the aggregate over an empty window).
    assert!(store
        .agent_step_stream_timings_for_runs(&[])
        .unwrap()
        .is_empty());
}

#[test]
fn search_messages_finds_user_and_assistant_content_across_sessions() {
    // The sidebar search gap: title/metadata filtering can't find what was
    // *said*. search_messages must hit user AND assistant content, return
    // one hit per session (the most recent matching message), and carry
    // the session title for display.
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();

    let mut meta = SessionMetadata::new();
    meta.title = Some("auth work".to_string());
    store
        .upsert_session_metadata(&"s-auth".to_string(), &meta)
        .unwrap();
    store
        .upsert_session_metadata(&"s-other".to_string(), &SessionMetadata::new())
        .unwrap();

    // User message hits; assistant message hits; a session with two hits
    // must collapse to the newest matching message.
    store
        .append_message(
            &"s-auth".to_string(),
            &Message::user("How do I fix the 401 deadlock?"),
        )
        .unwrap();
    store
        .append_message(
            &"s-auth".to_string(),
            &Message::assistant("The deadlock is in the token cache."),
        )
        .unwrap();
    store
        .append_message(
            &"s-other".to_string(),
            &Message::assistant("Nothing to see here."),
        )
        .unwrap();
    // Tool rows are never searchable text.
    store
        .append_message(&"s-auth".to_string(), &Message::tool("deadlock", "read"))
        .unwrap();

    let hits = store.search_messages("deadlock", 10).unwrap();
    assert_eq!(hits.len(), 1, "one hit per session");
    assert_eq!(hits[0].session_id, "s-auth");
    assert_eq!(hits[0].title.as_deref(), Some("auth work"));
    assert_eq!(hits[0].role, "assistant", "newest matching message wins");
    assert!(
        hits[0].snippet.contains("deadlock"),
        "snippet shows why the session matched: {}",
        hits[0].snippet
    );

    // A term only a tool message contained matches nothing.
    assert!(store
        .search_messages("unfindable-tool-text", 10)
        .unwrap()
        .is_empty());
}

#[test]
fn search_snippet_survives_multibyte_text_near_the_match() {
    // The snippet window must clamp to char boundaries: a byte-index window
    // over multibyte text (e.g. '—') can land inside a character and panic
    // the slice.
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    store
        .upsert_session_metadata(&"s".to_string(), &SessionMetadata::new())
        .unwrap();
    // 9 em-dashes (3 bytes each) = 27 bytes; the term lands at byte 27 and
    // the old window ended at byte 115 — inside the em-dash at 114..117.
    let content = format!("{}deadlock{}—tail", "—".repeat(9), "a".repeat(79));
    store
        .append_message(&"s".to_string(), &Message::user(&content))
        .unwrap();
    let hits = store.search_messages("deadlock", 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert!(
        hits[0].snippet.contains("deadlock"),
        "snippet must show the match: {}",
        hits[0].snippet
    );
    // The clamped window keeps the trailing em-dash whole.
    assert!(
        hits[0].snippet.contains("—"),
        "multibyte char must survive the window: {}",
        hits[0].snippet
    );
}

#[test]
fn search_messages_is_case_insensitive_and_escapes_like_wildcards() {
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    store
        .upsert_session_metadata(&"s".to_string(), &SessionMetadata::new())
        .unwrap();
    store
        .append_message(&"s".to_string(), &Message::user("Fix the FlakyTest suite"))
        .unwrap();

    // ASCII case-insensitive (SQLite LIKE semantics).
    let hits = store.search_messages("flakytest", 10).unwrap();
    assert_eq!(hits.len(), 1);

    // `%` and `_` in the query are literal — a bare `%` matches nothing
    // (it would match everything if unescaped), and `_` doesn't act as a
    // single-char wildcard.
    assert!(store.search_messages("%", 10).unwrap().is_empty());
    assert!(store.search_messages("Flaky_est", 10).unwrap().is_empty());
}

#[test]
fn search_messages_snippets_are_bounded_and_centered() {
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    store
        .upsert_session_metadata(&"s".to_string(), &SessionMetadata::new())
        .unwrap();
    let long = format!("{}needle{}", "a".repeat(500), "b".repeat(500));
    store
        .append_message(&"s".to_string(), &Message::user(long.clone()))
        .unwrap();

    let hits = store.search_messages("needle", 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert!(hits[0].snippet.contains("needle"));
    assert!(hits[0].snippet.len() < long.len());
    assert!(hits[0].snippet.starts_with('…'), "clipped head is marked");
    assert!(hits[0].snippet.ends_with('…'), "clipped tail is marked");
}

#[test]
fn search_messages_returns_newest_session_first_and_respects_limit() {
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    for id in ["s-1", "s-2", "s-3"] {
        store
            .upsert_session_metadata(&id.to_string(), &SessionMetadata::new())
            .unwrap();
        store
            .append_message(&id.to_string(), &Message::user("shared phrase here"))
            .unwrap();
    }
    let hits = store.search_messages("shared phrase", 2).unwrap();
    assert_eq!(hits.len(), 2, "limit is honored");
    assert_eq!(hits[0].session_id, "s-3", "newest session first");
    assert_eq!(hits[1].session_id, "s-2");
}

#[test]
fn v43_migration_creates_the_fts_index_and_backfills_existing_rows() {
    // A real v42 database (no FTS table) gains the index + sync triggers
    // on upgrade, and the `rebuild` command backfills rows that predate
    // the index — pre-upgrade messages stay searchable.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();

    // Seed a message, then simulate a v42 DB: drop the FTS table +
    // triggers and pin the version back one step.
    conn.execute(
        "INSERT INTO sessions (id, created_at, updated_at) VALUES ('s', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO messages (session_id, role, content, timestamp, tool_calls_json, tool_results_json, attachments_json)
         VALUES ('s', 'user', 'the needle is in the haystack', '2026-01-01T00:00:00Z', '[]', '[]', '[]')",
        [],
    )
    .unwrap();
    conn.execute_batch(
        "DROP TABLE IF EXISTS messages_fts;
         DROP TRIGGER IF EXISTS messages_fts_insert;
         DROP TRIGGER IF EXISTS messages_fts_update;
         DROP TRIGGER IF EXISTS messages_fts_delete;
         ALTER TABLE provider_profiles DROP COLUMN context_window_tokens;
         ALTER TABLE messages DROP COLUMN reasoning_ms;",
    )
    .unwrap();
    conn.execute(
        // Unconditional: the INSERT below re-stamps the rewind target, and a
        // version-list DELETE here would silently strand the fresh stamp
        // whenever SQLITE_SCHEMA_VERSION moves (the v51 bump broke this).
        "DELETE FROM schema_migrations",
        [],
    )
    .unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![42])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let hits = store.search_messages("needle", 10).unwrap();
    assert_eq!(hits.len(), 1, "rebuild must backfill pre-index rows");
}

#[test]
fn v48_migration_prunes_dead_schema_and_adds_the_hidden_column() {
    // A real v47 database (dead columns present, no `hidden` generated
    // column, no v48 indexes) upgrades in place: the dropped columns
    // disappear, the hidden filter projects existing metadata rows, the
    // new indexes exist, and pre-existing rows survive untouched.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();

    // Seed one hidden (benchmark) session and one normal session, then
    // reverse the v48 changes to simulate a v47 database. The sessions
    // table is rebuilt rather than `DROP COLUMN hidden`-ed: SQLite's
    // DROP COLUMN span removal trips over the multi-line comment block in
    // the stored DDL when the target is a generated column ("incomplete
    // input" — a simulation-only concern; the real v48 merge only ever
    // ADDs `hidden`). The rebuild runs with FKs off, the documented
    // pattern for structural table swaps.
    conn.execute_batch(
        "INSERT INTO sessions (id, created_at, updated_at, metadata_json)
         VALUES ('bench-1', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z',
                 '{\"oxagent.hidden\": true}');
         INSERT INTO sessions (id, created_at, updated_at, metadata_json)
         VALUES ('chat-1', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', '{}');",
    )
    .unwrap();
    conn.execute_batch("PRAGMA foreign_keys = OFF;").unwrap();
    conn.execute_batch(
        "ALTER TABLE sessions RENAME TO sessions_v48_tmp;
         DROP INDEX idx_sessions_updated_id;
         DROP INDEX IF EXISTS idx_sessions_parent_session_id;
         CREATE TABLE sessions (
            id TEXT PRIMARY KEY,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            title TEXT,
            channel TEXT,
            user_id TEXT,
            metadata_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(metadata_json)),
            parent_session_id TEXT,
            wave_index INTEGER
         );
         INSERT INTO sessions (id, created_at, updated_at, title, channel, user_id,
                               metadata_json, parent_session_id, wave_index)
             SELECT id, created_at, updated_at, title, channel, NULL, metadata_json,
                    parent_session_id, wave_index
             FROM sessions_v48_tmp;
         DROP TABLE sessions_v48_tmp;
         CREATE INDEX idx_sessions_updated_at ON sessions(updated_at);
         ALTER TABLE agent_compressed_summaries ADD COLUMN run_id TEXT;
         CREATE INDEX idx_agent_summaries_run_id ON agent_compressed_summaries(run_id);
         ALTER TABLE agent_flight_receipts ADD COLUMN project_root TEXT;
         DROP INDEX idx_agent_flight_receipts_updated;
         ALTER TABLE agent_run_steps ADD COLUMN raw_usage_json TEXT;
         DELETE FROM schema_migrations;
         INSERT INTO schema_migrations (version) VALUES (47);
         PRAGMA foreign_keys = ON;",
    )
    .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();
    assert_eq!(store.schema_version().unwrap(), SQLITE_SCHEMA_VERSION);

    let conn = store.conn().unwrap();
    for (table, gone) in [
        ("sessions", "user_id"),
        ("agent_compressed_summaries", "run_id"),
        ("agent_flight_receipts", "project_root"),
        ("agent_run_steps", "raw_usage_json"),
    ] {
        let count: i64 = conn
            .query_row(
                &format!(
                    "SELECT COUNT(*) FROM pragma_table_xinfo('{table}') WHERE name = '{gone}'"
                ),
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 0, "v48 must drop {table}.{gone}");
    }
    let session_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
        .unwrap();
    assert_eq!(session_count, 2, "migration must preserve existing rows");

    let indexes: Vec<String> = {
        let mut stmt = conn
            .prepare(
                "SELECT name FROM sqlite_master WHERE type = 'index' AND tbl_name = 'sessions'",
            )
            .unwrap();
        let rows = stmt.query_map([], |row| row.get(0)).unwrap();
        rows.collect::<std::result::Result<Vec<_>, _>>().unwrap()
    };
    assert!(indexes.contains(&"idx_sessions_updated_id".to_string()));
    // v98 dropped the v48-era single-column prefix; the v90 wider index is
    // the surviving parent_session_id structure.
    assert!(!indexes.contains(&"idx_sessions_parent_session_id".to_string()));
    assert!(indexes.contains(&"idx_sessions_parent_created_id".to_string()));
    assert!(!indexes.contains(&"idx_sessions_updated_at".to_string()));
    drop(conn);

    // The `hidden` generated column projects the seeded metadata key, so
    // the pre-existing benchmark session is already filtered.
    let visible = store.list_visible_sessions().unwrap();
    assert_eq!(visible, vec!["chat-1".to_string()]);
}

#[test]
fn message_reads_share_the_positional_column_list() {
    // `read_history_after` and `read_messages` feed the same positional row
    // mapper (12 columns). The mapper's optional reads silently swallow a
    // missing trailing column — the v47 drift that dropped `reasoning_ms`
    // from checkpoint replays. Pin both SELECTs to identical column names
    // so neither can drift again.
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    let conn = store.conn().unwrap();

    let expected: Vec<String> = [
        "id",
        "role",
        "content",
        "timestamp",
        "tool_calls_json",
        "tool_results_json",
        "attachments_json",
        "tool_call_id",
        "model",
        "reasoning_content",
        "reasoning_ms",
        "held",
        "origin",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    for name in ["read_messages", "read_history_after"] {
        let stmt = conn.prepare(&sql(name, &[])).unwrap();
        let columns: Vec<String> = stmt.column_names().map(|value| value.to_string()).collect();
        assert_eq!(columns, expected, "{name} drifted from the shared mapper");
    }
}

#[test]
fn context_checkpoints_prune_to_the_retention_window() {
    // Each insert prunes its session's tail past
    // MAX_CONTEXT_CHECKPOINTS_PER_SESSION (newest kept, oldest first);
    // other sessions' checkpoints are untouched.
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    seed_session(&store, "s");
    seed_session(&store, "other");

    let base = chrono::Utc::now();
    for i in 0..8 {
        store
            .insert_context_checkpoint(&ContextCheckpoint {
                checkpoint_id: format!("cp-{i}"),
                session_id: "s".to_string(),
                source_message_count: 10 + i as usize,
                summary: format!("summary {i}"),
                retained_tail: Vec::new(),
                details: Default::default(),
                tokens_before: 100,
                model_context_window: 32_000,
                created_at: base + chrono::Duration::seconds(i),
            })
            .unwrap();
    }
    store
        .insert_context_checkpoint(&ContextCheckpoint {
            checkpoint_id: "cp-other".to_string(),
            session_id: "other".to_string(),
            source_message_count: 4,
            summary: "other".to_string(),
            retained_tail: Vec::new(),
            details: Default::default(),
            tokens_before: 100,
            model_context_window: 32_000,
            created_at: base,
        })
        .unwrap();

    let conn = store.conn().unwrap();
    let count = conn
        .query_row(
            "SELECT COUNT(*) FROM context_checkpoints WHERE session_id = 's'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap();
    assert_eq!(
        count,
        SqliteMemoryStore::MAX_CONTEXT_CHECKPOINTS_PER_SESSION,
        "inserts prune the session's checkpoint tail"
    );
    let oldest: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM context_checkpoints
             WHERE session_id = 's' AND checkpoint_id IN ('cp-0', 'cp-1', 'cp-2')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(oldest, 0, "the oldest checkpoints must be pruned first");
    let other: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM context_checkpoints WHERE session_id = 'other'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(other, 1, "retention is per-session");
}

#[test]
fn compressed_summaries_prune_to_the_retention_window() {
    // Same contract as the checkpoint window, on the compaction audit
    // rows: newest MAX_COMPRESSED_SUMMARIES_PER_SESSION survive.
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    seed_session(&store, "s");

    let base = chrono::Utc::now();
    for i in 0..12 {
        store
            .insert_agent_compressed_summary(&AgentCompressedSummaryRecord {
                summary_id: format!("sum-{i}"),
                session_id: "s".to_string(),
                original_message_count: 100,
                protected_message_count: 20,
                summary: format!("recap {i}"),
                created_at: base + chrono::Duration::seconds(i),
                reason: CompactionReason::AutoPressure,
            })
            .unwrap();
    }

    let remaining = store.read_agent_compressed_summaries("s", 50).unwrap();
    assert_eq!(
        remaining.len(),
        SqliteMemoryStore::MAX_COMPRESSED_SUMMARIES_PER_SESSION as usize
    );
    assert_eq!(
        remaining.last().unwrap().summary_id,
        "sum-2",
        "the oldest audit rows must be pruned first"
    );
}

#[test]
fn visible_session_reads_filter_hidden_sessions_sql_side() {
    // `hidden` is a virtual generated column over the `oxagent.hidden`
    // metadata key; both the JSON-boolean and integer-1 forms mark a
    // session hidden (the old Rust filter accepted both). The visible
    // read variants filter in SQL; the all-session variants do not.
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    for (id, hidden_value) in [
        ("chat-a", None),
        ("bench-b", Some(serde_json::json!(true))),
        ("bench-c", Some(serde_json::json!(1))),
        ("chat-d", None),
    ] {
        let mut metadata = SessionMetadata::new();
        if let Some(value) = hidden_value {
            metadata
                .metadata
                .insert("oxagent.hidden".to_string(), value);
        }
        store
            .upsert_session_metadata(&id.to_string(), &metadata)
            .unwrap();
        store
            .append_message(&id.to_string(), &Message::user("hello"))
            .unwrap();
    }

    assert_eq!(store.list_sessions().unwrap().len(), 4);
    let mut visible = store.list_visible_sessions().unwrap();
    visible.sort();
    assert_eq!(
        visible,
        vec!["chat-a".to_string(), "chat-d".to_string()],
        "both hidden forms must be filtered"
    );
    assert_eq!(store.read_all_visible_session_metadata().unwrap().len(), 2);
}

#[test]
fn flight_receipt_list_omits_changes_diff_but_get_keeps_it() {
    // The list view NULLs the potentially-large diff (no list consumer
    // reads it; the full diff stays on the single-receipt endpoint), while
    // `final_response` — which scoring does read from lists — survives.
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    seed_session(&store, "s");

    let mut receipt = test_flight_receipt("rec-1", "s");
    receipt.changes_diff = Some("diff --git a/x b/x".to_string());
    receipt.final_response = Some("the answer".to_string());
    store.upsert_flight_receipt(&receipt).unwrap();

    let listed = store
        .list_flight_receipts(&FlightReceiptQuery {
            session_id: Some("s".to_string()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].changes_diff, None, "list must not carry the diff");
    assert_eq!(listed[0].final_response.as_deref(), Some("the answer"));

    let fetched = store.get_flight_receipt("rec-1").unwrap().unwrap();
    assert_eq!(
        fetched.changes_diff.as_deref(),
        Some("diff --git a/x b/x"),
        "single-receipt get keeps the diff"
    );
}

#[test]
fn prune_flight_receipts_keeps_newest_cascades_children_and_is_scoped() {
    // `receipt_retention`: every run finalizes a receipt, so the cap keeps
    // the newest N per session. The six child tables cascade, another
    // session's history is untouched, and a prune within the cap is a
    // no-op.
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    seed_session(&store, "s");
    seed_session(&store, "other");
    let base = chrono::Utc::now() - chrono::Duration::seconds(100);
    for i in 0..5 {
        let mut receipt = test_flight_receipt(&format!("r{i}"), "s");
        receipt.updated_at = base + chrono::Duration::seconds(i as i64);
        store.upsert_flight_receipt(&receipt).unwrap();
    }
    // Seed real child rows on the oldest (pruned) and newest (kept)
    // receipts so the cascade and the survival are both observable.
    for (id, stamp) in [("r0", 0i64), ("r4", 4i64)] {
        let mut receipt = test_flight_receipt(id, "s");
        receipt.updated_at = base + chrono::Duration::seconds(stamp);
        receipt.tool_calls = vec![FlightToolCall {
            receipt_id: id.to_string(),
            ordinal: 0,
            iteration: Some(0),
            tool_name: "read".to_string(),
            arguments: serde_json::json!({}),
            result_text: Some("ok".to_string()),
            success: Some(true),
            started_at: Some(base),
            finished_at: Some(base),
        }];
        store.upsert_flight_receipt(&receipt).unwrap();
    }
    let mut other = test_flight_receipt("other-0", "other");
    other.updated_at = base;
    store.upsert_flight_receipt(&other).unwrap();

    assert_eq!(store.prune_flight_receipts("s", 3).unwrap(), 2);

    for id in ["r2", "r3", "r4"] {
        assert!(
            store.get_flight_receipt(id).unwrap().is_some(),
            "{id} is within the cap and must survive"
        );
    }
    for id in ["r0", "r1"] {
        assert!(
            store.get_flight_receipt(id).unwrap().is_none(),
            "{id} is beyond the cap and must be pruned"
        );
    }
    // Children cascaded with the pruned receipts — no orphaned tool calls.
    let conn = store.conn().unwrap();
    for id in ["r0", "r1"] {
        assert!(
            read_flight_tool_calls(&conn, id).unwrap().is_empty(),
            "child rows must cascade with {id}"
        );
    }
    // Kept receipts keep their children.
    assert_eq!(
        read_flight_tool_calls(&conn, "r4").unwrap().len(),
        1,
        "kept receipt children survive"
    );
    // Another session's history is untouched.
    assert!(store.get_flight_receipt("other-0").unwrap().is_some());
    // Within the cap: idempotent no-op.
    assert_eq!(store.prune_flight_receipts("s", 3).unwrap(), 0);
}

#[tokio::test]
async fn search_hits_carry_channel_and_parent_for_consult_children() {
    // A consult child is an ordinary session stamped `channel: "consult"`
    // + `parent_session_id`; both search queries must flow those columns
    // onto the hit so a recall result can label itself and point back at
    // the Small-Brain thread that asked.
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    let mut consult_meta = SessionMetadata::new();
    consult_meta.channel = Some("consult".to_string());
    consult_meta.parent_session_id = Some("parent-session".to_string());
    store
        .upsert_session_metadata(&"consult-child".to_string(), &consult_meta)
        .unwrap();
    store
        .append_message(
            &"consult-child".to_string(),
            &Message::user("the retry strategy should use exponential backoff with jitter"),
        )
        .unwrap();

    for hits in [
        store.search_messages_ranked("backoff", 10).unwrap(),
        store.search_messages("backoff", 10).unwrap(),
    ] {
        assert_eq!(hits.len(), 1, "consult child answer must be searchable");
        assert_eq!(hits[0].session_id, "consult-child");
        assert_eq!(
            hits[0].channel.as_deref(),
            Some("consult"),
            "hit must carry the consult channel"
        );
        assert_eq!(
            hits[0].parent_session_id.as_deref(),
            Some("parent-session"),
            "hit must carry the parent (origin) session id"
        );
    }
}

#[tokio::test]
async fn search_excludes_hidden_sessions() {
    // Hidden sessions are benchmark bookkeeping (the runner stamps
    // `oxagent.hidden`); their messages are synthetic harness prompts and
    // answers — noise in the desktop's message search AND the agent's
    // `recall_sessions`. Both queries must filter them SQL-side, the same
    // `hidden = 0` the list views have used since v48.
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    let mut hidden_meta = SessionMetadata::new();
    hidden_meta
        .metadata
        .insert("oxagent.hidden".to_string(), serde_json::json!(true));
    store
        .upsert_session_metadata(&"bench-cell".to_string(), &hidden_meta)
        .unwrap();
    store
        .upsert_session_metadata(&"real-chat".to_string(), &SessionMetadata::new())
        .unwrap();
    store
        .append_message(
            &"bench-cell".to_string(),
            &Message::user("the quarterly regression suite needs a flaky marker"),
        )
        .unwrap();
    store
        .append_message(
            &"real-chat".to_string(),
            &Message::assistant("the quarterly regression suite is green now"),
        )
        .unwrap();

    for hits in [
        store.search_messages("regression", 10).unwrap(),
        store.search_messages_ranked("regression", 10).unwrap(),
    ] {
        assert_eq!(hits.len(), 1, "only the visible session hits");
        assert_eq!(hits[0].session_id, "real-chat");
    }
}

#[tokio::test]
async fn fts_index_stays_in_sync_on_clear_and_ranks_by_relevance() {
    // The sync triggers keep the index honest: clearing a session removes
    // its rows from search; the ranked variant orders by bm25 (more
    // matches first), the per-session variant keeps one hit per session.
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    store
        .upsert_session_metadata(&"a".to_string(), &SessionMetadata::new())
        .unwrap();
    store
        .upsert_session_metadata(&"b".to_string(), &SessionMetadata::new())
        .unwrap();
    // One document with the term twice so bm25's document-level scoring
    // puts the "a" session's row first (single occurrences tie on score
    // regardless of how many sibling rows share the session).
    store
        .append_message(
            &"a".to_string(),
            &Message::user("rust rust borrow checker error"),
        )
        .unwrap();
    store
        .append_message(&"a".to_string(), &Message::user("rust async runtime error"))
        .unwrap();
    store
        .append_message(&"b".to_string(), &Message::user("the rust book"))
        .unwrap();

    let ranked = store.search_messages_ranked("rust", 10).unwrap();
    assert_eq!(ranked.len(), 3, "ranked search keeps every hit");
    assert_eq!(ranked[0].session_id, "a", "two matches outrank one (bm25)");

    let per_session = store.search_messages("rust", 10).unwrap();
    assert_eq!(per_session.len(), 2, "one hit per session");
    assert_eq!(
        per_session[0].session_id, "b",
        "newest matching message first across sessions"
    );
    assert!(
        per_session[1].snippet.contains("rust async runtime error"),
        "per-session variant keeps the newest match: {}",
        per_session[1].snippet
    );

    // Deleting the session cascades to its messages; the FTS delete
    // trigger must remove them from the index too.
    store.delete_session(&"a".to_string()).unwrap();
    let after = store.search_messages("rust", 10).unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(
        after[0].session_id, "b",
        "cleared rows must leave the index"
    );
}

#[test]
fn fts_search_terms_shorter_than_three_chars_return_nothing() {
    // Trigram tokenizer's documented lower bound: substring queries below
    // three characters cannot be indexed, so they return nothing rather
    // than a wrong result.
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    store
        .upsert_session_metadata(&"s".to_string(), &SessionMetadata::new())
        .unwrap();
    store
        .append_message(&"s".to_string(), &Message::user("ai assistants are here"))
        .unwrap();
    assert!(store.search_messages("ai", 10).unwrap().is_empty());
    assert_eq!(store.search_messages("assistant", 10).unwrap().len(), 1);
}

#[test]
fn reasoning_content_round_trips_through_the_messages_table() {
    // v26: reasoning_content is persisted on the messages row (it was
    // discarded on write and forced to None on read before). An assistant
    // message carrying reasoning must survive an append → read_history cycle
    // with its reasoning_content intact; a user message (no reasoning) stays
    // None. Guards the insert bind, the SELECT column list, and the
    // row_to_message mapper together.
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();

    let session_id = "session-reasoning".to_string();
    store
        .upsert_session_metadata(&session_id, &SessionMetadata::new())
        .unwrap();

    // A user turn (no reasoning) + an assistant turn that carried reasoning.
    let mut assistant = Message::assistant("Here is the answer.");
    assistant.reasoning_content = Some("Thinking step 1. Step 2. Conclusion.".to_string());
    store
        .append_message(&session_id, &Message::user("What is 2+2?"))
        .unwrap();
    store.append_message(&session_id, &assistant).unwrap();

    let history = store.read_messages(&session_id).unwrap();
    assert_eq!(history.len(), 2, "both messages round-trip");
    assert!(
        history[0].reasoning_content.is_none(),
        "user turn has no reasoning"
    );
    assert_eq!(
        history[1].reasoning_content.as_deref(),
        Some("Thinking step 1. Step 2. Conclusion."),
        "assistant reasoning_content survives the round-trip"
    );
}

#[test]
fn reasoning_back_placeholder_is_read_back_as_no_reasoning() {
    // A thinking-mode model echoes the placeholder this adapter injected for a
    // turn whose reasoning was never recorded, and those rows predate the
    // ingest guard. History must see no thought at all: the transcript would
    // otherwise print the sentence as the turn's thinking and replay it to the
    // model, which teaches the phrase and crowds out real thinking.
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();

    let session_id = "session-placeholder".to_string();
    store
        .upsert_session_metadata(&session_id, &SessionMetadata::new())
        .unwrap();

    let mut echoed = Message::assistant("Ran the test.");
    echoed.reasoning_content = Some(shared::text::REASONING_BACK_PLACEHOLDER.to_string());
    echoed.reasoning_ms = Some(98);
    store.append_message(&session_id, &echoed).unwrap();

    let mut genuine = Message::assistant("Ran it again.");
    genuine.reasoning_content = Some("Check the row mapper first.".to_string());
    genuine.reasoning_ms = Some(1_500);
    store.append_message(&session_id, &genuine).unwrap();

    let history = store.read_messages(&session_id).unwrap();
    assert_eq!(
        history[0].reasoning_content, None,
        "an echoed placeholder reads as no reasoning"
    );
    assert_eq!(
        history[0].reasoning_ms, None,
        "and carries no reasoning-phase clock for the transcript's thought line"
    );
    assert_eq!(
        history[1].reasoning_content.as_deref(),
        Some("Check the row mapper first.")
    );
    assert_eq!(history[1].reasoning_ms, Some(1_500));
}

#[test]
fn truncate_messages_from_index_removes_edited_turn_and_suffix() {
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    let session_id = "edit-session".to_string();
    store
        .upsert_session_metadata(&session_id, &SessionMetadata::new())
        .unwrap();
    for message in [
        Message::user("first"),
        Message::assistant("first reply"),
        Message::user("old edit"),
        Message::assistant("stale reply"),
    ] {
        store.append_message(&session_id, &message).unwrap();
    }

    assert_eq!(
        store.truncate_messages_from_index(&session_id, 2).unwrap(),
        2
    );
    let history = store.read_messages(&session_id).unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].content, "first");
    assert_eq!(history[1].content, "first reply");
    assert!(
        store.truncate_messages_from_index(&session_id, 1).is_err(),
        "assistant rows must not be editable targets"
    );
}

#[test]
fn create_session_with_messages_seeds_history_atomically() {
    // The fork path: the session row
    // and every copied message commit together, so a fork can never leave
    // a session with a partial transcript.
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    let session_id = "fork-target".to_string();
    let mut meta = SessionMetadata::new();
    meta.title = Some("Original (fork)".to_string());
    meta.channel = Some("fork".to_string());
    let messages = [
        Message::user("first"),
        Message::assistant("first reply"),
        Message::user("second"),
    ];
    let count = store
        .create_session_with_messages(&session_id, &meta, &messages)
        .unwrap();
    assert_eq!(count, 3);
    let history = store.read_messages(&session_id).unwrap();
    assert_eq!(history.len(), 3);
    assert_eq!(history[0].content, "first");
    assert_eq!(history[0].role, MessageRole::User);
    assert_eq!(history[2].content, "second");
    // The fork is its own session row with its own metadata.
    let read = store.read_session_metadata(&session_id).unwrap().unwrap();
    assert_eq!(read.title.as_deref(), Some("Original (fork)"));
    assert_eq!(read.channel.as_deref(), Some("fork"));
    assert!(
        !read.metadata.contains_key("oxagent.archived"),
        "a fork must not inherit the archived flag"
    );
}

#[test]
fn read_messages_skips_malformed_rows_instead_of_erasing_history() {
    // One unreadable row (version-skewed write, external edit) must not fail
    // the whole collect — the entire transcript would vanish while the
    // sessions list still shows its preview. The tolerant reader keeps every
    // healthy row and skips the bad one with a WARN.
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    let session_id = "tolerant-session".to_string();
    store
        .upsert_session_metadata(&session_id, &SessionMetadata::new())
        .unwrap();

    store
        .append_message(&session_id, &Message::user("first"))
        .unwrap();
    store
        .append_message(&session_id, &Message::assistant("reply"))
        .unwrap();

    // Inject a malformed row the way an external write could: a tool
    // result whose JSON lacks the required `tool_name` field.
    let conn = store.conn().unwrap();
    conn.execute(
        "INSERT INTO messages (session_id, role, content, timestamp, tool_results_json)
         VALUES (?1, 'tool', '', '2026-08-10T00:00:00Z', '[{\"tool_call_id\":\"x\"}]')",
        params![session_id],
    )
    .unwrap();
    drop(conn);

    let history = store.read_messages(&session_id).unwrap();
    assert_eq!(history.len(), 2, "healthy rows survive a malformed sibling");
    assert_eq!(history[0].content, "first");
    assert_eq!(history[1].content, "reply");
}

#[test]
fn batched_pending_work_counts_match_per_session_logic() {
    use crate::SessionWorkState;
    use shared::types::{ChecklistStatus, InboxStatus};

    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();

    let mk_work = |checklist: Vec<ChecklistStatus>, inbox: Vec<InboxStatus>| {
        let mut work = SessionWorkState::default();
        for status in checklist {
            let mut item = ChecklistItem::pending("task", None::<&str>);
            item.status = status;
            work.checklist.push(item);
        }
        for status in inbox {
            let mut item = InboxItem::pending("msg", Some("user"));
            item.status = status;
            work.inbox.push(item);
        }
        work
    };

    let session_a = "session-a".to_string();
    let session_b = "session-b".to_string();
    let session_c = "session-c".to_string();

    // session-a: 2 pending + 1 in_progress checklist, 1 pending inbox -> 4
    store
        .set_work_state(
            &session_a,
            &SessionMetadata::new(),
            &mk_work(
                vec![
                    ChecklistStatus::Pending,
                    ChecklistStatus::Pending,
                    ChecklistStatus::InProgress,
                    ChecklistStatus::Done,
                ],
                vec![InboxStatus::Pending, InboxStatus::Processed],
            ),
        )
        .unwrap();
    // session-b: no pending work at all -> absent from the map
    store
        .set_work_state(
            &session_b,
            &SessionMetadata::new(),
            &mk_work(
                vec![ChecklistStatus::Done, ChecklistStatus::Blocked],
                vec![InboxStatus::Processed],
            ),
        )
        .unwrap();
    // session-c: 1 pending inbox only -> 1
    store
        .set_work_state(
            &session_c,
            &SessionMetadata::new(),
            &mk_work(vec![], vec![InboxStatus::Pending]),
        )
        .unwrap();

    let counts = store.pending_work_counts_all().unwrap();
    // session-b has no pending work, so it is absent (default 0).
    assert_eq!(counts.len(), 2);
    assert_eq!(*counts.get(&session_a).unwrap(), 4);
    assert_eq!(*counts.get(&session_c).unwrap(), 1);
    assert!(!counts.contains_key(&session_b));

    // The batched counts must agree with the per-session work_state read
    // for each session.
    for session_id in [&session_a, &session_b, &session_c] {
        let work = store.read_work_state(session_id).unwrap();
        let expected = work
            .map(|w| {
                w.checklist
                    .iter()
                    .filter(|item| {
                        matches!(
                            item.status,
                            ChecklistStatus::Pending | ChecklistStatus::InProgress
                        )
                    })
                    .count()
                    + w.inbox
                        .iter()
                        .filter(|item| item.status == InboxStatus::Pending)
                        .count()
            })
            .unwrap_or(0);
        assert_eq!(
            counts.get(session_id).copied().unwrap_or(0),
            expected,
            "pending count mismatch for {session_id}"
        );
    }
}

#[test]
fn session_list_snapshot_splits_archive_slices_in_sql() {
    // The list-handler bundle: one checkout returns ids + metadata + message
    // summaries + pending counts for exactly one archive slice — live vs
    // archived selected by the `archived` generated column in SQL, hidden
    // benchmark sessions excluded from both.
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();

    let mut live = SessionMetadata::new();
    live.title = Some("Live thread".to_string());
    store
        .upsert_session_metadata(&"live-1".to_string(), &live)
        .unwrap();

    let mut archived = SessionMetadata::new();
    archived.title = Some("Old thread".to_string());
    archived.metadata.insert(
        "oxagent.archived".to_string(),
        serde_json::Value::Bool(true),
    );
    store
        .upsert_session_metadata(&"arch-1".to_string(), &archived)
        .unwrap();

    // The integer truthiness the gateway's json_bool accepts must land in the
    // archived slice too (JSON 1 extracts to 1 — same comparison the
    // generated column makes).
    let mut archived_numeric = SessionMetadata::new();
    archived_numeric
        .metadata
        .insert("oxagent.archived".to_string(), serde_json::json!(1));
    store
        .upsert_session_metadata(&"arch-2".to_string(), &archived_numeric)
        .unwrap();

    let mut hidden = SessionMetadata::new();
    hidden
        .metadata
        .insert("oxagent.hidden".to_string(), serde_json::Value::Bool(true));
    store
        .upsert_session_metadata(&"bench-hidden".to_string(), &hidden)
        .unwrap();

    // Live thread carries a message and pending work; the archived thread is
    // empty and has no pending work.
    store
        .append_message(&"live-1".to_string(), &Message::user("hello"))
        .unwrap();
    let mut work = SessionWorkState::default();
    work.checklist
        .push(ChecklistItem::pending("task", None::<&str>));
    // set_work_state rewrites the session row from the metadata argument, so
    // pass the titled copy — a fresh default would clear the title.
    store
        .set_work_state(&"live-1".to_string(), &live, &work)
        .unwrap();

    let live_view = store.session_list_snapshot(false).unwrap();
    assert_eq!(live_view.ids, vec!["live-1".to_string()]);
    assert_eq!(
        live_view.metadata.get("live-1").unwrap().title.as_deref(),
        Some("Live thread")
    );
    assert_eq!(live_view.summaries.get("live-1").unwrap().message_count, 1);
    assert_eq!(*live_view.pending_counts.get("live-1").unwrap(), 1);

    let archived_view = store.session_list_snapshot(true).unwrap();
    // Newest-first (updated_at DESC): arch-2 was upserted after arch-1.
    assert_eq!(
        archived_view.ids,
        vec!["arch-2".to_string(), "arch-1".to_string()]
    );
    assert!(!archived_view.metadata.contains_key("live-1"));
    assert!(archived_view
        .summaries
        .get("arch-1")
        .unwrap()
        .first_user_message
        .is_none());
    assert!(archived_view.pending_counts.is_empty());
}

#[test]
fn bootstrap_creates_schema_and_fts_tables() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&path).unwrap();

    store.initialize().unwrap();

    let conn = Connection::open(path).unwrap();
    let names = [
        "sessions",
        "messages",
        "session_worker_state",
        "checklist_items",
        "inbox_items",
        "session_guidance",
        "scheduled_tasks",
        "agent_flight_skills",
        "benchmark_tasks",
    ];

    for name in names {
        let exists: Option<String> = conn
            .query_row(&sql("test_table_exists", &[]), params![name], |row| {
                row.get(0)
            })
            .optional()
            .unwrap();
        assert_eq!(exists.as_deref(), Some(name));
    }

    assert_eq!(store.schema_version().unwrap(), SQLITE_SCHEMA_VERSION);
}

#[test]
fn the_fresh_schema_stamps_the_version_the_code_expects() {
    // The fresh schema's stamp and SQLITE_SCHEMA_VERSION are one fact: a
    // database built from a file that claims an older version would run the
    // migration for a version its own DDL already applied.
    let schema = include_str!("../../migrations/schema.sql");
    let stamped = schema
        .lines()
        .filter_map(|line| {
            line.trim()
                .strip_prefix("INSERT OR REPLACE INTO schema_migrations (version) VALUES (")
                .and_then(|rest| rest.strip_suffix(");"))
                .and_then(|digits| digits.parse::<i64>().ok())
        })
        .next_back()
        .expect("the fresh schema stamps its version");
    assert_eq!(
        stamped, SQLITE_SCHEMA_VERSION,
        "the fresh schema's stamp must match SQLITE_SCHEMA_VERSION"
    );
    assert!(
        schema.contains(&format!("-- Version: {SQLITE_SCHEMA_VERSION} ")),
        "the fresh schema's header must name the same version"
    );
}

#[test]
fn fresh_schema_has_current_guidance_and_benchmark_policy_columns() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();
    let conn = open_connection(&path).unwrap();

    let table_columns = |table: &str| {
        let mut stmt = conn
            .prepare(&format!("PRAGMA table_info({table})"))
            .unwrap();
        stmt.query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap()
    };

    let checklist_columns = table_columns("checklist_items");
    assert!(checklist_columns.contains(&"guidance_ids_json".to_string()));
    let scheduled_task_columns = table_columns("scheduled_tasks");
    assert!(scheduled_task_columns.contains(&"guidance_ids_json".to_string()));

    let benchmark_task_columns = table_columns("benchmark_tasks");
    for column in [
        "allowed_skills_json",
        "command_policy_json",
        "network_policy_json",
    ] {
        assert!(benchmark_task_columns.contains(&column.to_string()));
    }
}

#[test]
fn flight_skill_activations_roundtrip() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();
    let now = chrono::Utc::now();
    let run = AgentRunRecord {
        final_message_id: None,
        harness_snapshot_id: None,
        thinking_style: None,
        reasoning_effort: None,
        run_id: "skill-run".to_string(),
        session_id: "skill-session".to_string(),
        channel: "benchmark".to_string(),
        user_id: None,
        model: "test-model".to_string(),
        thread_id: "skill-session".to_string(),
        route_mode: None,
        requested_agent: None,
        selected_agent: None,
        status: "completed".to_string(),
        started_at: now,
        finished_at: Some(now),
        final_response: Some("done".to_string()),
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
    let mut receipt = FlightReceipt::from_agent_run(&run);
    receipt.skills.push(FlightSkill {
        receipt_id: receipt.receipt_id.clone(),
        ordinal: 0,
        skill_name: "benchmark-audit".to_string(),
        package_hash: "sha256:abc123".to_string(),
        scope: "benchmark".to_string(),
        activated_at: now,
    });

    store.upsert_flight_receipt(&receipt).unwrap();

    let loaded = store
        .get_flight_receipt(&receipt.receipt_id)
        .unwrap()
        .unwrap();
    assert_eq!(loaded.skills.len(), 1);
    assert_eq!(loaded.skills[0].skill_name, "benchmark-audit");
    assert_eq!(loaded.skills[0].package_hash, "sha256:abc123");
    assert_eq!(loaded.skills[0].scope, "benchmark");
}

#[test]
fn receipt_changed_file_count_counts_files_not_calls() {
    // The harness-review "receipt observability lie": the count used to be
    // the number of mutating tool CALLS, so one apply_patch carrying twenty
    // files read as "1 changed file". Patch and edit results persist their
    // machine-readable `changed_paths`; the receipt must count the distinct
    // files they report (falling back to the call count only when a run
    // recorded no per-file data).
    let step = |results: Vec<shared::types::ToolResult>| AgentRunStepRecord {
        iteration: 1,
        llm_content: String::new(),
        llm_reasoning: None,
        finish_reason: None,
        tool_calls: Vec::new(),
        tool_results: results,
        started_at: chrono::Utc::now(),
        finished_at: Some(chrono::Utc::now()),
        prompt_tokens: 0,
        completion_tokens: 0,
        total_tokens: 0,
        reasoning_tokens: None,
        reasoning_tokens_estimate: None,
        usage_source: String::new(),
        provider_attempts: None,
        stream_open_ms: None,
        first_token_ms: None,
        stream_decode_ms: None,
        reasoning_decode_ms: None,
        content_decode_ms: None,
    };
    let patch_result = |paths: &[&str]| shared::types::ToolResult {
        tool_name: "apply_patch".to_string(),
        output: String::new(),
        error: None,
        data: Some(serde_json::json!({ "changed_paths": paths })),
    };
    let run = AgentRunRecord {
        final_message_id: None,
        harness_snapshot_id: None,
        run_id: "r-files".to_string(),
        session_id: "s-files".to_string(),
        channel: "chat".to_string(),
        user_id: None,
        model: "m".to_string(),
        thread_id: "s-files".to_string(),
        route_mode: None,
        requested_agent: None,
        selected_agent: None,
        status: "completed".to_string(),
        started_at: chrono::Utc::now(),
        finished_at: Some(chrono::Utc::now()),
        final_response: None,
        final_reasoning: None,
        error: None,
        total_tool_calls: 2,
        steps: vec![
            step(vec![
                patch_result(&["src/a.rs", "src/b.rs"]),
                patch_result(&["src/b.rs", "docs/x.md"]),
            ]),
            step(vec![patch_result(&[])]),
        ],
        events: Vec::new(),
        command_approvals: Vec::new(),
        prompt_tokens: 0,
        completion_tokens: 0,
        total_tokens: 0,
        reported_reasoning_tokens: 0,
        reasoning_tokens_complete: true,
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
        thinking_style: None,
        reasoning_effort: None,
    };
    let receipt = FlightReceipt::from_agent_run(&run);
    assert_eq!(
        receipt.changed_file_count, 3,
        "distinct files across calls: a.rs, b.rs, x.md"
    );

    // A run with no per-file data keeps the call-count fallback.
    let mut legacy = run.clone();
    for step in &mut legacy.steps {
        for result in &mut step.tool_results {
            result.data = None;
        }
    }
    let receipt = FlightReceipt::from_agent_run(&legacy);
    assert!(
        receipt.changed_file_count <= legacy.total_tool_calls + 1,
        "the fallback must stay in call-count territory: {}",
        receipt.changed_file_count
    );
}

#[test]
fn receipt_reports_standing_instruction_writes() {
    // The durable-write guard stamps `durable_instruction_paths` on an applied
    // patch that changed an instruction file. The receipt carries them (deduped,
    // in path order) so "did this run change what the next run is told?" is
    // answerable from the audit trail — the enforceable half of the review the
    // operator does after an unattended run.
    let step = |results: Vec<shared::types::ToolResult>| AgentRunStepRecord {
        iteration: 1,
        llm_content: String::new(),
        llm_reasoning: None,
        finish_reason: None,
        tool_calls: Vec::new(),
        tool_results: results,
        started_at: chrono::Utc::now(),
        finished_at: Some(chrono::Utc::now()),
        prompt_tokens: 0,
        completion_tokens: 0,
        total_tokens: 0,
        reasoning_tokens: None,
        reasoning_tokens_estimate: None,
        usage_source: String::new(),
        provider_attempts: None,
        stream_open_ms: None,
        first_token_ms: None,
        stream_decode_ms: None,
        reasoning_decode_ms: None,
        content_decode_ms: None,
    };
    let durable_result = |path: &str| shared::types::ToolResult {
        tool_name: "workspace_patch".to_string(),
        output: String::new(),
        error: None,
        data: Some(serde_json::json!({
            "changed_paths": [path],
            "durable_instruction_paths": [path],
        })),
    };
    let run = AgentRunRecord {
        final_message_id: None,
        harness_snapshot_id: None,
        run_id: "r-durable".to_string(),
        session_id: "s-durable".to_string(),
        channel: "chat".to_string(),
        user_id: None,
        model: "m".to_string(),
        thread_id: "s-durable".to_string(),
        route_mode: None,
        requested_agent: None,
        selected_agent: None,
        status: "completed".to_string(),
        started_at: chrono::Utc::now(),
        finished_at: Some(chrono::Utc::now()),
        final_response: None,
        final_reasoning: None,
        error: None,
        total_tool_calls: 2,
        steps: vec![step(vec![
            durable_result("SKILL.md"),
            durable_result("AGENTS.md"),
        ])],
        events: Vec::new(),
        command_approvals: Vec::new(),
        prompt_tokens: 0,
        completion_tokens: 0,
        total_tokens: 0,
        reported_reasoning_tokens: 0,
        reasoning_tokens_complete: true,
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
        thinking_style: None,
        reasoning_effort: None,
    };
    let receipt = FlightReceipt::from_agent_run(&run);
    assert_eq!(
        receipt.metadata["durable_instruction_writes"],
        serde_json::json!(["AGENTS.md", "SKILL.md"]),
        "paths are deduped and ordered, not left in call order"
    );
    let markdown = receipt.render_markdown();
    assert!(
        markdown.contains("## Standing instruction changes"),
        "{markdown}"
    );
    assert!(markdown.contains("- SKILL.md"), "{markdown}");

    // An ordinary run reports nothing, and the section stays out of the receipt.
    let mut ordinary = run.clone();
    for step in &mut ordinary.steps {
        for result in &mut step.tool_results {
            result.data = Some(serde_json::json!({ "changed_paths": ["src/a.rs"] }));
        }
    }
    let receipt = FlightReceipt::from_agent_run(&ordinary);
    assert_eq!(
        receipt.metadata["durable_instruction_writes"],
        serde_json::json!([])
    );
    assert!(!receipt
        .render_markdown()
        .contains("## Standing instruction changes"));
}

#[test]
fn receipt_tool_calls_carry_no_window_until_one_is_measured() {
    // The step's window spans the whole tool iteration — dispatching every call
    // in it, emitting results, the boundary bookkeeping, and the per-iteration
    // audit write — so it grows with whatever the iteration did (a wait inside
    // the phase makes one fast call look hours-slow: the corpus's slowest
    // "grep" is a 7.95-hour step with an 856-char result). The derivation
    // holds no measurement, so the columns stay null until the executor stamps
    // the call's own window; null reads as "not measured".
    let now = chrono::Utc::now();
    let call = |id: &str, name: &str| shared::types::ToolCall {
        id: id.to_string(),
        name: name.to_string(),
        arguments: serde_json::json!({}),
    };
    let run = AgentRunRecord {
        final_message_id: None,
        harness_snapshot_id: None,
        thinking_style: None,
        reasoning_effort: None,
        run_id: "window-run".to_string(),
        session_id: "window-session".to_string(),
        channel: "chat".to_string(),
        user_id: None,
        model: "test-model".to_string(),
        thread_id: "window-session".to_string(),
        route_mode: None,
        requested_agent: None,
        selected_agent: None,
        status: "completed".to_string(),
        started_at: now,
        finished_at: Some(now),
        final_response: None,
        final_reasoning: None,
        error: None,
        total_tool_calls: 2,
        steps: vec![AgentRunStepRecord {
            iteration: 3,
            llm_content: String::new(),
            llm_reasoning: None,
            finish_reason: Some("stop".to_string()),
            tool_calls: vec![call("c1", "grep"), call("c2", "read")],
            tool_results: vec![
                shared::types::ToolResult {
                    tool_name: "grep".to_string(),
                    output: "match".to_string(),
                    error: None,
                    data: None,
                },
                shared::types::ToolResult {
                    tool_name: "read".to_string(),
                    output: "file".to_string(),
                    error: None,
                    data: None,
                },
            ],
            started_at: now,
            finished_at: Some(now + chrono::Duration::hours(8)),
            prompt_tokens: 321_833,
            completion_tokens: 78,
            total_tokens: 321_911,
            reasoning_tokens: None,
            reasoning_tokens_estimate: None,
            usage_source: "provider_reported".to_string(),
            provider_attempts: None,
            stream_open_ms: Some(120),
            first_token_ms: Some(340),
            stream_decode_ms: Some(4_100),
            reasoning_decode_ms: Some(2_900),
            content_decode_ms: Some(1_150),
        }],
        events: Vec::new(),
        command_approvals: Vec::new(),
        prompt_tokens: 321_833,
        completion_tokens: 78,
        total_tokens: 321_911,
        reported_reasoning_tokens: 0,
        reasoning_tokens_complete: true,
        estimated_reasoning_tokens: 0,
        usage_source: "provider_reported".to_string(),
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
    let receipt = FlightReceipt::from_agent_run(&run);
    assert_eq!(receipt.tool_calls.len(), 2);
    for row in &receipt.tool_calls {
        assert!(
            row.started_at.is_none() && row.finished_at.is_none(),
            "{} must not inherit the step's window",
            row.tool_name
        );
    }
}

#[test]
fn flight_receipt_changes_diff_roundtrip() {
    // The captured diff must survive an upsert → get cycle so the produced
    // code stays recoverable after the workspace dir is torn down.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let run = AgentRunRecord {
        final_message_id: None,
        harness_snapshot_id: None,
        thinking_style: None,
        reasoning_effort: None,
        run_id: "diff-run".to_string(),
        session_id: "diff-session".to_string(),
        channel: "benchmark".to_string(),
        user_id: None,
        model: "test-model".to_string(),
        thread_id: "diff-session".to_string(),
        route_mode: None,
        requested_agent: None,
        selected_agent: None,
        status: "completed".to_string(),
        started_at: chrono::Utc::now(),
        finished_at: Some(chrono::Utc::now()),
        final_response: Some("done".to_string()),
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
    let mut receipt = FlightReceipt::from_agent_run(&run);
    let diff = "diff --git a/src/lib.rs b/src/lib.rs\n-index 1111111..2222222 100644\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1 @@\n-old\n+new\n";
    receipt.changes_diff = Some(diff.to_string());

    store.upsert_flight_receipt(&receipt).unwrap();
    let loaded = store
        .get_flight_receipt(&receipt.receipt_id)
        .unwrap()
        .unwrap();
    assert_eq!(loaded.changes_diff.as_deref(), Some(diff));

    // A null update (no diff) must clear it, not leave the old value stale.
    let mut cleared = receipt.clone();
    cleared.changes_diff = None;
    store.upsert_flight_receipt(&cleared).unwrap();
    let reloaded = store
        .get_flight_receipt(&receipt.receipt_id)
        .unwrap()
        .unwrap();
    assert_eq!(reloaded.changes_diff, None);
}

#[test]
fn initialize_rebuilds_and_backs_up_when_no_migration_bridges_the_gap() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    conn.execute(
        "INSERT INTO sessions (id, created_at, updated_at, metadata_json) VALUES (?1, ?2, ?2, '{}')",
        params!["old-session", "2026-06-10T12:00:00Z"],
    )
    .unwrap();
    // Pin to a version below current with no registered migration.
    conn.execute_batch("ALTER TABLE messages DROP COLUMN reasoning_ms")
        .unwrap();
    conn.execute("DELETE FROM schema_migrations", []).unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![1])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    // First initialize() can't bridge the gap: it backs up the stale file
    // (never silently destroys it) and errors so the next start rebuilds.
    let error = store.initialize().unwrap_err().to_string();
    assert!(error.contains("backed up"));
    assert!(!path.exists(), "stale database was moved aside");
    // The pool closed before the backup move; drop the store itself so the
    // next store opens its own fresh pool and database file.
    drop(store);

    let backup = path.with_extension("db.bak.v1");
    assert!(backup.exists(), "stale database should be backed up");
    // The old data survives in the sidecar.
    let bconn = open_connection(&backup).unwrap();
    let old_count: i64 = bconn
        .query_row(
            "SELECT COUNT(*) FROM sessions WHERE id = 'old-session'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(old_count, 1);
    drop(bconn);

    // The next start rebuilds fresh from the schema.
    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();
    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    let live_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sessions WHERE id = 'old-session'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(live_count, 0);
}

#[test]
fn user_version_stamped_database_is_not_rebuilt() {
    // A database stamped only via `PRAGMA user_version` (the SQLite
    // convention; no `schema_migrations` table) must be read at that
    // version — not misread as v0 and rebuilt, which would discard its
    // data. Regression guard for the prune contract.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    conn.execute(
        "INSERT INTO sessions (id, created_at, updated_at, metadata_json) VALUES (?1, ?2, ?2, '{}')",
        params!["stamped-session", "2026-08-06T12:00:00Z"],
    )
    .unwrap();
    // Simulate an external tool that stamped user_version but not the
    // marker table: drop the marker and set user_version to current.
    conn.execute("DROP TABLE schema_migrations", []).unwrap();
    conn.execute_batch(&format!("PRAGMA user_version = {SQLITE_SCHEMA_VERSION}"))
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sessions WHERE id = 'stamped-session'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 1, "user_version-stamped data must survive");
}

#[test]
fn provider_connection_archive_cascades_only_its_own_profiles() {
    // The wholesale write: one connection archive latches every profile
    // riding it and nothing else. Zero matched rows is a connection with no
    // profiles, not an error, and an unknown connection is not a miss —
    // there is simply nothing to latch.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    store
        .upsert_provider_connection(
            "zen",
            Some("OpenCode Zen"),
            "https://opencode.ai/zen/go/v1",
            None,
            None,
            "chat_completions",
            "api_key",
            60,
            3,
            "{}",
            "{}",
            None,
            None,
            false,
        )
        .unwrap();
    let insert_profile = |id: &str, connection_id: Option<&str>| {
        let conn = open_connection(&path).unwrap();
        conn.execute(
            "INSERT INTO provider_profiles (id, display_name, model, connection_id, created_at, updated_at)
                 VALUES (?1, ?1, ?1 || '-model', ?2, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
            params![id, connection_id],
        )
        .unwrap();
    };
    insert_profile("zen_a", Some("zen"));
    insert_profile("zen_b", Some("zen"));
    insert_profile("solo", None);

    let mut targets = store
        .list_provider_profile_ids_by_connection("zen")
        .unwrap();
    targets.sort();
    assert_eq!(targets, vec!["zen_a".to_string(), "zen_b".to_string()]);

    assert_eq!(
        store
            .set_provider_profiles_archived_by_connection("zen", true)
            .unwrap(),
        2
    );
    let archived = |id: &str| {
        store
            .list_provider_profiles()
            .unwrap()
            .into_iter()
            .find(|row| row.id == id)
            .unwrap()
            .archived
    };
    assert_eq!(archived("zen_a"), 1);
    assert_eq!(archived("zen_b"), 1);
    assert_eq!(archived("solo"), 0, "the cascade stops at the connection");

    assert_eq!(
        store
            .set_provider_profiles_archived_by_connection("zen", false)
            .unwrap(),
        2
    );
    assert_eq!(archived("zen_a"), 0);

    assert_eq!(
        store
            .set_provider_profiles_archived_by_connection("ghost", true)
            .unwrap(),
        0
    );
    assert!(store
        .list_provider_profile_ids_by_connection("ghost")
        .unwrap()
        .is_empty());
}

#[test]
fn provider_auth_mode_migration_adds_the_column() {
    // v87 → v88 adds the profile auth-mode selector: a real v87 database
    // comes through the merge with the column present and 'api_key' on every
    // existing row (the behavior those rows already have).
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    {
        let mut conn = open_connection(&path).unwrap();
        initialize_schema(&mut conn).unwrap();
        // Roll the fresh schema back to its v87 shape: drop the v88 column
        // and pin the recorded version.
        conn.execute_batch("ALTER TABLE provider_profiles DROP COLUMN auth_mode")
            .unwrap();
        conn.execute_batch("DELETE FROM schema_migrations").unwrap();
        conn.execute(&sql("insert_schema_migration", &[]), params![87])
            .unwrap();
        conn.execute_batch(
            "INSERT INTO provider_profiles (id, display_name, model, created_at, updated_at)
                 VALUES ('legacy', 'Legacy', 'some-model', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
        )
        .unwrap();
    }
    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    let profiles = store.list_provider_profiles().unwrap();
    assert_eq!(profiles.len(), 1);
    assert_eq!(profiles[0].id, "legacy");
    assert_eq!(
        profiles[0].auth_mode, "api_key",
        "pre-existing rows read as the API-key behavior they already have"
    );
}

#[test]
fn swarm_child_status_check_admits_the_orchestrator_phases() {
    // v105 → v106: `max_iterations` and `cancelled` are terminal child phases
    // the runtime sink writes straight from `SwarmPhase`, and the old CHECK
    // rejected them — the persist failed and the row stayed `started`. A real
    // v105 database comes through the rebuild with its rows intact and both
    // spellings writable.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    {
        let mut conn = open_connection(&path).unwrap();
        initialize_schema(&mut conn).unwrap();
        // Roll the fresh schema back to its v105 shape: the old three-value
        // CHECK, a legacy row carried across, and the recorded version pinned.
        conn.execute_batch(
            "PRAGMA foreign_keys = OFF;
             ALTER TABLE swarm_children RENAME TO swarm_children_v106;
             CREATE TABLE swarm_children (
                 run_id TEXT NOT NULL REFERENCES swarm_runs(run_id) ON DELETE CASCADE,
                 child_session_id TEXT NOT NULL,
                 wave_index INTEGER NOT NULL DEFAULT 1,
                 child_index INTEGER NOT NULL,
                 specialist TEXT NOT NULL DEFAULT '',
                 task TEXT NOT NULL DEFAULT '',
                 status TEXT NOT NULL DEFAULT 'started'
                     CHECK (status IN ('started', 'completed', 'failed')),
                 artifact_ref TEXT,
                 artifact_commit TEXT,
                 integration_state TEXT NOT NULL DEFAULT 'pending_review',
                 tool_timeline_json TEXT,
                 pending_approval_json TEXT,
                 steps INTEGER CHECK (steps IS NULL OR steps >= 0),
                 PRIMARY KEY (run_id, child_index)
             );
             INSERT INTO sessions (id, created_at, updated_at)
                 VALUES ('s1', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
             INSERT INTO swarm_runs (run_id, session_id, goal, status, worker_count,
                                     approval_policy, started_at)
                 VALUES ('run-1', 's1', 'goal', 'running', 2, 'workspace',
                         '2026-01-01T00:00:00Z');
             INSERT INTO swarm_children (run_id, child_session_id, wave_index,
                                         child_index, specialist, status, steps)
                 VALUES ('run-1', 'c1', 1, 1, 'worker', 'completed', 7);
             DROP TABLE swarm_children_v106;
             DELETE FROM schema_migrations;",
        )
        .unwrap();
        conn.execute(&sql("insert_schema_migration", &[]), params![105])
            .unwrap();
    }
    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    let legacy = store.list_swarm_children("run-1").unwrap();
    assert_eq!(legacy.len(), 1);
    assert_eq!(legacy[0].status, "completed");
    assert_eq!(legacy[0].steps, Some(7), "the rebuild copies every column");

    for (index, status) in [(2usize, "max_iterations"), (3, "cancelled")] {
        store
            .upsert_swarm_child(
                "run-1",
                &format!("c{index}"),
                1,
                index,
                "worker",
                "task",
                status,
                None,
                None,
                "no_changes",
                None,
            )
            .unwrap();
    }
    let statuses: Vec<String> = store
        .list_swarm_children("run-1")
        .unwrap()
        .into_iter()
        .map(|child| child.status)
        .collect();
    assert!(statuses.contains(&"max_iterations".to_string()));
    assert!(statuses.contains(&"cancelled".to_string()));
}

#[test]
fn parent_session_index_dedupes_to_the_wider_index() {
    // v97 → v98 drops the single-column parent-session prefix: v90's wider
    // (parent_session_id, created_at, id) index serves every
    // parent_session_id lookup (seek, ordered, covering; the planner chose
    // the wider index even when both existed). A real v97 database comes
    // through the merge with the prefix gone, the wider index intact, and
    // the child walk still seeking.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    {
        let mut conn = open_connection(&path).unwrap();
        initialize_schema(&mut conn).unwrap();
        // Roll the fresh schema back to its v97 shape: re-create the prefix
        // index and pin the recorded version.
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_sessions_parent_session_id
                 ON sessions(parent_session_id)",
        )
        .unwrap();
        conn.execute_batch("DELETE FROM schema_migrations").unwrap();
        conn.execute(&sql("insert_schema_migration", &[]), params![97])
            .unwrap();
    }
    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    let index_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_sessions_parent_session_id'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap();
    assert_eq!(index_count, 0, "the dropped prefix must stay dropped");
    let wider_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_sessions_parent_created_id'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap();
    assert_eq!(wider_count, 1, "the wider index survives");
}

#[test]
fn provider_stream_cap_migration_adds_the_column() {
    // v73 → v74 adds the per-profile streaming runaway-output budget as a
    // nullable column: a real v73 database comes through the merge with the
    // column present and NULL on every existing row (the built-in guard).
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    {
        let mut conn = open_connection(&path).unwrap();
        initialize_schema(&mut conn).unwrap();
        // Roll the fresh schema back to its v73 shape: drop the v74 column
        // and pin the recorded version.
        conn.execute_batch("ALTER TABLE provider_profiles DROP COLUMN stream_output_char_cap")
            .unwrap();
        conn.execute_batch("DELETE FROM schema_migrations").unwrap();
        conn.execute(&sql("insert_schema_migration", &[]), params![73])
            .unwrap();
        conn.execute_batch(
            "INSERT INTO provider_profiles (id, display_name, model, created_at, updated_at)
                 VALUES ('legacy', 'Legacy', 'some-model', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
        )
        .unwrap();
    }
    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    let profiles = store.list_provider_profiles().unwrap();
    assert_eq!(profiles.len(), 1);
    assert_eq!(profiles[0].id, "legacy");
    assert_eq!(
        profiles[0].stream_output_char_cap, None,
        "pre-existing rows read as the built-in guard"
    );
}

#[test]
fn provider_stream_stall_migration_adds_the_column() {
    // v83 → v84 adds the per-profile stream-stall budget as a nullable
    // column: a real v83 database comes through the merge with the column
    // present and NULL on every existing row (the built-in 600 s watch).
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    {
        let mut conn = open_connection(&path).unwrap();
        initialize_schema(&mut conn).unwrap();
        // Roll the fresh schema back to its v83 shape: drop the v84 column
        // and pin the recorded version.
        conn.execute_batch("ALTER TABLE provider_profiles DROP COLUMN stream_stall_seconds")
            .unwrap();
        conn.execute_batch("DELETE FROM schema_migrations").unwrap();
        conn.execute(&sql("insert_schema_migration", &[]), params![83])
            .unwrap();
        conn.execute_batch(
            "INSERT INTO provider_profiles (id, display_name, model, created_at, updated_at)
                 VALUES ('legacy', 'Legacy', 'some-model', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
        )
        .unwrap();
    }
    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    let profiles = store.list_provider_profiles().unwrap();
    assert_eq!(profiles.len(), 1);
    assert_eq!(profiles[0].id, "legacy");
    assert_eq!(
        profiles[0].stream_stall_seconds, None,
        "pre-existing rows read as the built-in stall watch"
    );
}

#[test]
fn goal_reject_streak_migration_preserves_rows() {
    // v69 → v70 rebuilds session_goals (the paused_reason CHECK must admit
    // `reject_streak`), so a real v69 database must come through the swap
    // with every goal row intact — counters as they were, the new reject
    // counter defaulted to 0.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    {
        let mut conn = open_connection(&path).unwrap();
        initialize_schema(&mut conn).unwrap();
        // Roll the fresh schema back to its v69 shape: drop the v70 column
        // and pin the recorded version.
        conn.execute_batch("ALTER TABLE session_goals DROP COLUMN consecutive_verdict_rejects")
            .unwrap();
        conn.execute_batch("DELETE FROM schema_migrations").unwrap();
        conn.execute(&sql("insert_schema_migration", &[]), params![69])
            .unwrap();
        conn.execute_batch(
            "INSERT INTO sessions (id, created_at, updated_at)
                 VALUES ('s-goal', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
        )
        .unwrap();
        conn.execute_batch(
            "INSERT INTO session_goals (session_id, objective, status, tokens_used,
                iteration, consecutive_failures, consecutive_verifier_failures,
                paused_reason, paused_detail, created_at, updated_at)
             VALUES ('s-goal', 'ship it', 'paused', 1200, 3, 1, 2,
                'verifier_unavailable', 'completion verifier unavailable',
                '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
        )
        .unwrap();
    }
    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    assert_eq!(store.schema_version().unwrap(), SQLITE_SCHEMA_VERSION);
    let goal = store
        .get_session_goal("s-goal")
        .unwrap()
        .expect("the goal row survives the rebuild");
    assert_eq!(goal.tokens_used, 1200);
    assert_eq!(goal.iteration, 3);
    assert_eq!(goal.consecutive_failures, 1);
    assert_eq!(goal.consecutive_verifier_failures, 2);
    assert_eq!(goal.consecutive_verdict_rejects, 0);
    assert_eq!(
        goal.paused_reason,
        Some(shared::goal::GoalParkReason::VerifierUnavailable)
    );
    // The widened CHECK admits the new park code end-to-end.
    let mut parked = goal.clone();
    parked.paused_reason = Some(shared::goal::GoalParkReason::RejectStreak);
    parked.paused_detail = Some("3 consecutive verifier rejects".to_string());
    store.upsert_session_goal(&parked).unwrap();
    let reread = store.get_session_goal("s-goal").unwrap().unwrap();
    assert_eq!(
        reread.paused_reason,
        Some(shared::goal::GoalParkReason::RejectStreak)
    );
}

#[test]
fn goal_seeded_park_reason_migration_preserves_rows() {
    // v77 → v78 rebuilds session_goals (the paused_reason CHECK must admit
    // `seeded`), so a real v77 database must come through the swap with every
    // goal row intact — the row is the operator's durable goal state and the
    // merge is a constraint widening, not a reset.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    {
        let mut conn = open_connection(&path).unwrap();
        initialize_schema(&mut conn).unwrap();
        // The v78 merge widens a CHECK constraint only — no column rollback
        // is possible or needed. Pin the recorded version so initialize()
        // runs the v77 → v78 rebuild against a populated table.
        conn.execute_batch("DELETE FROM schema_migrations").unwrap();
        conn.execute(&sql("insert_schema_migration", &[]), params![77])
            .unwrap();
        conn.execute_batch(
            "INSERT INTO sessions (id, created_at, updated_at)
                 VALUES ('s-goal', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
        )
        .unwrap();
        conn.execute_batch(
            "INSERT INTO session_goals (session_id, objective, status, tokens_used,
                iteration, consecutive_failures, consecutive_verifier_failures,
                consecutive_verdict_rejects, consecutive_window_cycles,
                paused_reason, paused_detail, paused_at, created_at, updated_at)
             VALUES ('s-goal', 'ship it', 'paused', 1200, 3, 1, 2, 0, 2,
                'window_cycling', '4 windows without a completion',
                '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z',
                '2026-01-01T00:00:00Z')",
        )
        .unwrap();
    }
    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    assert_eq!(store.schema_version().unwrap(), SQLITE_SCHEMA_VERSION);
    let goal = store
        .get_session_goal("s-goal")
        .unwrap()
        .expect("the goal row survives the rebuild");
    assert_eq!(goal.tokens_used, 1200);
    assert_eq!(goal.iteration, 3);
    assert_eq!(goal.consecutive_failures, 1);
    assert_eq!(goal.consecutive_verifier_failures, 2);
    assert_eq!(goal.consecutive_window_cycles, 2);
    assert_eq!(
        goal.paused_reason,
        Some(shared::goal::GoalParkReason::WindowCycling)
    );
    // The widened CHECK admits the new park code end-to-end.
    let mut parked = goal.clone();
    parked.paused_reason = Some(shared::goal::GoalParkReason::Seeded);
    parked.paused_detail = Some("Seeded from this session's locked objective".to_string());
    store.upsert_session_goal(&parked).unwrap();
    let reread = store.get_session_goal("s-goal").unwrap().unwrap();
    assert_eq!(
        reread.paused_reason,
        Some(shared::goal::GoalParkReason::Seeded)
    );
}

#[test]
fn goal_window_cycles_migration_preserves_rows() {
    // v70 → v71 rebuilds session_goals (the paused_reason CHECK must admit
    // `window_cycling`), so a real v70 database must come through the swap
    // with every goal row intact — counters as they were, the new window
    // counter defaulted to 0.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    {
        let mut conn = open_connection(&path).unwrap();
        initialize_schema(&mut conn).unwrap();
        // Roll the fresh schema back to its v70 shape: drop the v71 column
        // and pin the recorded version.
        conn.execute_batch("ALTER TABLE session_goals DROP COLUMN consecutive_window_cycles")
            .unwrap();
        conn.execute_batch("DELETE FROM schema_migrations").unwrap();
        conn.execute(&sql("insert_schema_migration", &[]), params![70])
            .unwrap();
        conn.execute_batch(
            "INSERT INTO sessions (id, created_at, updated_at)
                 VALUES ('s-goal', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
        )
        .unwrap();
        conn.execute_batch(
            "INSERT INTO session_goals (session_id, objective, status, tokens_used,
                iteration, consecutive_failures, consecutive_verifier_failures,
                consecutive_verdict_rejects, created_at, updated_at)
             VALUES ('s-goal', 'ship it', 'active', 45_700_000, 4, 0, 0, 1,
                '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
        )
        .unwrap();
    }
    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    assert_eq!(store.schema_version().unwrap(), SQLITE_SCHEMA_VERSION);
    let goal = store
        .get_session_goal("s-goal")
        .unwrap()
        .expect("the goal row survives the rebuild");
    assert_eq!(goal.tokens_used, 45_700_000);
    assert_eq!(goal.iteration, 4);
    assert_eq!(goal.consecutive_verdict_rejects, 1);
    assert_eq!(goal.consecutive_window_cycles, 0);
    // The widened CHECK admits the new park code end-to-end.
    let mut parked = goal.clone();
    parked.paused_reason = Some(shared::goal::GoalParkReason::WindowCycling);
    parked.paused_detail =
        Some("3 consecutive max_iterations windows without a completion".to_string());
    store.upsert_session_goal(&parked).unwrap();
    let reread = store.get_session_goal("s-goal").unwrap().unwrap();
    assert_eq!(
        reread.paused_reason,
        Some(shared::goal::GoalParkReason::WindowCycling)
    );
}

/// A run's answer-row link survives the row round trip, and the reader picks
/// the newest ASSISTANT row — never the operator's own turn.
#[test]
fn run_records_carry_the_answer_row_link() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();
    let session = "s-link".to_string();
    store
        .upsert_session_metadata(&session, &SessionMetadata::new())
        .unwrap();

    // Nothing persisted yet, and a user row is not an answer: the read returns
    // None rather than pointing at whatever row happens to be newest.
    assert_eq!(store.latest_assistant_message_id(&session).unwrap(), None);
    store
        .append_message(&session, &Message::user("kick off"))
        .unwrap();
    assert_eq!(store.latest_assistant_message_id(&session).unwrap(), None);
    store
        .append_message(&session, &Message::assistant("the answer"))
        .unwrap();
    let answer_id = store
        .latest_assistant_message_id(&session)
        .unwrap()
        .expect("the answer row is the newest assistant row");

    let run = AgentRunRecord {
        harness_snapshot_id: None,
        thinking_style: None,
        reasoning_effort: None,
        final_message_id: Some(answer_id),
        run_id: "r-link".to_string(),
        session_id: session.clone(),
        channel: "chat".to_string(),
        user_id: None,
        model: "m".to_string(),
        thread_id: session.clone(),
        route_mode: None,
        requested_agent: None,
        selected_agent: None,
        status: "completed".to_string(),
        started_at: chrono::Utc::now(),
        finished_at: Some(chrono::Utc::now()),
        final_response: Some("the answer".to_string()),
        final_reasoning: None,
        error: None,
        total_tool_calls: 0,
        steps: Vec::new(),
        events: Vec::new(),
        command_approvals: Vec::new(),
        prompt_tokens: 10,
        completion_tokens: 5,
        total_tokens: 15,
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
    };
    store.record_agent_run(&run).unwrap();

    let runs = store.list_agent_runs(&session, 10, false).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].final_message_id, Some(answer_id));

    // A run that produced no answer text carries no link (the honest default a
    // reader renders as "no line" instead of guessing a turn).
    let mut unlinked = runs[0].clone();
    unlinked.run_id = "r-unlinked".to_string();
    unlinked.final_message_id = None;
    store.record_agent_run(&unlinked).unwrap();
    let runs = store.list_agent_runs(&session, 10, false).unwrap();
    let unlinked = runs
        .iter()
        .find(|run| run.run_id == "r-unlinked")
        .expect("the unlinked run persisted");
    assert_eq!(unlinked.final_message_id, None);
}

#[test]
fn forward_migration_advances_below_current_database() {
    // A database pinned below current must be advanced to the current
    // version by the registered `(from, sql)` merge chain, not rebuilt.
    // Guards the full merge chain (v15 → ... → current): a dev database
    // created before the columns existed must gain all of them without
    // losing its data.
    //
    // We simulate a real pre-migration DB by building the current schema,
    // dropping every column a registered merge adds, then pinning the
    // version back to the earliest `from` in SCHEMA_MERGES. Each migration
    // then re-adds its column.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    restore_pre_v48_summary_run_id(&conn);
    drop_agent_usage_audit_columns(&conn);
    // Remove the columns each merge adds so the chain has work to do.
    // DROP COLUMN (SQLite 3.35+) preserves the rest of the table definition.
    conn.execute_batch("ALTER TABLE provider_profiles DROP COLUMN auth_mode")
        .unwrap();
    conn.execute_batch("ALTER TABLE agent_flight_receipts DROP COLUMN changes_diff")
        .unwrap();
    conn.execute_batch("ALTER TABLE benchmark_tasks DROP COLUMN attachments_json")
        .unwrap();
    conn.execute_batch("ALTER TABLE benchmark_tasks DROP COLUMN allow_tools_on_image_turns")
        .unwrap();
    conn.execute_batch("ALTER TABLE benchmark_tasks DROP COLUMN harness_features_json")
        .unwrap();
    conn.execute_batch("ALTER TABLE benchmark_runs DROP COLUMN definition_version")
        .unwrap();
    // The v45 merge adds context_window_tokens; drop the fresh-schema
    // column so the chain has work to do.
    conn.execute_batch("ALTER TABLE provider_profiles DROP COLUMN context_window_tokens")
        .unwrap();
    // v56 → v57: provider custom headers on both provider tables.
    conn.execute_batch("ALTER TABLE provider_connections DROP COLUMN headers_json")
        .unwrap();
    conn.execute_batch("ALTER TABLE provider_profiles DROP COLUMN headers_json")
        .unwrap();
    // v57 → v58: outbound thinking control on both provider tables.
    conn.execute_batch("ALTER TABLE provider_connections DROP COLUMN reasoning_effort")
        .unwrap();
    conn.execute_batch("ALTER TABLE provider_connections DROP COLUMN thinking_style")
        .unwrap();
    conn.execute_batch("ALTER TABLE provider_profiles DROP COLUMN reasoning_effort")
        .unwrap();
    conn.execute_batch("ALTER TABLE provider_profiles DROP COLUMN thinking_style")
        .unwrap();
    conn.execute_batch("ALTER TABLE messages DROP COLUMN model")
        .unwrap();
    conn.execute_batch("ALTER TABLE messages DROP COLUMN reasoning_content")
        .unwrap();
    // The v48 index on parent_session_id must go before the column itself
    // (SQLite refuses to drop an indexed column).
    conn.execute_batch("DROP INDEX IF EXISTS idx_sessions_parent_session_id;")
        .unwrap();
    conn.execute_batch("DROP INDEX IF EXISTS idx_sessions_parent_created_id;")
        .unwrap();
    conn.execute_batch("ALTER TABLE sessions DROP COLUMN parent_session_id")
        .unwrap();
    conn.execute_batch("ALTER TABLE sessions DROP COLUMN wave_index")
        .unwrap();
    conn.execute_batch("ALTER TABLE swarm_children DROP COLUMN tool_timeline_json")
        .unwrap();
    conn.execute_batch("ALTER TABLE swarm_children DROP COLUMN pending_approval_json")
        .unwrap();
    // v38 → v39: cache-hit accounting columns on agent_runs.
    conn.execute_batch("ALTER TABLE agent_runs DROP COLUMN cached_input_tokens")
        .unwrap();
    conn.execute_batch("ALTER TABLE agent_runs DROP COLUMN cache_write_tokens")
        .unwrap();
    // v52 → v53: cache-breakdown coverage accounting columns.
    conn.execute_batch("ALTER TABLE agent_runs DROP COLUMN cache_miss_tokens")
        .unwrap();
    conn.execute_batch("ALTER TABLE agent_runs DROP COLUMN cache_breakdown_calls")
        .unwrap();
    // v90 → v91: the run's answer-row link on agent_runs.
    conn.execute_batch("ALTER TABLE agent_runs DROP COLUMN final_message_id")
        .unwrap();
    // v91 → v92: the operator's human-review verdict on a benchmark cell.
    conn.execute_batch("ALTER TABLE benchmark_task_runs DROP COLUMN review_state")
        .unwrap();
    conn.execute_batch("ALTER TABLE benchmark_task_runs DROP COLUMN review_note")
        .unwrap();
    conn.execute_batch("ALTER TABLE benchmark_task_runs DROP COLUMN reviewed_at")
        .unwrap();
    // v92 → v93: the definition's own cell fan-out.
    conn.execute_batch("ALTER TABLE benchmarks DROP COLUMN cell_concurrency")
        .unwrap();
    // v64 → v65: the verifier-outage bound on the goal row.
    conn.execute_batch("ALTER TABLE session_goals DROP COLUMN consecutive_verifier_failures")
        .unwrap();
    conn.execute_batch("ALTER TABLE agent_command_approvals DROP COLUMN arguments_json")
        .unwrap();
    // v101 → v102: the swarm run's launch/delegated ownership marker.
    conn.execute_batch("ALTER TABLE swarm_runs DROP COLUMN origin")
        .unwrap();
    conn.execute_batch(
        "ALTER TABLE provider_profiles DROP COLUMN turn_text_char_cap;
         ALTER TABLE benchmark_tasks DROP COLUMN turn_text_char_cap;",
    )
    .unwrap();
    // v24 removes prompt_lessons_json; a real pre-v24 database had it, so
    // reconstruct it here so the v24 DROP COLUMN has something to drop.
    conn.execute_batch(
        "ALTER TABLE agent_runs ADD COLUMN prompt_lessons_json TEXT NOT NULL DEFAULT '[]'",
    )
    .unwrap();
    conn.execute_batch("ALTER TABLE messages DROP COLUMN reasoning_ms")
        .unwrap();
    conn.execute("DELETE FROM schema_migrations", []).unwrap();
    let earliest_from = SCHEMA_MERGES.first().map(|(from, _)| *from).unwrap_or(0);
    conn.execute(&sql("insert_schema_migration", &[]), params![earliest_from])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    // Every column a merge adds must be present after the chain runs.
    let mut stmt = conn
        .prepare("PRAGMA table_info(agent_compressed_summaries)")
        .unwrap();
    let columns: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .unwrap()
        .collect::<std::result::Result<Vec<_>, _>>()
        .unwrap();
    assert!(
        columns.iter().any(|column| column == "reason"),
        "reason column missing after migration: {columns:?}"
    );
    // v92 → v93: the definition's own cell fan-out.
    let mut stmt = conn.prepare("PRAGMA table_info(benchmarks)").unwrap();
    let columns: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .unwrap()
        .collect::<std::result::Result<Vec<_>, _>>()
        .unwrap();
    assert!(
        columns.iter().any(|column| column == "cell_concurrency"),
        "benchmarks.cell_concurrency missing after migration: {columns:?}"
    );
    // v101 → v102: the delegated/launch ownership marker comes back, and its
    // default keeps a pre-migration row on the launch (never-settled-here) side.
    let mut stmt = conn.prepare("PRAGMA table_info(swarm_runs)").unwrap();
    let columns: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .unwrap()
        .collect::<std::result::Result<Vec<_>, _>>()
        .unwrap();
    assert!(
        columns.iter().any(|column| column == "origin"),
        "swarm_runs.origin missing after migration: {columns:?}"
    );
    for table in ["provider_connections", "provider_profiles"] {
        let mut stmt = conn
            .prepare(&format!("PRAGMA table_info({table})"))
            .unwrap();
        let columns: Vec<String> = stmt
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap();
        assert!(
            columns.iter().any(|column| column == "headers_json"),
            "{table}.headers_json missing after migration: {columns:?}"
        );
        assert!(
            columns.iter().any(|column| column == "reasoning_effort"),
            "{table}.reasoning_effort missing after migration: {columns:?}"
        );
        assert!(
            columns.iter().any(|column| column == "thinking_style"),
            "{table}.thinking_style missing after migration: {columns:?}"
        );
    }
    // v87 → v88: the profile auth-mode selector comes back through the chain.
    let mut stmt = conn
        .prepare("PRAGMA table_info(provider_profiles)")
        .unwrap();
    let columns: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .unwrap()
        .collect::<std::result::Result<Vec<_>, _>>()
        .unwrap();
    assert!(
        columns.iter().any(|column| column == "auth_mode"),
        "provider_profiles.auth_mode missing after migration: {columns:?}"
    );
    let mut stmt = conn
        .prepare("PRAGMA table_info(agent_flight_receipts)")
        .unwrap();
    let columns: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .unwrap()
        .collect::<std::result::Result<Vec<_>, _>>()
        .unwrap();
    assert!(
        columns.iter().any(|column| column == "changes_diff"),
        "changes_diff column missing after migration: {columns:?}"
    );
    let mut stmt = conn.prepare("PRAGMA table_info(benchmark_tasks)").unwrap();
    let columns: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .unwrap()
        .collect::<std::result::Result<Vec<_>, _>>()
        .unwrap();
    assert!(
        columns.iter().any(|column| column == "attachments_json"),
        "attachments_json column missing after migration: {columns:?}"
    );
    assert!(
        columns
            .iter()
            .any(|column| column == "allow_tools_on_image_turns"),
        "allow_tools_on_image_turns column missing after migration: {columns:?}"
    );
    assert!(
        columns
            .iter()
            .any(|column| column == "harness_features_json"),
        "harness_features_json column missing after migration: {columns:?}"
    );
    let mut stmt = conn.prepare("PRAGMA table_info(messages)").unwrap();
    let columns: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .unwrap()
        .collect::<std::result::Result<Vec<_>, _>>()
        .unwrap();
    assert!(
        columns.iter().any(|column| column == "model"),
        "model column missing after migration: {columns:?}"
    );
    assert!(
        columns.iter().any(|column| column == "reasoning_content"),
        "reasoning_content column missing after migration: {columns:?}"
    );
    let mut stmt = conn.prepare("PRAGMA table_info(sessions)").unwrap();
    let columns: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .unwrap()
        .collect::<std::result::Result<Vec<_>, _>>()
        .unwrap();
    assert!(
        columns.iter().any(|column| column == "parent_session_id"),
        "parent_session_id column missing after migration: {columns:?}"
    );
    assert!(
        columns.iter().any(|column| column == "wave_index"),
        "wave_index column missing after migration: {columns:?}"
    );
    let mut stmt = conn.prepare("PRAGMA table_info(agent_runs)").unwrap();
    let columns: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .unwrap()
        .collect::<std::result::Result<Vec<_>, _>>()
        .unwrap();
    assert!(
        columns.iter().any(|column| column == "cached_input_tokens"),
        "cached_input_tokens column missing after migration: {columns:?}"
    );
    assert!(
        columns.iter().any(|column| column == "cache_write_tokens"),
        "cache_write_tokens column missing after migration: {columns:?}"
    );
    let mut stmt = conn.prepare("PRAGMA table_info(session_goals)").unwrap();
    let columns: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .unwrap()
        .collect::<std::result::Result<Vec<_>, _>>()
        .unwrap();
    assert!(
        columns
            .iter()
            .any(|column| column == "consecutive_verifier_failures"),
        "session_goals.consecutive_verifier_failures missing after migration: {columns:?}"
    );
}

#[test]
fn v28_migration_creates_provider_tables_and_advances_to_current() {
    // A real v27 database (created before provider_connections /
    // provider_profiles existed) must gain both tables when advanced to the
    // current version. We simulate a pre-v28 DB by building the current
    // schema, dropping the two tables, and pinning the version back to 27.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    // The fresh schema already has the v39 cache-accounting columns; drop
    // them so the v38 -> v39 merge has real work to do (simulating a
    // pre-v39 database).
    conn.execute_batch(
        "ALTER TABLE agent_runs DROP COLUMN cached_input_tokens;
         ALTER TABLE agent_runs DROP COLUMN cache_write_tokens;
         ALTER TABLE agent_command_approvals DROP COLUMN arguments_json;
         ALTER TABLE benchmark_tasks DROP COLUMN harness_features_json",
    )
    .unwrap();

    drop_agent_usage_audit_columns(&conn);
    // Drop the tables the v28 migration creates, simulating a v27 DB.
    conn.execute_batch("DROP TABLE provider_profiles").unwrap();
    conn.execute_batch("DROP TABLE provider_connections")
        .unwrap();
    conn.execute_batch("ALTER TABLE benchmark_runs DROP COLUMN definition_version")
        .unwrap();
    // Pin back to v27 so the (27, ...) merge has work to do.
    conn.execute_batch("ALTER TABLE messages DROP COLUMN reasoning_ms")
        .unwrap();
    conn.execute("DELETE FROM schema_migrations", []).unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![27])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();
    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    // Both tables now exist.
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN ('provider_connections','provider_profiles')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        count, 2,
        "both provider tables should exist after migration"
    );
}

#[test]
fn fresh_database_imports_repository_prompt_catalog() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let prompts = store.list_system_prompts().unwrap();
    assert!(prompts.iter().any(|prompt| prompt.id == "default"));
    assert!(prompts
        .iter()
        .any(|prompt| prompt.id == "software-engineer"));
    assert!(prompts.iter().all(|prompt| prompt.built_in == 1));

    let assets = store.list_prompt_assets().unwrap();
    assert!(assets
        .iter()
        .any(|asset| asset.id == "runtime/oxloop-inspection"));
    for id in [
        "runtime/apply-patch-tool",
        "runtime/consult-tool",
        "runtime/swarm-spawn-tool",
        "runtime/swarm-apply-tool",
        "runtime/workspace-patch-invalid-params",
        "runtime/workspace-patch-large-rewrite",
    ] {
        assert!(assets.iter().any(|asset| asset.id == id), "missing {id}");
    }
    let recovery = store.list_recovery_profiles().unwrap();
    assert!(recovery.iter().any(|profile| profile.id == "daily-driver"));
    assert!(recovery
        .iter()
        .any(|profile| profile.id == "consult-escalating"));
    assert_eq!(
        store.get_active_recovery_profile_id().unwrap().as_deref(),
        Some("daily-driver")
    );
    assert_eq!(store.schema_version().unwrap(), SQLITE_SCHEMA_VERSION);
}

#[test]
fn v29_migration_moves_inline_profile_prompt_into_catalog() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    // The fresh schema already has the v39 cache-accounting columns; drop
    // them so the v38 -> v39 merge has real work to do (simulating a
    // pre-v39 database).
    conn.execute_batch(
        "ALTER TABLE agent_runs DROP COLUMN cached_input_tokens;
         ALTER TABLE agent_runs DROP COLUMN cache_write_tokens;
         ALTER TABLE agent_command_approvals DROP COLUMN arguments_json;
         ALTER TABLE benchmark_tasks DROP COLUMN harness_features_json",
    )
    .unwrap();

    drop_agent_usage_audit_columns(&conn);
    conn.execute_batch("DROP TABLE prompt_assets; DROP TABLE provider_profiles;")
        .unwrap();
    conn.execute_batch("ALTER TABLE benchmark_runs DROP COLUMN definition_version")
        .unwrap();
    conn.execute_batch(
        "CREATE TABLE provider_profiles (
            id TEXT PRIMARY KEY,
            display_name TEXT NOT NULL,
            connection_id TEXT,
            base_url TEXT NOT NULL DEFAULT '',
            api_key_ref TEXT,
            model TEXT NOT NULL,
            temperature REAL NOT NULL DEFAULT 0.0,
            timeout_seconds INTEGER NOT NULL DEFAULT 60,
            max_retries INTEGER NOT NULL DEFAULT 3,
            provider_type TEXT,
            api_mode TEXT NOT NULL DEFAULT 'chat_completions',
            experimental_text_tool_protocol INTEGER NOT NULL DEFAULT 0,
            vision INTEGER NOT NULL DEFAULT 0,
            fallback_providers_json TEXT NOT NULL DEFAULT '[]',
            request_options_json TEXT NOT NULL DEFAULT '{}',
            secret_configured INTEGER NOT NULL DEFAULT 0,
            max_iterations INTEGER NOT NULL DEFAULT 50,
            max_history_window INTEGER NOT NULL DEFAULT 40,
            max_tool_output_chars INTEGER NOT NULL DEFAULT 4000,
            compact_mode INTEGER NOT NULL DEFAULT 0,
            tool_use_policy TEXT NOT NULL DEFAULT 'required_for_workspace_tasks',
            inline_images INTEGER NOT NULL DEFAULT 1,
            system_prompt TEXT,
            role TEXT NOT NULL DEFAULT 'big',
            ordinal INTEGER NOT NULL DEFAULT 0,
            created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
            updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
        );
        INSERT INTO provider_profiles
            (id, display_name, model, system_prompt)
        VALUES ('legacy-profile', 'Legacy profile', 'deepseek-v4-pro', 'Keep the task moving.');
         ALTER TABLE messages DROP COLUMN reasoning_ms;
        DELETE FROM schema_migrations;
        INSERT INTO schema_migrations (version) VALUES (28);",
    )
    .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let profiles = store.list_provider_profiles().unwrap();
    assert_eq!(profiles.len(), 1);
    assert_eq!(
        profiles[0].system_prompt_ids_json,
        "[\"profile/legacy-profile/system\"]"
    );
    let migrated = store
        .get_prompt_asset("profile/legacy-profile/system")
        .unwrap()
        .unwrap();
    assert_eq!(migrated.body, "Keep the task moving.");
    assert_eq!(migrated.built_in, 0);

    let conn = open_connection(&path).unwrap();
    let columns: Vec<String> = conn
        .prepare("PRAGMA table_info(provider_profiles)")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(1))
        .unwrap()
        .collect::<std::result::Result<Vec<_>, _>>()
        .unwrap();
    assert!(!columns.iter().any(|column| column == "system_prompt"));
    assert!(columns
        .iter()
        .any(|column| column == "system_prompt_ids_json"));
}

#[test]
fn v30_migration_replaces_removed_workspace_tool_allowlist() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    // The fresh schema already has the v39 cache-accounting columns; drop
    // them so the v38 -> v39 merge has real work to do (simulating a
    // pre-v39 database).
    conn.execute_batch(
        "ALTER TABLE agent_runs DROP COLUMN cached_input_tokens;
         ALTER TABLE agent_runs DROP COLUMN cache_write_tokens;
         ALTER TABLE agent_command_approvals DROP COLUMN arguments_json;
         ALTER TABLE benchmark_tasks DROP COLUMN harness_features_json",
    )
    .unwrap();

    drop_agent_usage_audit_columns(&conn);
    conn.execute(
        "INSERT INTO prompt_assets (id, kind, display_name, description, body, built_in)\
         VALUES ('runtime/workspace-tool', 'runtime', 'Removed', '', 'legacy', 1)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO benchmarks (benchmark_id, name, description, version, created_at, updated_at)\
         VALUES ('bench', 'Bench', NULL, 1, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO benchmark_tasks (\
            task_id, benchmark_id, ordinal, name, prompt, fixture_kind,\
            allowed_tools_json, allowed_skills_json, verification_commands_json,\
            scoring_rules_json, protected_paths_json, command_policy_json,\
            network_policy_json, attachments_json, allow_tools_on_image_turns,\
            created_at, updated_at\
        ) VALUES (\
            'task', 'bench', 1, 'Task', 'Do it', 'inline',\
            '[\"workspace\",\"process_exec\"]', '[]', '[]', '{}', '[]', '[]',\
            '{}', '[]', 0, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP\
        )",
        [],
    )
    .unwrap();
    conn.execute_batch("ALTER TABLE benchmark_runs DROP COLUMN definition_version")
        .unwrap();
    // The v45 merge adds context_window_tokens; drop the fresh-schema
    // column so the chain has work to do.
    conn.execute_batch("ALTER TABLE provider_profiles DROP COLUMN context_window_tokens")
        .unwrap();
    conn.execute_batch("ALTER TABLE messages DROP COLUMN reasoning_ms")
        .unwrap();
    conn.execute("DELETE FROM schema_migrations", []).unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![29])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let allowed: String = open_connection(&path)
        .unwrap()
        .query_row(
            "SELECT allowed_tools_json FROM benchmark_tasks WHERE task_id = 'task'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(allowed, "[\"read\",\"grep\",\"glob\",\"process_exec\"]");
    assert!(store
        .get_prompt_asset("runtime/workspace-tool")
        .unwrap()
        .is_none());
    assert!(store
        .get_prompt_asset("runtime/read-tool")
        .unwrap()
        .is_some());
}

#[test]
fn v72_migration_drops_the_canonical_inspection_redirect_asset() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    // Build a current-version database, seed the redirect asset row a v71
    // database would carry (the fresh catalog ships without it), then rewind
    // the version marker so initialize() re-runs the chain from there.
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    conn.execute(
        "INSERT INTO prompt_assets (id, kind, display_name, description, body, built_in)\
         VALUES ('runtime/process-exec-canonical-inspection', 'runtime',\
                 'Canonical inspection redirect', 'Redirects shell inspection commands.',\
                 'legacy body', 1)",
        [],
    )
    .unwrap();
    conn.execute("DELETE FROM schema_migrations", []).unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![71])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    let version: i64 =
        current_schema_version(&conn).expect("schema version readable after migration");
    assert_eq!(version, SQLITE_SCHEMA_VERSION);
    assert!(store
        .get_prompt_asset("runtime/process-exec-canonical-inspection")
        .unwrap()
        .is_none());
}

#[test]
fn v35_migration_creates_hot_path_indexes_and_drops_redundant_swarm_index() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    // Build a current-version (v35) database, then rewind its version marker
    // to v34 so initialize() re-runs the migration chain from there.
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    // The fresh schema already has the v39 cache-accounting columns; drop
    // them so the v38 -> v39 merge has real work to do (simulating a
    // pre-v39 database).
    conn.execute_batch(
        "ALTER TABLE agent_runs DROP COLUMN cached_input_tokens;
         ALTER TABLE agent_runs DROP COLUMN cache_write_tokens;
         ALTER TABLE agent_command_approvals DROP COLUMN arguments_json;
         ALTER TABLE benchmark_tasks DROP COLUMN harness_features_json",
    )
    .unwrap();

    // Drop the indexes the migration is meant to (re)create and recreate the
    // redundant one, so we can prove the migration adds them and removes it.
    // Also drop the v36 `reason` column so the simulated pre-v35 DB matches
    // what the re-run chain (v35 → v36) expects to add.
    conn.execute("DROP INDEX IF EXISTS idx_messages_session_id", [])
        .unwrap();
    conn.execute("DROP INDEX IF EXISTS idx_benchmark_runs_updated", [])
        .unwrap();
    conn.execute("DROP INDEX IF EXISTS idx_agent_runs_started", [])
        .unwrap();
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_swarm_children_run ON swarm_children(run_id, child_index)",
        [],
    )
    .unwrap();
    conn.execute_batch("ALTER TABLE benchmark_runs DROP COLUMN definition_version")
        .unwrap();
    // The v45 merge adds context_window_tokens; drop the fresh-schema
    // column so the chain has work to do.
    conn.execute_batch("ALTER TABLE provider_profiles DROP COLUMN context_window_tokens")
        .unwrap();
    conn.execute_batch("ALTER TABLE agent_compressed_summaries DROP COLUMN reason")
        .unwrap();
    conn.execute_batch("ALTER TABLE messages DROP COLUMN reasoning_ms")
        .unwrap();
    conn.execute("DELETE FROM schema_migrations", []).unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![34])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    let version: i64 =
        current_schema_version(&conn).expect("schema version readable after migration");
    assert_eq!(version, SQLITE_SCHEMA_VERSION);

    let index_exists = |name: &str| -> bool {
        conn.query_row(
            "SELECT 1 FROM sqlite_master WHERE type='index' AND name=?1",
            params![name],
            |_| Ok(()),
        )
        .is_ok()
    };
    assert!(
        index_exists("idx_messages_session_id"),
        "messages(session_id, id) hot-path index must exist after migration"
    );
    assert!(
        index_exists("idx_benchmark_runs_updated"),
        "benchmark_runs(updated_at, run_id) recency index must exist after migration"
    );
    assert!(
        index_exists("idx_agent_runs_started"),
        "agent_runs(started_at, run_id) recency index must exist after migration"
    );
    assert!(
        !index_exists("idx_swarm_children_run"),
        "redundant idx_swarm_children_run must be dropped — it duplicates the PK"
    );
}

#[test]
fn v53_migration_backfills_cache_coverage_and_miss_from_events() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    // Build a current-version database, rewind it to a v52 shape, then let
    // initialize() re-run the v52 -> v53 merge from there.
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();

    // Two runs: r1 has three usage events — two reporting a cache breakdown
    // and one carrying the keys as JSON null (the current runner's shape for
    // unreported calls); r2 has one event with no cache keys at all (a
    // pre-observability binary's shape). Coverage must count only r1's
    // reporting events, and r1's miss backfills as prompt − cached.
    conn.execute_batch(
        "INSERT INTO sessions (id, created_at, updated_at)
             VALUES ('s1', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
         INSERT INTO agent_runs (run_id, session_id, channel, model, status, started_at, thread_id, prompt_tokens, cached_input_tokens)
             VALUES ('r1', 's1', 'chat', 'm', 'completed', '2026-01-01T00:00:00Z', 't1', 1000, 700),
                    ('r2', 's1', 'chat', 'm', 'completed', '2026-01-01T01:00:00Z', 't2', 500, 0);
         INSERT INTO agent_run_events (event_id, run_id, session_id, name, message, payload_json, created_at)
             VALUES ('e1', 'r1', 's1', 'oxloop.usage.captured', 'u',
                     json_object('cached_input_tokens', 400, 'cache_write_tokens', json('null')), '2026-01-01T00:01:00Z'),
                    ('e2', 'r1', 's1', 'oxloop.usage.captured', 'u',
                     json_object('cached_input_tokens', 300, 'cache_write_tokens', 50), '2026-01-01T00:02:00Z'),
                    ('e3', 'r1', 's1', 'oxloop.usage.captured', 'u',
                     json_object('cached_input_tokens', json('null'), 'cache_write_tokens', json('null')), '2026-01-01T00:03:00Z'),
                    ('e4', 'r2', 's1', 'oxloop.usage.captured', 'u',
                     json_object('prompt_tokens', 500), '2026-01-01T01:01:00Z');",
    )
    .unwrap();

    // Rewind to the v52 shape: drop the columns the merge adds.
    conn.execute_batch(
        "ALTER TABLE agent_runs DROP COLUMN cache_miss_tokens;
         ALTER TABLE agent_runs DROP COLUMN cache_breakdown_calls;
         DELETE FROM schema_migrations;",
    )
    .unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![52])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    let version: i64 =
        current_schema_version(&conn).expect("schema version readable after migration");
    assert_eq!(version, SQLITE_SCHEMA_VERSION);

    let (coverage, miss): (i64, i64) = conn
        .query_row(
            "SELECT cache_breakdown_calls, cache_miss_tokens FROM agent_runs WHERE run_id = 'r1'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(coverage, 2, "only breakdown-reporting events count");
    assert_eq!(miss, 300, "historic miss backfills as prompt − cached");

    let (coverage, miss): (i64, i64) = conn
        .query_row(
            "SELECT cache_breakdown_calls, cache_miss_tokens FROM agent_runs WHERE run_id = 'r2'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        coverage, 0,
        "a run with no reporting events stays at zero coverage (unreported, not 0%)"
    );
    assert_eq!(miss, 0, "no coverage means no derivable miss");
}

#[test]
fn v56_migration_compacts_step_payloads_and_preserves_every_row() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();

    let long_file = "x".repeat(50_000);
    let big_content = "y".repeat(9_000);
    let big_output = "o".repeat(30_000);
    let big_data = "d".repeat(20_000);
    // r1 carries one oversized step (fat content, fat arguments, fat result
    // output and data); r2 carries a small step that must pass through
    // byte-identical.
    conn.execute_batch(
        "INSERT INTO sessions (id, created_at, updated_at)
             VALUES ('s1', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
         INSERT INTO agent_runs (run_id, session_id, channel, model, status, started_at, thread_id)
             VALUES ('r1', 's1', 'chat', 'm', 'completed', '2026-01-01T00:00:00Z', 't1'),
                    ('r2', 's1', 'chat', 'm', 'completed', '2026-01-01T01:00:00Z', 't2');",
    )
    .unwrap();
    let fat_calls = serde_json::to_string(&[serde_json::json!({
        "id": "c1",
        "name": "write",
        "arguments": { "path": "src/main.rs", "content": long_file },
    })])
    .unwrap();
    let fat_results = serde_json::to_string(&[serde_json::json!({
        "tool_name": "write",
        "output": big_output,
        "error": null,
        "data": { "trajectory": big_data },
    })])
    .unwrap();
    conn.execute(
        "INSERT INTO agent_run_steps (run_id, iteration, llm_content, llm_reasoning, finish_reason,
                                      tool_calls_json, tool_results_json, started_at, prompt_tokens)
         VALUES ('r1', 1, ?1, ?1, 'tool_calls', ?2, ?3, '2026-01-01T00:01:00Z', 10)",
        rusqlite::params![big_content, fat_calls, fat_results],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO agent_run_steps (run_id, iteration, llm_content, llm_reasoning, finish_reason,
                                      tool_calls_json, tool_results_json, started_at, prompt_tokens)
         VALUES ('r2', 1, 'short answer', NULL, 'stop',
                 '[{\"id\": \"c2\", \"name\": \"read\", \"arguments\": {\"path\": \"a.rs\"}}]',
                 '[{\"tool_name\": \"read\", \"output\": \"short output\", \"error\": null}]',
                 '2026-01-01T01:01:00Z', 5)",
        [],
    )
    .unwrap();

    // Rewind: the v55 and v56 table shapes are identical (the migration is a
    // value-level rewrite), so stamping v55 is the whole rewind.
    conn.execute_batch("DELETE FROM schema_migrations;")
        .unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![55])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    let version: i64 = current_schema_version(&conn).unwrap();
    assert_eq!(version, SQLITE_SCHEMA_VERSION);

    let (content, reasoning): (String, Option<String>) = conn
        .query_row(
            "SELECT llm_content, llm_reasoning FROM agent_run_steps WHERE run_id = 'r1'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert!(
        content.chars().count() < 2_100 && content.ends_with(" …[storage-elided]"),
        "fat content is bounded with the elision marker"
    );
    assert!(reasoning.unwrap().ends_with(" …[storage-elided]"));

    let tool_results_json: String = conn
        .query_row(
            "SELECT tool_results_json FROM agent_run_steps WHERE run_id = 'r1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let results: Vec<serde_json::Value> = serde_json::from_str(&tool_results_json).unwrap();
    assert_eq!(results.len(), 1, "every result entry is preserved");
    assert_eq!(results[0]["tool_name"], "write");
    let output = results[0]["output"].as_str().unwrap();
    assert!(output.starts_with("ooo") && output.ends_with(" …[storage-elided]"));
    assert!(
        results[0]["data"].get("storage_elided").is_some(),
        "fat result data is replaced with the size marker"
    );

    let tool_calls_json: String = conn
        .query_row(
            "SELECT tool_calls_json FROM agent_run_steps WHERE run_id = 'r1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let calls: Vec<serde_json::Value> = serde_json::from_str(&tool_calls_json).unwrap();
    assert_eq!(calls[0]["name"], "write");
    assert!(calls[0]["arguments"].get("storage_elided").is_some());

    // The small step is untouched, and both rows read back through the typed
    // store path (the elision shapes deserialize as ordinary tool calls).
    let small: (String, String) = conn
        .query_row(
            "SELECT llm_content, tool_results_json FROM agent_run_steps WHERE run_id = 'r2'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(small.0, "short answer");
    assert!(small.1.contains("short output"));

    let run = store.get_agent_run("r1").unwrap().unwrap();
    assert_eq!(run.steps.len(), 1);
    assert_eq!(run.steps[0].tool_calls[0].name, "write");
    assert_eq!(run.steps[0].tool_results[0].tool_name, "write");
}

#[test]
fn v51_migration_reindexes_events_cascade_and_work_state_reads() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    // Build a current-version database, rewind it to a v50 shape, then let
    // initialize() re-run the v50 -> v51 merge from there.
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();

    // Seed a run + event so the index-only migration's data survival is
    // observable (the events table is the one the new cascade index serves).
    conn.execute_batch(
        "INSERT INTO sessions (id, created_at, updated_at)
             VALUES ('s1', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
         INSERT INTO agent_runs (run_id, session_id, channel, model, status, started_at, thread_id)
             VALUES ('r1', 's1', 'chat', 'm', 'running', '2026-01-01T00:00:00Z', 't1');
         INSERT INTO agent_run_events (event_id, run_id, session_id, name, message, created_at)
             VALUES ('e1', 'r1', 's1', 'oxloop.iteration', 'i', '2026-01-01T00:01:00Z');",
    )
    .unwrap();

    // Rewind the index set to exactly what the fresh v50 schema carried:
    // drop the v51 indexes, recreate the ones v51 removes.
    conn.execute_batch(
        "DROP INDEX IF EXISTS idx_agent_run_events_session;
         DROP INDEX IF EXISTS idx_scheduled_tasks_session_created_at;
         DROP INDEX IF EXISTS idx_session_guidance_session_created_at;
         DROP INDEX IF EXISTS idx_session_feedback_session_created_at;
         CREATE INDEX IF NOT EXISTS idx_message_feedback_session ON message_feedback(session_id);
         CREATE INDEX IF NOT EXISTS idx_scheduled_tasks_session_next_run ON scheduled_tasks(session_id, next_run_at);
         CREATE INDEX IF NOT EXISTS idx_session_guidance_session_id ON session_guidance(session_id);
         CREATE INDEX IF NOT EXISTS idx_session_feedback_session ON session_feedback(session_id);
         DELETE FROM schema_migrations;",
    )
    .unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![50])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    let version: i64 =
        current_schema_version(&conn).expect("schema version readable after migration");
    assert_eq!(version, SQLITE_SCHEMA_VERSION);

    let index_exists = |name: &str| -> bool {
        conn.query_row(
            "SELECT 1 FROM sqlite_master WHERE type='index' AND name=?1",
            params![name],
            |_| Ok(()),
        )
        .is_ok()
    };
    assert!(
        index_exists("idx_agent_run_events_session"),
        "agent_run_events(session_id) cascade index must exist after migration"
    );
    assert!(
        index_exists("idx_scheduled_tasks_session_created_at"),
        "scheduled_tasks(session_id, created_at, id) family index must exist after migration"
    );
    assert!(
        index_exists("idx_session_guidance_session_created_at"),
        "session_guidance(session_id, created_at, id) family index must exist after migration"
    );
    assert!(
        index_exists("idx_session_feedback_session_created_at"),
        "session_feedback(session_id, created_at, id) family index must exist after migration"
    );
    assert!(
        !index_exists("idx_message_feedback_session"),
        "idx_message_feedback_session must be dropped — it duplicates the PK's leading column"
    );
    assert!(
        !index_exists("idx_scheduled_tasks_session_next_run"),
        "idx_scheduled_tasks_session_next_run must be dropped — no query pairs session_id with next_run_at"
    );
    assert!(
        !index_exists("idx_session_guidance_session_id"),
        "idx_session_guidance_session_id must be replaced by the family-shape index"
    );
    assert!(
        !index_exists("idx_session_feedback_session"),
        "idx_session_feedback_session must be replaced by the family-shape index"
    );

    // Pin the plan shape on a pristine in-memory copy of the fresh schema:
    // the migrated file above has been through `PRAGMA optimize` at 1-row
    // scale, and a stats-bearing planner can rationally prefer a scan at that
    // size. The contract being pinned is that the fresh index set itself
    // makes the session-delete cascade on agent_run_events an index seek.
    let mut mem = Connection::open_in_memory().unwrap();
    initialize_schema(&mut mem).unwrap();
    let plan: String = mem
        .query_row(
            "EXPLAIN QUERY PLAN DELETE FROM agent_run_events WHERE session_id = 's1'",
            [],
            |row| row.get(3),
        )
        .unwrap();
    assert!(
        plan.contains("idx_agent_run_events_session"),
        "session-delete cascade must seek via idx_agent_run_events_session, got: {plan}"
    );

    // Index-only migration: every seeded row survives.
    let events: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM agent_run_events WHERE session_id = 's1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(events, 1, "index-only migration must not touch data");
}

#[test]
fn v52_migration_renames_messages_api_mode_value() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    // Build a current-version database, rewind the provider tables to the
    // v51 shape (the old vendor-named CHECK value), seed rows, then let
    // initialize() re-run the v51 -> v52 merge from there.
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    conn.execute_batch(
        "PRAGMA foreign_keys=OFF;
         DROP INDEX IF EXISTS idx_provider_profiles_connection;
         DROP TABLE provider_profiles;
         DROP TABLE provider_connections;
         CREATE TABLE provider_connections (
             id TEXT PRIMARY KEY, display_name TEXT, base_url TEXT NOT NULL,
             api_key_ref TEXT,
             provider_type TEXT CHECK (provider_type IN ('local', 'cloud', 'hybrid')),
             api_mode TEXT NOT NULL DEFAULT 'chat_completions'
                 CHECK (api_mode IN ('chat_completions', 'responses', CAST(X'616e7468726f7069635f6d65737361676573' AS TEXT))),
             timeout_seconds INTEGER NOT NULL DEFAULT 60,
             max_retries INTEGER NOT NULL DEFAULT 3,
             request_options_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(request_options_json)),
             secret_configured INTEGER NOT NULL DEFAULT 0 CHECK (secret_configured IN (0, 1)),
             created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
             updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);
         CREATE TABLE provider_profiles (
             id TEXT PRIMARY KEY, display_name TEXT NOT NULL,
             connection_id TEXT REFERENCES provider_connections(id) ON DELETE SET NULL,
             base_url TEXT NOT NULL DEFAULT '', api_key_ref TEXT, model TEXT NOT NULL,
             temperature REAL NOT NULL DEFAULT 0.0,
             timeout_seconds INTEGER NOT NULL DEFAULT 60,
             max_retries INTEGER NOT NULL DEFAULT 3,
             provider_type TEXT CHECK (provider_type IN ('local', 'cloud', 'hybrid')),
             api_mode TEXT NOT NULL DEFAULT 'chat_completions'
                 CHECK (api_mode IN ('chat_completions', 'responses', CAST(X'616e7468726f7069635f6d65737361676573' AS TEXT))),
             experimental_text_tool_protocol INTEGER NOT NULL DEFAULT 0 CHECK (experimental_text_tool_protocol IN (0, 1)),
             vision INTEGER NOT NULL DEFAULT 0 CHECK (vision IN (0, 1)),
             fallback_providers_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(fallback_providers_json)),
             request_options_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(request_options_json)),
             secret_configured INTEGER NOT NULL DEFAULT 0 CHECK (secret_configured IN (0, 1)),
             max_iterations INTEGER NOT NULL DEFAULT 64,
             max_history_window INTEGER NOT NULL DEFAULT 40,
             max_tool_output_chars INTEGER NOT NULL DEFAULT 4000,
             compact_mode INTEGER NOT NULL DEFAULT 0 CHECK (compact_mode IN (0, 1)),
             tool_use_policy TEXT NOT NULL DEFAULT 'required_for_workspace_tasks'
                 CHECK (tool_use_policy IN ('auto', 'required_for_workspace_tasks')),
             inline_images INTEGER NOT NULL DEFAULT 1 CHECK (inline_images IN (0, 1)),
             system_prompt_ids_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(system_prompt_ids_json)),
             role TEXT NOT NULL DEFAULT 'big' CHECK (role IN ('big', 'small')),
             ordinal INTEGER NOT NULL DEFAULT 0,
             context_window_tokens INTEGER,
             created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
             updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);
         PRAGMA foreign_keys=ON;",
    )
    .unwrap();

    // One connection + two profiles: one carrying the old vendor value, one
    // already on the default.
    conn.execute_batch(
        "INSERT INTO provider_connections (id, base_url, api_mode)
             VALUES ('c1', 'https://messages.example.com/v1', CAST(X'616e7468726f7069635f6d65737361676573' AS TEXT));
         INSERT INTO provider_profiles (id, display_name, connection_id, model, api_mode)
             VALUES ('p1', 'msg', 'c1', 'm1', CAST(X'616e7468726f7069635f6d65737361676573' AS TEXT));
         INSERT INTO provider_profiles (id, display_name, model, api_mode)
             VALUES ('p2', 'chat', 'm2', 'chat_completions');
         DELETE FROM schema_migrations;",
    )
    .unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![51])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    let version: i64 =
        current_schema_version(&conn).expect("schema version readable after migration");
    assert_eq!(version, SQLITE_SCHEMA_VERSION);

    let mode = |table: &str, id: &str| -> String {
        conn.query_row(
            &format!("SELECT api_mode FROM {table} WHERE id = ?1"),
            params![id],
            |row| row.get(0),
        )
        .unwrap()
    };
    // The v52 rename and v107 retirement must never activate a different wire.
    assert_eq!(mode("provider_connections", "c1"), "disabled");
    assert_eq!(mode("provider_profiles", "p1"), "disabled");
    assert_eq!(mode("provider_profiles", "p2"), "chat_completions");

    // Every row survived the rebuild.
    let profiles: i64 = conn
        .query_row("SELECT COUNT(*) FROM provider_profiles", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(profiles, 2);

    // The child FK points at the rebuilt parent (not the temporary rename).
    let mut stmt = conn.prepare("PRAGMA foreign_key_check").unwrap();
    let violations = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .count();
    assert_eq!(violations, 0, "provider FK must survive the rebuild");

    // The profile index was recreated.
    let index: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='index'
             AND name='idx_provider_profiles_connection'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(index, 1);

    // The old value now violates the new CHECK constraint.
    assert!(
        conn.execute(
            "UPDATE provider_connections SET api_mode = CAST(X'616e7468726f7069635f6d65737361676573' AS TEXT) WHERE id = 'c1'",
            [],
        )
        .is_err(),
        "the old vendor value must be rejected by the rebuilt CHECK"
    );
}

#[test]
fn v107_migration_drops_the_messages_wire_and_maps_legacy_rows() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    // Rebuild both provider tables at the v106 shape — its CHECKs still admit
    // the retired wire and its thinking style — seed rows that use
    // them, then rewind the chain so initialize() runs the v106 -> v107 merge.
    let setup = format!(
        "PRAGMA foreign_keys=OFF;\n         DROP INDEX IF EXISTS idx_provider_profiles_connection;\n         DROP TABLE provider_profiles;\n         DROP TABLE provider_connections;\n         {}\n         {}\n         PRAGMA foreign_keys=ON;",
        r#"CREATE TABLE IF NOT EXISTS provider_connections (
    id TEXT PRIMARY KEY,
    display_name TEXT,
    base_url TEXT NOT NULL,
    api_key_ref TEXT,
    provider_type TEXT CHECK (provider_type IN ('local', 'cloud', 'hybrid')),
    api_mode TEXT NOT NULL DEFAULT 'chat_completions'
        CHECK (api_mode IN ('chat_completions', 'responses', 'messages')),
    -- How the connection authenticates: 'api_key' (the default — one shared
    -- API-key secret) or 'chatgpt_subscription' (the connection IS the
    -- ChatGPT-plan sign-in: no key, the pinned public API root, and every
    -- profile under it rides the plan Responses route).
    auth_mode TEXT NOT NULL DEFAULT 'api_key'
        CHECK (auth_mode IN ('api_key', 'chatgpt_subscription')),
    timeout_seconds INTEGER NOT NULL DEFAULT 60,
    max_retries INTEGER NOT NULL DEFAULT 3,
    request_options_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(request_options_json)),
    headers_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(headers_json)),
    -- Outbound thinking control: the connection-level default its profiles
    -- inherit. NULL = nothing emitted (no level / no style pin).
    reasoning_effort TEXT CHECK (reasoning_effort IS NULL OR reasoning_effort IN
        ('off', 'minimal', 'low', 'medium', 'high', 'max')),
    thinking_style TEXT CHECK (thinking_style IS NULL OR thinking_style IN
        ('glm_toggle', 'glm_effort', 'qwen_toggle', 'deepseek_thinking',
         'numeric_effort', 'deepseek_model', 'openrouter_effort', 'effort',
         'responses_effort', 'messages_budget', 'none')),
    secret_configured INTEGER NOT NULL DEFAULT 0 CHECK (secret_configured IN (0, 1)),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);"#,
        r#"CREATE TABLE IF NOT EXISTS provider_profiles (
    id TEXT PRIMARY KEY,
    display_name TEXT NOT NULL,
    -- 1 = `display_name` is the operator's own. 0 = the runtime labels the
    -- profile from its model + role ("deepseek-v4.1-flash · big brain", see
    -- llm-providers' `derived_agent_name`), so renaming the model or switching
    -- the role renames the profile with it.
    display_name_custom INTEGER NOT NULL DEFAULT 0 CHECK (display_name_custom IN (0, 1)),
    connection_id TEXT REFERENCES provider_connections(id) ON DELETE SET NULL,
    -- Inline provider fields. model is always profile-level; base_url/api_key_ref
    -- are only meaningful for profiles with no connection (inline providers).
    base_url TEXT NOT NULL DEFAULT '',
    api_key_ref TEXT,
    model TEXT NOT NULL,
    temperature REAL NOT NULL DEFAULT 0.0,
    timeout_seconds INTEGER NOT NULL DEFAULT 60,
    max_retries INTEGER NOT NULL DEFAULT 3,
    provider_type TEXT CHECK (provider_type IN ('local', 'cloud', 'hybrid')),
    api_mode TEXT NOT NULL DEFAULT 'chat_completions'
        CHECK (api_mode IN ('chat_completions', 'responses', 'messages')),
    -- How the profile authenticates: 'api_key' resolves an API-key secret
    -- (the default, unchanged behavior); 'chatgpt_subscription' rides the
    -- ChatGPT-plan Responses route with the sign-in credential store and
    -- must carry no api_key_ref.
    auth_mode TEXT NOT NULL DEFAULT 'api_key'
        CHECK (auth_mode IN ('api_key', 'chatgpt_subscription')),
    experimental_text_tool_protocol INTEGER NOT NULL DEFAULT 0 CHECK (experimental_text_tool_protocol IN (0, 1)),
    recover_leaked_tool_calls INTEGER NOT NULL DEFAULT 0 CHECK (recover_leaked_tool_calls IN (0, 1)),
    vision INTEGER NOT NULL DEFAULT 0 CHECK (vision IN (0, 1)),
    fallback_providers_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(fallback_providers_json)),
    request_options_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(request_options_json)),
    headers_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(headers_json)),
    -- Outbound thinking control: profile-level level + style pin. NULL inherits
    -- the connection's value (then resolves by host/model); NULL emits nothing.
    reasoning_effort TEXT CHECK (reasoning_effort IS NULL OR reasoning_effort IN
        ('off', 'minimal', 'low', 'medium', 'high', 'max')),
    thinking_style TEXT CHECK (thinking_style IS NULL OR thinking_style IN
        ('glm_toggle', 'glm_effort', 'qwen_toggle', 'deepseek_thinking',
         'numeric_effort', 'deepseek_model', 'openrouter_effort', 'effort',
         'responses_effort', 'messages_budget', 'none')),
    secret_configured INTEGER NOT NULL DEFAULT 0 CHECK (secret_configured IN (0, 1)),
    -- Behavior
    max_iterations INTEGER NOT NULL DEFAULT 64,
    max_history_window INTEGER NOT NULL DEFAULT 40,
    max_tool_output_chars INTEGER NOT NULL DEFAULT 4000,
    compact_mode INTEGER NOT NULL DEFAULT 0 CHECK (compact_mode IN (0, 1)),
    tool_use_policy TEXT NOT NULL DEFAULT 'required_for_workspace_tasks'
        CHECK (tool_use_policy IN ('auto', 'required_for_workspace_tasks')),
    inline_images INTEGER NOT NULL DEFAULT 1 CHECK (inline_images IN (0, 1)),
    system_prompt_ids_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(system_prompt_ids_json)),
    role TEXT NOT NULL DEFAULT 'big' CHECK (role IN ('big', 'small')),
    ordinal INTEGER NOT NULL DEFAULT 0,
    -- 1 = the profile is archived: it stops being OFFERED (the composer's
    -- model picker hides it, automatic selection skips it) while the row, its
    -- id, and its model string survive — so runs, logs, and artifacts already
    -- recorded against it keep resolving. The operator's answer to a model the
    -- upstream retired. Never written by a profile save: the archive route owns
    -- this column, so re-saving a form cannot resurrect or re-hide a model.
    archived INTEGER NOT NULL DEFAULT 0 CHECK (archived IN (0, 1)),
    -- Explicit context window (tokens) for the profile's model. NULL = resolve
    -- via the built-in model catalog, falling back to the global config window.
    -- No CHECK constraint: validity (> 0) is enforced where the value is set
    -- (config validation, gateway upsert), keeping the column droppable for
    -- migration-chain tests.
    context_window_tokens INTEGER,
    -- Per-profile streaming runaway-output budget (chars). NULL = the
    -- built-in 1,000,000-char guard. No CHECK constraint: validity (>= 1000)
    -- is enforced where the value is set (config validation, gateway
    -- upsert), keeping the column droppable for migration-chain tests.
    stream_output_char_cap INTEGER,
    -- Per-profile stream-stall budget (seconds): the longest a streaming
    -- response may produce keep-alives without model output before the
    -- stream is reaped. NULL = the built-in 600 s watch. Same no-CHECK
    -- rule as the cap: validity (>= 30) is enforced app-side.
    stream_stall_seconds INTEGER,
    turn_text_char_cap INTEGER CHECK (turn_text_char_cap BETWEEN 0 AND 8000000),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);"#,
    );
    conn.execute_batch(&setup).unwrap();
    conn.execute_batch(
        "INSERT INTO provider_connections (id, base_url, api_mode, thinking_style, api_key_ref)
             VALUES ('c1', 'https://messages.example.com/v1', 'messages', 'messages_budget', 'file:fixture');
         INSERT INTO provider_connections (id, base_url, api_mode, thinking_style, api_key_ref)
             VALUES ('c2', 'https://chat.example.com/v1', 'chat_completions', 'glm_toggle', 'file:live');
         INSERT INTO provider_profiles (id, display_name, connection_id, model, api_mode, thinking_style)
             VALUES ('p1', 'msg', 'c1', 'm1', 'messages', 'messages_budget');
         INSERT INTO provider_profiles (id, display_name, model, api_mode, thinking_style, archived)
             VALUES ('p2', 'chat', 'm2', 'chat_completions', 'effort', 1);
         DELETE FROM schema_migrations;",
    )
    .unwrap();
    // Full pre-migration rows for the untouched records: every column must
    // come through the rebuild byte-identical.
    fn full_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Vec<rusqlite::types::Value>> {
        let count = row.as_ref().column_count();
        (0..count).map(|index| row.get(index)).collect()
    }
    let row = |table: &str, id: &str| -> Vec<rusqlite::types::Value> {
        conn.query_row(
            &format!("SELECT * FROM {} WHERE id = ?1", table),
            params![id],
            full_row,
        )
        .unwrap()
    };
    let p2_before = row("provider_profiles", "p2");
    let c2_before = row("provider_connections", "c2");
    conn.execute(&sql("insert_schema_migration", &[]), params![106])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    let mode = |table: &str, id: &str| -> String {
        conn.query_row(
            &format!("SELECT api_mode FROM {} WHERE id = ?1", table),
            params![id],
            |row| row.get(0),
        )
        .unwrap()
    };
    let style = |table: &str, id: &str| -> Option<String> {
        conn.query_row(
            &format!("SELECT thinking_style FROM {} WHERE id = ?1", table),
            params![id],
            |row| row.get(0),
        )
        .unwrap()
    };
    assert_eq!(mode("provider_connections", "c1"), "disabled");
    assert_eq!(mode("provider_profiles", "p1"), "disabled");
    let binding: (String, String, String) = conn
        .query_row(
            "SELECT p.connection_id, c.base_url, c.api_key_ref FROM provider_profiles p
         JOIN provider_connections c ON p.connection_id = c.id WHERE p.id = 'p1'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        binding,
        (
            "c1".into(),
            "https://messages.example.com/v1".into(),
            "file:fixture".into()
        )
    );
    assert_eq!(mode("provider_profiles", "p2"), "chat_completions");
    assert_eq!(style("provider_connections", "c1"), None);
    assert_eq!(style("provider_profiles", "p1"), None);
    assert_eq!(
        style("provider_connections", "c2"),
        Some("glm_toggle".into())
    );
    assert_eq!(style("provider_profiles", "p2"), Some("effort".into()));
    assert_eq!(
        conn.query_row(
            "SELECT * FROM provider_profiles WHERE id = 'p2'",
            [],
            full_row,
        )
        .unwrap(),
        p2_before
    );
    assert_eq!(
        conn.query_row(
            "SELECT * FROM provider_connections WHERE id = 'c2'",
            [],
            full_row,
        )
        .unwrap(),
        c2_before
    );

    // The narrowed CHECKs reject the retired values outright.
    assert!(
        conn.execute(
            "UPDATE provider_connections SET api_mode = 'messages' WHERE id = 'c1'",
            [],
        )
        .is_err(),
        "the Messages wire must be rejected by the rebuilt CHECK"
    );
    assert!(
        conn.execute(
            "UPDATE provider_connections SET thinking_style = 'messages_budget' WHERE id = 'c1'",
            [],
        )
        .is_err(),
        "messages_budget must be rejected by the rebuilt CHECK"
    );

    // The child FK and the profile index survive the rebuild.
    let mut stmt = conn.prepare("PRAGMA foreign_key_check").unwrap();
    let violations = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .count();
    assert_eq!(violations, 0, "provider FK must survive the rebuild");
    let index: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='index'
             AND name='idx_provider_profiles_connection'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(index, 1);
}

#[test]
fn v31_migration_raises_stale_provider_horizon_defaults() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    // The fresh schema already has the v39 cache-accounting columns; drop
    // them so the v38 -> v39 merge has real work to do (simulating a
    // pre-v39 database).
    conn.execute_batch(
        "ALTER TABLE agent_runs DROP COLUMN cached_input_tokens;
         ALTER TABLE agent_runs DROP COLUMN cache_write_tokens;
         ALTER TABLE agent_command_approvals DROP COLUMN arguments_json;
         ALTER TABLE benchmark_tasks DROP COLUMN harness_features_json",
    )
    .unwrap();

    drop_agent_usage_audit_columns(&conn);
    conn.execute(
        "INSERT INTO provider_profiles
            (id, display_name, model, max_iterations, max_history_window)
         VALUES ('old', 'Old defaults', 'model', 24, 20),
                ('configured', 'Configured', 'model', 15, 30)",
        [],
    )
    .unwrap();
    conn.execute_batch("ALTER TABLE benchmark_runs DROP COLUMN definition_version")
        .unwrap();
    // The v45 merge adds context_window_tokens; drop the fresh-schema
    // column so the chain has work to do.
    conn.execute_batch("ALTER TABLE provider_profiles DROP COLUMN context_window_tokens")
        .unwrap();
    conn.execute_batch("ALTER TABLE messages DROP COLUMN reasoning_ms")
        .unwrap();
    conn.execute("DELETE FROM schema_migrations", []).unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![30])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    let migrated: (i64, i64) = conn
        .query_row(
            "SELECT max_iterations, max_history_window
             FROM provider_profiles WHERE id = 'old'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(migrated, (64, 40));
    let configured: (i64, i64) = conn
        .query_row(
            "SELECT max_iterations, max_history_window
             FROM provider_profiles WHERE id = 'configured'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(configured, (15, 30));
}

#[test]
fn provider_connection_and_profile_round_trip() {
    // The accessors round-trip a connection + a profile that references it,
    // preserving every field (including the connection binding, JSON blobs,
    // and the bool-as-int columns). This is the persistence layer in
    // isolation; the row→AgentConfig mapping is exercised in the runtime.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    // Insert a connection.
    store
        .upsert_provider_connection(
            "deepseek",
            Some("DeepSeek"),
            "https://api.deepseek.com/v1",
            Some("file:connection/deepseek/api_key"),
            Some("cloud"),
            "chat_completions",
            "api_key",
            120,
            5,
            "{\"max_tokens\": 4096}",
            "{\"User-Agent\": \"oxagent-test/1\"}",
            None,
            None,
            true,
        )
        .unwrap();
    // Insert a profile that references the connection (connection-backed:
    // base_url empty, model set).
    store
        .upsert_provider_profile(
            false,
            "deepseek_pro",
            "DeepSeek Pro",
            true,
            Some("deepseek"),
            "",
            None,
            "deepseek-pro",
            0.2,
            60,
            3,
            None,
            "chat_completions",
            "api_key",
            false,
            false,
            true,
            "[]",
            "{}",
            "{}",
            None,
            None,
            false,
            50,
            40,
            4000,
            false,
            "required_for_workspace_tasks",
            true,
            "[]",
            "big",
            0,
            None,
            None,
            None,
            None,
        )
        .unwrap();

    let conns = store.list_provider_connections().unwrap();
    assert_eq!(conns.len(), 1);
    let conn_row = &conns[0];
    assert_eq!(conn_row.id, "deepseek");
    assert_eq!(conn_row.display_name.as_deref(), Some("DeepSeek"));
    assert_eq!(conn_row.base_url, "https://api.deepseek.com/v1");
    assert_eq!(
        conn_row.api_key_ref.as_deref(),
        Some("file:connection/deepseek/api_key")
    );
    assert_eq!(conn_row.provider_type.as_deref(), Some("cloud"));
    assert_eq!(conn_row.api_mode, "chat_completions");
    assert_eq!(conn_row.timeout_seconds, 120);
    assert_eq!(conn_row.max_retries, 5);
    assert_eq!(conn_row.request_options_json, "{\"max_tokens\": 4096}");
    assert_eq!(
        conn_row.headers_json,
        "{\"User-Agent\": \"oxagent-test/1\"}"
    );
    assert_eq!(conn_row.secret_configured, 1);

    let profiles = store.list_provider_profiles().unwrap();
    assert_eq!(profiles.len(), 1);
    let p = &profiles[0];
    assert_eq!(p.id, "deepseek_pro");
    assert_eq!(p.connection_id.as_deref(), Some("deepseek"));
    assert_eq!(p.model, "deepseek-pro");
    assert_eq!(p.role, "big");
    assert_eq!(p.vision, 1);
    assert!((p.temperature - 0.2).abs() < 1e-9);
    assert_eq!(p.ordinal, 0);

    // Count guards.
    assert_eq!(store.list_provider_connections().unwrap().len(), 1);
    assert_eq!(store.count_provider_profiles().unwrap(), 1);

    // Updating the parent in place must not trigger ON DELETE SET NULL on
    // the attached model profile (INSERT OR REPLACE would have done that).
    store
        .upsert_provider_connection(
            "deepseek",
            Some("DeepSeek Updated"),
            "https://api.deepseek.com/v2",
            Some("file:connection/deepseek/api_key"),
            Some("cloud"),
            "chat_completions",
            "api_key",
            90,
            2,
            "{}",
            "{}",
            None,
            None,
            true,
        )
        .unwrap();
    assert_eq!(
        store.list_provider_profiles().unwrap()[0]
            .connection_id
            .as_deref(),
        Some("deepseek")
    );

    // Deleting the profile leaves the connection; the connection delete
    // succeeds when no profile references it.
    store.delete_provider_profile("deepseek_pro").unwrap();
    assert_eq!(store.count_provider_profiles().unwrap(), 0);
    store.delete_provider_connection("deepseek").unwrap();
    assert_eq!(store.list_provider_connections().unwrap().len(), 0);
}

#[test]
fn archiving_a_profile_is_a_narrow_latch_a_resave_cannot_clear() {
    // The archived latch is what hides a retired model from every surface that
    // OFFERS one. A profile form save restates the whole row — every column but
    // `archived` — so this pins the guarantee that makes the feature
    // trustworthy: editing a profile never resurrects an archived model, and the
    // model string the run history and artifacts resolve through is untouched.
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();

    let save = |model: &str, role: &str, name: &str| {
        store
            .upsert_provider_profile(
                false,
                "retired",
                name,
                true,
                None,
                "https://openrouter.ai/api/v1",
                None,
                model,
                0.2,
                60,
                3,
                Some("cloud"),
                "chat_completions",
                "api_key",
                false,
                false,
                false,
                "[]",
                "{}",
                "{}",
                None,
                None,
                false,
                50,
                40,
                4000,
                false,
                "required_for_workspace_tasks",
                true,
                "[]",
                role,
                0,
                None,
                None,
                None,
                None,
            )
            .unwrap();
    };
    let archived = || {
        store
            .list_provider_profiles()
            .unwrap()
            .into_iter()
            .find(|row| row.id == "retired")
            .map(|row| row.archived)
    };
    let role = || {
        store
            .list_provider_profiles()
            .unwrap()
            .into_iter()
            .find(|row| row.id == "retired")
            .map(|row| row.role)
    };

    save("free-model:free", "big", "Free model");
    assert_eq!(archived(), Some(0), "a new profile is live");
    assert!(store
        .set_provider_profile_archived("retired", true)
        .unwrap());
    assert_eq!(archived(), Some(1));

    // Re-saving the profile (what the form does) restates name, model, role —
    // and leaves the latch alone.
    save("free-model:free", "small", "Free model v2");
    assert_eq!(archived(), Some(1), "a save must not unarchive");
    assert_eq!(role().as_deref(), Some("small"), "the save still writes");

    assert!(store
        .set_provider_profile_archived("retired", false)
        .unwrap());
    assert_eq!(archived(), Some(0), "unarchive is the same narrow write");

    // An unknown id reports the miss rather than silently succeeding.
    assert!(!store.set_provider_profile_archived("ghost", true).unwrap());
}

#[test]
fn provider_profile_ordinal_returns_existing_or_one_past_max() {
    // The gateway's existing_ordinal helper resolves a profile's list
    // position on every insert/update. This locks in the one-round-trip
    // contract: an existing id returns its own ordinal; a new id returns
    // one past the current max; an empty table returns 0.
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();

    // Empty table → first profile gets 0 (max is -1, +1).
    assert_eq!(store.provider_profile_ordinal("first").unwrap(), 0);

    // Insert two profiles at ordinals 0 and 5.
    for (id, ordinal) in [("alpha", 0i64), ("beta", 5i64)] {
        store
            .upsert_provider_profile(
                false,
                id,
                id,
                true,
                None,
                "",
                None,
                "m",
                0.0,
                60,
                3,
                None,
                "chat_completions",
                "api_key",
                false,
                false,
                false,
                "[]",
                "{}",
                "{}",
                None,
                None,
                false,
                50,
                40,
                4000,
                false,
                "required_for_workspace_tasks",
                true,
                "[]",
                "big",
                ordinal,
                None,
                None,
                None,
                None,
            )
            .unwrap();
    }

    // Existing id returns its own ordinal, not the max.
    assert_eq!(store.provider_profile_ordinal("alpha").unwrap(), 0);
    assert_eq!(store.provider_profile_ordinal("beta").unwrap(), 5);
    // New id returns one past the max (5 + 1).
    assert_eq!(store.provider_profile_ordinal("gamma").unwrap(), 6);
}

#[test]
fn v16_migration_preserves_benchmark_tasks_and_advances_to_current() {
    // A real v16 database (created before attachments_json and
    // allow_tools_on_image_turns existed) must gain both columns and keep
    // its benchmark task rows when advanced through the full merge chain to
    // the current version.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    restore_pre_v48_summary_run_id(&conn);
    // Drop the columns the merge chain adds, simulating a database created
    // when they didn't exist yet.
    conn.execute_batch("ALTER TABLE benchmark_tasks DROP COLUMN attachments_json")
        .unwrap();
    conn.execute_batch("ALTER TABLE benchmark_tasks DROP COLUMN allow_tools_on_image_turns")
        .unwrap();
    conn.execute_batch("ALTER TABLE benchmark_tasks DROP COLUMN harness_features_json")
        .unwrap();
    conn.execute_batch("ALTER TABLE messages DROP COLUMN model")
        .unwrap();
    conn.execute_batch("ALTER TABLE messages DROP COLUMN reasoning_content")
        .unwrap();
    // The v48 index on parent_session_id must go before the column itself
    // (SQLite refuses to drop an indexed column).
    conn.execute_batch("DROP INDEX IF EXISTS idx_sessions_parent_session_id;")
        .unwrap();
    conn.execute_batch("DROP INDEX IF EXISTS idx_sessions_parent_created_id;")
        .unwrap();
    conn.execute_batch("ALTER TABLE sessions DROP COLUMN parent_session_id")
        .unwrap();
    conn.execute_batch("ALTER TABLE sessions DROP COLUMN wave_index")
        .unwrap();
    conn.execute_batch("ALTER TABLE swarm_children DROP COLUMN tool_timeline_json")
        .unwrap();
    conn.execute_batch("ALTER TABLE swarm_children DROP COLUMN pending_approval_json")
        .unwrap();
    // v24 removes prompt_lessons_json; a real v16 database had it, so
    // reconstruct it here so the v24 DROP COLUMN has something to drop.
    conn.execute_batch(
        "ALTER TABLE agent_runs ADD COLUMN prompt_lessons_json TEXT NOT NULL DEFAULT '[]'",
    )
    .unwrap();
    // Seed a benchmark + task row the way a v16 database would store it
    // (no attachments_json column on the INSERT).
    conn.execute(
        "INSERT INTO benchmarks (benchmark_id, name, description, version, created_at, updated_at)
         VALUES ('b1', 'suite', NULL, 1, '2026-07-01T00:00:00Z', '2026-07-01T00:00:00Z')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO benchmark_tasks (
             task_id, benchmark_id, ordinal, name, description, prompt, fixture_kind,
             fixture_ref, allowed_tools_json, allowed_skills_json, verification_commands_json,
             scoring_rules_json, max_iterations, timeout_seconds, protected_paths_json,
             command_policy_json, network_policy_json, created_at, updated_at
         ) VALUES (
             't1', 'b1', 0, 'task', NULL, 'prompt', 'inline', NULL, '[]', '[]', '[]',
             '{}', NULL, NULL, '[]', '[]', '{}', '2026-07-01T00:00:00Z', '2026-07-01T00:00:00Z'
         )",
        [],
    )
    .unwrap();
    conn.execute_batch("ALTER TABLE benchmark_runs DROP COLUMN definition_version")
        .unwrap();
    // The v45 merge adds context_window_tokens; drop the fresh-schema
    // column so the chain has work to do.
    conn.execute_batch("ALTER TABLE provider_profiles DROP COLUMN context_window_tokens")
        .unwrap();
    // Pin back to v16 so the 16 → 17 → 18 merge chain runs.
    conn.execute_batch("ALTER TABLE messages DROP COLUMN reasoning_ms")
        .unwrap();
    conn.execute("DELETE FROM schema_migrations", []).unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![16])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    // The pre-existing row survived the in-place migration chain.
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM benchmark_tasks WHERE task_id = 't1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 1);
    // `attachments_json` exists and defaulted to '[]' for the pre-migration row.
    let stored: String = conn
        .query_row(
            "SELECT attachments_json FROM benchmark_tasks WHERE task_id = 't1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stored, "[]");
    // `allow_tools_on_image_turns` exists and defaulted to 0 (false) for the
    // pre-migration row — preserving the legacy no-tools-on-image-turns behavior.
    let allow_tools: i64 = conn
        .query_row(
            "SELECT allow_tools_on_image_turns FROM benchmark_tasks WHERE task_id = 't1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(allow_tools, 0);
}

#[test]
fn v98_migration_adds_additional_write_roots_and_preserves_tasks() {
    // A real v98 database (created before additional_write_roots_json
    // existed) must gain the column, default the pre-migration row to '[]',
    // and keep its benchmark task rows when advanced to the current version.
    // A task authored WITH roots then roundtrips through the store.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    // Drop the column the v99 merge adds, simulating a database created
    // when it didn't exist yet.
    conn.execute_batch("ALTER TABLE benchmark_tasks DROP COLUMN additional_write_roots_json")
        .unwrap();
    // Seed a benchmark + task row the way a v98 database would store it
    // (no additional_write_roots_json column on the INSERT).
    conn.execute(
        "INSERT INTO benchmarks (benchmark_id, name, description, version, created_at, updated_at)
         VALUES ('b98', 'suite', NULL, 1, '2026-07-01T00:00:00Z', '2026-07-01T00:00:00Z')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO benchmark_tasks (
             task_id, benchmark_id, ordinal, name, description, prompt, fixture_kind,
             fixture_ref, allowed_tools_json, allowed_skills_json, verification_commands_json,
             scoring_rules_json, max_iterations, timeout_seconds, protected_paths_json,
             command_policy_json, network_policy_json, attachments_json,
             allow_tools_on_image_turns, harness_features_json, created_at, updated_at,
             render_check_json
         ) VALUES (
             't98', 'b98', 0, 'task', NULL, 'prompt', 'inline', NULL, '[]', '[]', '[]',
             '{}', NULL, NULL, '[]', '[]', '{}', '[]', 0, '[]',
             '2026-07-01T00:00:00Z', '2026-07-01T00:00:00Z', NULL
         )",
        [],
    )
    .unwrap();
    // Pin the marker back to v98 so the 98 → 99 merge runs.
    conn.execute("DELETE FROM schema_migrations", []).unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![98])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    // The pre-existing row survived the merge and the column defaulted.
    let stored: String = conn
        .query_row(
            "SELECT additional_write_roots_json FROM benchmark_tasks WHERE task_id = 't98'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stored, "[]");
    drop(conn);

    // The store reads the migrated row with an empty root list...
    let migrated = store.get_benchmark("b98").unwrap().expect("suite exists");
    assert_eq!(migrated.tasks.len(), 1);
    assert!(migrated.tasks[0].additional_write_roots.is_empty());

    // ...and roundtrips a definition authored with roots.
    let mut authored = migrated;
    authored.tasks[0].additional_write_roots = vec!["/tmp/oxagent-scratch".to_string()];
    store.upsert_benchmark(&authored).unwrap();
    let reloaded = store.get_benchmark("b98").unwrap().expect("suite exists");
    assert_eq!(
        reloaded.tasks[0].additional_write_roots,
        vec!["/tmp/oxagent-scratch".to_string()]
    );
}

#[test]
fn v101_migration_restores_thread_recency_to_the_newest_message() {
    // Recency is the newest message, so a metadata backfill must not re-stamp
    // `sessions.updated_at`: the boot sweep stamps a status on hundreds of
    // threads at once, which puts the whole rail on the boot clock and
    // collapses its recency order onto the id tiebreak. The merge restores a
    // stamped thread to its newest message; an honest stamp and a session with
    // no messages keep theirs.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    conn.execute_batch(
        "INSERT INTO sessions (id, created_at, updated_at) VALUES
             ('stamped', '2026-10-01T00:00:00+00:00', '2026-11-28T23:39:38.915465+00:00'),
             ('honest',  '2026-10-01T00:00:00+00:00', '2026-10-05T09:00:00+00:00'),
             ('empty',   '2026-11-28T23:39:38.915465+00:00', '2026-11-28T23:39:38.915465+00:00');
         INSERT INTO messages (session_id, role, content, timestamp) VALUES
             ('stamped', 'user', 'opening', '2026-10-01T08:00:00+00:00'),
             ('stamped', 'assistant', 'newest', '2026-10-05T08:30:00+00:00'),
             ('honest', 'user', 'only', '2026-10-05T09:00:00+00:00');",
    )
    .unwrap();
    // Pin the marker back to v100 so the 100 → 101 merge runs.
    conn.execute("DELETE FROM schema_migrations", []).unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![100i64])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();
    assert_eq!(store.schema_version().unwrap(), SQLITE_SCHEMA_VERSION);

    let conn = open_connection(&path).unwrap();
    let stamp = |id: &str| -> String {
        conn.query_row(
            "SELECT updated_at FROM sessions WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )
        .unwrap()
    };
    assert_eq!(
        stamp("stamped"),
        "2026-10-05T08:30:00+00:00",
        "a boot-stamped thread returns to its newest message"
    );
    assert_eq!(
        stamp("honest"),
        "2026-10-05T09:00:00+00:00",
        "a stamp already at the newest message is left alone"
    );
    assert_eq!(
        stamp("empty"),
        "2026-11-28T23:39:38.915465+00:00",
        "no messages means no conversation time to restore"
    );
}

#[test]
fn v19_migration_adds_swarm_columns_and_advances_to_current() {
    // A real v19 database (created before parent_session_id and wave_index
    // existed) must gain both nullable columns and keep its session rows when
    // advanced to the current version. The columns default to NULL so every
    // non-swarm session is unaffected.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    restore_pre_v48_summary_run_id(&conn);
    // Drop the columns the v19 merge adds, simulating a database created
    // when they didn't exist yet. The v48 index on parent_session_id must
    // go before the column itself (SQLite refuses to drop an indexed
    // column).
    conn.execute_batch("DROP INDEX IF EXISTS idx_sessions_parent_session_id;")
        .unwrap();
    conn.execute_batch("DROP INDEX IF EXISTS idx_sessions_parent_created_id;")
        .unwrap();
    conn.execute_batch("ALTER TABLE sessions DROP COLUMN parent_session_id")
        .unwrap();
    conn.execute_batch("ALTER TABLE sessions DROP COLUMN wave_index")
        .unwrap();
    // The v22 merge adds these swarm_children columns; drop them so the
    // full chain has work to do when advancing from v19.
    conn.execute_batch("ALTER TABLE swarm_children DROP COLUMN tool_timeline_json")
        .unwrap();
    conn.execute_batch("ALTER TABLE swarm_children DROP COLUMN pending_approval_json")
        .unwrap();
    // v24 removes prompt_lessons_json; a real v19 database had it, so
    // reconstruct it here so the v24 DROP COLUMN has something to drop.
    conn.execute_batch(
        "ALTER TABLE agent_runs ADD COLUMN prompt_lessons_json TEXT NOT NULL DEFAULT '[]'",
    )
    .unwrap();
    // Seed a session row the way a v19 database would store it (no
    // parent_session_id / wave_index columns on the INSERT).
    conn.execute(
        "INSERT INTO sessions (id, created_at, updated_at, title, channel, metadata_json)
         VALUES ('s1', '2026-07-19T00:00:00Z', '2026-07-19T00:00:00Z', 'chat', 'desktop', '{}')",
        [],
    )
    .unwrap();
    // v26 adds reasoning_content; a real v19 database predates it, so drop
    // the fresh-schema column so the v25→v26 merge has work to do.
    conn.execute_batch("ALTER TABLE messages DROP COLUMN reasoning_content")
        .unwrap();
    // The v40 merge adds harness_features_json; drop the fresh-schema
    // column so the chain has work to do when advancing from v19.
    conn.execute_batch("ALTER TABLE benchmark_tasks DROP COLUMN harness_features_json")
        .unwrap();
    conn.execute_batch("ALTER TABLE benchmark_runs DROP COLUMN definition_version")
        .unwrap();
    // The v45 merge adds context_window_tokens; drop the fresh-schema
    // column so the chain has work to do.
    conn.execute_batch("ALTER TABLE provider_profiles DROP COLUMN context_window_tokens")
        .unwrap();
    // Pin back to v19 so the 19 -> 20 merge runs.
    conn.execute_batch("ALTER TABLE messages DROP COLUMN reasoning_ms")
        .unwrap();
    conn.execute("DELETE FROM schema_migrations", []).unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![19])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    // The pre-existing row survived the migration.
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM sessions WHERE id = 's1'", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 1);
    // Both new columns exist and defaulted to NULL for the pre-migration row.
    let (parent, wave): (Option<String>, Option<i64>) = conn
        .query_row(
            "SELECT parent_session_id, wave_index FROM sessions WHERE id = 's1'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert!(parent.is_none(), "parent_session_id should default to NULL");
    assert!(wave.is_none(), "wave_index should default to NULL");
}

#[test]
fn v22_migration_adds_swarm_child_activity_columns_and_advances_to_current() {
    // A real v21 database (created before tool_timeline_json and
    // pending_approval_json existed) must gain both nullable columns and
    // keep its swarm_children rows when advanced to the current version.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    restore_pre_v48_summary_run_id(&conn);
    // Drop the columns the v22 merge adds, simulating a v21 database.
    conn.execute_batch("ALTER TABLE swarm_children DROP COLUMN tool_timeline_json")
        .unwrap();
    conn.execute_batch("ALTER TABLE swarm_children DROP COLUMN pending_approval_json")
        .unwrap();
    // v24 removes prompt_lessons_json; a real v21 database had it, so
    // reconstruct it here so the v24 DROP COLUMN has something to drop.
    conn.execute_batch(
        "ALTER TABLE agent_runs ADD COLUMN prompt_lessons_json TEXT NOT NULL DEFAULT '[]'",
    )
    .unwrap();
    // v26 adds reasoning_content; a real v21 database predates it, so drop
    // the fresh-schema column so the v25→v26 merge has work to do.
    conn.execute_batch("ALTER TABLE messages DROP COLUMN reasoning_content")
        .unwrap();
    // The v40 merge adds harness_features_json; drop the fresh-schema
    // column so the chain has work to do when advancing from v21.
    conn.execute_batch("ALTER TABLE benchmark_tasks DROP COLUMN harness_features_json")
        .unwrap();
    // Seed a swarm_runs + swarm_children row the way a v21 database would.
    // (The v37 merge adds a session FK, so the parent session row must
    // exist for the post-migration state to be valid.)
    let seed_tx = conn.transaction().unwrap();
    ensure_session_exists(&seed_tx, &"s1".to_string(), &chrono::Utc::now()).unwrap();
    seed_tx.commit().unwrap();
    conn.execute(
        "INSERT INTO swarm_runs (run_id, session_id, goal, status, worker_count, approval_policy, started_at)
         VALUES ('r1', 's1', 'goal', 'completed', 4, 'workspace', '2026-07-19T00:00:00Z')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO swarm_children (run_id, child_session_id, wave_index, child_index, specialist, task, status, integration_state)
         VALUES ('r1', 'c1', 1, 1, 'researcher', 'task', 'completed', 'applied')",
        [],
    )
    .unwrap();
    conn.execute_batch("ALTER TABLE benchmark_runs DROP COLUMN definition_version")
        .unwrap();
    // The v45 merge adds context_window_tokens; drop the fresh-schema
    // column so the chain has work to do.
    conn.execute_batch("ALTER TABLE provider_profiles DROP COLUMN context_window_tokens")
        .unwrap();
    // Pin back to v21 so the 21 -> 22 merge runs.
    conn.execute_batch("ALTER TABLE messages DROP COLUMN reasoning_ms")
        .unwrap();
    conn.execute("DELETE FROM schema_migrations", []).unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![21])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    // The pre-existing child row survived.
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM swarm_children WHERE run_id = 'r1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 1);
    // Both new columns exist and defaulted to NULL.
    let (timeline, approval): (Option<String>, Option<String>) = conn
        .query_row(
            "SELECT tool_timeline_json, pending_approval_json FROM swarm_children WHERE run_id = 'r1'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert!(
        timeline.is_none(),
        "tool_timeline_json should default to NULL"
    );
    assert!(
        approval.is_none(),
        "pending_approval_json should default to NULL"
    );
}

#[test]
fn v23_migration_adds_router_runs_table_and_advances_to_current() {
    // A real v22 database (created before the router_runs table existed)
    // must gain the table and the session index when advanced to current.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    restore_pre_v48_summary_run_id(&conn);
    // Drop the router_runs table + index, simulating a v22 database.
    conn.execute_batch("DROP TABLE IF EXISTS router_runs")
        .unwrap();
    // v24 removes prompt_lessons_json; a real v22 database had it, so
    // reconstruct it here so the v24 DROP COLUMN has something to drop.
    conn.execute_batch(
        "ALTER TABLE agent_runs ADD COLUMN prompt_lessons_json TEXT NOT NULL DEFAULT '[]'",
    )
    .unwrap();
    // v26 adds reasoning_content; a real v22 database predates it, so drop
    // the fresh-schema column so the v25→v26 merge has work to do.
    conn.execute_batch("ALTER TABLE messages DROP COLUMN reasoning_content")
        .unwrap();
    // The v40 merge adds harness_features_json; drop the fresh-schema
    // column so the chain has work to do when advancing from v22.
    conn.execute_batch("ALTER TABLE benchmark_tasks DROP COLUMN harness_features_json")
        .unwrap();
    conn.execute_batch("ALTER TABLE benchmark_runs DROP COLUMN definition_version")
        .unwrap();
    // The v45 merge adds context_window_tokens; drop the fresh-schema
    // column so the chain has work to do.
    conn.execute_batch("ALTER TABLE provider_profiles DROP COLUMN context_window_tokens")
        .unwrap();
    // Pin back to v22 so the 22 -> 23 merge runs.
    conn.execute_batch("ALTER TABLE messages DROP COLUMN reasoning_ms")
        .unwrap();
    conn.execute("DELETE FROM schema_migrations", []).unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![22])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let mut conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    // The table exists and accepts a row. (The v37 merge adds a session
    // FK, so the parent session row must exist first.)
    let seed_tx = conn.transaction().unwrap();
    ensure_session_exists(&seed_tx, &"s1".to_string(), &chrono::Utc::now()).unwrap();
    seed_tx.commit().unwrap();
    conn.execute(
        "INSERT INTO router_runs (run_id, session_id, message_excerpt, status, chosen_agent, chosen_role, strategy, confidence, rationale, created_at)
         VALUES ('rr1', 's1', 'hello', 'completed', 'cloud', 'big', 'prompt', 0.9, 'coding', '2026-07-25T00:00:00Z')",
        [],
    )
    .unwrap();
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM router_runs WHERE session_id = 's1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 1);
}

#[test]
fn v24_migration_drops_self_improvement_tables_and_column() {
    // A real v23 database (created before the self-improvement subsystem
    // was removed) carried the `lessons` + `improvement_proposals` tables
    // and the `agent_runs.prompt_lessons_json` column. Advancing to current
    // must drop all three so the agent has nowhere to write its reflect-loop
    // output — sessions, messages, benchmarks, and the rest of agent_runs
    // are untouched.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    restore_pre_v48_summary_run_id(&conn);
    // Recreate the v23 self-improvement surface the fresh schema no longer
    // carries, plus sample rows so the DROP is exercised against real data.
    conn.execute_batch(
        "CREATE TABLE lessons (id TEXT PRIMARY KEY, created_at TEXT NOT NULL, source TEXT NOT NULL, trigger TEXT NOT NULL, lesson TEXT NOT NULL UNIQUE);
         CREATE TABLE improvement_proposals (proposal_id TEXT PRIMARY KEY, session_id TEXT NOT NULL, kind TEXT NOT NULL, title TEXT NOT NULL, content TEXT NOT NULL, status TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
         ALTER TABLE agent_runs ADD COLUMN prompt_lessons_json TEXT NOT NULL DEFAULT '[]';
         INSERT INTO lessons (id, created_at, source, trigger, lesson) VALUES ('l1', '2026-01-01', 'benchmark', 'failure', 'Prefer SQLite.');",
    )
    .unwrap();
    // v26 adds reasoning_content; a real v23 database predates it, so drop
    // the fresh-schema column so the v25→v26 merge has work to do.
    conn.execute_batch("ALTER TABLE messages DROP COLUMN reasoning_content")
        .unwrap();
    // The v40 merge adds harness_features_json; drop the fresh-schema
    // column so the chain has work to do when advancing from v23.
    conn.execute_batch("ALTER TABLE benchmark_tasks DROP COLUMN harness_features_json")
        .unwrap();
    conn.execute_batch("ALTER TABLE benchmark_runs DROP COLUMN definition_version")
        .unwrap();
    // The v45 merge adds context_window_tokens; drop the fresh-schema
    // column so the chain has work to do.
    conn.execute_batch("ALTER TABLE provider_profiles DROP COLUMN context_window_tokens")
        .unwrap();
    // Pin back to v23 so the 23 -> 24 merge runs.
    conn.execute_batch("ALTER TABLE messages DROP COLUMN reasoning_ms")
        .unwrap();
    conn.execute("DELETE FROM schema_migrations", []).unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![23])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    // Both catalog tables are gone.
    let lessons_present = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='lessons'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap();
    assert_eq!(lessons_present, 0);
    let proposals_present = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='improvement_proposals'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap();
    assert_eq!(proposals_present, 0);
    // The prompt_lessons_json column is gone from agent_runs. PRAGMA
    // table_info returns one row per column; none should match the name.
    let mut stmt = conn.prepare("PRAGMA table_info(agent_runs)").unwrap();
    let column_matches: i64 = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .unwrap()
        .filter(|res| res.as_ref().is_ok_and(|name| name == "prompt_lessons_json"))
        .count() as i64;
    assert_eq!(column_matches, 0);
}

#[test]
fn v25_migration_widens_agent_runs_status_check_and_preserves_rows() {
    // A real v24 database has an agent_runs table whose status CHECK does
    // not admit 'interrupted'. The v24 → v25 merge rebuilds the table (SQLite
    // can't ALTER a CHECK in place) to widen the constraint, and must
    // preserve every existing row. We seed a run row, pin back to v24,
    // advance, and assert the row survived and 'interrupted' is now a legal
    // status (an INSERT with it succeeds, and recovery can write it).
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    restore_pre_v48_summary_run_id(&conn);
    // Seed a session + a completed run row the rebuild must carry over.
    conn.execute_batch(
        "INSERT INTO sessions (id, created_at, updated_at) VALUES ('s1', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
         INSERT INTO agent_runs (run_id, session_id, channel, model, status, started_at, finished_at, thread_id)
         VALUES ('run-1', 's1', 'chat', 'test', 'completed', '2026-01-01T00:00:00Z', '2026-01-01T00:00:01Z', 's1');",
    )
    .unwrap();
    // v26 adds reasoning_content; a real v24 database predates it, so drop
    // the fresh-schema column so the v25→v26 merge has work to do.
    conn.execute_batch("ALTER TABLE messages DROP COLUMN reasoning_content")
        .unwrap();
    // The v40 merge adds harness_features_json; drop the fresh-schema
    // column so the chain has work to do when advancing from v24.
    conn.execute_batch("ALTER TABLE benchmark_tasks DROP COLUMN harness_features_json")
        .unwrap();
    conn.execute_batch("ALTER TABLE benchmark_runs DROP COLUMN definition_version")
        .unwrap();
    // The v45 merge adds context_window_tokens; drop the fresh-schema
    // column so the chain has work to do.
    conn.execute_batch("ALTER TABLE provider_profiles DROP COLUMN context_window_tokens")
        .unwrap();
    // Pin back to v24 so the 24 -> 25 merge runs.
    conn.execute_batch("ALTER TABLE messages DROP COLUMN reasoning_ms")
        .unwrap();
    conn.execute("DELETE FROM schema_migrations", []).unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![24])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    // The pre-existing row survived the rebuild.
    let surviving: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM agent_runs WHERE run_id = 'run-1' AND status = 'completed'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(surviving, 1);
    // The widened CHECK now admits 'interrupted' — a direct insert succeeds.
    conn.execute(
        "INSERT INTO agent_runs (run_id, session_id, channel, model, status, started_at, thread_id)
         VALUES ('run-2', 's1', 'chat', 'test', 'interrupted', '2026-01-01T00:00:02Z', 's1')",
        [],
    )
    .unwrap();
    // The old v24 leftover table is gone.
    let leftover: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='agent_runs_v24'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(leftover, 0);
}

#[test]
fn v26_migration_repairs_agent_run_audit_foreign_keys_and_preserves_rows() {
    // The v24 agent_runs rebuild rewrote child foreign keys to the
    // temporary agent_runs_v24 name. Reproduce the released v24 database
    // path, then verify the v26 -> v27 repair fixes every audit table.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    restore_pre_v48_summary_run_id(&conn);
    conn.execute_batch(
        "INSERT INTO sessions (id, created_at, updated_at) VALUES ('s1', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
         INSERT INTO agent_runs (run_id, session_id, channel, model, status, started_at, thread_id)
         VALUES ('run-1', 's1', 'chat', 'test', 'completed', '2026-01-01T00:00:00Z', 's1');
         INSERT INTO agent_run_steps (run_id, iteration, llm_content, started_at)
         VALUES ('run-1', 1, 'step', '2026-01-01T00:00:00Z');
         INSERT INTO agent_compressed_summaries (summary_id, session_id, run_id, original_message_count, protected_message_count, summary, created_at)
         VALUES ('summary-1', 's1', 'run-1', 1, 0, 'summary', '2026-01-01T00:00:00Z');
         INSERT INTO agent_run_events (event_id, run_id, session_id, name, message, created_at)
         VALUES ('event-1', 'run-1', 's1', 'run_started', 'started', '2026-01-01T00:00:00Z');
         INSERT INTO agent_command_approvals (id, session_id, run_id, tool_call_id, tool_name, command, reason, status, requested_at)
         VALUES ('approval-1', 's1', 'run-1', 'call-1', 'process_exec', 'true', 'test', 'approved', '2026-01-01T00:00:00Z');
         ALTER TABLE messages DROP COLUMN reasoning_content;
         ALTER TABLE benchmark_tasks DROP COLUMN harness_features_json;
         ALTER TABLE benchmark_runs DROP COLUMN definition_version;
         ALTER TABLE provider_profiles DROP COLUMN context_window_tokens;
         ALTER TABLE messages DROP COLUMN reasoning_ms;
         DELETE FROM schema_migrations;
         INSERT INTO schema_migrations (version) VALUES (24);",
    )
    .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    for (table, expected_rows) in [
        ("agent_run_steps", 1),
        ("agent_compressed_summaries", 1),
        ("agent_run_events", 1),
        ("agent_command_approvals", 1),
    ] {
        let count: i64 = conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, expected_rows, "rows lost from {table}");

        // v48 dropped `agent_compressed_summaries.run_id` (dead, always
        // NULL), taking its agent_runs FK with the column; the surviving
        // audit tables still reference the live agent_runs table.
        let expected_fk = match table {
            "agent_compressed_summaries" => "sessions",
            _ => "agent_runs",
        };
        let targets: Vec<String> = conn
            .prepare(&format!("PRAGMA foreign_key_list({table})"))
            .unwrap()
            .query_map([], |row| row.get(2))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(
            targets.iter().any(|target| target == expected_fk),
            "{table} must reference {expected_fk}, got {targets:?}"
        );
    }
    assert!(
        conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE sql LIKE '%agent_runs_v24%'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap()
            == 0
    );
    let violations = conn
        .prepare("PRAGMA foreign_key_check")
        .unwrap()
        .query_map([], |_| Ok(()))
        .unwrap()
        .count();
    assert_eq!(violations, 0, "repaired schema has foreign-key violations");
}

#[test]
fn v37_migration_adds_fk_constraints_and_preserves_rows() {
    // the v37 merge rebuilds swarm_runs, router_runs,
    // and recovery_settings to add the session FK (ON DELETE CASCADE) and
    // make the active recovery profile nullable (ON DELETE SET NULL).
    // Reproduce a v36 database, then verify every row survives and the
    // constraints are live.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    // The fresh schema already has the v39 cache-accounting columns; drop
    // them so the v38 -> v39 merge has real work to do (simulating a
    // pre-v39 database).
    conn.execute_batch(
        "ALTER TABLE agent_runs DROP COLUMN cached_input_tokens;
         ALTER TABLE agent_runs DROP COLUMN cache_write_tokens;
         ALTER TABLE agent_command_approvals DROP COLUMN arguments_json;
         ALTER TABLE benchmark_tasks DROP COLUMN harness_features_json",
    )
    .unwrap();

    conn.execute_batch("ALTER TABLE benchmark_runs DROP COLUMN definition_version")
        .unwrap();
    // The v45 merge adds context_window_tokens; drop the fresh-schema
    // column so the chain has work to do.
    conn.execute_batch("ALTER TABLE provider_profiles DROP COLUMN context_window_tokens")
        .unwrap();
    conn.execute_batch(
        "INSERT INTO sessions (id, created_at, updated_at) VALUES ('s1', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
         INSERT INTO swarm_runs (run_id, session_id, goal, status, worker_count, approval_policy, started_at)
         VALUES ('swarm-1', 's1', 'goal', 'completed', 4, 'workspace', '2026-01-01T00:00:00Z');
         INSERT INTO swarm_children (run_id, child_session_id, wave_index, child_index, specialist, task, status, integration_state)
         VALUES ('swarm-1', 'c1', 1, 1, 'researcher', 'task', 'completed', 'applied');
         INSERT INTO router_runs (run_id, session_id, message_excerpt, status, created_at)
         VALUES ('router-1', 's1', 'hello', 'completed', '2026-01-01T00:00:00Z');
         INSERT INTO recovery_profiles (id, display_name, description, routes_json, built_in)
         VALUES ('profile-1', 'test', 'd', '{}', 0);
         INSERT INTO recovery_settings (id, active_profile_id) VALUES (1, 'profile-1');
         ALTER TABLE messages DROP COLUMN reasoning_ms;
         DELETE FROM schema_migrations;
         INSERT INTO schema_migrations (version) VALUES (36);",
    )
    .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    // Every row survived the rebuild. (recovery_profiles = 3: the seeded
    // 'profile-1' plus the two built-ins re-seeded on initialize; the
    // count only matters as "at least the pre-migration row survived".)
    for (table, expected) in [
        ("swarm_runs", 1),
        ("swarm_children", 1),
        ("router_runs", 1),
        ("recovery_profiles", 3),
        ("recovery_settings", 1),
    ] {
        let count: i64 = conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, expected, "rows lost from {table}");
    }
    // swarm_runs + router_runs reference sessions with ON DELETE CASCADE.
    for (table, action) in [("swarm_runs", "CASCADE"), ("router_runs", "CASCADE")] {
        let fks: Vec<(String, String)> = conn
            .prepare(&format!("PRAGMA foreign_key_list({table})"))
            .unwrap()
            .query_map([], |row| {
                Ok((row.get::<_, String>(2)?, row.get::<_, String>(6)?))
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(
            fks.iter()
                .any(|(target, on_delete)| { target == "sessions" && on_delete == action }),
            "{table} must reference sessions with ON DELETE {action}, got {fks:?}"
        );
    }
    // recovery_settings references recovery_profiles with ON DELETE SET NULL.
    let settings_fks: Vec<(String, String)> = conn
        .prepare("PRAGMA foreign_key_list(recovery_settings)")
        .unwrap()
        .query_map([], |row| {
            Ok((row.get::<_, String>(2)?, row.get::<_, String>(6)?))
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert!(
        settings_fks.iter().any(|(target, on_delete)| {
            target == "recovery_profiles" && on_delete == "SET NULL"
        }),
        "recovery_settings must reference recovery_profiles with ON DELETE SET NULL, got {settings_fks:?}"
    );
    // The active profile column is nullable (required for SET NULL).
    let notnull: i64 = conn
        .prepare("PRAGMA table_info(recovery_settings)")
        .unwrap()
        .query_map([], |row| {
            Ok((row.get::<_, String>(1)?, row.get::<_, i64>(3)?))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
        .into_iter()
        .filter(|(name, _)| name == "active_profile_id")
        .map(|(_, notnull)| notnull)
        .next()
        .unwrap_or(1);
    assert_eq!(notnull, 0, "active_profile_id must be nullable");
    // No leftover temporary tables, no FK violations.
    assert!(
        conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE sql LIKE '%_v36%'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap()
            == 0
    );
    let violations = conn
        .prepare("PRAGMA foreign_key_check")
        .unwrap()
        .query_map([], |_| Ok(()))
        .unwrap()
        .count();
    assert_eq!(violations, 0, "migrated schema has foreign-key violations");
}

#[test]
fn deleting_session_cascades_to_swarm_and_router_runs() {
    // with the v37 ON DELETE CASCADE, deleting a session
    // removes its swarm/router run rows — no orphans.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();
    let now = chrono::Utc::now();
    store.ensure_session(&"s1".to_string(), &now).unwrap();
    store
        .upsert_swarm_run(
            "swarm-1",
            "s1",
            "goal",
            "completed",
            4,
            "workspace",
            &now,
            None,
            None,
            None,
        )
        .unwrap();
    store
        .upsert_router_run(
            "router-1",
            "s1",
            "hello",
            "completed",
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            &now,
            None,
        )
        .unwrap();
    // Delete the session — the runs must cascade away.
    store.delete_session(&"s1".to_string()).unwrap();
    assert!(store.get_swarm_run("swarm-1").unwrap().is_none());
    assert!(store.get_router_run("router-1").unwrap().is_none());
}

#[test]
fn router_decision_search_matches_fields_and_excludes_hidden_sessions() {
    // The recall read path (#763/#765 transparency follow-up): a keyword
    // match on rationale, excerpt, agent, or strategy returns the labeled
    // decision hit — and hidden sessions stay out (the #757 rule applied
    // to the router side).
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    let now = chrono::Utc::now();
    for session_id in ["s1", "s-hidden"] {
        store.ensure_session(&session_id.to_string(), &now).unwrap();
    }
    // Mark s-hidden as benchmark bookkeeping (the generated hidden column).
    let mut hidden_metadata = SessionMetadata::new();
    hidden_metadata
        .metadata
        .insert("oxagent.hidden".to_string(), serde_json::json!(true));
    store
        .upsert_session_metadata(&"s-hidden".to_string(), &hidden_metadata)
        .unwrap();
    // Give s1 a title — the search projection rides it (the gateway DTO's
    // shape), so the hit must carry it.
    let mut titled_metadata = SessionMetadata::new();
    titled_metadata.title = Some("Parser tuning thread".to_string());
    store
        .upsert_session_metadata(&"s1".to_string(), &titled_metadata)
        .unwrap();
    store
        .upsert_router_run(
            "r-1",
            "s1",
            "make the parser faster",
            "completed",
            Some("big-1"),
            Some("big"),
            Some("prompt"),
            Some(0.87),
            Some("coding-heavy failure, needs the big brain"),
            None,
            None,
            &now,
            None,
        )
        .unwrap();
    store
        .upsert_router_run(
            "r-2",
            "s1",
            "sort the list",
            "completed",
            Some("small-2"),
            Some("small"),
            Some("deterministic"),
            Some(0.0),
            None,
            None,
            None,
            &now,
            None,
        )
        .unwrap();
    store
        .upsert_router_run(
            "r-hidden",
            "s-hidden",
            "the hidden parser task",
            "completed",
            Some("big-1"),
            Some("big"),
            Some("prompt"),
            Some(0.9),
            Some("really needs the parser"),
            None,
            None,
            &now,
            None,
        )
        .unwrap();

    // Rationale match.
    let hits = store.search_router_decisions("big brain", 5).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].run_id, "r-1");
    assert_eq!(hits[0].chosen_agent.as_deref(), Some("big-1"));
    // The owning session's title rides the hit (the search-DTO shape).
    assert_eq!(hits[0].title.as_deref(), Some("Parser tuning thread"));
    // Excerpt match, newest-first ordering.
    let hits = store.search_router_decisions("parser", 5).unwrap();
    assert_eq!(hits.len(), 1, "the hidden session's parser hit stays out");
    assert_eq!(hits[0].run_id, "r-1");
    assert_eq!(hits[0].message_excerpt, "make the parser faster");
    // Agent match + limit.
    let hits = store.search_router_decisions("small-2", 1).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].strategy.as_deref(), Some("deterministic"));
    // No match.
    assert!(store
        .search_router_decisions("nothing-matches", 5)
        .unwrap()
        .is_empty());
}

#[test]
fn swarm_child_integration_state_updates_flip_the_read_projection() {
    // R24: apply/discard flip the receipt's integration_state
    // but the swarm_children row — the read projection behind the run
    // snapshot and the desktop wave grid — kept reading pending_review
    // forever. The targeted update must change exactly that column for
    // exactly that child, leaving siblings untouched.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();
    let now = chrono::Utc::now();
    store.ensure_session(&"s1".to_string(), &now).unwrap();
    store
        .upsert_swarm_run(
            "swarm-1",
            "s1",
            "goal",
            "completed",
            4,
            "workspace",
            &now,
            None,
            None,
            None,
        )
        .unwrap();
    for (child_index, session) in [(1usize, "c1"), (2, "c2")] {
        store
            .upsert_swarm_child(
                "swarm-1",
                session,
                1,
                child_index,
                "grug",
                "task",
                "completed",
                None,
                None,
                "pending_review",
                None,
            )
            .unwrap();
    }

    store
        .update_swarm_child_integration_state("swarm-1", 1, "applied")
        .unwrap();

    let children = store.list_swarm_children("swarm-1").unwrap();
    assert_eq!(children[0].integration_state, "applied");
    assert_eq!(
        children[1].integration_state, "pending_review",
        "a sibling child must be untouched"
    );
    // The other columns keep their values — the update is targeted.
    assert_eq!(children[0].status, "completed");
    assert_eq!(children[0].specialist, "grug");
}

#[test]
fn router_run_round_trip_through_memory_api() {
    // The Memory wrapper + named SQL blocks round-trip a run row: upsert,
    // targeted status update, get, list.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    // The session FK (v37) requires a parent session row.
    store
        .ensure_session(&"s1".to_string(), &chrono::Utc::now())
        .unwrap();

    let now = chrono::Utc::now();
    store
        .upsert_router_run(
            "rr1",
            "s1",
            "implement the feature",
            "running",
            Some("cloud"),
            Some("big"),
            Some("prompt"),
            Some(0.9),
            Some("coding task"),
            Some(15),
            Some(120),
            &now,
            None,
        )
        .unwrap();
    // Targeted status update preserves the launch fields.
    store
        .update_router_run_status("rr1", "completed", Some(&now), Some(200), Some(800), None)
        .unwrap();

    let row = store.get_router_run("rr1").unwrap().expect("row present");
    assert_eq!(row.status, "completed");
    assert_eq!(row.chosen_agent.as_deref(), Some("cloud"));
    assert_eq!(row.strategy.as_deref(), Some("prompt"));
    assert_eq!(row.confidence, Some(0.9));
    assert_eq!(row.run_tokens, Some(200));
    // The launch fields survived the targeted UPDATE.
    assert_eq!(row.message_excerpt, "implement the feature");

    let listed = store.list_router_runs_for_session("s1", 10).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].run_id, "rr1");

    let active = store.list_active_router_runs().unwrap();
    assert!(active.is_empty(), "completed runs are not active");
}

#[test]
fn initialize_refuses_database_from_a_newer_version() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    conn.execute_batch("ALTER TABLE messages DROP COLUMN reasoning_ms")
        .unwrap();
    conn.execute("DELETE FROM schema_migrations", []).unwrap();
    conn.execute(
        &sql("insert_schema_migration", &[]),
        params![SQLITE_SCHEMA_VERSION + 1],
    )
    .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    let error = store.initialize().unwrap_err().to_string();
    assert!(error.contains("newer OxAgent version"));
}

#[test]
fn initialize_is_a_noop_when_already_at_current_version() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();
    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    drop(conn);
    // A second initialize() on the same, current database is a no-op.
    store.initialize().unwrap();
    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
}

#[test]
fn relational_tables_populate_from_session_writes() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&db_path).unwrap();
    store.initialize().unwrap();

    let session_id = "session-a".to_string();
    let mut metadata = SessionMetadata::new();
    metadata.title = Some("Test session".to_string());
    metadata.channel = Some("desktop".to_string());
    metadata
        .metadata
        .insert("project".to_string(), serde_json::json!("oxagent"));
    store
        .upsert_session_metadata(&session_id, &metadata)
        .unwrap();
    store
        .append_message(&session_id, &Message::user("Need a better memory store"))
        .unwrap();
    store
        .append_message(&session_id, &Message::assistant("SQLite is the next step"))
        .unwrap();

    let work_state = {
        let mut work = SessionWorkState {
            goal: Some("Migrate memory".to_string()),
            ..SessionWorkState::default()
        };
        work.checklist.push(ChecklistItem::pending(
            "Design schema",
            Some("Map current structs to SQL"),
        ));
        work.inbox
            .push(InboxItem::pending("Review migration plan", Some("user")));
        work.guidance.push(SessionGuidance::new(
            "Storage",
            "Prefer normalized tables plus JSON escape hatches.",
            vec!["db".to_string()],
        ));
        work.worker.status = WorkerStatus::Planning;
        work.worker.auto_run = true;
        work
    };
    store
        .set_work_state(&session_id, &metadata, &work_state)
        .unwrap();

    let conn = Connection::open(&db_path).unwrap();
    let session_count: i64 = conn
        .query_row(
            &sql("test_count_table", &[("table", "sessions")]),
            [],
            |row| row.get(0),
        )
        .unwrap();
    let message_count: i64 = conn
        .query_row(
            &sql("test_count_table", &[("table", "messages")]),
            [],
            |row| row.get(0),
        )
        .unwrap();
    let checklist_count: i64 = conn
        .query_row(
            &sql("test_count_table", &[("table", "checklist_items")]),
            [],
            |row| row.get(0),
        )
        .unwrap();
    let inbox_count: i64 = conn
        .query_row(
            &sql("test_count_table", &[("table", "inbox_items")]),
            [],
            |row| row.get(0),
        )
        .unwrap();
    let guidance_count: i64 = conn
        .query_row(
            &sql("test_count_table", &[("table", "session_guidance")]),
            [],
            |row| row.get(0),
        )
        .unwrap();
    let worker_status: String = conn
        .query_row(&sql("test_worker_status", &[]), [], |row| row.get(0))
        .unwrap();

    assert_eq!(session_count, 1);
    assert_eq!(message_count, 2);
    assert_eq!(checklist_count, 1);
    assert_eq!(inbox_count, 1);
    assert_eq!(guidance_count, 1);
    assert_eq!(worker_status, "planning");
}

#[test]
fn agent_loop_audit_records_roundtrip() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&db_path).unwrap();
    store.initialize().unwrap();

    let session_id = "audit-session".to_string();
    store
        .upsert_session_metadata(&session_id, &SessionMetadata::new())
        .unwrap();

    let now = chrono::Utc::now();
    let run = AgentRunRecord {
        final_message_id: None,
        harness_snapshot_id: None,
        thinking_style: None,
        reasoning_effort: None,
        run_id: "run-1".to_string(),
        session_id: session_id.clone(),
        channel: "cli".to_string(),
        user_id: None,
        model: "test-model".to_string(),
        thread_id: session_id.clone(),
        route_mode: Some("manual".to_string()),
        requested_agent: Some("local".to_string()),
        selected_agent: Some("local".to_string()),
        status: "completed".to_string(),
        started_at: now,
        finished_at: Some(now),
        final_response: Some("done".to_string()),
        final_reasoning: None,
        error: None,
        total_tool_calls: 1,
        steps: vec![AgentRunStepRecord {
            iteration: 0,
            llm_content: "checking".to_string(),
            llm_reasoning: None,
            finish_reason: Some("tool_calls".to_string()),
            tool_calls: vec![ToolCall {
                id: "call-1".to_string(),
                name: "workspace_read".to_string(),
                arguments: serde_json::json!({"path":"README.md"}),
            }],
            tool_results: vec![ToolResult {
                tool_name: "workspace_read".to_string(),
                output: "contents".to_string(),
                error: None,
                data: None,
            }],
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
        }],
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
    store.record_agent_run(&run).unwrap();

    let runs = store.list_agent_runs(&session_id, 10, true).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].route_mode.as_deref(), Some("manual"));
    assert_eq!(runs[0].selected_agent.as_deref(), Some("local"));
    assert_eq!(runs[0].steps.len(), 1);
    assert_eq!(runs[0].steps[0].tool_calls[0].name, "workspace_read");
}

/// One minimal terminal/active run row for the recently-finished query.
fn recently_finished_row(
    run_id: &str,
    session_id: &str,
    status: &str,
    started_at: chrono::DateTime<chrono::Utc>,
    finished_at: Option<chrono::DateTime<chrono::Utc>>,
) -> AgentRunRecord {
    AgentRunRecord {
        final_message_id: None,
        harness_snapshot_id: None,
        thinking_style: None,
        reasoning_effort: None,
        run_id: run_id.to_string(),
        session_id: session_id.to_string(),
        channel: "chat".to_string(),
        user_id: None,
        model: "test-model".to_string(),
        thread_id: session_id.to_string(),
        route_mode: None,
        requested_agent: None,
        selected_agent: None,
        status: status.to_string(),
        started_at,
        finished_at,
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

/// The recently-finished read: terminal rows only (a running row has no
/// finish stamp), bounded by the finish cutoff, newest finish first — the
/// Command Center "Recently ended" tail's contract.
#[test]
fn list_recently_finished_agent_runs_orders_and_filters() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&db_path).unwrap();
    store.initialize().unwrap();

    let session_id = "recently-finished-session".to_string();
    store
        .upsert_session_metadata(&session_id, &SessionMetadata::new())
        .unwrap();

    let now = chrono::Utc::now();
    store
        .record_agent_run(&recently_finished_row(
            "run-old",
            &session_id,
            "completed",
            now - chrono::Duration::hours(2),
            Some(now - chrono::Duration::hours(2)),
        ))
        .unwrap();
    store
        .record_agent_run(&recently_finished_row(
            "run-failed",
            &session_id,
            "failed",
            now - chrono::Duration::minutes(5),
            Some(now - chrono::Duration::minutes(1)),
        ))
        .unwrap();
    store
        .record_agent_run(&recently_finished_row(
            "run-done",
            &session_id,
            "completed",
            now - chrono::Duration::minutes(9),
            Some(now - chrono::Duration::minutes(4)),
        ))
        .unwrap();
    store
        .record_agent_run(&recently_finished_row(
            "run-live",
            &session_id,
            "running",
            now - chrono::Duration::minutes(1),
            None,
        ))
        .unwrap();

    let runs = store
        .list_recently_finished_agent_runs(now - chrono::Duration::minutes(30), 10)
        .unwrap();
    let ids: Vec<&str> = runs.iter().map(|run| run.run_id.as_str()).collect();
    assert_eq!(ids, ["run-failed", "run-done"]);
    assert_eq!(runs[0].status, "failed");

    // The limit binds after the order: the newest finish wins the cap.
    let runs = store
        .list_recently_finished_agent_runs(now - chrono::Duration::minutes(30), 1)
        .unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].run_id, "run-failed");
}

/// The consult read-projection query: only `channel = 'consult'` runs on
/// child sessions whose `parent_session_id` matches, newest first. A chat
/// run on a consult child and a consult run under a different parent must
/// both be excluded.
#[test]
fn list_consult_runs_filters_parent_and_channel_newest_first() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&db_path).unwrap();
    store.initialize().unwrap();
    let now = chrono::Utc::now();

    let parent = "parent-session".to_string();
    let child_a = "consult-child-a".to_string();
    let child_b = "consult-child-b".to_string();
    let other = "unrelated-consult-child".to_string();
    for (id, parent_id, channel) in [
        (parent.as_str(), None, None),
        (child_a.as_str(), Some(parent.as_str()), Some("consult")),
        (child_b.as_str(), Some(parent.as_str()), Some("consult")),
        (other.as_str(), Some("unrelated-parent"), Some("consult")),
    ] {
        let mut meta = SessionMetadata::new();
        meta.channel = channel.map(str::to_string);
        meta.parent_session_id = parent_id.map(str::to_string);
        store
            .upsert_session_metadata(&id.to_string(), &meta)
            .unwrap();
    }

    let consult_run =
        |run_id: &str, session_id: &str, started_at: Timestamp, answer: &str| AgentRunRecord {
            final_message_id: None,
            harness_snapshot_id: None,
            thinking_style: None,
            reasoning_effort: None,
            run_id: run_id.to_string(),
            session_id: session_id.to_string(),
            channel: "consult".to_string(),
            user_id: None,
            model: "big-brain".to_string(),
            thread_id: session_id.to_string(),
            route_mode: None,
            requested_agent: Some("big-brain".to_string()),
            selected_agent: Some("big-brain".to_string()),
            status: "completed".to_string(),
            started_at,
            finished_at: Some(started_at),
            final_response: Some(answer.to_string()),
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
    store
        .record_agent_run(&consult_run("run-a", &child_a, now, "answer a"))
        .unwrap();
    // A non-consult run on a consult child must be excluded.
    let mut chat_run = consult_run("run-a-chat", &child_a, now, "chat answer");
    chat_run.channel = "chat".to_string();
    store.record_agent_run(&chat_run).unwrap();
    store
        .record_agent_run(&consult_run(
            "run-b",
            &child_b,
            now + chrono::Duration::seconds(1),
            "answer b",
        ))
        .unwrap();
    // A consult run under a different parent must be excluded.
    store
        .record_agent_run(&consult_run("run-other", &other, now, "other answer"))
        .unwrap();

    let runs = store.list_consult_runs(&parent, 10).unwrap();
    assert_eq!(runs.len(), 2, "only the parent's consult children");
    assert_eq!(runs[0].run_id, "run-b", "newest first");
    assert_eq!(runs[1].run_id, "run-a");
    assert_eq!(runs[0].final_response.as_deref(), Some("answer b"));
    assert_eq!(runs[0].channel, "consult");
}

#[test]
fn agent_run_audit_creates_missing_session_before_child_records() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&db_path).unwrap();
    store.initialize().unwrap();
    let now = chrono::Utc::now();
    let session_id = "coding-run-synthetic".to_string();
    let run = AgentRunRecord {
        final_message_id: None,
        harness_snapshot_id: None,
        thinking_style: None,
        reasoning_effort: None,
        run_id: "run-synthetic".to_string(),
        session_id: session_id.clone(),
        channel: "executor".to_string(),
        user_id: None,
        model: "test-model".to_string(),
        thread_id: session_id.clone(),
        route_mode: Some("auto".to_string()),
        requested_agent: Some("auto".to_string()),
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
    };

    store.record_agent_run(&run).unwrap();
    store
        .record_agent_run_event(&AgentRunEventRecord {
            event_id: "event-1".to_string(),
            run_id: run.run_id,
            session_id: session_id.clone(),
            name: "oxloop.started".to_string(),
            iteration: None,
            message: "OxLoop run started".to_string(),
            payload: serde_json::json!({}),
            created_at: now,
        })
        .unwrap();

    let runs = store.list_agent_runs(&session_id, 10, true).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].events.len(), 1);
    assert_eq!(runs[0].events[0].name, "oxloop.started");
}

/// The connection pool must serve concurrent writers without `SQLITE_BUSY`
/// errors, and the shared pool must persist every event across threads.
#[test]
fn pool_serves_concurrent_writes_without_busy_errors() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("memory.db");
    let store = Arc::new(SqliteMemoryStore::new(&db_path).unwrap());
    store.initialize().unwrap();
    let session_id = "concurrent-session".to_string();
    let run_id = "concurrent-run".to_string();
    let now = chrono::Utc::now();

    // Seed the parent run and session on the main thread.
    store
        .record_agent_run(&AgentRunRecord {
            final_message_id: None,
            harness_snapshot_id: None,
            thinking_style: None,
            reasoning_effort: None,
            run_id: run_id.clone(),
            session_id: session_id.clone(),
            channel: "executor".to_string(),
            user_id: None,
            model: "test-model".to_string(),
            thread_id: session_id.clone(),
            route_mode: Some("auto".to_string()),
            requested_agent: Some("auto".to_string()),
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
        .unwrap();

    // Spawn several threads that each record a batch of events through the
    // shared pool. With the per-call `busy_timeout`, none should error.
    const THREADS: usize = 4;
    const EVENTS_PER_THREAD: usize = 25;
    let mut handles = Vec::new();
    for thread_index in 0..THREADS {
        let store = Arc::clone(&store);
        let session_id = session_id.clone();
        let run_id = run_id.clone();
        handles.push(std::thread::spawn(move || {
            for i in 0..EVENTS_PER_THREAD {
                store
                    .record_agent_run_event(&AgentRunEventRecord {
                        event_id: format!("evt-{thread_index}-{i}"),
                        run_id: run_id.clone(),
                        session_id: session_id.clone(),
                        name: "oxloop.event".to_string(),
                        iteration: Some(i),
                        message: format!("thread {thread_index} event {i}"),
                        payload: serde_json::json!({}),
                        created_at: chrono::Utc::now(),
                    })
                    .expect("concurrent event insert should not return SQLITE_BUSY");
            }
        }));
    }
    for handle in handles {
        handle.join().unwrap();
    }

    // Every event must be visible via a single pooled read.
    let run = store.get_agent_run(&run_id).unwrap().unwrap();
    assert_eq!(run.events.len(), THREADS * EVENTS_PER_THREAD);
}

#[test]
fn benchmark_definitions_runs_and_scorecards_roundtrip() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&db_path).unwrap();
    store.initialize().unwrap();
    let now = chrono::Utc::now();
    let benchmark = BenchmarkDefinition {
        benchmark_id: "oxmark-14".to_string(),
        name: "Agent Core 10".to_string(),
        description: Some("default benchmark".to_string()),
        version: 1,
        cell_concurrency: None,
        created_at: now,
        updated_at: now,
        tasks: vec![BenchmarkTask {
            additional_write_roots: Vec::new(),
            turn_text_char_cap: None,
            render_check: None,
            task_id: "oxmark-14:exact_response".to_string(),
            benchmark_id: "oxmark-14".to_string(),
            ordinal: 1,
            name: "exact_response".to_string(),
            description: None,
            prompt: "Reply exactly ACK".to_string(),
            fixture_kind: "inline".to_string(),
            fixture_ref: None,
            allowed_tools: Vec::new(),
            verification_commands: Vec::new(),
            scoring_rules: serde_json::json!({"expected_contains": "ACK"}),
            max_iterations: Some(2),
            timeout_seconds: Some(60),
            protected_paths: vec![".git".to_string()],
            allowed_skills: vec!["benchmark-audit".to_string()],
            command_policy: CommandPolicy(vec![shared::command_policy::CommandRule::new(
                "cargo",
                ["test"],
                shared::command_policy::CommandWorkspaceAccess::ReadWrite,
                300,
            )]),
            network_policy: NetworkPolicy { enabled: false },
            attachments: Vec::new(),
            allow_tools_on_image_turns: false,
            harness_features: Vec::new(),
            created_at: now,
            updated_at: now,
        }],
    };
    store.upsert_benchmark(&benchmark).unwrap();
    let loaded = store.get_benchmark("oxmark-14").unwrap().unwrap();
    assert_eq!(loaded.tasks.len(), 1);
    assert!(loaded.tasks[0].allowed_tools.is_empty());
    assert_eq!(loaded.tasks[0].allowed_skills, ["benchmark-audit"]);
    assert_eq!(loaded.tasks[0].command_policy.0[0].executable, "cargo");
    assert_eq!(loaded.tasks[0].command_policy.0[0].args_prefix, ["test"]);
    assert!(!loaded.tasks[0].network_policy.enabled);

    let run = BenchmarkRun {
        run_id: "bench-run-1".to_string(),
        benchmark_id: "oxmark-14".to_string(),
        status: "complete".to_string(),
        target_agents: vec!["auto".to_string()],
        started_at: now,
        finished_at: Some(now),
        score: 1.0,
        passed: 1,
        failed: 0,
        metadata: serde_json::json!({}),
        created_at: now,
        updated_at: now,
        label: Some("release-candidate".to_string()),
        definition_version: None,
        task_runs: vec![BenchmarkTaskRun {
            cached_input_tokens: 4_000,
            cache_write_tokens: 1_000,
            cache_miss_tokens: 6_000,
            cache_breakdown_calls: 3,
            estimated_cost_usd: Some(0.125),
            pricing_revision: Some("p1:3.0:0.3:15.0".to_string()),

            task_run_id: "bench-run-1:auto:exact_response".to_string(),
            run_id: "bench-run-1".to_string(),
            task_id: "oxmark-14:exact_response".to_string(),
            target_agent: "auto".to_string(),
            requested_agent: Some("auto".to_string()),
            selected_agent: Some("local".to_string()),
            model: Some("qwen".to_string()),
            provider_type: Some("local".to_string()),
            receipt_id: None,
            status: "passed".to_string(),
            score: 1.0,
            passed: true,
            duration_ms: Some(10),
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
            scoring_details: serde_json::json!({"allowed_tools": []}),
            review_state: Some("pending".to_string()),
            review_note: None,
            reviewed_at: None,
            created_at: now,
            updated_at: now,
        }],
    };
    store.upsert_benchmark_run(&run).unwrap();
    let loaded_run = store.get_benchmark_run("bench-run-1").unwrap().unwrap();
    assert_eq!(loaded_run.task_runs.len(), 1);
    assert_eq!(
        loaded_run.task_runs[0].selected_agent.as_deref(),
        Some("local")
    );
    // The efficiency columns round-trip: cache quad with its coverage
    // denominator, frozen cost, and pricing provenance survive upsert → read.
    let cell = &loaded_run.task_runs[0];
    assert_eq!(cell.cached_input_tokens, 4_000);
    // The human-review verdict round-trips: a pending cell stays pending (it is
    // excluded from the run's pass-rate, so losing it would silently score the
    // cell), and an operator's verdict overwrites it in one statement.
    assert_eq!(cell.review_state.as_deref(), Some("pending"));
    assert_eq!(cell.review_note, None);
    let stamped = (now).to_rfc3339();
    let updated = store
        .record_benchmark_task_review(
            "bench-run-1",
            &cell.task_run_id,
            "pass",
            Some("reads as a pagoda"),
            &stamped,
            "passed",
            1.0,
            true,
            None,
        )
        .unwrap();
    assert_eq!(updated, 1, "the verdict updates exactly one cell");
    let reloaded = store
        .get_benchmark_run("bench-run-1")
        .unwrap()
        .expect("run survives the review");
    let reviewed = &reloaded.task_runs[0];
    assert_eq!(reviewed.review_state.as_deref(), Some("pass"));
    assert_eq!(reviewed.review_note.as_deref(), Some("reads as a pagoda"));
    assert_eq!(reviewed.reviewed_at.as_deref(), Some(stamped.as_str()));
    assert!(reviewed.passed);
    assert_eq!(reviewed.status, "passed");
    assert_eq!(cell.cache_write_tokens, 1_000);
    assert_eq!(cell.cache_miss_tokens, 6_000);
    assert_eq!(cell.cache_breakdown_calls, 3);
    assert_eq!(cell.estimated_cost_usd, Some(0.125));
    assert_eq!(cell.pricing_revision.as_deref(), Some("p1:3.0:0.3:15.0"));
    // The label round-trips; an unlabeled run reads back as None.
    assert_eq!(loaded_run.label.as_deref(), Some("release-candidate"));
    store
        .upsert_benchmark_run(&BenchmarkRun {
            label: None,
            definition_version: None,
            ..loaded_run
        })
        .unwrap();
    assert_eq!(
        store
            .get_benchmark_run("bench-run-1")
            .unwrap()
            .unwrap()
            .label,
        None
    );

    let scorecard = BenchmarkScorecard {
        scorecard_id: "scorecard:bench-run-1:markdown".to_string(),
        run_id: "bench-run-1".to_string(),
        format: "markdown".to_string(),
        content: "# Scorecard".to_string(),
        summary_json: serde_json::json!({"score": 1.0}),
        created_at: now,
        updated_at: now,
    };
    store.upsert_benchmark_scorecard(&scorecard).unwrap();
    assert_eq!(
        store
            .get_benchmark_scorecard("bench-run-1", "markdown")
            .unwrap()
            .unwrap()
            .content,
        "# Scorecard"
    );
}

#[test]
fn definition_version_roundtrips_through_the_store() {
    // Schema v42 column: the version stamp a run executed survives
    // upsert → read (the rerun fidelity contract), and runs without one
    // read back as None.
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    let now = chrono::Utc::now();
    store
        .upsert_benchmark(&test_benchmark_definition("oxmark-14", now))
        .unwrap();
    store
        .upsert_benchmark_run(&BenchmarkRun {
            run_id: "run-versioned".to_string(),
            benchmark_id: "oxmark-14".to_string(),
            status: "queued".to_string(),
            target_agents: vec!["auto".to_string()],
            started_at: now,
            finished_at: None,
            score: 0.0,
            passed: 0,
            failed: 0,
            metadata: serde_json::json!({}),
            created_at: now,
            updated_at: now,
            label: None,
            definition_version: Some(7),
            task_runs: Vec::new(),
        })
        .unwrap();
    let loaded = store.get_benchmark_run("run-versioned").unwrap().unwrap();
    assert_eq!(loaded.definition_version, Some(7));
    // A legacy run (no stamp) reads back as None, not 0.
    store
        .upsert_benchmark_run(&BenchmarkRun {
            run_id: "run-legacy".to_string(),
            benchmark_id: "oxmark-14".to_string(),
            status: "queued".to_string(),
            target_agents: vec!["auto".to_string()],
            // The unique index is (benchmark_id, started_at,
            // target_agents_json) — stagger the timestamp.
            started_at: now + chrono::Duration::seconds(1),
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
        })
        .unwrap();
    assert_eq!(
        store
            .get_benchmark_run("run-legacy")
            .unwrap()
            .unwrap()
            .definition_version,
        None
    );
}

#[test]
fn harness_features_roundtrip_through_the_store() {
    // Schema v41 column: a harness-ability task keeps its opt-in across
    // upsert → read, and tasks without one default to empty.
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    let now = chrono::Utc::now();
    let mut benchmark = BenchmarkDefinition {
        benchmark_id: "harness-bench".to_string(),
        name: "Harness".to_string(),
        description: None,
        version: 1,
        cell_concurrency: None,
        created_at: now,
        updated_at: now,
        tasks: vec![BenchmarkTask {
            additional_write_roots: Vec::new(),
            turn_text_char_cap: None,
            render_check: None,
            task_id: "harness-bench:swarm".to_string(),
            benchmark_id: "harness-bench".to_string(),
            ordinal: 1,
            name: "swarm".to_string(),
            description: None,
            prompt: "Delegate".to_string(),
            fixture_kind: "inline".to_string(),
            fixture_ref: None,
            allowed_tools: vec!["swarm_spawn".to_string(), "swarm_apply".to_string()],
            verification_commands: Vec::new(),
            scoring_rules: serde_json::json!({"expected_tools": ["swarm_spawn"]}),
            max_iterations: Some(10),
            timeout_seconds: Some(300),
            protected_paths: vec![".git".to_string()],
            allowed_skills: Vec::new(),
            command_policy: CommandPolicy::default(),
            network_policy: NetworkPolicy { enabled: false },
            attachments: Vec::new(),
            allow_tools_on_image_turns: false,
            harness_features: vec!["swarm".to_string()],
            created_at: now,
            updated_at: now,
        }],
    };
    store.upsert_benchmark(&benchmark).unwrap();
    let loaded = store.get_benchmark("harness-bench").unwrap().unwrap();
    assert_eq!(
        loaded.tasks[0].harness_features,
        ["swarm"],
        "harness_features must survive the upsert→read round-trip"
    );
    assert_eq!(
        loaded.tasks[0].scoring_rules.get("expected_tools").unwrap(),
        &serde_json::json!(["swarm_spawn"])
    );
    // A task without the column value defaults to empty (no opt-in).
    benchmark.tasks[0].harness_features = Vec::new();
    benchmark.tasks[0].task_id = "harness-bench:plain".to_string();
    benchmark.tasks[0].name = "plain".to_string();
    store.upsert_benchmark(&benchmark).unwrap();
    let loaded = store.get_benchmark("harness-bench").unwrap().unwrap();
    assert!(loaded.tasks[0].harness_features.is_empty());
}

#[test]
fn list_benchmark_runs_paginates_deterministically_across_tied_updated_at() {
    // OFFSET pagination over `ORDER BY updated_at DESC` is only stable with
    // a tiebreaker. Seed several runs sharing one updated_at and assert the
    // run_id tiebreak yields non-overlapping, deterministic pages.
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    let now = chrono::Utc::now();
    // Seed the parent benchmark so the benchmark_id FK is satisfied.
    store
        .upsert_benchmark(&BenchmarkDefinition {
            benchmark_id: "b".to_string(),
            name: "B".to_string(),
            description: None,
            version: 1,
            cell_concurrency: None,
            created_at: now,
            updated_at: now,
            tasks: Vec::new(),
        })
        .unwrap();
    // Distinct updated_at beats tiebreak ordering; identical updated_at
    // exercises the run_id tiebreaker. Each run needs a distinct started_at
    // (the natural-key uniqueness constraint) but shares updated_at so the
    // tiebreak path is exercised. Insert in reverse-id order so a missing
    // or weak tiebreak would surface as drift.
    for (i, run_id) in ["run-c", "run-a", "run-b", "run-d"].iter().enumerate() {
        let started_at = now + chrono::Duration::seconds(i as i64);
        let run = BenchmarkRun {
            run_id: run_id.to_string(),
            benchmark_id: "b".to_string(),
            status: "complete".to_string(),
            target_agents: vec!["auto".to_string()],
            started_at,
            finished_at: Some(now),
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
        store.upsert_benchmark_run(&run).unwrap();
    }

    let all = store
        .list_benchmark_runs(&BenchmarkRunQuery {
            benchmark_id: None,
            target_agent: None,
            status: None,
            limit: 100,
            offset: 0,
        })
        .unwrap();
    // Tied updated_at -> tiebreak orders by run_id ascending (DESC updated_at
    // with ASC run_id within the tie). run-a < run-b < run-c < run-d.
    let ids: Vec<&str> = all.iter().map(|r| r.run_id.as_str()).collect();
    assert_eq!(ids, vec!["run-a", "run-b", "run-c", "run-d"]);

    // Page 1 (limit 2, offset 0) and page 2 (limit 2, offset 2) must be
    // deterministic and non-overlapping.
    let page1 = store
        .list_benchmark_runs(&BenchmarkRunQuery {
            benchmark_id: None,
            target_agent: None,
            status: None,
            limit: 2,
            offset: 0,
        })
        .unwrap();
    let page2 = store
        .list_benchmark_runs(&BenchmarkRunQuery {
            benchmark_id: None,
            target_agent: None,
            status: None,
            limit: 2,
            offset: 2,
        })
        .unwrap();
    let page1_ids: Vec<&str> = page1.iter().map(|r| r.run_id.as_str()).collect();
    let page2_ids: Vec<&str> = page2.iter().map(|r| r.run_id.as_str()).collect();
    assert_eq!(page1_ids, vec!["run-a", "run-b"]);
    assert_eq!(page2_ids, vec!["run-c", "run-d"]);
}

#[test]
fn usage_benchmark_recent_runs_names_each_run_and_sums_its_cells() {
    // The benchmark spend surface's way onward: one row per terminal run —
    // the operator's label (else None → the client falls back to the id),
    // the suite's NAME, the cells summed, the tokens summed, and the cost
    // summed from the cells' estimates (None when nothing resolved a price).
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&db_path).unwrap();
    store.initialize().unwrap();
    let now = chrono::Utc::now();
    store
        .upsert_benchmark(&BenchmarkDefinition {
            benchmark_id: "spend-b".to_string(),
            name: "Named Suite".to_string(),
            description: None,
            version: 1,
            cell_concurrency: None,
            created_at: now,
            updated_at: now,
            tasks: vec![
                BenchmarkTask {
                    additional_write_roots: Vec::new(),
                    turn_text_char_cap: None,
                    render_check: None,
                    task_id: "spend-b:task-0".to_string(),
                    benchmark_id: "spend-b".to_string(),
                    ordinal: 1,
                    name: "task-0".to_string(),
                    description: None,
                    prompt: "Say READY.".to_string(),
                    fixture_kind: "inline".to_string(),
                    fixture_ref: None,
                    allowed_tools: Vec::new(),
                    allow_tools_on_image_turns: false,
                    attachments: Vec::new(),
                    allowed_skills: Vec::new(),
                    verification_commands: Vec::new(),
                    scoring_rules: serde_json::json!({"expected_contains": "READY"}),
                    max_iterations: Some(2),
                    timeout_seconds: Some(60),
                    protected_paths: Vec::new(),
                    command_policy: CommandPolicy(Vec::new()),
                    network_policy: Default::default(),
                    harness_features: Vec::new(),
                    created_at: now,
                    updated_at: now,
                },
                BenchmarkTask {
                    additional_write_roots: Vec::new(),
                    turn_text_char_cap: None,
                    render_check: None,
                    task_id: "spend-b:task-1".to_string(),
                    benchmark_id: "spend-b".to_string(),
                    ordinal: 2,
                    name: "task-1".to_string(),
                    description: None,
                    prompt: "Say READY.".to_string(),
                    fixture_kind: "inline".to_string(),
                    fixture_ref: None,
                    allowed_tools: Vec::new(),
                    allow_tools_on_image_turns: false,
                    attachments: Vec::new(),
                    allowed_skills: Vec::new(),
                    verification_commands: Vec::new(),
                    scoring_rules: serde_json::json!({"expected_contains": "READY"}),
                    max_iterations: Some(2),
                    timeout_seconds: Some(60),
                    protected_paths: Vec::new(),
                    command_policy: CommandPolicy(Vec::new()),
                    network_policy: Default::default(),
                    harness_features: Vec::new(),
                    created_at: now,
                    updated_at: now,
                },
            ],
        })
        .unwrap();

    let cell = |run_id: &str, ordinal: usize, tokens: i64, cost: Option<f64>| BenchmarkTaskRun {
        cached_input_tokens: 0,
        cache_write_tokens: 0,
        cache_miss_tokens: 0,
        cache_breakdown_calls: 0,
        estimated_cost_usd: cost,
        pricing_revision: cost.map(|_| "p1:3.0:0.3:15.0".to_string()),
        task_run_id: format!("{run_id}:cell-{ordinal}"),
        run_id: run_id.to_string(),
        task_id: format!("spend-b:task-{ordinal}"),
        target_agent: "auto".to_string(),
        requested_agent: None,
        selected_agent: Some("local".to_string()),
        model: Some("qwen".to_string()),
        provider_type: Some("local".to_string()),
        receipt_id: None,
        status: "passed".to_string(),
        score: 1.0,
        passed: true,
        duration_ms: Some(10),
        tool_call_count: 0,
        disallowed_tool_attempt_count: 0,
        verification_count: 0,
        verification_failed_count: 0,
        changed_file_count: 0,
        failure_reason: None,
        failure_category: None,
        prompt_tokens: (tokens / 2) as usize,
        completion_tokens: (tokens - tokens / 2) as usize,
        total_tokens: tokens as usize,
        scoring_details: serde_json::json!({}),
        review_state: None,
        review_note: None,
        reviewed_at: None,
        created_at: now,
        updated_at: now,
    };
    let run =
        |run_id: &str, label: Option<&str>, minutes_ago: i64, cells: Vec<BenchmarkTaskRun>| {
            let started = now - chrono::Duration::minutes(minutes_ago);
            BenchmarkRun {
                run_id: run_id.to_string(),
                benchmark_id: "spend-b".to_string(),
                status: "complete".to_string(),
                target_agents: vec!["auto".to_string()],
                started_at: started,
                finished_at: Some(started + chrono::Duration::seconds(30)),
                score: 1.0,
                passed: cells.len() as i64,
                failed: 0,
                metadata: serde_json::json!({}),
                created_at: started,
                updated_at: started,
                label: label.map(str::to_string),
                definition_version: None,
                task_runs: cells,
            }
        };
    store
        .upsert_benchmark_run(&run(
            "spend-run-old",
            Some("release"),
            90,
            vec![cell("spend-run-old", 0, 150, Some(0.5))],
        ))
        .unwrap();
    store
        .upsert_benchmark_run(&run(
            "spend-run-new",
            None,
            30,
            vec![
                cell("spend-run-new", 0, 40, None),
                cell("spend-run-new", 1, 20, None),
            ],
        ))
        .unwrap();

    let rows = store.read_usage_benchmark_recent_runs(None, None).unwrap();
    assert_eq!(rows.len(), 2);
    // Most recent first. The unlabeled run carries None (the client falls
    // back to the raw id); its unpriced cells sum to a None cost, never $0.
    assert_eq!(rows[0].run_id, "spend-run-new");
    assert_eq!(rows[0].label, None);
    assert_eq!(rows[0].benchmark_name.as_deref(), Some("Named Suite"));
    assert_eq!(rows[0].cells, 2);
    assert_eq!(rows[0].total_tokens, 60);
    assert_eq!(rows[0].cost_usd, None);
    assert_eq!(rows[1].run_id, "spend-run-old");
    assert_eq!(rows[1].label.as_deref(), Some("release"));
    assert_eq!(rows[1].benchmark_name.as_deref(), Some("Named Suite"));
    assert_eq!(rows[1].cells, 1);
    assert_eq!(rows[1].total_tokens, 150);
    assert_eq!(rows[1].cost_usd, Some(0.5));
}

#[test]
fn benchmark_run_list_paginates_by_offset() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&db_path).unwrap();
    store.initialize().unwrap();
    let now = chrono::Utc::now();
    store
        .upsert_benchmark(&BenchmarkDefinition {
            benchmark_id: "pg-bench".to_string(),
            name: "Pagination".to_string(),
            description: None,
            version: 1,
            cell_concurrency: None,
            created_at: now,
            updated_at: now,
            tasks: Vec::new(),
        })
        .unwrap();
    // Insert five runs with staggered updated_at so ORDER BY is stable.
    for i in 0..5 {
        let ts = now + chrono::Duration::seconds(i);
        store
            .upsert_benchmark_run(&BenchmarkRun {
                run_id: format!("pg-run-{i}"),
                benchmark_id: "pg-bench".to_string(),
                status: "complete".to_string(),
                target_agents: vec!["auto".to_string()],
                started_at: ts,
                finished_at: Some(ts),
                score: i as f64,
                passed: i,
                failed: 0,
                metadata: serde_json::json!({}),
                created_at: ts,
                updated_at: ts,
                label: Some(format!("page run {i}")),
                definition_version: None,
                task_runs: Vec::new(),
            })
            .unwrap();
    }

    // Page 1 (limit 2, offset 0): most recent two — pg-run-4, pg-run-3.
    let page1 = store
        .list_benchmark_runs(&BenchmarkRunQuery {
            benchmark_id: Some("pg-bench".to_string()),
            limit: 2,
            offset: 0,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        page1.iter().map(|r| r.run_id.clone()).collect::<Vec<_>>(),
        ["pg-run-4", "pg-run-3"]
    );

    // Page 2 (limit 2, offset 2): pg-run-2, pg-run-1.
    let page2 = store
        .list_benchmark_runs(&BenchmarkRunQuery {
            benchmark_id: Some("pg-bench".to_string()),
            limit: 2,
            offset: 2,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        page2.iter().map(|r| r.run_id.clone()).collect::<Vec<_>>(),
        ["pg-run-2", "pg-run-1"]
    );

    // Tail page (offset 4): just the oldest run, labeled too.
    let tail = store
        .list_benchmark_runs(&BenchmarkRunQuery {
            benchmark_id: Some("pg-bench".to_string()),
            limit: 2,
            offset: 4,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(tail.len(), 1);
    assert_eq!(tail[0].run_id, "pg-run-0");
    assert_eq!(tail[0].label.as_deref(), Some("page run 0"));
}

#[test]
fn delete_benchmark_run_cascades_to_task_runs_and_scorecard() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&db_path).unwrap();
    store.initialize().unwrap();
    let now = chrono::Utc::now();

    // Seed a benchmark + run + task run + scorecard.
    let benchmark = BenchmarkDefinition {
        benchmark_id: "oxmark-14".to_string(),
        name: "Agent Core 10".to_string(),
        description: None,
        version: 1,
        cell_concurrency: None,
        created_at: now,
        updated_at: now,
        tasks: vec![BenchmarkTask {
            additional_write_roots: Vec::new(),
            turn_text_char_cap: None,
            render_check: None,
            task_id: "oxmark-14:exact_response".to_string(),
            benchmark_id: "oxmark-14".to_string(),
            ordinal: 1,
            name: "exact_response".to_string(),
            description: None,
            prompt: "Reply exactly ACK".to_string(),
            fixture_kind: "inline".to_string(),
            fixture_ref: None,
            allowed_tools: Vec::new(),
            verification_commands: Vec::new(),
            scoring_rules: serde_json::json!({}),
            max_iterations: None,
            timeout_seconds: None,
            protected_paths: Vec::new(),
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
    store.upsert_benchmark(&benchmark).unwrap();

    let run = BenchmarkRun {
        run_id: "bench-run-delete".to_string(),
        benchmark_id: "oxmark-14".to_string(),
        status: "complete".to_string(),
        target_agents: vec!["auto".to_string()],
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
        task_runs: vec![BenchmarkTaskRun {
            cached_input_tokens: 0,
            cache_write_tokens: 0,
            cache_miss_tokens: 0,
            cache_breakdown_calls: 0,
            estimated_cost_usd: None,
            pricing_revision: None,

            task_run_id: "bench-run-delete:auto:exact_response".to_string(),
            run_id: "bench-run-delete".to_string(),
            task_id: "oxmark-14:exact_response".to_string(),
            target_agent: "auto".to_string(),
            requested_agent: None,
            selected_agent: None,
            model: None,
            provider_type: None,
            receipt_id: None,
            status: "passed".to_string(),
            score: 1.0,
            passed: true,
            duration_ms: None,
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
    };
    store.upsert_benchmark_run(&run).unwrap();

    let scorecard = BenchmarkScorecard {
        scorecard_id: "scorecard:bench-run-delete:markdown".to_string(),
        run_id: "bench-run-delete".to_string(),
        format: "markdown".to_string(),
        content: "# Scorecard".to_string(),
        summary_json: serde_json::json!({}),
        created_at: now,
        updated_at: now,
    };
    store.upsert_benchmark_scorecard(&scorecard).unwrap();

    // Delete the run — task runs and scorecard should disappear.
    store.delete_benchmark_run("bench-run-delete").unwrap();
    assert!(store
        .get_benchmark_run("bench-run-delete")
        .unwrap()
        .is_none());
    assert!(store
        .get_benchmark_scorecard("bench-run-delete", "markdown")
        .unwrap()
        .is_none());

    // The benchmark definition + its tasks must remain.
    let surviving = store.get_benchmark("oxmark-14").unwrap().unwrap();
    assert_eq!(surviving.tasks.len(), 1);
}

#[test]
fn delete_benchmark_run_cascades_to_hidden_sessions_and_receipts() {
    // The runner's hidden sessions for a benchmark run (`benchmark:<run>`
    // and `benchmark-task:<run>:…`) were never deleted: their messages,
    // agent runs, and flight receipts (with `changes_diff` blobs — the
    // produced code) leaked in the DB after every run delete. Deleting
    // the run must reclaim the whole subtree, and only it — an operator
    // session named `benchmark:…` must survive.
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&db_path).unwrap();
    store.initialize().unwrap();

    for session_id in ["benchmark:run-a", "benchmark-task:run-a:0:0"] {
        seed_session(&store, session_id);
        store
            .append_message(
                &session_id.to_string(),
                &shared::types::Message::user("seeded"),
            )
            .unwrap();
    }
    seed_session(&store, "operator-session");
    let mut hidden_receipt = test_flight_receipt("rec-hidden", "benchmark:run-a");
    hidden_receipt.changes_diff =
        Some("diff --git a/proof.txt b/proof.txt\n+gate-proven".to_string());
    store.upsert_flight_receipt(&hidden_receipt).unwrap();
    store
        .upsert_flight_receipt(&test_flight_receipt("rec-operator", "operator-session"))
        .unwrap();

    store.delete_benchmark_run("run-a").unwrap();

    for session_id in ["benchmark:run-a", "benchmark-task:run-a:0:0"] {
        assert!(
            !store.session_exists(&session_id.to_string()).unwrap(),
            "hidden session {session_id} must be deleted"
        );
    }
    assert!(store
        .session_exists(&"operator-session".to_string())
        .unwrap());
    assert!(
        store.get_flight_receipt("rec-hidden").unwrap().is_none(),
        "receipt with changes_diff must be reclaimed with its session"
    );
    assert!(store.get_flight_receipt("rec-operator").unwrap().is_some());
}

#[test]
fn terminal_benchmark_runs_before_selects_terminal_and_old_only() {
    // The bulk-purge candidate list (`oxagent benchmark purge
    // --older-than-days`): terminal runs older than the cutoff, oldest
    // first. A queued run is NEVER a candidate — crash recovery re-queues
    // interrupted runs — and a recent terminal run stays.
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&db_path).unwrap();
    store.initialize().unwrap();
    let now = chrono::Utc::now();
    let benchmark = BenchmarkDefinition {
        benchmark_id: "purge-bench".to_string(),
        name: "Purge Bench".to_string(),
        description: None,
        version: 1,
        cell_concurrency: None,
        created_at: now,
        updated_at: now,
        tasks: Vec::new(),
    };
    store.upsert_benchmark(&benchmark).unwrap();
    let old = now - chrono::Duration::days(30);
    for (run_id, status, stamp) in [
        ("run-old-complete", "complete", old),
        ("run-old-failed", "failed", old + chrono::Duration::days(1)),
        ("run-recent", "complete", now),
        ("run-queued-old", "queued", old + chrono::Duration::days(2)),
    ] {
        let run = BenchmarkRun {
            run_id: run_id.to_string(),
            benchmark_id: "purge-bench".to_string(),
            status: status.to_string(),
            target_agents: vec!["auto".to_string()],
            started_at: stamp,
            finished_at: Some(stamp),
            score: 0.0,
            passed: 0,
            failed: 0,
            metadata: serde_json::json!({}),
            created_at: stamp,
            updated_at: stamp,
            label: None,
            definition_version: None,
            task_runs: Vec::new(),
        };
        store.upsert_benchmark_run(&run).unwrap();
    }

    let cutoff = (now - chrono::Duration::days(7)).to_rfc3339();
    let selected = store.terminal_benchmark_runs_before(&cutoff).unwrap();
    assert_eq!(
        selected
            .iter()
            .map(|candidate| candidate.run_id.as_str())
            .collect::<Vec<_>>(),
        vec!["run-old-complete", "run-old-failed"],
        "only terminal-and-old runs, oldest first"
    );
    // Each candidate pairs with its benchmark — the grouping signal the
    // purge review surfaces ride on.
    assert_eq!(selected[0].benchmark_id, "purge-bench");
    assert_eq!(selected[1].benchmark_id, "purge-bench");

    // Deleting one candidate through the audited cascade removes it from
    // the next selection.
    store.delete_benchmark_run("run-old-complete").unwrap();
    let selected = store.terminal_benchmark_runs_before(&cutoff).unwrap();
    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].run_id, "run-old-failed");
}

#[test]
fn terminal_benchmark_runs_beyond_keep_selects_per_definition() {
    // The count-based retention window (`--keep N`): each benchmark keeps
    // its N newest TERMINAL runs — a busy definition never ages out a
    // quiet one's only history, and queued/running rows are never
    // candidates. Output is oldest-first for deterministic purge order.
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&db_path).unwrap();
    store.initialize().unwrap();
    let now = chrono::Utc::now();
    for bench_id in ["keep-bench-a", "keep-bench-b"] {
        store
            .upsert_benchmark(&test_benchmark_definition(bench_id, now))
            .unwrap();
    }
    // Bench A: three terminal runs at increasing recency + one running.
    // Bench B: a single terminal run.
    let stamps = [
        (
            "a-oldest",
            "keep-bench-a",
            "complete",
            now - chrono::Duration::days(30),
        ),
        (
            "a-middle",
            "keep-bench-a",
            "failed",
            now - chrono::Duration::days(20),
        ),
        (
            "a-newest",
            "keep-bench-a",
            "complete",
            now - chrono::Duration::days(10),
        ),
        (
            "a-running",
            "keep-bench-a",
            "running",
            now - chrono::Duration::days(15),
        ),
        (
            "b-only",
            "keep-bench-b",
            "complete",
            now - chrono::Duration::days(40),
        ),
    ];
    // Distinct started_at per benchmark avoids the UNIQUE(benchmark_id,
    // started_at, target_agents_json) constraint.
    let mut per_bench_offset: std::collections::HashMap<&str, i64> =
        std::collections::HashMap::new();
    for (run_id, bench_id, status, stamp) in stamps {
        let offset = {
            let next = per_bench_offset.entry(bench_id).or_insert(0);
            *next += 1;
            *next
        };
        let run = BenchmarkRun {
            run_id: run_id.to_string(),
            benchmark_id: bench_id.to_string(),
            status: status.to_string(),
            target_agents: vec!["auto".to_string()],
            started_at: stamp + chrono::Duration::seconds(offset),
            finished_at: (status != "running").then_some(stamp),
            score: 0.0,
            passed: 0,
            failed: 0,
            metadata: serde_json::json!({}),
            created_at: stamp,
            updated_at: stamp,
            label: None,
            definition_version: None,
            task_runs: Vec::new(),
        };
        store.upsert_benchmark_run(&run).unwrap();
    }

    // keep=2: bench A keeps its two newest terminal runs (a-newest,
    // a-middle) — only a-oldest is beyond the window; bench B's single
    // run is its newest, so it stays. The running row is never counted
    // toward the window nor selected.
    let selected = store.terminal_benchmark_runs_beyond_keep(2).unwrap();
    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].run_id, "a-oldest");
    assert_eq!(
        selected[0].benchmark_id, "keep-bench-a",
        "the per-definition partition pairs with the candidate"
    );

    // keep=1: bench A's middle run falls beyond too; bench B still keeps
    // its only run. Oldest-first order.
    let selected = store.terminal_benchmark_runs_beyond_keep(1).unwrap();
    assert_eq!(
        selected
            .iter()
            .map(|candidate| candidate.run_id.as_str())
            .collect::<Vec<_>>(),
        vec!["a-oldest", "a-middle"]
    );

    // keep=0 purges every terminal run — an explicit "keep none".
    let selected = store.terminal_benchmark_runs_beyond_keep(0).unwrap();
    assert_eq!(selected.len(), 4, "every terminal run, running excluded");
    assert!(!selected
        .iter()
        .any(|candidate| candidate.run_id == "a-running"));
}

#[test]
fn purge_candidates_never_include_labeled_runs() {
    // A label is operator curation ("keep this one") — neither purge scope
    // may select a labeled run, and the automatic benchmark_runs_days sweep
    // runs the same age query, so without the exemption a timed sweep would
    // silently delete the run the operator named. Labeled runs also do not
    // consume keep slots: the window is "the N newest unlabeled runs plus
    // everything the operator labeled" (ledger C5-C).
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&db_path).unwrap();
    store.initialize().unwrap();
    let now = chrono::Utc::now();
    store
        .upsert_benchmark(&test_benchmark_definition("label-bench", now))
        .unwrap();
    let mut offset = 0i64;
    let mut seed = |store: &SqliteMemoryStore, run_id: &str, label: Option<&str>, days_ago: i64| {
        offset += 1;
        let stamp = now - chrono::Duration::days(days_ago);
        let run = BenchmarkRun {
            run_id: run_id.to_string(),
            benchmark_id: "label-bench".to_string(),
            status: "complete".to_string(),
            target_agents: vec!["auto".to_string()],
            started_at: stamp + chrono::Duration::seconds(offset),
            finished_at: Some(stamp),
            score: 0.0,
            passed: 0,
            failed: 0,
            metadata: serde_json::json!({}),
            created_at: stamp,
            updated_at: stamp,
            label: label.map(str::to_string),
            definition_version: None,
            task_runs: Vec::new(),
        };
        store.upsert_benchmark_run(&run).unwrap();
    };
    seed(&store, "labeled-old", Some("baseline"), 40);
    seed(&store, "unlabeled-old", None, 30);
    seed(&store, "unlabeled-mid", None, 20);
    seed(&store, "unlabeled-new", None, 10);

    // Age scope: only the unlabeled run past the cutoff is a candidate —
    // the OLDEST run, though labeled, is exempt.
    let cutoff = (now - chrono::Duration::days(25)).to_rfc3339();
    let selected = store.terminal_benchmark_runs_before(&cutoff).unwrap();
    let ids: Vec<&str> = selected
        .iter()
        .map(|candidate| candidate.run_id.as_str())
        .collect();
    assert_eq!(ids, vec!["unlabeled-old"]);

    // Count scope: keep=2 covers the two newest unlabeled runs; the labeled
    // run is exempt and consumed no slot, so only unlabeled-old falls beyond.
    let selected = store.terminal_benchmark_runs_beyond_keep(2).unwrap();
    let ids: Vec<&str> = selected
        .iter()
        .map(|candidate| candidate.run_id.as_str())
        .collect();
    assert_eq!(ids, vec!["unlabeled-old"]);
}

#[test]
fn delete_benchmark_cascades_to_all_runs_hidden_sessions() {
    // Deleting a whole benchmark must reclaim every run's hidden
    // sessions + receipts, not just the benchmark rows.
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&db_path).unwrap();
    store.initialize().unwrap();
    let now = chrono::Utc::now();

    store
        .upsert_benchmark(&test_benchmark_definition("oxmark-14", now))
        .unwrap();
    for (run_index, run_id) in ["bench-run-1", "bench-run-2"].iter().enumerate() {
        store
            .upsert_benchmark_run(&BenchmarkRun {
                run_id: run_id.to_string(),
                benchmark_id: "oxmark-14".to_string(),
                status: "complete".to_string(),
                target_agents: vec!["auto".to_string()],
                // The unique index is (benchmark_id, started_at,
                // target_agents_json) — stagger the timestamps.
                started_at: now + chrono::Duration::seconds(run_index as i64),
                finished_at: Some(now),
                score: 1.0,
                passed: 1,
                failed: 0,
                metadata: serde_json::json!({}),
                created_at: now,
                updated_at: now,
                label: None,
                definition_version: None,
                task_runs: Vec::new(),
            })
            .unwrap();
        seed_session(&store, &format!("benchmark:{run_id}"));
        seed_session(&store, &format!("benchmark-task:{run_id}:0:0"));
        store
            .upsert_flight_receipt(&test_flight_receipt(
                &format!("rec-{run_id}"),
                &format!("benchmark:{run_id}"),
            ))
            .unwrap();
    }
    seed_session(&store, "operator-session");
    store
        .upsert_flight_receipt(&test_flight_receipt("rec-operator", "operator-session"))
        .unwrap();

    store.delete_benchmark("oxmark-14").unwrap();

    assert!(store.get_benchmark("oxmark-14").unwrap().is_none());
    for run_id in ["bench-run-1", "bench-run-2"] {
        assert!(
            !store
                .session_exists(&format!("benchmark:{run_id}"))
                .unwrap(),
            "run session for {run_id} must be deleted"
        );
        assert!(
            !store
                .session_exists(&format!("benchmark-task:{run_id}:0:0"))
                .unwrap(),
            "cell session for {run_id} must be deleted"
        );
        assert!(store
            .get_flight_receipt(&format!("rec-{run_id}"))
            .unwrap()
            .is_none());
    }
    assert!(store
        .session_exists(&"operator-session".to_string())
        .unwrap());
    assert!(store.get_flight_receipt("rec-operator").unwrap().is_some());
}

/// Seed a session row (the sqlite store exposes no public create; the
/// app always goes through the facade).
fn seed_session(store: &SqliteMemoryStore, session_id: &str) {
    let mut conn = store.conn().unwrap();
    let tx = conn.transaction().unwrap();
    ensure_session_exists(&tx, &session_id.to_string(), &chrono::Utc::now()).unwrap();
    tx.commit().unwrap();
}

/// Restore `agent_compressed_summaries.run_id` before pinning a
/// fresh-schema database below v27: the v26→v27 FK rebuild copies the
/// column, but the fresh v48 schema no longer carries it (v48 dropped
/// it). Real pre-v27 databases were created with the column — only
/// simulations derived from the current schema need this.
fn restore_pre_v48_summary_run_id(conn: &Connection) {
    conn.execute_batch("ALTER TABLE agent_compressed_summaries ADD COLUMN run_id TEXT;")
        .unwrap();
}

/// A minimal flight receipt for cascade tests (the lib.rs test helper
/// lives in a different test module).
fn test_flight_receipt(id: &str, session: &str) -> FlightReceipt {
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
        approval_count: 0,
        approval_denied_count: 0,
        changed_file_count: 0,
        changes_diff: None,
        final_response: None,
        final_reasoning: None,
        error: None,
        summary: None,
        prompt_tokens: 0,
        completion_tokens: 0,
        total_tokens: 0,
        metadata: serde_json::json!({}),
        created_at: now,
        updated_at: now,
        tool_calls: Vec::new(),
        command_approvals: Vec::new(),
        verifications: Vec::new(),
        files: Vec::new(),
        events: Vec::new(),
        skills: Vec::new(),
    }
}

/// A minimal benchmark definition for cascade tests (one task, no
/// verification commands).
fn test_benchmark_definition(id: &str, now: chrono::DateTime<chrono::Utc>) -> BenchmarkDefinition {
    BenchmarkDefinition {
        benchmark_id: id.to_string(),
        name: "Test".to_string(),
        description: None,
        version: 1,
        cell_concurrency: None,
        created_at: now,
        updated_at: now,
        tasks: vec![BenchmarkTask {
            additional_write_roots: Vec::new(),
            turn_text_char_cap: None,
            render_check: None,
            task_id: format!("{id}:t1"),
            benchmark_id: id.to_string(),
            ordinal: 1,
            name: "t1".to_string(),
            description: None,
            prompt: "Reply ACK".to_string(),
            fixture_kind: "inline".to_string(),
            fixture_ref: None,
            allowed_tools: Vec::new(),
            verification_commands: Vec::new(),
            scoring_rules: serde_json::json!({}),
            max_iterations: None,
            timeout_seconds: None,
            protected_paths: Vec::new(),
            allowed_skills: Vec::new(),
            command_policy: CommandPolicy::default(),
            network_policy: NetworkPolicy::default(),
            attachments: Vec::new(),
            allow_tools_on_image_turns: false,
            harness_features: Vec::new(),
            created_at: now,
            updated_at: now,
        }],
    }
}

#[test]
fn upsert_benchmark_run_names_a_definition_deleted_mid_run_instead_of_an_fk_error() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&db_path).unwrap();
    store.initialize().unwrap();
    let now = chrono::Utc::now();

    store
        .upsert_benchmark(&test_benchmark_definition("jade-pagoda", now))
        .unwrap();
    assert!(store.benchmark_exists("jade-pagoda").unwrap());

    // The operator deletes the definition while a cell is still in flight. The
    // cascade takes the run row with it, so the runner's terminal persist is a
    // resurrection attempt: without the probe it fails with
    // `FOREIGN KEY constraint failed`, which the operator cannot act on.
    store.delete_benchmark("jade-pagoda").unwrap();
    assert!(!store.benchmark_exists("jade-pagoda").unwrap());

    let run = BenchmarkRun {
        run_id: "run-mid-delete".to_string(),
        benchmark_id: "jade-pagoda".to_string(),
        status: "failed".to_string(),
        target_agents: vec!["auto".to_string()],
        started_at: now,
        finished_at: Some(now),
        score: 0.0,
        passed: 0,
        failed: 1,
        metadata: serde_json::json!({ "error": "definition deleted mid-run" }),
        created_at: now,
        updated_at: now,
        label: None,
        definition_version: Some(1),
        task_runs: Vec::new(),
    };
    let err = store.upsert_benchmark_run(&run).unwrap_err().to_string();
    assert!(
        err.contains("no longer exists"),
        "the stale-run error must name the deleted definition: {err}"
    );
    assert!(
        !err.contains("FOREIGN KEY"),
        "a raw FK violation is not a diagnosable outcome: {err}"
    );
    assert!(
        store.get_benchmark_run("run-mid-delete").unwrap().is_none(),
        "a deleted definition's run must not be resurrected by its own runner"
    );
}

#[test]
fn delete_benchmark_cascades_to_runs_tasks_and_scorecards() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&db_path).unwrap();
    store.initialize().unwrap();
    let now = chrono::Utc::now();

    let benchmark = BenchmarkDefinition {
        benchmark_id: "schema-refactor-5".to_string(),
        name: "Schema Refactor 5".to_string(),
        description: None,
        version: 1,
        cell_concurrency: None,
        created_at: now,
        updated_at: now,
        tasks: vec![BenchmarkTask {
            additional_write_roots: Vec::new(),
            turn_text_char_cap: None,
            render_check: None,
            task_id: "schema-refactor-5:rename".to_string(),
            benchmark_id: "schema-refactor-5".to_string(),
            ordinal: 1,
            name: "rename".to_string(),
            description: None,
            prompt: "Rename the field".to_string(),
            fixture_kind: "inline".to_string(),
            fixture_ref: None,
            allowed_tools: Vec::new(),
            verification_commands: Vec::new(),
            scoring_rules: serde_json::json!({}),
            max_iterations: None,
            timeout_seconds: None,
            protected_paths: Vec::new(),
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
    store.upsert_benchmark(&benchmark).unwrap();

    let run = BenchmarkRun {
        run_id: "schema-run-1".to_string(),
        benchmark_id: "schema-refactor-5".to_string(),
        status: "running".to_string(),
        target_agents: vec!["auto".to_string()],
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
        task_runs: Vec::new(),
    };
    store.upsert_benchmark_run(&run).unwrap();
    store
        .upsert_benchmark_scorecard(&BenchmarkScorecard {
            scorecard_id: "scorecard:schema-run-1:markdown".to_string(),
            run_id: "schema-run-1".to_string(),
            format: "markdown".to_string(),
            content: "# Score".to_string(),
            summary_json: serde_json::json!({}),
            created_at: now,
            updated_at: now,
        })
        .unwrap();

    store.delete_benchmark("schema-refactor-5").unwrap();

    assert!(store.get_benchmark("schema-refactor-5").unwrap().is_none());
    assert!(store.get_benchmark_run("schema-run-1").unwrap().is_none());
    assert!(store
        .get_benchmark_scorecard("schema-run-1", "markdown")
        .unwrap()
        .is_none());

    let remaining_runs = store
        .list_benchmark_runs(&BenchmarkRunQuery {
            benchmark_id: Some("schema-refactor-5".to_string()),
            target_agent: None,
            status: None,
            limit: 100,
            offset: 0,
        })
        .unwrap();
    assert!(remaining_runs.is_empty());
}

#[test]
fn delete_benchmark_runs_unlocks_definition_edit() {
    // The edit-unlock: a definition is immutable while runs reference it, so
    // "delete runs" must clear the whole run subtree (runs, scorecards, the
    // hidden sessions' receipts) while leaving the definition itself — and
    // other benchmarks' runs — alone, after which the same upsert succeeds.
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&db_path).unwrap();
    store.initialize().unwrap();
    let now = chrono::Utc::now();

    let benchmark = BenchmarkDefinition {
        benchmark_id: "edit-unlock-bench".to_string(),
        name: "Edit Unlock Bench".to_string(),
        description: None,
        version: 1,
        cell_concurrency: None,
        created_at: now,
        updated_at: now,
        tasks: vec![BenchmarkTask {
            additional_write_roots: Vec::new(),
            turn_text_char_cap: None,
            render_check: None,
            task_id: "edit-unlock-bench:pagoda".to_string(),
            benchmark_id: "edit-unlock-bench".to_string(),
            ordinal: 1,
            name: "pagoda".to_string(),
            description: None,
            prompt: "Build the pagoda".to_string(),
            fixture_kind: "inline".to_string(),
            fixture_ref: None,
            allowed_tools: Vec::new(),
            verification_commands: Vec::new(),
            scoring_rules: serde_json::json!({}),
            max_iterations: None,
            timeout_seconds: None,
            protected_paths: Vec::new(),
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
    store.upsert_benchmark(&benchmark).unwrap();
    let other = BenchmarkDefinition {
        benchmark_id: "untouched-bench".to_string(),
        name: "Untouched Bench".to_string(),
        description: None,
        version: 1,
        cell_concurrency: None,
        created_at: now,
        updated_at: now,
        tasks: Vec::new(),
    };
    store.upsert_benchmark(&other).unwrap();

    for (idx, (run_id, status)) in [("edit-run-1", "complete"), ("edit-run-2", "running")]
        .into_iter()
        .enumerate()
    {
        // Distinct started_at: the (benchmark_id, started_at, targets) natural
        // key rejects two runs sharing a timestamp.
        let stamp = now + chrono::Duration::seconds(idx as i64);
        store
            .upsert_benchmark_run(&BenchmarkRun {
                run_id: run_id.to_string(),
                benchmark_id: "edit-unlock-bench".to_string(),
                status: status.to_string(),
                target_agents: vec!["auto".to_string()],
                started_at: stamp,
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
            })
            .unwrap();
    }
    store
        .upsert_benchmark_run(&BenchmarkRun {
            run_id: "other-run-1".to_string(),
            benchmark_id: "untouched-bench".to_string(),
            status: "complete".to_string(),
            target_agents: vec!["auto".to_string()],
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
            task_runs: Vec::new(),
        })
        .unwrap();
    store
        .upsert_benchmark_scorecard(&BenchmarkScorecard {
            scorecard_id: "scorecard:edit-run-1:markdown".to_string(),
            run_id: "edit-run-1".to_string(),
            format: "markdown".to_string(),
            content: "# Score".to_string(),
            summary_json: serde_json::json!({}),
            created_at: now,
            updated_at: now,
        })
        .unwrap();
    for session_id in ["benchmark:edit-run-1", "benchmark-task:edit-run-1:0:0"] {
        seed_session(&store, session_id);
    }
    store
        .upsert_flight_receipt(&test_flight_receipt(
            "rec-edit-run-1",
            "benchmark:edit-run-1",
        ))
        .unwrap();

    // The lock holds before the delete: the same id with a change is rejected.
    let mut edited = benchmark.clone();
    edited.version = 2;
    edited.name = "Edit Unlock Bench v2".to_string();
    assert!(store.upsert_benchmark(&edited).is_err());

    let deleted = store.delete_benchmark_runs("edit-unlock-bench").unwrap();
    assert_eq!(deleted, 2);
    assert!(store.get_benchmark_run("edit-run-1").unwrap().is_none());
    assert!(store.get_benchmark_run("edit-run-2").unwrap().is_none());
    assert!(store
        .get_benchmark_scorecard("edit-run-1", "markdown")
        .unwrap()
        .is_none());
    for session_id in ["benchmark:edit-run-1", "benchmark-task:edit-run-1:0:0"] {
        assert!(
            !store.session_exists(&session_id.to_string()).unwrap(),
            "hidden session {session_id} must be deleted"
        );
    }
    assert!(store
        .get_flight_receipt("rec-edit-run-1")
        .unwrap()
        .is_none());
    // The definition and the other benchmark's run survive the scoped delete.
    assert!(store.get_benchmark("edit-unlock-bench").unwrap().is_some());
    assert!(store.get_benchmark_run("other-run-1").unwrap().is_some());
    // And the definition is editable again.
    store.upsert_benchmark(&edited).unwrap();
    assert_eq!(
        store
            .get_benchmark("edit-unlock-bench")
            .unwrap()
            .unwrap()
            .version,
        2
    );
}

#[test]
fn benchmark_definition_round_trips_its_cell_fan_out() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&db_path).unwrap();
    store.initialize().unwrap();
    let now = chrono::Utc::now();

    let mut benchmark = test_benchmark_definition("cc-round-trip", now);
    benchmark.cell_concurrency = Some(3);
    benchmark.tasks[0].turn_text_char_cap = Some(0);
    let stored = store.upsert_benchmark(&benchmark).unwrap();
    assert_eq!(stored.cell_concurrency, Some(3));
    let read = store
        .get_benchmark("cc-round-trip")
        .unwrap()
        .expect("stored");
    assert_eq!(read.cell_concurrency, Some(3));
    assert_eq!(read.tasks[0].turn_text_char_cap, Some(0));

    // NULL is "the definition holds no opinion", not "one cell at a time" —
    // the run inherits the gateway setting only when the column is unset.
    let mut plain = test_benchmark_definition("cc-null", now);
    plain.cell_concurrency = None;
    store.upsert_benchmark(&plain).unwrap();
    let read = store.get_benchmark("cc-null").unwrap().expect("stored");
    assert_eq!(read.cell_concurrency, None);
}

#[test]
fn upsert_benchmark_rejected_when_runs_exist() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&db_path).unwrap();
    store.initialize().unwrap();
    let now = chrono::Utc::now();

    let benchmark = BenchmarkDefinition {
        benchmark_id: "history-test".to_string(),
        name: "History Test".to_string(),
        description: None,
        version: 1,
        cell_concurrency: None,
        created_at: now,
        updated_at: now,
        tasks: vec![BenchmarkTask {
            additional_write_roots: Vec::new(),
            turn_text_char_cap: None,
            render_check: None,
            task_id: "history-test:task1".to_string(),
            benchmark_id: "history-test".to_string(),
            ordinal: 1,
            name: "task1".to_string(),
            description: None,
            prompt: "Do something".to_string(),
            fixture_kind: "inline".to_string(),
            fixture_ref: None,
            allowed_tools: Vec::new(),
            verification_commands: Vec::new(),
            scoring_rules: serde_json::json!({}),
            max_iterations: None,
            timeout_seconds: None,
            protected_paths: Vec::new(),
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
    store.upsert_benchmark(&benchmark).unwrap();

    let run = BenchmarkRun {
        run_id: "history-run-1".to_string(),
        benchmark_id: "history-test".to_string(),
        status: "complete".to_string(),
        target_agents: vec!["auto".to_string()],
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
        task_runs: vec![BenchmarkTaskRun {
            cached_input_tokens: 0,
            cache_write_tokens: 0,
            cache_miss_tokens: 0,
            cache_breakdown_calls: 0,
            estimated_cost_usd: None,
            pricing_revision: None,

            task_run_id: "history-run-1:auto:task1".to_string(),
            run_id: "history-run-1".to_string(),
            task_id: "history-test:task1".to_string(),
            target_agent: "auto".to_string(),
            requested_agent: None,
            selected_agent: None,
            model: None,
            provider_type: None,
            receipt_id: None,
            status: "passed".to_string(),
            score: 1.0,
            passed: true,
            duration_ms: None,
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
    };
    store.upsert_benchmark_run(&run).unwrap();

    // Updating a benchmark after runs exist must be rejected.
    let updated = BenchmarkDefinition {
        benchmark_id: "history-test".to_string(),
        name: "History Test Updated".to_string(),
        description: Some("updated".to_string()),
        version: 2,
        cell_concurrency: None,
        created_at: now,
        updated_at: now,
        tasks: vec![BenchmarkTask {
            additional_write_roots: Vec::new(),
            turn_text_char_cap: None,
            render_check: None,
            task_id: "history-test:task1-v2".to_string(),
            benchmark_id: "history-test".to_string(),
            ordinal: 1,
            name: "task1_v2".to_string(),
            description: None,
            prompt: "Do something else".to_string(),
            fixture_kind: "inline".to_string(),
            fixture_ref: None,
            allowed_tools: Vec::new(),
            verification_commands: Vec::new(),
            scoring_rules: serde_json::json!({}),
            max_iterations: None,
            timeout_seconds: None,
            protected_paths: Vec::new(),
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
    let err = store.upsert_benchmark(&updated).unwrap_err().to_string();
    assert!(
        err.contains("cannot be modified"),
        "expected immutable error, got: {err}"
    );

    // The original benchmark definition and task runs must remain intact.
    let loaded_run = store.get_benchmark_run("history-run-1").unwrap().unwrap();
    assert_eq!(loaded_run.task_runs.len(), 1);
    assert_eq!(loaded_run.task_runs[0].task_id, "history-test:task1");

    let loaded_bench = store.get_benchmark("history-test").unwrap().unwrap();
    assert_eq!(loaded_bench.name, "History Test");
    assert_eq!(loaded_bench.tasks.len(), 1);
    assert_eq!(loaded_bench.tasks[0].task_id, "history-test:task1");
}

#[test]
fn upsert_benchmark_bumps_version_on_update_and_returns_stored_definition() {
    // Version is server-authoritative: an edit-in-place (ON CONFLICT update)
    // bumps the existing version by one and ignores the caller-supplied value.
    // A first insert keeps the caller's value. The returned definition carries
    // the bumped version + a fresh updated_at — the gateway echoes this so the
    // client never authors or echoes its own version.
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&db_path).unwrap();
    store.initialize().unwrap();
    let now = chrono::Utc::now();

    let make = |version: i64| BenchmarkDefinition {
        benchmark_id: "ver-test".to_string(),
        name: "Version Test".to_string(),
        description: None,
        cell_concurrency: None,
        version,
        created_at: now,
        updated_at: now,
        tasks: vec![BenchmarkTask {
            additional_write_roots: Vec::new(),
            turn_text_char_cap: None,
            render_check: None,
            task_id: "ver-test:task1".to_string(),
            benchmark_id: "ver-test".to_string(),
            ordinal: 1,
            name: "task1".to_string(),
            description: None,
            prompt: "Do something".to_string(),
            fixture_kind: "inline".to_string(),
            fixture_ref: None,
            allowed_tools: Vec::new(),
            verification_commands: Vec::new(),
            scoring_rules: serde_json::json!({}),
            max_iterations: None,
            timeout_seconds: None,
            protected_paths: Vec::new(),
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

    // First insert keeps the caller's version (1).
    let created = store.upsert_benchmark(&make(1)).unwrap();
    assert_eq!(created.version, 1);
    assert_eq!(store.get_benchmark("ver-test").unwrap().unwrap().version, 1);

    // Update: the caller sends version 1 (or any value) — the server bumps to 2
    // and returns the stored definition. The caller's version is ignored.
    let updated = store.upsert_benchmark(&make(1)).unwrap();
    assert_eq!(updated.version, 2, "edit-in-place must bump version");
    // The stored row reflects the bump.
    assert_eq!(store.get_benchmark("ver-test").unwrap().unwrap().version, 2);
    // And updated_at advanced past the original timestamp.
    assert!(updated.updated_at > now);

    // A second update bumps to 3.
    let updated_again = store.upsert_benchmark(&make(99)).unwrap();
    assert_eq!(updated_again.version, 3, "version keeps advancing per edit");
}

#[test]
fn benchmark_ids_with_runs_is_exact_and_window_independent() {
    // The UI's lock state is driven by this set, so it must reflect the WHOLE
    // benchmark_runs table — not a windowed query. A definition with a run
    // far outside any window still reads as locked.
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&db_path).unwrap();
    store.initialize().unwrap();
    let now = chrono::Utc::now();

    // Two benchmarks; only "with-runs" gets a run.
    for id in &["with-runs", "no-runs"] {
        let bench = BenchmarkDefinition {
            benchmark_id: id.to_string(),
            name: id.to_string(),
            description: None,
            version: 1,
            cell_concurrency: None,
            created_at: now,
            updated_at: now,
            tasks: vec![BenchmarkTask {
                additional_write_roots: Vec::new(),
                turn_text_char_cap: None,
                render_check: None,
                task_id: format!("{id}:t1"),
                benchmark_id: id.to_string(),
                ordinal: 1,
                name: "t1".to_string(),
                description: None,
                prompt: "do".to_string(),
                fixture_kind: "inline".to_string(),
                fixture_ref: None,
                allowed_tools: Vec::new(),
                verification_commands: Vec::new(),
                scoring_rules: serde_json::json!({}),
                max_iterations: None,
                timeout_seconds: None,
                protected_paths: Vec::new(),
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
        store.upsert_benchmark(&bench).unwrap();
    }
    assert!(
        store.benchmark_ids_with_runs().unwrap().is_empty(),
        "no runs yet → empty set"
    );

    // Add one run for "with-runs".
    let run = BenchmarkRun {
        run_id: "r1".to_string(),
        benchmark_id: "with-runs".to_string(),
        status: "complete".to_string(),
        target_agents: vec!["auto".to_string()],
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
    };
    store.upsert_benchmark_run(&run).unwrap();

    let ids = store.benchmark_ids_with_runs().unwrap();
    assert!(ids.contains("with-runs"), "run-bearing id is locked");
    assert!(!ids.contains("no-runs"), "id with no runs is not locked");
}

#[test]
fn compressed_summary_reason_roundtrips() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&db_path).unwrap();
    store.initialize().unwrap();
    let now = chrono::Utc::now();
    let session_id = "summary-session".to_string();
    store
        .upsert_session_metadata(&session_id, &SessionMetadata::new())
        .unwrap();

    for (summary_id, reason) in [
        ("s-1", CompactionReason::ToolRequested),
        ("s-2", CompactionReason::Overflow),
        ("s-3", CompactionReason::AutoPressure),
    ] {
        store
            .insert_agent_compressed_summary(&AgentCompressedSummaryRecord {
                summary_id: summary_id.to_string(),
                session_id: session_id.clone(),
                original_message_count: 100,
                protected_message_count: 20,
                summary: "recap".to_string(),
                created_at: now,
                reason,
            })
            .unwrap();
    }

    let rows = store
        .read_agent_compressed_summaries(&session_id, 10)
        .unwrap();
    assert_eq!(rows.len(), 3);
    // Newest first (same created_at — insertion order is preserved by the
    // id tiebreak in practice, so assert as a set of reasons instead).
    let reasons: Vec<CompactionReason> = rows.iter().map(|row| row.reason).collect();
    for expected in [
        CompactionReason::ToolRequested,
        CompactionReason::Overflow,
        CompactionReason::AutoPressure,
    ] {
        assert!(
            reasons.contains(&expected),
            "missing {expected:?}: {reasons:?}"
        );
    }
    // The limit is honored.
    assert_eq!(
        store
            .read_agent_compressed_summaries(&session_id, 2)
            .unwrap()
            .len(),
        2
    );
    // Unknown strings (pre-v36 rows) read back as Unknown.
    let conn = store.conn().unwrap();
    conn.execute(
        "UPDATE agent_compressed_summaries SET reason = 'mystery' WHERE summary_id = 's-1'",
        [],
    )
    .unwrap();
    let rows = store
        .read_agent_compressed_summaries(&session_id, 10)
        .unwrap();
    assert!(rows
        .iter()
        .any(|row| row.reason == CompactionReason::Unknown));
}

#[test]
fn agent_run_token_counts_roundtrip() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&db_path).unwrap();
    store.initialize().unwrap();
    let now = chrono::Utc::now();
    let session_id = "token-session".to_string();

    store
        .upsert_session_metadata(&session_id, &SessionMetadata::new())
        .unwrap();

    let run = AgentRunRecord {
        final_message_id: None,
        harness_snapshot_id: None,
        thinking_style: None,
        reasoning_effort: None,
        run_id: "token-run".to_string(),
        session_id: session_id.clone(),
        channel: "cli".to_string(),
        user_id: None,
        model: "test-model".to_string(),
        thread_id: session_id,
        route_mode: Some("manual".to_string()),
        requested_agent: Some("local".to_string()),
        selected_agent: Some("local".to_string()),
        status: "completed".to_string(),
        started_at: now,
        finished_at: Some(now),
        final_response: Some("done".to_string()),
        final_reasoning: None,
        error: None,
        total_tool_calls: 1,
        steps: vec![AgentRunStepRecord {
            iteration: 0,
            llm_content: "checking".to_string(),
            llm_reasoning: None,
            finish_reason: Some("tool_calls".to_string()),
            tool_calls: Vec::new(),
            tool_results: Vec::new(),
            started_at: now,
            finished_at: Some(now),
            prompt_tokens: 150,
            completion_tokens: 75,
            total_tokens: 225,
            reasoning_tokens: Some(30),
            reasoning_tokens_estimate: Some(32),
            usage_source: "provider_reported".to_string(),
            provider_attempts: Some(2),
            stream_open_ms: None,
            first_token_ms: None,
            stream_decode_ms: None,
            reasoning_decode_ms: None,
            content_decode_ms: None,
        }],
        events: Vec::new(),
        command_approvals: Vec::new(),
        prompt_tokens: 150,
        completion_tokens: 75,
        total_tokens: 225,
        reported_reasoning_tokens: 30,
        reasoning_tokens_complete: true,
        estimated_reasoning_tokens: 32,
        usage_source: "provider_reported".to_string(),
        provider_attempts: Some(2),
        provider_retry_count: Some(1),
        provider_attempts_complete: true,
        cached_input_tokens: 0,
        cache_write_tokens: 0,
        cache_miss_tokens: 0,
        cache_breakdown_calls: 0,
        prompt_section_sizes: Vec::new(),
        tool_surface_bytes: None,
    };
    store.record_agent_run(&run).unwrap();

    let loaded = store.get_agent_run("token-run").unwrap().unwrap();
    assert_eq!(loaded.prompt_tokens, 150);
    assert_eq!(loaded.completion_tokens, 75);
    assert_eq!(loaded.total_tokens, 225);
    assert_eq!(loaded.steps.len(), 1);
    assert_eq!(loaded.steps[0].prompt_tokens, 150);
    assert_eq!(loaded.steps[0].completion_tokens, 75);
    assert_eq!(loaded.steps[0].total_tokens, 225);
    assert_eq!(loaded.reported_reasoning_tokens, 30);
    assert!(loaded.reasoning_tokens_complete);
    assert_eq!(loaded.steps[0].reasoning_tokens, Some(30));
}

#[test]
fn v38_migration_creates_skill_overrides_and_advances_to_current() {
    // A real v37 database (created before skill_overrides existed) must
    // gain the table when advanced to current.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    // The fresh schema already has the v39 cache-accounting columns; drop
    // them so the v38 -> v39 merge has real work to do (simulating a
    // pre-v39 database).
    conn.execute_batch(
        "ALTER TABLE agent_runs DROP COLUMN cached_input_tokens;
         ALTER TABLE agent_runs DROP COLUMN cache_write_tokens;
         ALTER TABLE agent_command_approvals DROP COLUMN arguments_json;
         ALTER TABLE benchmark_tasks DROP COLUMN harness_features_json",
    )
    .unwrap();

    conn.execute_batch("ALTER TABLE benchmark_runs DROP COLUMN definition_version")
        .unwrap();
    // The v45 merge adds context_window_tokens; drop the fresh-schema
    // column so the chain has work to do.
    conn.execute_batch("ALTER TABLE provider_profiles DROP COLUMN context_window_tokens")
        .unwrap();
    // Pin back to v37 so the 37 -> 38 merge runs.
    conn.execute_batch("ALTER TABLE messages DROP COLUMN reasoning_ms")
        .unwrap();
    conn.execute("DELETE FROM schema_migrations", []).unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![37])
        .unwrap();
    // The fresh schema already created skill_overrides; drop it so the
    // merge has real work to do (simulating a v37 database).
    conn.execute_batch("DROP TABLE IF EXISTS skill_overrides")
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );

    // The override lifecycle works end-to-end on the migrated table.
    store
        .upsert_skill_override("workspace", "code-review", false)
        .unwrap();
    // Re-enabling overwrites the disabled row.
    store
        .upsert_skill_override("workspace", "code-review", true)
        .unwrap();
    // Different scopes are independent (a workspace disable does not touch
    // the user copy of the same skill).
    store
        .upsert_skill_override("user", "code-review", false)
        .unwrap();
    // The full override list reports every row, per scope.
    let overrides = store.read_skill_overrides().unwrap();
    assert!(overrides
        .iter()
        .any(|(s, n, e)| s == "workspace" && n == "code-review" && *e));
    assert!(overrides
        .iter()
        .any(|(s, n, e)| s == "user" && n == "code-review" && !*e));
}

#[test]
fn v39_migration_adds_approval_arguments_and_advances_to_current() {
    // A real v39 database (created before agent_command_approvals gained
    // arguments_json) must gain the column — and keep its existing
    // approval rows — when advanced to current. Simulate a pre-v40 DB by
    // dropping the column and pinning the version back to 39.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();

    // Seed a pre-existing approval row so the migration has data to
    // preserve (a realistic pre-v40 database would hold resolved rows).
    // The approval row's FKs need the session + run to exist first.
    conn.execute(
        &sql("upsert_session", &[]),
        params![
            "sess-1",
            timestamp_string(&chrono::Utc::now()),
            timestamp_string(&chrono::Utc::now()),
            "Test",
            "chat",
            "{}",
            Option::<&str>::None,
            Option::<i64>::None,
        ],
    )
    .unwrap();
    conn.execute(
        &sql("record_agent_run", &[]),
        params![
            "run-1",
            "sess-1",
            "chat",
            Option::<&str>::None,
            "test-model",
            "chat",
            "chat",
            Option::<&str>::None,
            "test-agent",
            "running",
            timestamp_string(&chrono::Utc::now()),
            Option::<&str>::None,
            Option::<&str>::None,
            Option::<&str>::None,
            Option::<&str>::None,
            0i64,
            0i64,
            0i64,
            0i64,
            0i64,
            0i64,
            0i64,
            "unknown",
            Option::<&str>::None,
            Option::<&str>::None,
            1i64,
            0i64,
            0i64,
            0i64,
            0i64,
            "[]",
            Option::<i64>::None,
            Option::<&str>::None,
            Option::<&str>::None,
            Option::<i64>::None,
            Option::<i64>::None,
        ],
    )
    .unwrap();
    let approval = shared::types::AgentCommandApproval::pending(
        "sess-1",
        "run-1",
        "call-1",
        "workspace_patch",
        "create hello.txt",
        "workspace_patch requested file write",
    );
    conn.execute(
        &sql("upsert_agent_command_approval", &[]),
        params![
            &approval.id,
            &approval.session_id,
            &approval.run_id,
            &approval.tool_call_id,
            &approval.tool_name,
            &approval.command,
            &approval.reason,
            "pending",
            timestamp_string(&approval.requested_at),
            Option::<&str>::None,
            Option::<&str>::None,
            Option::<&str>::None,
        ],
    )
    .unwrap();
    // Drop the v40 columns + pin back to v39 so the (39, ...) merge runs.
    conn.execute_batch("ALTER TABLE agent_command_approvals DROP COLUMN arguments_json")
        .unwrap();
    conn.execute_batch("ALTER TABLE benchmark_runs DROP COLUMN definition_version")
        .unwrap();
    // The v45 merge adds context_window_tokens; drop the fresh-schema
    // column so the chain has work to do.
    conn.execute_batch("ALTER TABLE provider_profiles DROP COLUMN context_window_tokens")
        .unwrap();
    conn.execute_batch("ALTER TABLE benchmark_tasks DROP COLUMN harness_features_json")
        .unwrap();
    conn.execute_batch("ALTER TABLE messages DROP COLUMN reasoning_ms")
        .unwrap();
    conn.execute("DELETE FROM schema_migrations", []).unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![39])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    // The column exists and the pre-existing row survived with its fields.
    let (id, command): (String, String) = conn
        .query_row(
            "SELECT id, command FROM agent_command_approvals WHERE id = ?1",
            params![&approval.id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(id, approval.id);
    assert_eq!(command, "create hello.txt");

    // The new column round-trips through the typed store. A distinct row
    // (fresh id) so the pre-seeded no-args row stays untouched.
    let with_args = shared::types::AgentCommandApproval::pending(
        "sess-1",
        "run-1",
        "call-2",
        "workspace_patch",
        "create bye.txt",
        "workspace_patch requested file write",
    )
    .with_arguments_json(
        r#"{"operations":[{"op":"create","path":"hello.txt","content":"hello world"}]}"#,
    );
    store.upsert_agent_command_approval(&with_args).unwrap();
    let loaded = store
        .list_pending_command_approvals(&shared::types::SessionId::from("sess-1"))
        .unwrap();
    let row = loaded.iter().find(|a| a.id == with_args.id).unwrap();
    assert_eq!(
        row.arguments_json.as_deref(),
        Some(r#"{"operations":[{"op":"create","path":"hello.txt","content":"hello world"}]}"#)
    );
    // Rows without args read back as None.
    let plain = loaded.iter().find(|a| a.id == approval.id).unwrap();
    assert!(plain.arguments_json.is_none());
}

/// The usage-rollup reads bucket days in UTC across the stored timestamp
/// shapes (RFC3339 with fractional seconds + offset), exclude in-flight runs
/// and the benchmark bookkeeping channel, and honor the inclusive since/until
/// window.
#[test]
fn usage_rollup_buckets_days_in_utc_and_excludes_benchmark_channel() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let run = |run_id: &str, channel: &str, status: &str, started_at: &str| AgentRunRecord {
        final_message_id: None,
        harness_snapshot_id: None,
        thinking_style: None,
        reasoning_effort: None,
        run_id: run_id.to_string(),
        session_id: format!("usage-{run_id}"),
        channel: channel.to_string(),
        user_id: None,
        model: "model-a".to_string(),
        thread_id: format!("usage-{run_id}"),
        route_mode: None,
        requested_agent: None,
        selected_agent: None,
        status: status.to_string(),
        started_at: started_at.parse().unwrap(),
        finished_at: Some(started_at.parse().unwrap()),
        final_response: None,
        final_reasoning: None,
        error: None,
        total_tool_calls: 0,
        steps: Vec::new(),
        events: Vec::new(),
        command_approvals: Vec::new(),
        prompt_tokens: 100,
        completion_tokens: 50,
        total_tokens: 150,
        reported_reasoning_tokens: 0,
        reasoning_tokens_complete: false,
        estimated_reasoning_tokens: 0,
        usage_source: "unknown".to_string(),
        provider_attempts: None,
        provider_retry_count: None,
        provider_attempts_complete: false,
        cached_input_tokens: 60,
        cache_write_tokens: 0,
        cache_miss_tokens: 40,
        cache_breakdown_calls: 1,
        prompt_section_sizes: Vec::new(),
        tool_surface_bytes: None,
    };

    // Day boundary in UTC: 23:59:59Z is the 1st, 00:00:00Z the 2nd.
    store
        .record_agent_run(&run(
            "late",
            "chat",
            "completed",
            "2026-08-01T23:59:59.123456+00:00",
        ))
        .unwrap();
    store
        .record_agent_run(&run("early", "chat", "completed", "2026-08-02T00:00:00Z"))
        .unwrap();
    // In-flight and benchmark-bookkeeping rows never reach the rollup.
    store
        .record_agent_run(&run("live", "chat", "running", "2026-08-03T00:00:00Z"))
        .unwrap();
    store
        .record_agent_run(&run(
            "hidden",
            "benchmark",
            "completed",
            "2026-08-03T00:00:00Z",
        ))
        .unwrap();

    let rows = store.read_usage_interactive_model_days(None, None).unwrap();
    let mut by_day: Vec<(String, i64)> = rows.iter().map(|r| (r.day.clone(), r.runs)).collect();
    by_day.sort();
    assert_eq!(
        by_day,
        vec![("2026-08-01".to_string(), 1), ("2026-08-02".to_string(), 1)]
    );
    assert!(rows.iter().all(|r| r.model == "model-a"));
    // Cache quad sums through.
    assert_eq!(rows.iter().map(|r| r.cached_input_tokens).sum::<i64>(), 120);
    assert_eq!(rows.iter().map(|r| r.cache_breakdown_calls).sum::<i64>(), 2);

    let statuses = store.read_usage_interactive_status(None, None).unwrap();
    let completed = statuses.iter().find(|s| s.status == "completed").unwrap();
    assert_eq!(completed.runs, 2);
    assert!(!statuses.iter().any(|s| s.status == "running"));

    // Inclusive window bounds.
    assert_eq!(
        store
            .read_usage_interactive_model_days(Some("2026-08-02"), None)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        store
            .read_usage_interactive_model_days(None, Some("2026-08-01"))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        store
            .read_usage_interactive_model_days(Some("2026-09-01"), None)
            .unwrap()
            .len(),
        0
    );
}

#[test]
fn v55_migration_moves_platform_metadata_keys_to_oxagent() {
    // The 0.4.0 rename (the 0.4.0 changelog entry): a v54 database with the
    // full platform `oxmark.*` key set upgrades in place. The golden row
    // carries every key family — string, number, bool, and the array/object
    // values (`todos`, `compaction`) whose JSON shape must survive verbatim —
    // plus the one real collision: `oxagent.project_root` already present, so
    // the target wins and the `oxmark.project_root` value is discarded.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();

    let old_keys = [
        ("approval_policy", "true"),
        ("compact_mode", "false"),
        (
            "compaction",
            r#"{"window":20,"summarized_up_to":42,"summary":"recap","compacted_at":"2026-09-02T00:00:00Z"}"#,
        ),
        ("forked_from", "\"parent-1\""),
        ("forked_from_title", "\"Parent Thread\""),
        ("max_history_window", "40"),
        ("max_tool_output_chars", "20000"),
        ("objective", "\"build the thing\""),
        ("objective_locked", "true"),
        ("plan_mode", "true"),
        ("project_root", "\"/old/oxmark/path\""),
        ("recovery_profile", "\"daily-driver\""),
        ("route_next", "true"),
        ("sandbox_mode", "\"non-main\""),
        ("send_reasoning_in_history", "true"),
        ("swarm_tools", "true"),
        ("system_prompt", "\"benchmark-engineer preset\""),
        ("temperature", "0.4"),
        ("title_at_messages", "12"),
        ("title_auto", "true"),
        ("todos", r#"[{"title":"step","status":"pending"}]"#),
    ];
    let mut metadata = String::from("{");
    for (idx, (key, value)) in old_keys.iter().enumerate() {
        if idx > 0 {
            metadata.push(',');
        }
        metadata.push_str(&format!(r#""oxmark.{key}": {value}"#));
    }
    // The collision: the newer write path already stored `oxagent.project_root`.
    metadata.push_str(r#", "oxagent.project_root": "/current/path""#);
    metadata.push('}');
    metadata = metadata.replace('\'', "''");
    conn.execute_batch(&format!(
        "INSERT INTO sessions (id, created_at, updated_at, metadata_json)
         VALUES ('golden-1', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', '{metadata}');
         INSERT INTO sessions (id, created_at, updated_at, metadata_json)
         VALUES ('plain-1', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', '{{}}');"
    ))
    .unwrap();
    // Downgrade the stamp only — v55 is a pure data migration, the v54 schema
    // is byte-identical to v55.
    conn.execute_batch(
        "DELETE FROM schema_migrations;
         INSERT INTO schema_migrations (version) VALUES (54);",
    )
    .unwrap();
    // A v54-era hidden row: the generated column must still project it.
    conn.execute_batch(
        "INSERT INTO sessions (id, created_at, updated_at, metadata_json)
         VALUES ('bench-1', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z',
                 '{\"oxagent.hidden\": true}');",
    )
    .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();
    assert_eq!(store.schema_version().unwrap(), SQLITE_SCHEMA_VERSION);

    let conn = store.conn().unwrap();

    // Every key moved under the platform prefix with its value intact —
    // asserted through parsed JSON so booleans, numbers, arrays, and objects
    // compare by value, not by their SQLite storage class.
    let metadata_raw: String = conn
        .query_row(
            "SELECT metadata_json FROM sessions WHERE id = 'golden-1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let metadata: serde_json::Value = serde_json::from_str(&metadata_raw).unwrap();
    for (key, value) in old_keys.iter() {
        if *key == "project_root" {
            continue; // collision case asserted below
        }
        let expected: serde_json::Value =
            serde_json::from_str(value).expect("test fixture value is valid JSON");
        assert_eq!(
            metadata.get(format!("oxagent.{key}")),
            Some(&expected),
            "value moved verbatim for oxagent.{key}"
        );
    }

    // Target wins on collision.
    assert_eq!(
        metadata
            .get("oxagent.project_root")
            .and_then(|v| v.as_str()),
        Some("/current/path")
    );

    // Zero `oxmark.*` remnants in any session row.
    let remnants: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sessions
             WHERE EXISTS (SELECT 1 FROM json_each(sessions.metadata_json)
                           WHERE json_each.key LIKE 'oxmark.%')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(remnants, 0, "the eval prefix must be empty after v55");

    // Array/object shape survived: todos is an array of objects, not a string.
    let todos_type: String = conn
        .query_row(
            "SELECT json_type(metadata_json, '$.\"oxagent.todos\"')
             FROM sessions WHERE id = 'golden-1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(todos_type, "array");
    let compaction_type: String = conn
        .query_row(
            "SELECT json_type(metadata_json, '$.\"oxagent.compaction\"')
             FROM sessions WHERE id = 'golden-1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(compaction_type, "object");

    // The `sessions.hidden` generated column still resolves over its
    // (never-moved) `oxagent.hidden` key.
    let hidden_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sessions WHERE hidden = 1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(hidden_count, 1, "hidden projection must keep working");
}

#[test]
fn retention_sweeps_delete_only_rows_past_the_cutoff() {
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    let conn = open_connection(&dir.path().join("memory.db")).unwrap();
    conn.execute_batch(
        "INSERT INTO sessions (id, created_at, updated_at)
             VALUES ('s1', '2020-01-01T00:00:00Z', '2020-01-01T00:00:00Z'),
                    ('s2', '2030-01-01T00:00:00Z', '2030-01-01T00:00:00Z'),
                    ('s3', '2020-06-01T00:00:00Z', '2020-06-01T00:00:00Z');
         UPDATE sessions SET metadata_json = json_set(metadata_json, '$.\"oxagent.archived\"', json('true'))
            WHERE id = 's3';
         INSERT INTO agent_runs (run_id, session_id, channel, model, status, started_at, thread_id)
             VALUES ('old', 's1', 'chat', 'm', 'completed', '2020-01-01T01:00:00Z', 't1'),
                    ('new', 's2', 'chat', 'm', 'completed', '2030-01-01T01:00:00Z', 't2');
         INSERT INTO agent_run_events (event_id, run_id, session_id, name, message, created_at)
             VALUES ('e-old', 'old', 's1', 'n', 'm', '2020-01-01T01:05:00Z'),
                    ('e-new', 'new', 's2', 'n', 'm', '2030-01-01T01:05:00Z');
         INSERT INTO agent_run_steps (run_id, iteration, llm_content, started_at)
             VALUES ('old', 1, 'c', '2020-01-01T01:00:00Z'),
                    ('new', 1, 'c', '2030-01-01T01:00:00Z');
         INSERT INTO agent_flight_receipts (receipt_id, kind, run_id, session_id, thread_id, status, started_at, created_at, updated_at)
             VALUES ('r-old', 'oxloop', 'old', 's1', 't1', 'completed', '2020-01-01T02:00:00Z', '2020-01-01T02:00:00Z', '2020-01-01T02:00:00Z'),
                    ('r-new', 'oxloop', 'new', 's2', 't2', 'completed', '2030-01-01T02:00:00Z', '2030-01-01T02:00:00Z', '2030-01-01T02:00:00Z');",
    )
    .unwrap();
    drop(conn);

    assert_eq!(
        store
            .delete_run_events_before("2025-01-01T00:00:00Z")
            .unwrap(),
        1
    );
    assert_eq!(
        store
            .delete_run_steps_before("2025-01-01T00:00:00Z")
            .unwrap(),
        1
    );
    assert_eq!(
        store
            .delete_flight_receipts_before("2025-01-01T00:00:00Z")
            .unwrap(),
        1
    );
    assert_eq!(
        store
            .list_archived_session_ids_before("2025-01-01T00:00:00Z", 100)
            .unwrap(),
        vec!["s3".to_string()]
    );

    // The fresh rows all survive — and the `agent_runs` rows themselves stay
    // (both old and new): the sweep trims a run's telemetry children, never
    // the run summary row analytics and run lists read.
    let conn = open_connection(&dir.path().join("memory.db")).unwrap();
    let remaining: i64 = conn
        .query_row(
            "SELECT (SELECT COUNT(*) FROM agent_run_events)
                  + (SELECT COUNT(*) FROM agent_run_steps)
                  + (SELECT COUNT(*) FROM agent_flight_receipts)
                  + (SELECT COUNT(*) FROM agent_runs)",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(remaining, 5, "run rows stay; only pre-cutoff children go");
}

#[test]
fn v59_migration_creates_swarm_presets_and_unique_names_hold() {
    // A real v58 database (created before Crews existed) gains the
    // swarm_presets table when advanced to current; the UNIQUE name
    // constraint is what makes save-by-name an upsert.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    conn.execute_batch("DROP TABLE IF EXISTS swarm_presets")
        .unwrap();
    conn.execute("DELETE FROM schema_migrations", []).unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![58])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = store.conn().unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    drop(conn);

    // The table accepts a row and rejects a duplicate name (the UNIQUE
    // constraint is what makes save-by-name an upsert rather than a fork).
    let payload = r#"{"workers":[],"worker_count":2,"approval_policy":"prompt","apply_policy":"agent","child_channel":true}"#;
    store.upsert_swarm_preset("p1", "crew", payload).unwrap();
    let conn = store.conn().unwrap();
    assert!(conn
        .execute(
            "INSERT INTO swarm_presets (id, name, payload_json) VALUES ('p2', 'crew', ?)",
            params![payload],
        )
        .is_err());
    drop(conn);

    // Upsert-by-name keeps the original row id and refreshes the payload.
    let next = r#"{"workers":["grug"],"worker_reasoning":{"grug":"high"},"worker_count":3,"approval_policy":"workspace","apply_policy":"manual","child_channel":false}"#;
    store.upsert_swarm_preset("p2", "crew", next).unwrap();
    assert!(
        store.get_swarm_preset("p2").unwrap().is_none(),
        "the conflicting insert's id never becomes a row"
    );
    let row = store.get_swarm_preset("p1").unwrap().unwrap();
    assert_eq!(row.payload_json, next);
    assert_eq!(store.list_swarm_presets().unwrap().len(), 1);
    assert_eq!(
        store.get_swarm_preset_by_name("crew").unwrap().unwrap().id,
        "p1"
    );

    store.delete_swarm_preset_by_name("crew").unwrap();
    assert!(store.list_swarm_presets().unwrap().is_empty());
}

#[test]
fn v60_migration_adds_swarm_child_steps_and_advances_to_current() {
    // A real v59 database (created before the parallelism metric stamped
    // child iteration counts) must gain the nullable `steps` column and keep
    // its swarm_children rows when advanced to current. Simulate a pre-v60
    // DB by dropping the column and pinning the version back to 59.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    conn.execute_batch("ALTER TABLE swarm_children DROP COLUMN steps")
        .unwrap();
    // Seed a swarm run + child row the way a v59 database would (the child
    // row's FK needs the parent run; the run's session FK needs a session).
    let seed_tx = conn.transaction().unwrap();
    ensure_session_exists(&seed_tx, &"s1".to_string(), &chrono::Utc::now()).unwrap();
    seed_tx.commit().unwrap();
    conn.execute(
        "INSERT INTO swarm_runs (run_id, session_id, goal, status, worker_count, approval_policy, started_at)
         VALUES ('r1', 's1', 'goal', 'completed', 3, 'workspace', '2026-09-07T00:00:00Z')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO swarm_children (run_id, child_session_id, wave_index, child_index, specialist, task, status, integration_state)
         VALUES ('r1', 'c1', 1, 1, 'grug', 'task', 'completed', 'no_changes')",
        [],
    )
    .unwrap();
    conn.execute("DELETE FROM schema_migrations", []).unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![59])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    // The pre-existing child row survived with a NULL step count (no
    // terminal event was ever seen for it — the metric excludes it).
    let (count, steps): (i64, Option<i64>) = conn
        .query_row(
            "SELECT COUNT(*), MAX(steps) FROM swarm_children WHERE run_id = 'r1'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(count, 1);
    assert_eq!(steps, None);
    drop(conn);

    // A fresh terminal upsert stamps the count, and the row reads it back.
    store
        .upsert_swarm_child(
            "r1",
            "c1",
            1,
            1,
            "grug",
            "task",
            "completed",
            None,
            None,
            "no_changes",
            Some(7),
        )
        .unwrap();
    let children = store.list_swarm_children("r1").unwrap();
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].steps, Some(7));
}

#[test]
fn v61_migration_adds_profile_name_provenance_and_keeps_name_custom() {
    // A real v60 database (created when every profile name was implicitly the
    // operator's) must gain `display_name_custom`, defaulting to 0 — names
    // typed into a form that pre-filled them are labels, so the runtime
    // re-labels those profiles from their model + role. The stored name stays
    // in the row; only the flag decides whether it is shown, so the change
    // loses nothing and flipping the flag restores the name.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    conn.execute_batch("ALTER TABLE provider_profiles DROP COLUMN display_name_custom")
        .unwrap();
    conn.execute(
        "INSERT INTO provider_profiles (id, display_name, model, role)
         VALUES ('ds_pro', 'ds pro big brain ocg', 'deepseek-v4.1-flash', 'big')",
        [],
    )
    .unwrap();
    conn.execute("DELETE FROM schema_migrations", []).unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![60])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    let (name, custom): (String, i64) = conn
        .query_row(
            "SELECT display_name, display_name_custom FROM provider_profiles WHERE id = 'ds_pro'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(custom, 0, "existing names migrate to the auto label");
    assert_eq!(name, "ds pro big brain ocg", "the stored name is preserved");
}

#[test]
fn v62_migration_stamps_run_thinking_and_round_trips() {
    // A v61 database gains the two thinking-audit columns as NULL (nothing
    // was stamped before they existed), and new runs written after the
    // migration carry their effective style + level through the row.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    conn.execute_batch(
        "INSERT INTO sessions (id, created_at, updated_at)
             VALUES ('s1', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
         INSERT INTO agent_runs (run_id, session_id, channel, model, status, started_at, thread_id)
             VALUES ('r1', 's1', 'chat', 'glm-4.6', 'completed', '2026-01-01T00:00:00Z', 's1');
         ALTER TABLE agent_runs DROP COLUMN reasoning_effort;
         ALTER TABLE agent_runs DROP COLUMN thinking_style;
         DELETE FROM schema_migrations;",
    )
    .unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![61])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    drop(conn);

    // The pre-migration run reads back with no thinking facts.
    let legacy = store.get_agent_run("r1").unwrap().expect("r1 survives");
    assert_eq!(legacy.thinking_style, None);
    assert_eq!(legacy.reasoning_effort, None);

    // A new run round-trips its effective thinking configuration.
    let run = AgentRunRecord {
        final_message_id: None,
        harness_snapshot_id: None,
        run_id: "r2".to_string(),
        session_id: "s1".to_string(),
        channel: "chat".to_string(),
        user_id: None,
        model: "glm-4.6".to_string(),
        thread_id: "s1".to_string(),
        route_mode: None,
        requested_agent: None,
        selected_agent: None,
        status: "completed".to_string(),
        started_at: chrono::Utc::now(),
        finished_at: Some(chrono::Utc::now()),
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
        reasoning_tokens_complete: true,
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
        thinking_style: Some("glm_toggle".to_string()),
        reasoning_effort: Some("high".to_string()),
    };
    store.record_agent_run(&run).unwrap();
    let stamped = store.get_agent_run("r2").unwrap().expect("r2 persisted");
    assert_eq!(stamped.thinking_style.as_deref(), Some("glm_toggle"));
    assert_eq!(stamped.reasoning_effort.as_deref(), Some("high"));

    // The receipt built from such a run carries the same facts in metadata.
    let receipt = FlightReceipt::from_agent_run(&run);
    assert_eq!(receipt.metadata["thinking_style"], "glm_toggle");
    assert_eq!(receipt.metadata["reasoning_effort"], "high");
}

#[test]
fn v64_migration_creates_session_goal_tables_and_round_trips() {
    // A v63 database (pre-goal-mode) gains the three session-goal tables as
    // empty structures; existing pinned goals carry no rows (the goal
    // service lazily seeds them), and goal rows written after the migration
    // round-trip every column through the store API.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    conn.execute_batch(
        "DROP TABLE session_goal_verifications;
         DROP TABLE session_goal_events;
         DROP TABLE session_goals;
         DELETE FROM schema_migrations;",
    )
    .unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![63])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    let goal_tables: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'
             AND name IN ('session_goals', 'session_goal_events',
                          'session_goal_verifications')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(goal_tables, 3, "all three goal tables must exist");
    drop(conn);

    // A goal row round-trips every column, including the park trio (the
    // dashboard wants an operator-visible reason, not a NULL).
    let now = chrono::Utc::now();
    let goal = shared::goal::SessionGoal {
        session_id: "s-goal".to_string(),
        objective: "impl docs/runtime-contracts.md § Goal mode".to_string(),
        title: Some("goal mode".to_string()),
        status: shared::goal::GoalStatus::Paused,
        token_budget: Some(50_000),
        tokens_used: 12_400,
        time_used_seconds: 95,
        iteration: 3,
        last_run_id: Some("run-9".to_string()),
        last_run_status: Some("completed".to_string()),
        last_accounted_run_id: Some("run-8".to_string()),
        consecutive_failures: 1,
        consecutive_verifier_failures: 0,
        consecutive_verdict_rejects: 0,
        consecutive_window_cycles: 0,
        paused_reason: Some(shared::goal::GoalParkReason::VerifierUnavailable),
        paused_detail: Some("completion verifier unavailable (3 consecutive failures)".to_string()),
        paused_at: Some(now),
        iteration_ceiling: Some(28),
        resume_count: 2,
        auto_resume_count: 1,
        created_at: now,
        updated_at: now,
    };
    {
        let conn = open_connection(&path).unwrap();
        conn.execute(
            "INSERT INTO sessions (id, created_at, updated_at)
                 VALUES ('s-goal', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();
    }
    store.upsert_session_goal(&goal).unwrap();
    let read = store
        .get_session_goal("s-goal")
        .unwrap()
        .expect("goal row survives");
    assert_eq!(read, goal);
    assert_eq!(
        read.paused_reason,
        Some(shared::goal::GoalParkReason::VerifierUnavailable)
    );
    assert_eq!(read.iteration_ceiling, Some(28));
    assert_eq!(read.resume_count, 2);
    assert_eq!(read.auto_resume_count, 1);

    // Events + verdicts append and read back newest-first.
    store
        .insert_session_goal_event("s-goal", "set", r#"{"by":"operator"}"#)
        .unwrap();
    store
        .insert_session_goal_event(
            "s-goal",
            "status_updated",
            r#"{"from":"active","to":"paused"}"#,
        )
        .unwrap();
    let events = store.list_session_goal_events("s-goal", 10).unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].kind, "status_updated");

    store
        .insert_session_goal_verification(&shared::goal::SessionGoalVerification {
            id: "v1".to_string(),
            session_id: "s-goal".to_string(),
            iteration: 3,
            run_id: Some("run-9".to_string()),
            passed: false,
            reason: "suite never ran".to_string(),
            next_action: Some("run the tests".to_string()),
            source: shared::goal::GoalVerificationSource::Verifier,
            created_at: now,
        })
        .unwrap();
    let verdict = store
        .latest_session_goal_verification("s-goal")
        .unwrap()
        .expect("verdict survives");
    assert!(!verdict.passed);
    assert_eq!(verdict.next_action.as_deref(), Some("run the tests"));
    assert_eq!(
        verdict.source,
        shared::goal::GoalVerificationSource::Verifier
    );
    // The per-run watermark is exact: another run has no verdict of its own.
    assert!(store
        .session_goal_verification_for_run("s-goal", "run-9")
        .unwrap()
        .is_some());
    assert!(store
        .session_goal_verification_for_run("s-goal", "run-10")
        .unwrap()
        .is_none());

    // Retention prunes old event rows only.
    store
        .delete_goal_events_before(&(chrono::Utc::now() + chrono::Duration::days(1)).to_rfc3339())
        .unwrap();
    assert!(store
        .list_session_goal_events("s-goal", 10)
        .unwrap()
        .is_empty());
    assert!(store.get_session_goal("s-goal").unwrap().is_some());

    // Clear removes the row; the session delete cascade is schema-level.
    assert!(store.delete_session_goal("s-goal").unwrap());
    assert!(store.get_session_goal("s-goal").unwrap().is_none());
}

#[test]
fn v68_migration_adds_goal_park_reason_and_advances() {
    // A real v68 database has no park-reason columns and no verification
    // source: the migration must add all six while leaving an existing goal
    // row readable (the operator's parked goal must not lose its counters, and
    // a pre-existing verdict must read as a machine verdict).
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let conn = open_connection(&path).unwrap();
    // Build the pre-v69 shape straight from the authoritative schema with the
    // v69 additions stripped — the anchors keep the surgery honest: if a line
    // moves, this test fails instead of silently testing a v69 database.
    let schema = include_str!("../../migrations/schema.sql");
    let mut without = schema.to_string();
    for (start_anchor, end_anchor) in [
        (
            "    -- Why the goal is parked",
            "    resume_count          INTEGER NOT NULL DEFAULT 0 CHECK (resume_count >= 0),\n",
        ),
        (
            "    -- Who passed judgement:",
            "    source      TEXT NOT NULL DEFAULT 'verifier' CHECK (\n                    source IN ('verifier', 'operator', 'checklist')),\n",
        ),
    ] {
        let start = without
            .find(start_anchor)
            .unwrap_or_else(|| panic!("schema.sql no longer declares {start_anchor:?}"));
        let end = without
            .find(end_anchor)
            .map(|at| at + end_anchor.len())
            .unwrap_or_else(|| panic!("schema.sql no longer declares {end_anchor:?}"));
        without = format!("{}{}", &without[..start], &without[end..]);
    }
    conn.execute_batch(&without).unwrap();
    conn.execute(
        "INSERT INTO sessions (id, created_at, updated_at, title, metadata_json)
         VALUES ('s-goal', '2026-09-01T00:00:00Z', '2026-09-01T00:00:00Z', NULL, '{}')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO session_goals (
             session_id, objective, status, tokens_used, iteration,
             consecutive_failures, consecutive_verifier_failures, created_at, updated_at)
         VALUES ('s-goal', 'ship it', 'paused', 459361, 10, 2, 0,
                 '2026-09-01T00:00:00Z', '2026-09-01T00:00:00Z')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO session_goal_verifications
             (id, session_id, iteration, run_id, passed, reason, created_at)
         VALUES ('v1', 's-goal', 1, 'run-1', 0, 'suite never ran',
                 '2026-09-01T00:00:00Z')",
        [],
    )
    .unwrap();
    conn.execute("DELETE FROM schema_migrations", []).unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![68])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    drop(conn);

    let goal = store
        .get_session_goal("s-goal")
        .unwrap()
        .expect("pre-migration goal row survives");
    assert_eq!(goal.status, shared::goal::GoalStatus::Paused);
    assert_eq!(goal.tokens_used, 459_361);
    assert_eq!(goal.iteration, 10);
    assert_eq!(goal.consecutive_failures, 2);
    // The new columns default: no park reason recorded (the pre-migration row
    // never had one), no per-goal ceiling, zero resumes.
    assert_eq!(goal.paused_reason, None);
    assert_eq!(goal.paused_detail, None);
    assert_eq!(goal.paused_at, None);
    assert_eq!(goal.iteration_ceiling, None);
    assert_eq!(goal.resume_count, 0);
    // A row written before the column existed is a machine verdict.
    let verdict = store
        .latest_session_goal_verification("s-goal")
        .unwrap()
        .expect("pre-migration verdict survives");
    assert_eq!(
        verdict.source,
        shared::goal::GoalVerificationSource::Verifier
    );
}

#[test]
fn set_provider_profile_role_touches_only_the_role() {
    // The role switch is a usage-time write, so it must not round-trip the
    // profile: a name, model, or endpoint that changed underneath it would make
    // the toggle a destructive edit. Unknown ids report the miss.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();
    let conn = open_connection(&path).unwrap();
    conn.execute(
        "INSERT INTO provider_profiles (id, display_name, display_name_custom, model, role, base_url)
         VALUES ('ds_pro', 'Night Shift', 1, 'deepseek-v4.1-flash', 'big', 'https://api.deepseek.com/v1')",
        [],
    )
    .unwrap();
    drop(conn);

    assert!(store.set_provider_profile_role("ds_pro", "small").unwrap());
    let conn = open_connection(&path).unwrap();
    let (role, name, custom, model, base_url): (String, String, i64, String, String) = conn
        .query_row(
            "SELECT role, display_name, display_name_custom, model, base_url
             FROM provider_profiles WHERE id = 'ds_pro'",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(role, "small");
    assert_eq!(name, "Night Shift");
    assert_eq!(custom, 1);
    assert_eq!(model, "deepseek-v4.1-flash");
    assert_eq!(base_url, "https://api.deepseek.com/v1");

    assert!(!store.set_provider_profile_role("ghost", "big").unwrap());
}

#[test]
fn open_connection_pragmas_sets_busy_timeout_before_any_writing_pragma() {
    // r2d2 creates its initial connections concurrently; `journal_mode = WAL`
    // is a write to the database header. If busy_timeout is applied after it,
    // a racing connection fails instantly with SQLITE_BUSY instead of waiting
    // (observed live: two `ERROR r2d2: database is locked` lines on every
    // fresh-database boot). The wait budget must exist before any PRAGMA that
    // can take a write lock.
    let batch = sql("open_connection_pragmas", &[]);
    let busy = batch
        .find("PRAGMA busy_timeout")
        .expect("busy_timeout missing");
    for pragma in [
        "journal_mode",
        "synchronous",
        "wal_autocheckpoint",
        "journal_size_limit",
    ] {
        let at = batch
            .find(&format!("PRAGMA {pragma}"))
            .unwrap_or_else(|| panic!("PRAGMA {pragma} missing from open_connection_pragmas"));
        assert!(
            busy < at,
            "PRAGMA busy_timeout must precede PRAGMA {pragma}: the wait budget must exist before any pragma that can take a write lock"
        );
    }
}

#[test]
fn session_message_count_counter_tracks_append_truncate_and_fork() {
    // `sessions.message_count` is the read path for list views and history
    // length, so it must equal the row count after every write shape that
    // adds or removes messages. Each assertion cross-checks against a raw
    // COUNT(*) — the counter is only useful if it agrees with the rows.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();
    let session = "counted-session".to_string();
    seed_session(&store, &session);

    let assert_matches_rows = |expected: i64| {
        let conn = store.conn().unwrap();
        let rows: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM messages WHERE session_id = ?1",
                params![session],
                |row| row.get(0),
            )
            .unwrap();
        let stored: i64 = conn
            .query_row(
                &sql("read_session_message_count", &[]),
                params![session],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(rows, expected, "raw row count");
        assert_eq!(stored, expected, "denormalized counter");
    };

    for index in 0..3 {
        store
            .append_message(&session, &Message::user(format!("turn {index}")))
            .unwrap();
    }
    assert_matches_rows(3);
    assert_eq!(store.message_count(&session).unwrap(), 3);
    assert_eq!(
        store
            .session_message_summary(&session)
            .unwrap()
            .message_count,
        3
    );

    // Truncating from index 1 drops two rows (index 1 and 2).
    let removed = store.truncate_messages_from_index(&session, 1).unwrap();
    assert_eq!(removed, 2);
    assert_matches_rows(1);
    assert_eq!(store.message_count(&session).unwrap(), 1);

    // A fork seeds its own session row and copies N messages: the counter
    // starts from the new row's default and must land on N.
    let fork = "forked-session".to_string();
    let copied = store
        .create_session_with_messages(
            &fork,
            &SessionMetadata::new(),
            &[Message::user("a"), Message::assistant("b")],
        )
        .unwrap();
    assert_eq!(copied, 2);
    let conn = store.conn().unwrap();
    let stored: i64 = conn
        .query_row(
            &sql("read_session_message_count", &[]),
            params![fork],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stored, 2);

    // A message-less session reports 0 rather than erroring.
    let empty = "empty-session".to_string();
    seed_session(&store, &empty);
    assert_eq!(store.message_count(&empty).unwrap(), 0);
}

#[test]
fn v66_migration_backfills_session_message_count_and_advances() {
    // A real v66 database predates the denormalized counter, so the migration
    // must both add the column and seed it from the rows already stored —
    // an upgraded database's list view has to report the same counts as a
    // fresh one.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let conn = open_connection(&path).unwrap();
    // Build the pre-v67 shape straight from the authoritative schema with the
    // one column removed — `ALTER TABLE ... DROP COLUMN` can't express this
    // (the table's generated columns leave a dangling separator when the
    // trailing column is dropped). The assert keeps the surgery honest: if the
    // schema line moves, this test fails instead of silently testing a v67 DB.
    let schema = include_str!("../../migrations/schema.sql");
    let start_anchor = ",\n    -- Messages in this session (v67)";
    let end_anchor = "message_count INTEGER NOT NULL DEFAULT 0";
    let start = schema.find(start_anchor).unwrap_or_else(|| {
        panic!("schema.sql no longer declares the v67 sessions.message_count column")
    });
    let end = schema
        .find(end_anchor)
        .map(|at| at + end_anchor.len())
        .unwrap_or_else(|| {
            panic!("schema.sql no longer declares the v67 sessions.message_count column")
        });
    let without_column = format!("{}{}", &schema[..start], &schema[end..]);
    conn.execute_batch(&without_column).unwrap();
    for index in 0..3 {
        conn.execute(
            "INSERT INTO sessions (id, created_at, updated_at, title, metadata_json)
             VALUES (?1, ?2, ?2, NULL, '{}')",
            params![format!("s{index}"), "2026-09-01T00:00:00Z"],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO messages (session_id, role, content, timestamp)
         VALUES ('s0', 'user', 'one', '2026-09-01T00:00:00Z')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO messages (session_id, role, content, timestamp)
         VALUES ('s0', 'assistant', 'two', '2026-09-01T00:00:01Z')",
        [],
    )
    .unwrap();
    conn.execute("DELETE FROM schema_migrations", []).unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![66])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    let counts: Vec<i64> = conn
        .prepare("SELECT id, message_count FROM sessions ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get(1))
        .unwrap()
        .collect::<std::result::Result<Vec<_>, _>>()
        .unwrap();
    // s0 gains the two rows it already had; the two empty sessions stay at 0.
    assert_eq!(counts, vec![2, 0, 0]);
}

#[test]
fn sweep_predicates_use_their_indexes() {
    // W5.1: the retention sweeps and the run reapers predicate on columns no
    // other index leads with. An index the planner does not choose buys
    // nothing, so assert on the QUERY PLAN rather than on the index's
    // existence — and assert the positive plan (a scan here means a
    // full-table pass while holding a pool connection).
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();
    let conn = store.conn().unwrap();

    let plan = |sql_text: &str| -> String {
        let mut stmt = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {sql_text}"))
            .unwrap();
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(3))
            .unwrap()
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap();
        rows.join(" | ")
    };

    let events =
        plan(&sql("delete_agent_run_events_before", &[]).replace("?1", "'2026-01-01T00:00:00Z'"));
    assert!(
        events.contains("idx_agent_run_events_created"),
        "retention must range-scan events by created_at: {events}"
    );
    let steps =
        plan(&sql("delete_agent_run_steps_before", &[]).replace("?1", "'2026-01-01T00:00:00Z'"));
    assert!(
        steps.contains("idx_agent_run_steps_started"),
        "retention must range-scan steps by started_at: {steps}"
    );
    let receipts =
        plan(&sql("delete_flight_receipts_before", &[]).replace("?1", "'2026-01-01T00:00:00Z'"));
    assert!(
        receipts.contains("idx_agent_flight_receipts_updated"),
        "receipt retention must range-scan updated_at: {receipts}"
    );
    let running =
        plan("SELECT run_id, session_id FROM agent_runs WHERE status IN ('running', 'blocked')");
    assert!(
        running.contains("idx_agent_runs_status"),
        "the startup re-queue sweep must seek by status: {running}"
    );
    let zombies = plan("SELECT run_id, session_id FROM agent_runs WHERE status = 'running'");
    assert!(
        zombies.contains("idx_agent_runs_status"),
        "the zombie reaper's candidate list must seek by status: {zombies}"
    );
}

#[test]
fn v67_migration_adds_sweep_indexes_and_advances() {
    // A real v67 database predates the sweep-predicate indexes; the migration
    // is index-only (no column or row changes), so the guard is that the
    // version advances and every index exists afterwards.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    for index in [
        "idx_agent_run_events_created",
        "idx_agent_run_steps_started",
        "idx_agent_runs_status",
    ] {
        conn.execute(&format!("DROP INDEX IF EXISTS {index}"), [])
            .unwrap();
    }
    conn.execute("DELETE FROM schema_migrations", []).unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![67])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    for index in [
        "idx_agent_run_events_created",
        "idx_agent_run_steps_started",
        "idx_agent_runs_status",
    ] {
        let present: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = ?1",
                params![index],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(present, 1, "{index} must exist after the v67 → v68 merge");
    }
}

/// W5.6: what the FTS5 trigram triggers cost per message insert.
///
/// `messages_fts` is kept in sync by AFTER INSERT/UPDATE/DELETE triggers, so
/// every append pays the index write inside its own transaction (the append
/// path commits one transaction per message, and the agent loop appends on
/// every turn boundary — the write amplification the desktop sees as "the UI
/// lags while streaming"). This measures the delta between a store with the
/// triggers and the same store with them dropped, on realistic message sizes,
/// so a decision to move the index to deferred/external-content sync is based
/// on a number rather than on the trigger's existence.
///
/// Run: `OXAGENT_PERF_BENCH=1 cargo test -p memory --release fts_trigger_cost -- --ignored --nocapture`
#[test]
#[ignore = "measurement: run with OXAGENT_PERF_BENCH=1 cargo test -p memory --release fts_trigger_cost -- --ignored --nocapture"]
fn fts_trigger_cost_per_append() {
    if std::env::var("OXAGENT_PERF_BENCH").is_err() {
        eprintln!("fts_trigger_cost_per_append: skipped (set OXAGENT_PERF_BENCH=1 to run).");
        return;
    }
    const MESSAGES: usize = 400;

    // Roughly a long assistant turn: mostly prose, some code punctuation.
    let body = |index: usize| {
        let paragraph = format!(
            "Turn {index}: the runner persists each tool result as the wire view, \
             spooling the full output to .oxagent/spool/<session>/<id>.txt so a \
             multi-hundred-KB body never lands in the messages row. \
             fn main() {{ println!(\"{index}\"); }} "
        );
        paragraph.repeat(6)
    };

    let measure = |drop_triggers: bool| -> (std::time::Duration, std::time::Duration) {
        let dir = tempdir().unwrap();
        let path = dir.path().join("memory.db");
        let store = SqliteMemoryStore::new(&path).unwrap();
        store.initialize().unwrap();
        if drop_triggers {
            let conn = store.conn().unwrap();
            for trigger in [
                "messages_fts_insert",
                "messages_fts_update",
                "messages_fts_delete",
            ] {
                conn.execute(&format!("DROP TRIGGER IF EXISTS {trigger}"), [])
                    .unwrap();
            }
        }
        let session = "fts-bench".to_string();
        seed_session(&store, &session);
        let started = std::time::Instant::now();
        for index in 0..MESSAGES {
            store
                .append_message(&session, &Message::assistant(body(index)))
                .unwrap();
        }
        let total = started.elapsed();
        (total, total / MESSAGES as u32)
    };

    let (with_triggers, with_per) = measure(false);
    let (without_triggers, without_per) = measure(true);
    eprintln!("\n=== FTS trigram trigger cost per message append ({MESSAGES} messages) ===");
    eprintln!("  with triggers:    total={with_triggers:?}  per-append={with_per:?}");
    eprintln!("  without triggers: total={without_triggers:?}  per-append={without_per:?}");
    eprintln!(
        "  trigger cost:     {:.2}µs/append ({:.1}× the no-trigger append)",
        (with_per.as_secs_f64() - without_per.as_secs_f64()) * 1_000_000.0,
        with_per.as_secs_f64() / without_per.as_secs_f64().max(f64::EPSILON),
    );
    // The measurement only asserts that both paths completed; the numbers are
    // the output.
    assert!(with_per > std::time::Duration::ZERO);
}

#[test]
fn v72_database_migrates_to_v73_with_devices() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v72.db");
    // Build a database at the CURRENT schema, then re-stamp it to v72 so the
    // 72 → 73 merge is the only migration left to run (merges are tolerant of
    // pre-existing objects, which is what makes this simulation honest).
    {
        let mut conn = open_connection(&path).unwrap();
        initialize_schema(&mut conn).unwrap();
        conn.execute("DELETE FROM schema_migrations", []).unwrap();
        conn.execute("INSERT INTO schema_migrations (version) VALUES (72)", [])
            .unwrap();
    }
    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();
    let conn = open_connection(&path).unwrap();
    // The chain runs every registered merge, so the re-stamped v72 database
    // lands at CURRENT (72 → 73 created the devices table; later merges ran
    // after it).
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    let mut stmt = conn.prepare("PRAGMA table_info(devices)").unwrap();
    let columns: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .unwrap()
        .collect::<std::result::Result<Vec<_>, _>>()
        .unwrap();
    for expected in [
        "device_id",
        "name",
        "token_hash",
        "created_at",
        "revoked_at",
    ] {
        assert!(
            columns.iter().any(|column| column == expected),
            "devices.{expected} missing after migration: {columns:?}"
        );
    }
}

/// v76: the efficiency + ablation merge advances a real pre-v76 database to
/// the current version — a benchmark cell written under the old schema
/// survives with cache-unknown defaults (0 breakdown calls) and no price,
/// and the new harness_snapshots table + ablation columns come online.
#[test]
fn v76_migration_adds_efficiency_columns_and_advances_to_current() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    conn.execute_batch(
        "INSERT INTO benchmarks (benchmark_id, name, version, created_at, updated_at)
             VALUES ('b', 'Bench', 1, '2026-09-23T00:00:00Z', '2026-09-23T00:00:00Z');
         INSERT INTO benchmark_tasks (task_id, benchmark_id, ordinal, name, prompt,
             fixture_kind, created_at, updated_at)
         VALUES ('t', 'b', 1, 'Task', 'prompt', 'inline', '2026-09-23T00:00:00Z',
                 '2026-09-23T00:00:00Z');
         INSERT INTO benchmark_runs (run_id, benchmark_id, status, started_at, created_at, updated_at)
         VALUES ('r', 'b', 'complete', '2026-09-23T00:00:00Z', '2026-09-23T00:00:00Z',
                 '2026-09-23T00:00:00Z');
         INSERT INTO benchmark_task_runs (
             task_run_id, run_id, task_id, target_agent, status, prompt_tokens,
             completion_tokens, total_tokens, created_at, updated_at)
         VALUES ('cell', 'r', 't', 'legacy-model', 'passed', 100, 20, 120,
                 '2026-09-23T00:00:00Z', '2026-09-23T00:00:00Z');",
    )
    .unwrap();
    // Simulate the pre-v76 shape: drop everything the v76 merge adds, then
    // pin the version at 75. The index on a dropped column must go first.
    // Only one benchmark_runs column is dropped: SQLite's DROP COLUMN
    // rewrites the table's stored SQL, and a second drop on this table hits
    // "incomplete input" after that rewrite (reproduced on 3.45–3.51). The
    // surviving arm_name exercises the merge's tolerant ADD-skip instead.
    conn.execute_batch(
        "DROP INDEX IF EXISTS idx_benchmark_runs_ablation_group;
         ALTER TABLE benchmark_task_runs DROP COLUMN cached_input_tokens;
         ALTER TABLE benchmark_task_runs DROP COLUMN cache_write_tokens;
         ALTER TABLE benchmark_task_runs DROP COLUMN cache_miss_tokens;
         ALTER TABLE benchmark_task_runs DROP COLUMN cache_breakdown_calls;
         ALTER TABLE benchmark_task_runs DROP COLUMN estimated_cost_usd;
         ALTER TABLE benchmark_task_runs DROP COLUMN pricing_revision;
         ALTER TABLE benchmark_runs DROP COLUMN ablation_group_id;
         ALTER TABLE agent_runs DROP COLUMN harness_snapshot_id;
         DROP TABLE harness_snapshots;",
    )
    .unwrap();
    conn.execute("DELETE FROM schema_migrations", []).unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![75])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();
    assert_eq!(store.schema_version().unwrap(), SQLITE_SCHEMA_VERSION);

    let conn = store.conn().unwrap();
    let (cached, calls, cost, revision): (i64, i64, Option<f64>, Option<String>) = conn
        .query_row(
            "SELECT cached_input_tokens, cache_breakdown_calls, estimated_cost_usd,
                    pricing_revision
             FROM benchmark_task_runs WHERE task_run_id = 'cell'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    // The surviving row reads as cache-unknown (no breakdown reported) and
    // unpriced — never a measured 0% and never a fabricated dollar amount.
    assert_eq!(cached, 0);
    assert_eq!(calls, 0);
    assert!(cost.is_none());
    assert!(revision.is_none());
    let snapshots_table: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'
             AND name = 'harness_snapshots'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(snapshots_table, 1);
    // Total tokens of the legacy row are untouched by the additive merge.
    let total: i64 = conn
        .query_row(
            "SELECT total_tokens FROM benchmark_task_runs WHERE task_run_id = 'cell'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(total, 120);
}

/// v75 (C4): a real pre-v75 database gains `messages.held` on upgrade —
/// pre-upgrade rows read as ordinary (unheld) turns, and a held turn
/// round-trips through the positional mapper.
#[test]
fn v75_migration_adds_message_held_and_round_trips() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    conn.execute(
        "INSERT INTO sessions (id, created_at, updated_at, metadata_json)
         VALUES ('s', '2026-09-23T00:00:00Z', '2026-09-23T00:00:00Z', '{}')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO messages (session_id, role, content, timestamp)
         VALUES ('s', 'assistant', 'legacy answer', '2026-09-23T00:00:00Z')",
        [],
    )
    .unwrap();
    // Simulate the pre-v75 shape: no held column, version stamped at 74.
    conn.execute("ALTER TABLE messages DROP COLUMN held", [])
        .unwrap();
    conn.execute("DELETE FROM schema_migrations", []).unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![74])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();
    assert_eq!(store.schema_version().unwrap(), SQLITE_SCHEMA_VERSION);

    let legacy = store.read_messages(&"s".to_string()).unwrap();
    assert_eq!(legacy.len(), 1);
    assert!(!legacy[0].held, "pre-v75 rows read as ordinary turns");

    store
        .append_message(
            &"s".to_string(),
            &shared::types::Message {
                id: None,
                role: shared::types::MessageRole::Assistant,
                content: "held answer".to_string(),
                timestamp: chrono::Utc::now(),
                tool_calls: None,
                tool_results: None,
                attachments: Vec::new(),
                tool_call_id: None,
                reasoning_content: None,
                reasoning_ms: None,
                model: None,
                held: true,
                origin: None,
            },
        )
        .unwrap();
    let messages = store.read_messages(&"s".to_string()).unwrap();
    assert_eq!(messages.len(), 2);
    assert!(
        messages[1].held,
        "a held turn round-trips through the mapper"
    );
}

#[test]
fn harness_snapshot_upsert_dedupes_and_run_rows_carry_the_id() {
    // Content addressing: identical effective configs share one row, and a
    // recorded run round-trips its link so an ablation can read which
    // harness each arm executed under.
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();

    let first = store
        .upsert_harness_snapshot(
            "hash-a",
            "{\"posture\":\"balanced\"}",
            "0.4.75",
            Some("abc123def456"),
        )
        .unwrap();
    let dup = store
        .upsert_harness_snapshot(
            "hash-a",
            "{\"posture\":\"balanced\"}",
            "0.4.75",
            Some("abc123def456"),
        )
        .unwrap();
    assert_eq!(first, dup, "identical configs must share a snapshot row");
    let other = store
        .upsert_harness_snapshot("hash-b", "{\"posture\":\"trusted\"}", "0.4.75", None)
        .unwrap();
    assert_ne!(first, other, "different configs get different rows");

    let mut run = AgentRunRecord {
        final_message_id: None,
        run_id: "snap-run".to_string(),
        session_id: "snap-session".to_string(),
        channel: "chat".to_string(),
        user_id: None,
        model: "model-x".to_string(),
        thread_id: "snap-session".to_string(),
        route_mode: None,
        requested_agent: None,
        selected_agent: None,
        status: "completed".to_string(),
        started_at: chrono::Utc::now(),
        finished_at: None,
        final_response: None,
        final_reasoning: None,
        error: None,
        total_tool_calls: 0,
        prompt_tokens: 0,
        completion_tokens: 0,
        total_tokens: 0,
        reported_reasoning_tokens: 0,
        reasoning_tokens_complete: true,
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
        reasoning_effort: None,
        thinking_style: None,
        harness_snapshot_id: None,
        steps: Vec::new(),
        events: Vec::new(),
        command_approvals: Vec::new(),
    };
    run.harness_snapshot_id = Some(first);
    store.record_agent_run(&run).unwrap();

    let loaded = store.get_agent_run("snap-run").unwrap().expect("run row");
    assert_eq!(loaded.harness_snapshot_id, Some(first));

    // A pre-snapshot row (NULL link) still round-trips as None.
    let mut legacy = run.clone();
    legacy.run_id = "legacy-run".to_string();
    legacy.harness_snapshot_id = None;
    store.record_agent_run(&legacy).unwrap();
    let loaded_legacy = store.get_agent_run("legacy-run").unwrap().expect("legacy");
    assert_eq!(loaded_legacy.harness_snapshot_id, None);
}

#[test]
fn events_by_name_and_held_refs_serve_the_audit_reads() {
    // The two `decisions audit` readers: shadow events filtered by name
    // (newest first, bounded) and the hold-corpus (session, message) index.
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();

    let session = "audit-session".to_string();
    {
        let conn = store.conn().unwrap();
        conn.execute(
            "INSERT INTO sessions (id, created_at, updated_at, metadata_json)
             VALUES ('audit-session', '2026-09-23T00:00:00Z', '2026-09-23T00:00:00Z', '{}')",
            [],
        )
        .unwrap();
    }
    let mut run = AgentRunRecord {
        final_message_id: None,
        run_id: "audit-run".to_string(),
        session_id: session.clone(),
        channel: "chat".to_string(),
        user_id: None,
        model: "m".to_string(),
        thread_id: session.clone(),
        route_mode: None,
        requested_agent: None,
        selected_agent: None,
        status: "running".to_string(),
        started_at: chrono::Utc::now(),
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
        reasoning_tokens_complete: true,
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
        harness_snapshot_id: None,
        reasoning_effort: None,
        thinking_style: None,
    };
    run.harness_snapshot_id = None;
    store.record_agent_run(&run).unwrap();
    store
        .record_agent_run_event(&AgentRunEventRecord {
            event_id: "e-shadow-1".to_string(),
            run_id: "audit-run".to_string(),
            session_id: session.clone(),
            name: "oxloop.decision.shadow".to_string(),
            iteration: Some(2),
            message: "shadow p=0.8".to_string(),
            payload: serde_json::json!({"probability": 0.8, "gate_action": "hold"}),
            created_at: chrono::Utc::now(),
        })
        .unwrap();
    store
        .record_agent_run_event(&AgentRunEventRecord {
            event_id: "e-other".to_string(),
            run_id: "audit-run".to_string(),
            session_id: session.clone(),
            name: "oxloop.completion_gate.nudge".to_string(),
            iteration: Some(2),
            message: "nudge".to_string(),
            payload: serde_json::json!({}),
            created_at: chrono::Utc::now(),
        })
        .unwrap();

    let shadow = store
        .read_agent_run_events_by_name("oxloop.decision.shadow", 10)
        .unwrap();
    assert_eq!(shadow.len(), 1, "name filter excludes other events");
    assert_eq!(shadow[0].event_id, "e-shadow-1");
    assert_eq!(
        shadow[0]
            .payload
            .get("probability")
            .and_then(|v| v.as_f64()),
        Some(0.8),
        "payload round-trips for the agreement stats"
    );
    assert!(store
        .read_agent_run_events_by_name("oxloop.never.emitted", 10)
        .unwrap()
        .is_empty());

    // Hold corpus: only held turns index, with their (session, id).
    let held = shared::types::Message {
        id: None,
        role: shared::types::MessageRole::Assistant,
        content: "held answer".to_string(),
        timestamp: chrono::Utc::now(),
        tool_calls: None,
        tool_results: None,
        attachments: Vec::new(),
        tool_call_id: None,
        reasoning_content: None,
        reasoning_ms: None,
        model: None,
        held: true,
        origin: None,
    };
    store.append_message(&session, &held).unwrap();
    let mut unheld = shared::types::Message {
        id: None,
        role: shared::types::MessageRole::Assistant,
        content: "normal answer".to_string(),
        timestamp: chrono::Utc::now(),
        tool_calls: None,
        tool_results: None,
        attachments: Vec::new(),
        tool_call_id: None,
        reasoning_content: None,
        reasoning_ms: None,
        model: None,
        held: false,
        origin: None,
    };
    unheld.held = false;
    store.append_message(&session, &unheld).unwrap();

    let refs = store.read_held_message_refs(10).unwrap();
    assert_eq!(refs.len(), 1, "only held turns index");
    assert_eq!(refs[0].0, session);
    // The indexed id resolves through read_messages (the replay's neighbor
    // reader) to the held turn itself.
    let messages = store.read_messages(&session).unwrap();
    assert!(
        messages
            .iter()
            .any(|m| m.id == Some(refs[0].1) && m.held && m.content == "held answer"),
        "held ref resolves to the held message"
    );
}

// ── F-DP-18/19: the audit checkpoint upsert path (perf-refactor PC-1) ──

fn audit_fixture_step(iteration: usize, now: chrono::DateTime<chrono::Utc>) -> AgentRunStepRecord {
    AgentRunStepRecord {
        iteration,
        llm_content: format!("iteration {iteration} content: {}", "x".repeat(1024)),
        llm_reasoning: Some(format!("reasoning {iteration}: {}", "y".repeat(512))),
        finish_reason: Some("tool_calls".to_string()),
        tool_calls: vec![ToolCall {
            id: format!("call-{iteration}"),
            name: "process_exec".to_string(),
            arguments: serde_json::json!({
                "command": format!("build --step {iteration}"),
                "pad": "p".repeat(1024),
            }),
        }],
        tool_results: vec![ToolResult {
            tool_name: "process_exec".to_string(),
            output: "z".repeat(1024),
            error: None,
            data: None,
        }],
        started_at: now,
        finished_at: Some(now),
        prompt_tokens: 100,
        completion_tokens: 10,
        total_tokens: 110,
        reasoning_tokens: None,
        reasoning_tokens_estimate: None,
        usage_source: "unknown".to_string(),
        provider_attempts: None,
        stream_open_ms: None,
        first_token_ms: None,
        stream_decode_ms: None,
        reasoning_decode_ms: None,
        content_decode_ms: None,
    }
}

#[test]
fn v83_migration_adds_stream_timing_and_round_trips() {
    // A v82-shaped database (agent_run_steps without the stream-timing
    // columns) upgrades in place: the pre-v83 step survives with every
    // window NULL, and a step written after the migration round-trips its
    // measured windows through the full record path.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    conn.execute(
        "INSERT INTO sessions (id, created_at, updated_at, metadata_json)
         VALUES ('s', '2026-08-22T00:00:00Z', '2026-08-22T00:00:00Z', '{}')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO agent_runs (run_id, session_id, channel, model, status, started_at, thread_id)
         VALUES ('legacy-run', 's', 'chat', 'm', 'completed', '2026-08-22T00:00:00Z', 's')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO agent_run_steps (run_id, iteration, llm_content, started_at)
         VALUES ('legacy-run', 0, 'legacy step', '2026-08-22T00:00:00Z')",
        [],
    )
    .unwrap();
    for column in [
        "stream_open_ms",
        "first_token_ms",
        "stream_decode_ms",
        "reasoning_decode_ms",
        "content_decode_ms",
    ] {
        conn.execute(
            &format!("ALTER TABLE agent_run_steps DROP COLUMN {column}"),
            [],
        )
        .unwrap();
    }
    conn.execute("DELETE FROM schema_migrations", []).unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![82])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();
    assert_eq!(store.schema_version().unwrap(), SQLITE_SCHEMA_VERSION);

    // The pre-v83 step survived and reports no timing.
    let runs = store.list_agent_runs(&"s".to_string(), 10, true).unwrap();
    let legacy = runs.iter().find(|r| r.run_id == "legacy-run").unwrap();
    assert_eq!(legacy.steps.len(), 1);
    assert_eq!(legacy.steps[0].llm_content, "legacy step");
    assert_eq!(legacy.steps[0].stream_open_ms, None);
    assert_eq!(legacy.steps[0].first_token_ms, None);
    assert_eq!(legacy.steps[0].stream_decode_ms, None);
    assert_eq!(legacy.steps[0].reasoning_decode_ms, None);
    assert_eq!(legacy.steps[0].content_decode_ms, None);

    // A post-migration step's windows persist and read back.
    let mut run = audit_fixture_run("timed-run", "s", 1, chrono::Utc::now(), "completed");
    run.steps[0].stream_open_ms = Some(90);
    run.steps[0].first_token_ms = Some(340);
    run.steps[0].stream_decode_ms = Some(4_100);
    run.steps[0].reasoning_decode_ms = Some(2_900);
    run.steps[0].content_decode_ms = Some(1_150);
    store.record_agent_run(&run).unwrap();
    let runs = store.list_agent_runs(&"s".to_string(), 10, true).unwrap();
    let timed = runs.iter().find(|r| r.run_id == "timed-run").unwrap();
    assert_eq!(timed.steps[0].stream_open_ms, Some(90));
    assert_eq!(timed.steps[0].first_token_ms, Some(340));
    assert_eq!(timed.steps[0].stream_decode_ms, Some(4_100));
    assert_eq!(timed.steps[0].reasoning_decode_ms, Some(2_900));
    assert_eq!(timed.steps[0].content_decode_ms, Some(1_150));
}

fn audit_fixture_run(
    run_id: &str,
    session_id: &str,
    step_count: usize,
    now: chrono::DateTime<chrono::Utc>,
    status: &str,
) -> AgentRunRecord {
    let mut run = AgentRunRecord {
        final_message_id: None,
        harness_snapshot_id: None,
        thinking_style: None,
        reasoning_effort: None,
        run_id: run_id.to_string(),
        session_id: session_id.to_string(),
        channel: "cli".to_string(),
        user_id: None,
        model: "test-model".to_string(),
        thread_id: session_id.to_string(),
        route_mode: Some("manual".to_string()),
        requested_agent: Some("local".to_string()),
        selected_agent: Some("local".to_string()),
        status: status.to_string(),
        started_at: now,
        finished_at: None,
        final_response: None,
        final_reasoning: None,
        error: None,
        total_tool_calls: step_count,
        steps: Vec::new(),
        events: Vec::new(),
        command_approvals: Vec::new(),
        prompt_tokens: 100 * step_count,
        completion_tokens: 10 * step_count,
        total_tokens: 110 * step_count,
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
    for iteration in 0..step_count {
        run.steps.push(audit_fixture_step(iteration, now));
    }
    run
}

fn audit_dump_rows(conn: &rusqlite::Connection, query: &str) -> Vec<Vec<String>> {
    let mut stmt = conn.prepare(query).unwrap();
    let columns = stmt.column_count();
    let rows = stmt
        .query_map([], |row| {
            (0..columns)
                .map(|index| {
                    Ok(match row.get_ref(index)? {
                        rusqlite::types::ValueRef::Null => "<NULL>".to_string(),
                        rusqlite::types::ValueRef::Integer(value) => value.to_string(),
                        rusqlite::types::ValueRef::Real(value) => value.to_string(),
                        rusqlite::types::ValueRef::Text(value) => {
                            String::from_utf8_lossy(value).to_string()
                        }
                        rusqlite::types::ValueRef::Blob(value) => {
                            format!("<BLOB {}>", value.len())
                        }
                    })
                })
                .collect::<std::result::Result<Vec<_>, _>>()
        })
        .unwrap();
    rows.map(|row| row.unwrap()).collect()
}

/// The checkpoint upsert path must leave `agent_run_steps` and the flight
/// receipt children row-identical to the terminal append-style finalize path
/// after the same sequence of mid-run persists (the directive's parity
/// contract) — mid-run AND after both paths converge through the same final
/// terminal write. `agent_flight_events.event_id` is excluded: the audit
/// mints a fresh UUID per build, so only the row's semantic content is
/// stable across the two write orders.
#[test]
fn audit_checkpoint_mid_run_rows_match_the_replace_path() {
    let now = chrono::Utc::now();
    let session_id = "checkpoint-parity".to_string();
    let checkpoints = 5;

    let dir_replace = tempdir().unwrap();
    let store_replace = SqliteMemoryStore::new(dir_replace.path().join("memory.db")).unwrap();
    store_replace.initialize().unwrap();
    let dir_ckpt = tempdir().unwrap();
    let store_ckpt = SqliteMemoryStore::new(dir_ckpt.path().join("memory.db")).unwrap();
    store_ckpt.initialize().unwrap();
    for store in [&store_replace, &store_ckpt] {
        store
            .upsert_session_metadata(&session_id, &SessionMetadata::new())
            .unwrap();
    }

    let run_id = "run-parity";
    let mut mid_run_replace = None;
    let mut mid_run_ckpt = None;
    for steps_so_far in 1..=checkpoints {
        let run = audit_fixture_run(run_id, &session_id, steps_so_far, now, "running");
        let receipt = crate::FlightReceipt::from_agent_run(&run);
        if steps_so_far == checkpoints {
            mid_run_replace = Some((run.clone(), receipt.clone()));
            mid_run_ckpt = Some((run.clone(), receipt.clone()));
        }
        // (a) the pre-F-DP-18 shape: every checkpoint rewrites everything.
        store_replace.record_agent_run(&run).unwrap();
        store_replace.upsert_flight_receipt(&receipt).unwrap();
        // (b) the checkpoint shape: upsert only the delta.
        store_ckpt.checkpoint_agent_run(&run).unwrap();
        store_ckpt.checkpoint_flight_receipt(&receipt).unwrap();
    }

    // Mid-run row parity at the last checkpoint.
    let conn_replace = store_replace.conn().unwrap();
    let conn_ckpt = store_ckpt.conn().unwrap();
    let table_queries = [
        "SELECT * FROM agent_run_steps ORDER BY iteration",
        "SELECT * FROM agent_runs ORDER BY run_id",
        "SELECT * FROM agent_flight_tool_calls ORDER BY ordinal",
        "SELECT * FROM agent_flight_command_approvals ORDER BY approval_id",
        "SELECT receipt_id, ordinal, name, iteration, message, payload_json, created_at FROM agent_flight_events ORDER BY ordinal",
        "SELECT * FROM agent_flight_skills ORDER BY ordinal",
    ];
    for query in table_queries {
        let from_replace = audit_dump_rows(&conn_replace, query);
        let from_ckpt = audit_dump_rows(&conn_ckpt, query);
        assert_eq!(from_replace, from_ckpt, "mid-run divergence in {query}");
    }
    // The inspectability contract: the checkpoint path's rows carry every
    // step persisted so far.
    assert_eq!(
        audit_dump_rows(&conn_ckpt, "SELECT COUNT(*) FROM agent_run_steps").len(),
        1
    );
    let count: i64 = conn_ckpt
        .query_row(
            "SELECT COUNT(*) FROM agent_run_steps WHERE run_id = ?1",
            params![run_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, checkpoints as i64);
    drop(conn_replace);
    drop(conn_ckpt);

    // Both paths converge through the same terminal write — the end-state
    // authority — and the rows stay identical.
    let (mut final_run_replace, final_receipt_replace) = mid_run_replace.take().unwrap();
    final_run_replace.status = "completed".to_string();
    final_run_replace.finished_at = Some(now);
    let final_receipt_replace = {
        let mut receipt = final_receipt_replace;
        receipt.status = "completed".to_string();
        receipt
    };
    store_replace.record_agent_run(&final_run_replace).unwrap();
    store_replace
        .upsert_flight_receipt(&final_receipt_replace)
        .unwrap();

    let (mut final_run_ckpt, final_receipt_ckpt) = mid_run_ckpt.take().unwrap();
    final_run_ckpt.status = "completed".to_string();
    final_run_ckpt.finished_at = Some(now);
    let final_receipt_ckpt = {
        let mut receipt = final_receipt_ckpt;
        receipt.status = "completed".to_string();
        receipt
    };
    store_ckpt.record_agent_run(&final_run_ckpt).unwrap();
    store_ckpt
        .upsert_flight_receipt(&final_receipt_ckpt)
        .unwrap();

    let conn_replace = store_replace.conn().unwrap();
    let conn_ckpt = store_ckpt.conn().unwrap();
    for query in table_queries {
        let from_replace = audit_dump_rows(&conn_replace, query);
        let from_ckpt = audit_dump_rows(&conn_ckpt, query);
        assert_eq!(from_replace, from_ckpt, "terminal divergence in {query}");
    }
}

/// The terminal finalize is append-style (C3): re-finalizing a
/// checkpointed receipt lands content-identical rows without a delete-all
/// sweep, a cold single-write store lands the same rows, and a shorter
/// re-finalize removes exactly the ordinal-keyed rows past the new
/// high-water — the end-state authority for length.
#[test]
fn terminal_finalize_is_append_style_and_reconciles_length() {
    let now = chrono::Utc::now();
    let session_id = "finalize-append".to_string();

    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    store
        .upsert_session_metadata(&session_id, &SessionMetadata::new())
        .unwrap();

    let run = audit_fixture_run("run-append", &session_id, 2, now, "running");
    let receipt = crate::FlightReceipt::from_agent_run(&run);
    let receipt_id = receipt.receipt_id.clone();
    store.checkpoint_flight_receipt(&receipt).unwrap();
    let count = |store: &SqliteMemoryStore, table: &str| -> i64 {
        store
            .conn()
            .unwrap()
            .query_row(
                &format!("SELECT COUNT(*) FROM {table} WHERE receipt_id = '{receipt_id}'"),
                [],
                |row| row.get(0),
            )
            .unwrap()
    };
    let mid_calls = count(&store, "agent_flight_tool_calls");
    assert!(mid_calls > 0, "the checkpoint wrote the children");

    // Re-finalize the same content: the rows survive, unchanged, and a cold
    // store that saw only one finalize matches row-for-row.
    store.upsert_flight_receipt(&receipt).unwrap();
    let dir_cold = tempdir().unwrap();
    let store_cold = SqliteMemoryStore::new(dir_cold.path().join("memory.db")).unwrap();
    store_cold.initialize().unwrap();
    store_cold
        .upsert_session_metadata(&session_id, &SessionMetadata::new())
        .unwrap();
    store_cold.upsert_flight_receipt(&receipt).unwrap();
    let queries = [
        "SELECT receipt_id, ordinal, iteration, tool_name, arguments_json, result_text, success, started_at, finished_at FROM agent_flight_tool_calls",
        "SELECT receipt_id, ordinal, command, success, exit_code, output, executed_at FROM agent_flight_verifications",
        "SELECT receipt_id, ordinal, event_id, name, iteration, message, payload_json, created_at FROM agent_flight_events",
    ];
    for query in queries {
        assert_eq!(
            audit_dump_rows(&store.conn().unwrap(), query),
            audit_dump_rows(&store_cold.conn().unwrap(), query),
            "re-finalize must be row-identical to a single write: {query}"
        );
    }
    assert_eq!(count(&store, "agent_flight_tool_calls"), mid_calls);

    // A shorter re-finalize drops exactly the rows past the new high-water —
    // including a whole table — and again matches the cold single write.
    let mut shrunk = receipt.clone();
    shrunk.tool_calls.truncate(1);
    shrunk.events.clear();
    store.upsert_flight_receipt(&shrunk).unwrap();
    store_cold.upsert_flight_receipt(&shrunk).unwrap();
    assert_eq!(
        count(&store, "agent_flight_tool_calls"),
        1,
        "rows past the new high-water go"
    );
    assert_eq!(
        count(&store, "agent_flight_events"),
        0,
        "a fully cleared table goes"
    );
    for query in queries {
        assert_eq!(
            audit_dump_rows(&store.conn().unwrap(), query),
            audit_dump_rows(&store_cold.conn().unwrap(), query),
            "shrunken finalize must match the cold write: {query}"
        );
    }
}

/// The combined audit checkpoint (`checkpoint_agent_audit`) must land the
/// exact rows the two separate checkpoint calls land — the runner writes the
/// pair once per iteration, and the merge into one transaction changes the
/// commit count, never the rows.
#[test]
fn combined_audit_checkpoint_matches_the_separate_checkpoints() {
    let now = chrono::Utc::now();
    let session_id = "checkpoint-one-tx".to_string();

    let dir_combined = tempdir().unwrap();
    let store_combined = SqliteMemoryStore::new(dir_combined.path().join("memory.db")).unwrap();
    store_combined.initialize().unwrap();
    let dir_separate = tempdir().unwrap();
    let store_separate = SqliteMemoryStore::new(dir_separate.path().join("memory.db")).unwrap();
    store_separate.initialize().unwrap();
    for store in [&store_combined, &store_separate] {
        store
            .upsert_session_metadata(&session_id, &SessionMetadata::new())
            .unwrap();
    }

    for steps_so_far in 1..=3 {
        let run = audit_fixture_run("run-one-tx", &session_id, steps_so_far, now, "running");
        let receipt = crate::FlightReceipt::from_agent_run(&run);
        store_separate.checkpoint_agent_run(&run).unwrap();
        store_separate.checkpoint_flight_receipt(&receipt).unwrap();
        store_combined
            .checkpoint_agent_audit(&run, &receipt)
            .unwrap();
    }

    let queries = [
        "SELECT * FROM agent_runs ORDER BY run_id",
        "SELECT * FROM agent_run_steps ORDER BY iteration",
        "SELECT * FROM agent_flight_receipts ORDER BY receipt_id",
        "SELECT receipt_id, ordinal, iteration, tool_name, arguments_json, result_text, success, started_at, finished_at FROM agent_flight_tool_calls ORDER BY ordinal",
        "SELECT receipt_id, ordinal, event_id, name, iteration, message, payload_json, created_at FROM agent_flight_events ORDER BY ordinal",
    ];
    let conn_combined = store_combined.conn().unwrap();
    let conn_separate = store_separate.conn().unwrap();
    for query in queries {
        assert_eq!(
            audit_dump_rows(&conn_combined, query),
            audit_dump_rows(&conn_separate, query),
            "the combined checkpoint diverged from the separate pair: {query}"
        );
    }
}

/// The perf drill behind PC-1's metric: a fixed 197-step run driven through
/// (a) the terminal replace shape at every checkpoint and (b) the checkpoint
/// upsert shape. Prints elapsed time and WAL watermark for both. Ignored by
/// default so CI carries no perf variance — run explicitly when measuring.
#[test]
#[ignore = "perf drill — run explicitly when measuring"]
fn audit_persist_checkpoint_drill() {
    let now = chrono::Utc::now();
    let session_id = "checkpoint-drill".to_string();
    const STEPS: usize = 197;

    let dir_replace = tempdir().unwrap();
    let path_replace = dir_replace.path().join("memory.db");
    let store_replace = SqliteMemoryStore::new(&path_replace).unwrap();
    store_replace.initialize().unwrap();
    let dir_ckpt = tempdir().unwrap();
    let path_ckpt = dir_ckpt.path().join("memory.db");
    let store_ckpt = SqliteMemoryStore::new(&path_ckpt).unwrap();
    store_ckpt.initialize().unwrap();
    for store in [&store_replace, &store_ckpt] {
        store
            .upsert_session_metadata(&session_id, &SessionMetadata::new())
            .unwrap();
    }

    let timed = |store: &SqliteMemoryStore, db_path: &std::path::Path, checkpoint_shape: bool| {
        let started = std::time::Instant::now();
        for steps_so_far in 1..=STEPS {
            let run = audit_fixture_run("run-drill", &session_id, steps_so_far, now, "running");
            let receipt = crate::FlightReceipt::from_agent_run(&run);
            if checkpoint_shape {
                store.checkpoint_agent_run(&run).unwrap();
                store.checkpoint_flight_receipt(&receipt).unwrap();
            } else {
                store.record_agent_run(&run).unwrap();
                store.upsert_flight_receipt(&receipt).unwrap();
            }
        }
        let elapsed = started.elapsed();
        let wal_bytes = std::fs::metadata(format!("{}-wal", db_path.display()))
            .map(|meta| meta.len())
            .unwrap_or(0);
        (elapsed, wal_bytes)
    };

    let (replace_elapsed, replace_wal) = timed(&store_replace, &path_replace, false);
    let (ckpt_elapsed, ckpt_wal) = timed(&store_ckpt, &path_ckpt, true);
    println!(
        "audit drill, {STEPS} steps — replace path: {replace_elapsed:?}, WAL {replace_wal} B | \
         checkpoint path: {ckpt_elapsed:?}, WAL {ckpt_wal} B"
    );
    assert!(
        ckpt_elapsed < replace_elapsed,
        "checkpoint path must beat the per-checkpoint replace path"
    );
}

#[test]
fn v78_database_migrates_to_v79_with_push_subscriptions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v78.db");
    // Build a database at the CURRENT schema, then re-stamp it to v73 so the
    // 78 → 79 merge is the only migration left to run (merges are tolerant of
    // pre-existing objects, which is what makes this simulation honest).
    {
        let mut conn = open_connection(&path).unwrap();
        initialize_schema(&mut conn).unwrap();
        conn.execute("DELETE FROM schema_migrations", []).unwrap();
        conn.execute("INSERT INTO schema_migrations (version) VALUES (78)", [])
            .unwrap();
    }
    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();
    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    let mut stmt = conn
        .prepare("PRAGMA table_info(push_subscriptions)")
        .unwrap();
    let columns: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .unwrap()
        .collect::<std::result::Result<Vec<_>, _>>()
        .unwrap();
    for expected in [
        "endpoint",
        "device_id",
        "p256dh",
        "auth",
        "created_at",
        "last_push_at",
    ] {
        assert!(
            columns.iter().any(|column| column == expected),
            "push_subscriptions.{expected} missing after migration: {columns:?}"
        );
    }
    let mut stmt = conn
        .prepare(
            "SELECT name FROM sqlite_master WHERE type = 'index' \
             AND name = 'idx_push_subscriptions_device'",
        )
        .unwrap();
    assert!(
        stmt.exists([]).unwrap(),
        "the device index must survive the merge"
    );
}

#[test]
fn provider_thinking_rows_accept_the_max_tier_and_lagging_styles() {
    // v80 widened both provider CHECKs: the vendor `max` reasoning tier is
    // storable, and the deepseek_thinking/numeric_effort styles (in the
    // enum since the outbound thinking control shipped) no longer trip the
    // constraint that lagged them.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    conn.execute(
        "INSERT INTO provider_connections \
         (id, display_name, base_url, reasoning_effort, thinking_style) \
         VALUES ('c1', 'deepseek', 'https://openrouter.ai/api/v1', 'max', \
         'deepseek_thinking')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO provider_profiles \
         (id, display_name, model, reasoning_effort, thinking_style) \
         VALUES ('p1', 'deepseek v4.1 flash', 'deepseek/deepseek-v4.1-flash', \
         'max', 'deepseek_thinking')",
        [],
    )
    .unwrap();
    let stored: (String, String) = conn
        .query_row(
            "SELECT reasoning_effort, thinking_style FROM provider_profiles \
             WHERE id = 'p1'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(stored, ("max".to_string(), "deepseek_thinking".to_string()));
}

#[test]
fn provider_thinking_rows_accept_the_glm_effort_style() {
    // v81 widened both thinking_style CHECKs again: the GLM-5.3 always-on
    // effort dialect (`glm_effort`) is pinnable on connections and profiles.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    conn.execute(
        "INSERT INTO provider_connections \
         (id, display_name, base_url, thinking_style) \
         VALUES ('c1', 'glm', 'https://api.z.ai/api/paas/v4', 'glm_effort')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO provider_profiles \
         (id, display_name, model, reasoning_effort, thinking_style) \
         VALUES ('p1', 'glm-5.3', 'glm-5.3', 'max', 'glm_effort')",
        [],
    )
    .unwrap();
    let stored: String = conn
        .query_row(
            "SELECT thinking_style FROM provider_profiles WHERE id = 'p1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stored, "glm_effort");
}

#[test]
fn v80_database_migrates_to_v81_with_the_glm_effort_style() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v80.db");
    // Build a database at the current schema with live provider rows, then
    // re-stamp it to v80 so the 80 → 81 rebuild merge is the only migration
    // left to run (the merge is tolerant of the pre-existing shape, which is
    // what makes this simulation honest).
    {
        let mut conn = open_connection(&path).unwrap();
        initialize_schema(&mut conn).unwrap();
        conn.execute(
            "INSERT INTO provider_connections \
             (id, display_name, base_url, reasoning_effort, thinking_style) \
             VALUES ('c1', 'glm', 'https://api.z.ai/api/paas/v4', 'high', 'glm_toggle')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO provider_profiles \
             (id, display_name, model, reasoning_effort, thinking_style) \
             VALUES ('p1', 'glm-4.6', 'glm-4.6', 'high', 'glm_toggle')",
            [],
        )
        .unwrap();
        conn.execute("DELETE FROM schema_migrations", []).unwrap();
        conn.execute("INSERT INTO schema_migrations (version) VALUES (80)", [])
            .unwrap();
    }
    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();
    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    // Every pre-migration row survives the rebuild byte-for-byte.
    let connection: (String, String) = conn
        .query_row(
            "SELECT reasoning_effort, thinking_style FROM provider_connections \
             WHERE id = 'c1'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(connection, ("high".to_string(), "glm_toggle".to_string()));
    let profile: (String, String) = conn
        .query_row(
            "SELECT reasoning_effort, thinking_style FROM provider_profiles \
             WHERE id = 'p1'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(profile, ("high".to_string(), "glm_toggle".to_string()));
    // The widened CHECK admits the new style end-to-end.
    conn.execute(
        "INSERT INTO provider_profiles \
         (id, display_name, model, thinking_style) \
         VALUES ('p2', 'glm-5.3', 'glm-5.3', 'glm_effort')",
        [],
    )
    .unwrap();
}

#[test]
fn provider_thinking_rows_accept_the_responses_effort_style() {
    // v104 widened both thinking_style CHECKs again: the OpenAI Responses
    // dialect (`responses_effort`) is pinnable on connections and profiles.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    conn.execute(
        "INSERT INTO provider_connections \
         (id, display_name, base_url, api_mode, thinking_style) \
         VALUES ('c1', 'openai', 'https://api.openai.com/v1', 'responses', 'responses_effort')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO provider_profiles \
         (id, display_name, model, api_mode, thinking_style) \
         VALUES ('p1', 'gpt-5.2', 'gpt-5.2', 'responses', 'responses_effort')",
        [],
    )
    .unwrap();
    let stored: String = conn
        .query_row(
            "SELECT thinking_style FROM provider_profiles WHERE id = 'p1'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stored, "responses_effort");
}

#[test]
fn v103_database_migrates_to_v104_with_the_responses_effort_style() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v103.db");
    // Build at the current schema with live provider rows, then re-stamp to
    // v103 so the 103 → 104 rebuild merge is the only migration left to run.
    {
        let mut conn = open_connection(&path).unwrap();
        initialize_schema(&mut conn).unwrap();
        conn.execute(
            "INSERT INTO provider_connections \
             (id, display_name, base_url, reasoning_effort, thinking_style) \
             VALUES ('c1', 'openai', 'https://api.openai.com/v1', 'high', 'effort')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO provider_profiles \
             (id, display_name, model, reasoning_effort, thinking_style) \
             VALUES ('p1', 'gpt-5', 'gpt-5', 'high', 'effort')",
            [],
        )
        .unwrap();
        conn.execute("DELETE FROM schema_migrations", []).unwrap();
        conn.execute("INSERT INTO schema_migrations (version) VALUES (103)", [])
            .unwrap();
    }
    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();
    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    // Every pre-migration row survives the rebuild byte-for-byte.
    let connection: (String, String) = conn
        .query_row(
            "SELECT reasoning_effort, thinking_style FROM provider_connections \
             WHERE id = 'c1'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(connection, ("high".to_string(), "effort".to_string()));
    let profile: (String, String) = conn
        .query_row(
            "SELECT reasoning_effort, thinking_style FROM provider_profiles \
             WHERE id = 'p1'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(profile, ("high".to_string(), "effort".to_string()));
    // The widened CHECK admits the new style end-to-end.
    conn.execute(
        "INSERT INTO provider_profiles \
         (id, display_name, model, api_mode, thinking_style) \
         VALUES ('p2', 'gpt-5.2', 'gpt-5.2', 'responses', 'responses_effort')",
        [],
    )
    .unwrap();
}

#[test]
fn v85_database_migrates_to_v86_with_the_inbox_retry_columns() {
    // v86 rebuilds `inbox_items` (the status CHECK lives in the table
    // definition) to carry the retry bookkeeping and admit `failed`. Build at
    // the current schema with a live queued row, re-stamp to v85, and let the
    // 85 → 86 merge be the only migration left — the rebuild is tolerant of the
    // pre-existing shape, which is what makes this simulation honest.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v85.db");
    {
        let mut conn = open_connection(&path).unwrap();
        initialize_schema(&mut conn).unwrap();
        conn.execute(
            "INSERT INTO sessions (id, created_at, updated_at) \
             VALUES ('s1', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO inbox_items \
             (id, session_id, message, source, channel, status, attempts, \
              last_attempt_at, created_at, processed_at) \
             VALUES ('i1', 's1', 'stranded followup', 'followup', 'api', \
                     'pending', 0, NULL, '2026-01-01T00:00:00Z', NULL)",
            [],
        )
        .unwrap();
        conn.execute("DELETE FROM schema_migrations", []).unwrap();
        conn.execute(&sql("insert_schema_migration", &[]), params![85])
            .unwrap();
    }

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();
    assert_eq!(store.schema_version().unwrap(), SQLITE_SCHEMA_VERSION);

    let work = store
        .read_work_state(&"s1".to_string())
        .unwrap()
        .expect("the session's work state survives the rebuild");
    let item = work
        .inbox
        .iter()
        .find(|item| item.id == "i1")
        .expect("the queued row survives the rebuild");
    assert_eq!(item.status, shared::types::InboxStatus::Pending);
    assert_eq!(item.attempts, 0, "a pre-v86 row carries no attempts");
    assert!(item.last_attempt_at.is_none());

    // The widened CHECK admits the parked state the queue writes.
    let mut work = store.read_work_state(&"s1".to_string()).unwrap().unwrap();
    let entry = work
        .inbox
        .iter_mut()
        .find(|entry| entry.id == "i1")
        .expect("the queued row is still there");
    entry.status = shared::types::InboxStatus::Failed;
    entry.attempts = 3;
    entry.last_attempt_at = Some(chrono::Utc::now());
    store
        .set_work_state(
            &"s1".to_string(),
            &shared::types::SessionMetadata::new(),
            &work,
        )
        .unwrap();

    let work = store.read_work_state(&"s1".to_string()).unwrap().unwrap();
    let entry = work
        .inbox
        .iter()
        .find(|entry| entry.id == "i1")
        .expect("the parked row round-trips");
    assert_eq!(entry.status, shared::types::InboxStatus::Failed);
    assert_eq!(entry.attempts, 3);
    assert!(entry.last_attempt_at.is_some());
}

// ─── Batched session summaries: single-pass shape + parity reference ───

// The correlated SELECT shape the shipped summary queries must stay
// row-identical to. It lives only here — as the parity reference for the
// batched queries and as the control that proves the plan test's detector
// actually sees a correlated-scalar-subquery plan.
const CORRELATED_SUMMARIES_REFERENCE: &str = "SELECT
    s.id AS session_id,
    s.message_count AS message_count,
    (SELECT content FROM messages
       WHERE session_id = s.id AND role = 'user'
       ORDER BY id LIMIT 1) AS first_user_content,
    (SELECT timestamp FROM messages
       WHERE session_id = s.id AND role = 'user'
       ORDER BY id LIMIT 1) AS first_user_timestamp,
    (SELECT content FROM messages
       WHERE session_id = s.id AND role NOT IN ('tool', 'system')
       ORDER BY id DESC LIMIT 1) AS last_visible_content,
    (SELECT timestamp FROM messages
       WHERE session_id = s.id AND role NOT IN ('tool', 'system')
       ORDER BY id DESC LIMIT 1) AS last_visible_timestamp,
    (SELECT attachments_json FROM messages
       WHERE session_id = s.id AND role NOT IN ('tool', 'system')
       ORDER BY id DESC LIMIT 1) AS last_visible_attachments
FROM sessions s";

type SummaryRowTuple = (
    String,
    i64,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

fn seed_summary_session(store: &SqliteMemoryStore, id: &str, hidden: bool, archived: bool) {
    let mut metadata = SessionMetadata::new();
    if hidden {
        metadata
            .metadata
            .insert("oxagent.hidden".to_string(), serde_json::json!(true));
    }
    if archived {
        metadata
            .metadata
            .insert("oxagent.archived".to_string(), serde_json::json!(true));
    }
    store
        .upsert_session_metadata(&id.to_string(), &metadata)
        .unwrap();
}

fn seed_session_summary_fixture(store: &SqliteMemoryStore) {
    seed_summary_session(store, "live-rich", false, false);
    seed_summary_session(store, "live-empty", false, false);
    seed_summary_session(store, "live-tool-only", false, false);
    seed_summary_session(store, "live-user-attachment", false, false);
    seed_summary_session(store, "live-hidden", true, false);
    seed_summary_session(store, "archived-rich", false, true);
    seed_summary_session(store, "archived-hidden", true, true);

    // Insertion order fixes the row ids the boundary selection picks, so the
    // first/last rows are stable facts of the fixture, not ordering luck.
    for message in [
        Message::user("first hello"),
        Message::assistant("hi there"),
        Message::tool("grep output", "grep"),
        Message::system("sys note"),
        Message::user("second turn"),
    ] {
        store
            .append_message(&"live-rich".to_string(), &message)
            .unwrap();
    }
    for message in [Message::tool("out", "t"), Message::system("sys")] {
        store
            .append_message(&"live-tool-only".to_string(), &message)
            .unwrap();
    }
    store
        .append_message(
            &"live-user-attachment".to_string(),
            &Message::user_with_attachments(
                "carry this",
                vec![shared::types::MessageAttachment {
                    kind: shared::types::AttachmentKind::Text,
                    name: "notes.txt".to_string(),
                    path: "notes.txt".to_string(),
                    mime_type: None,
                    text_excerpt: None,
                }],
            ),
        )
        .unwrap();
    store
        .append_message(&"live-hidden".to_string(), &Message::user("hidden hello"))
        .unwrap();
    store
        .append_message(
            &"archived-rich".to_string(),
            &Message::user("archived first"),
        )
        .unwrap();
    store
        .append_message(
            &"archived-rich".to_string(),
            &Message::assistant("archived reply"),
        )
        .unwrap();
    store
        .append_message(
            &"archived-hidden".to_string(),
            &Message::assistant("unreachable"),
        )
        .unwrap();
}

fn read_summary_rows(
    conn: &rusqlite::Connection,
    query: &str,
    bind_archived: Option<i64>,
) -> Vec<SummaryRowTuple> {
    let mut stmt = conn.prepare(query).unwrap();
    let map = |row: &rusqlite::Row<'_>| -> rusqlite::Result<SummaryRowTuple> {
        Ok((
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
            row.get(5)?,
            row.get(6)?,
        ))
    };
    let rows = match bind_archived {
        Some(archived) => stmt.query_map([archived], map).unwrap(),
        None => stmt.query_map([], map).unwrap(),
    };
    let mut out: Vec<SummaryRowTuple> = rows.map(|row| row.unwrap()).collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

#[test]
fn batched_summary_queries_match_the_correlated_reference_exactly() {
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    seed_session_summary_fixture(&store);
    let conn = store.conn().unwrap();

    // (shipped query name, reference WHERE suffix, archived bindings). The
    // fixture spans every summary edge: message-less, tool-only (no visible
    // row), user-only, a user row carrying attachments, hidden and archived
    // sessions in both single-flag and combined states.
    let cases: Vec<(&str, &str, Vec<i64>)> = vec![
        ("session_message_summaries_all", "", vec![]),
        (
            "session_message_summaries_archive_view",
            " WHERE s.hidden = 0 AND s.archived = ?1",
            vec![0, 1],
        ),
    ];
    for (name, where_suffix, bindings) in cases {
        let reference = format!("{CORRELATED_SUMMARIES_REFERENCE}{where_suffix}");
        for archived in bindings {
            let expected = read_summary_rows(&conn, &reference, Some(archived));
            assert!(
                !expected.is_empty(),
                "{name}: reference read returned no rows"
            );
            let shipped = read_summary_rows(&conn, &sql(name, &[]), Some(archived));
            assert_eq!(
                shipped, expected,
                "{name} must return the reference rows (archived bind: {archived:?})"
            );
        }
    }
}

#[test]
fn batched_summary_queries_plan_without_correlated_subqueries() {
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    seed_session_summary_fixture(&store);
    let conn = store.conn().unwrap();

    let plan_details = |query: &str, bind_archived: Option<i64>| -> Vec<String> {
        let mut stmt = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {query}"))
            .unwrap();
        let map = |row: &rusqlite::Row<'_>| -> rusqlite::Result<String> { row.get(3) };
        let rows = match bind_archived {
            Some(archived) => stmt.query_map([archived], map).unwrap(),
            None => stmt.query_map([], map).unwrap(),
        };
        rows.map(|row| row.unwrap()).collect()
    };

    let shipped = [
        ("session_message_summaries_all", None),
        ("session_message_summaries_archive_view", Some(0)),
    ];
    for (name, bind) in shipped {
        let details = plan_details(&sql(name, &[]), bind);
        assert!(
            !details
                .iter()
                .any(|detail| detail.contains("CORRELATED SCALAR SUBQUERY")),
            "{name} must not probe `messages` per session row: {details:?}"
        );
    }

    // The detector really sees the correlated shape: the frozen reference
    // plan carries the per-row probes the shipped queries must not let back
    // in. Without this control the assertion above could pass on a query
    // that never touched `messages` at all.
    let control = plan_details(
        &format!("{CORRELATED_SUMMARIES_REFERENCE} WHERE s.hidden = 0 AND s.archived = ?1"),
        Some(0),
    );
    assert!(
        control
            .iter()
            .any(|detail| detail.contains("CORRELATED SCALAR SUBQUERY")),
        "control expected a correlated plan in the reference query: {control:?}"
    );
}

#[test]
#[ignore = "timing probe: seeds ~49k rows through the store; run with `cargo test -p memory --release -- --ignored probe_batched_summary_timing --nocapture` when re-measuring a summary-query change"]
fn probe_batched_summary_timing() {
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();

    // Recipe scale: 1,200 sessions / 48,000 short messages; 640 archived +
    // 560 live; each thread is tool-heavy (1 user opener, 5 assistant turns,
    // 34 tool rows) — the role-mixed tail is what an ordered last-visible
    // probe has to walk.
    let sessions: Vec<(String, bool)> = (0..1_200)
        .map(|i| (format!("perf-session-{i:04}"), i < 640))
        .collect();
    for (id, archived) in &sessions {
        let mut metadata = SessionMetadata::new();
        if *archived {
            metadata
                .metadata
                .insert("oxagent.archived".to_string(), serde_json::json!(true));
        }
        store.upsert_session_metadata(id, &metadata).unwrap();
    }
    for (id, _) in &sessions {
        store
            .append_message(id, &Message::user("opening question"))
            .unwrap();
        for turn in 0..5 {
            store
                .append_message(id, &Message::assistant(format!("assistant turn {turn}")))
                .unwrap();
        }
        for tool in 0..34 {
            store
                .append_message(id, &Message::tool(format!("tool output {tool}"), "grep"))
                .unwrap();
        }
    }

    let conn = store.conn().unwrap();
    let run_summaries = |archived: i64| -> usize {
        let mut stmt = conn
            .prepare_cached(&sql("session_message_summaries_archive_view", &[]))
            .unwrap();
        let rows = stmt
            .query_map([archived], |row| row.get::<_, String>(0))
            .unwrap();
        let mut count = 0usize;
        for row in rows {
            row.unwrap();
            count += 1;
        }
        count
    };

    // One warmup (row-count sanity), then 7 timed samples of the summaries
    // statement alone (both slices) and of the full list bundle.
    let mut live_samples: Vec<u128> = Vec::new();
    let mut archive_samples: Vec<u128> = Vec::new();
    let mut bundle_samples: Vec<u128> = Vec::new();
    for pass in 0..8 {
        let start = std::time::Instant::now();
        let live_rows = run_summaries(0);
        let live = start.elapsed().as_micros();
        let start = std::time::Instant::now();
        let archive_rows = run_summaries(1);
        let archive = start.elapsed().as_micros();
        let start = std::time::Instant::now();
        let snapshot = store.session_list_snapshot(false).unwrap();
        let bundle = start.elapsed().as_micros();
        if pass == 0 {
            assert_eq!(live_rows, 560, "live slice row count");
            assert_eq!(archive_rows, 640, "archive slice row count");
            assert_eq!(snapshot.ids.len(), 560, "snapshot row count");
            continue;
        }
        live_samples.push(live);
        archive_samples.push(archive);
        bundle_samples.push(bundle);
    }
    live_samples.sort();
    archive_samples.sort();
    bundle_samples.sort();
    println!(
        "summaries statement, live slice:   min {}µs p50 {}µs max {}µs",
        live_samples[0], live_samples[3], live_samples[6]
    );
    println!(
        "summaries statement, archive:      min {}µs p50 {}µs max {}µs",
        archive_samples[0], archive_samples[3], archive_samples[6]
    );
    println!(
        "session_list_snapshot bundle:      min {}µs p50 {}µs max {}µs",
        bundle_samples[0], bundle_samples[3], bundle_samples[6]
    );
}

// ─── Pool lifecycle (measured, not assumed) ───

#[test]
fn pool_boot_holds_max_size_connections_by_design() {
    // r2d2 resolves an unset `min_idle` to `max_size` and pre-opens every
    // connection synchronously inside `Pool::new` — this pins that design
    // decision and its acceptance: `SQLITE_POOL_MAX_SIZE` warm handles at
    // boot, all idle. Floors below that were measured and rejected — see the
    // pool builder's comment for why zero and small floors are not viable
    // on this store (concurrent first-acquires, rename-rebuild).
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    let state = store.pool().unwrap().state();
    println!(
        "boot pool state: {} connections ({} idle)",
        state.connections, state.idle_connections
    );
    assert_eq!(
        state.connections, SQLITE_POOL_MAX_SIZE,
        "boot pre-opens max_size connections by design"
    );
    assert_eq!(
        state.idle_connections, SQLITE_POOL_MAX_SIZE,
        "every boot connection is idle until a checkout takes it"
    );
}

// ─── v90: session-list slice + child-walk indexes ───

#[test]
fn v90_migration_adds_the_slice_and_child_indexes() {
    // v89 → v90 adds two read indexes (no column or row change): a real v89
    // database comes through the merge with both indexes present and its
    // rows readable through the archive views.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    {
        let mut conn = open_connection(&path).unwrap();
        initialize_schema(&mut conn).unwrap();
        // Roll the fresh schema back to its v89 shape: drop both indexes and
        // pin the recorded version.
        conn.execute_batch(
            "DROP INDEX IF EXISTS idx_sessions_slice_updated_id;
             DROP INDEX IF EXISTS idx_sessions_parent_created_id;",
        )
        .unwrap();
        conn.execute_batch("DELETE FROM schema_migrations").unwrap();
        conn.execute(&sql("insert_schema_migration", &[]), params![89])
            .unwrap();
    }
    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let conn = open_connection(&path).unwrap();
    assert_eq!(
        current_schema_version(&conn).unwrap(),
        SQLITE_SCHEMA_VERSION
    );
    for index in [
        "idx_sessions_slice_updated_id",
        "idx_sessions_parent_created_id",
    ] {
        let present: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = ?1",
                params![index],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(present, 1, "{index} must exist after the v90 merge");
    }
    store
        .upsert_session_metadata(&"kept".to_string(), &SessionMetadata::new())
        .unwrap();
    assert_eq!(
        store.session_list_snapshot(false).unwrap().ids.len(),
        1,
        "the archive views answer through the merged schema"
    );
}

#[test]
fn session_slice_and_child_queries_plan_to_seek_their_indexes() {
    // The archive views filter hidden/archived then order updated_at DESC,
    // id; the child walk filters parent then orders created_at, id. The v90
    // indexes serve each as one seek — the recency-index plan they replaced
    // scanned and filtered every row, and the child walk temp-sorted per
    // read.
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    let conn = store.conn().unwrap();

    let plan = |query: &str| -> String {
        let mut stmt = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {query}"))
            .unwrap();
        let rows = stmt
            .query_map([0i64], |row| row.get::<_, String>(3))
            .unwrap();
        rows.map(|row| row.unwrap()).collect::<Vec<_>>().join(" | ")
    };

    for name in [
        "list_sessions_archive_view",
        "read_session_metadata_archive_view",
    ] {
        let details = plan(&sql(name, &[]));
        assert!(
            details.contains("idx_sessions_slice_updated_id") && details.contains("SEARCH"),
            "{name} must seek the slice index: {details}"
        );
        assert!(
            !details.contains("SCAN idx_sessions_updated_id"),
            "{name} must not scan the recency index: {details}"
        );
    }

    let child = plan(&sql("list_child_sessions", &[]));
    assert!(
        child.contains("idx_sessions_parent_created_id") && child.contains("SEARCH"),
        "child walk must seek the parent+spawn index: {child}"
    );
    assert!(
        !child.contains("TEMP B-TREE") && !child.contains("TEMP B TREE"),
        "child walk must not temp-sort: {child}"
    );
    // v98 dropped the single-column prefix: the walk must not name it (the
    // wider index is the only parent_session_id structure left) and must
    // never fall back to a table scan.
    assert!(
        !child.contains("idx_sessions_parent_session_id"),
        "child walk must not depend on the dropped prefix index: {child}"
    );
    assert!(
        !child.contains("SCAN sessions"),
        "child walk must seek, never scan: {child}"
    );
}

#[test]
#[ignore = "timing probe: seeds ~1,400 sessions through the store; run with `cargo test -p memory --release -- --ignored probe_archive_slice_timing --nocapture` when re-measuring the slice indexes"]
fn probe_archive_slice_timing() {
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();

    // Recipe scale: 1,200 sessions, 640 archived + 560 live, staggered
    // updated_at; one parent carrying a 200-child wave for the child walk.
    let base = chrono::Utc::now() - chrono::Duration::seconds(2_000);
    let seed =
        |id: String, archived: bool, at: chrono::DateTime<chrono::Utc>, parent: Option<String>| {
            let mut metadata = SessionMetadata::new();
            metadata.created_at = at;
            metadata.updated_at = at;
            metadata.parent_session_id = parent;
            if archived {
                metadata
                    .metadata
                    .insert("oxagent.archived".to_string(), serde_json::json!(true));
            }
            store.upsert_session_metadata(&id, &metadata).unwrap();
        };
    for i in 0..1_200 {
        seed(
            format!("perf-session-{i:04}"),
            i < 640,
            base + chrono::Duration::seconds(i),
            None,
        );
    }
    seed("perf-parent".to_string(), false, base, None);
    for i in 0..200 {
        seed(
            format!("perf-child-{i:03}"),
            false,
            base + chrono::Duration::seconds(i),
            Some("perf-parent".to_string()),
        );
    }

    // One warmup (row-count sanity), then 7 timed samples of both archive
    // slices, the child walk, and the index-maintenance write cost.
    let mut live_samples: Vec<u128> = Vec::new();
    let mut archive_samples: Vec<u128> = Vec::new();
    let mut child_samples: Vec<u128> = Vec::new();
    let mut write_samples: Vec<u128> = Vec::new();
    for pass in 0..8 {
        let start = std::time::Instant::now();
        let live = store.session_list_snapshot(false).unwrap();
        let live_us = start.elapsed().as_micros();
        let start = std::time::Instant::now();
        let archive = store.session_list_snapshot(true).unwrap();
        let archive_us = start.elapsed().as_micros();
        let start = std::time::Instant::now();
        let children = store
            .list_child_sessions(&"perf-parent".to_string())
            .unwrap();
        let child_us = start.elapsed().as_micros();
        let start = std::time::Instant::now();
        for i in 0..300 {
            seed(
                format!("perf-write-{pass:02}-{i:03}"),
                false,
                base + chrono::Duration::seconds(i),
                None,
            );
        }
        let write_us = start.elapsed().as_micros();
        if pass == 0 {
            assert_eq!(
                live.ids.len(),
                761,
                "live slice rows (560 + parent + 200 children)"
            );
            assert_eq!(archive.ids.len(), 640, "archive slice rows");
            assert_eq!(children.len(), 200, "child rows");
            let sorted = children.windows(2).all(|pair| pair[0] <= pair[1]);
            assert!(sorted, "children must come back in spawn order");
            continue;
        }
        live_samples.push(live_us);
        archive_samples.push(archive_us);
        child_samples.push(child_us);
        write_samples.push(write_us);
    }
    live_samples.sort();
    archive_samples.sort();
    child_samples.sort();
    write_samples.sort();
    println!(
        "session_list_snapshot, live slice:  min {}µs p50 {}µs max {}µs",
        live_samples[0], live_samples[3], live_samples[6]
    );
    println!(
        "session_list_snapshot, archive:     min {}µs p50 {}µs max {}µs",
        archive_samples[0], archive_samples[3], archive_samples[6]
    );
    println!(
        "list_child_sessions (200 children): min {}µs p50 {}µs max {}µs",
        child_samples[0], child_samples[3], child_samples[6]
    );
    println!(
        "300 session upserts (write cost):   min {}µs p50 {}µs max {}µs",
        write_samples[0], write_samples[3], write_samples[6]
    );
}

// ─── Benchmark catalog: grouped task read (Q-01) ───

fn seed_catalog_benchmark(
    store: &SqliteMemoryStore,
    id: &str,
    task_count: usize,
    at: chrono::DateTime<chrono::Utc>,
) {
    let mut tasks = Vec::new();
    for t in 0..task_count {
        tasks.push(crate::BenchmarkTask {
            additional_write_roots: Vec::new(),
            turn_text_char_cap: None,
            render_check: None,
            task_id: format!("{id}:task-{t}"),
            benchmark_id: id.to_string(),
            ordinal: (t + 1) as i64,
            name: format!("task-{t}"),
            description: Some(format!("task {t} of {id}")),
            prompt: format!("prompt {t}"),
            fixture_kind: "inline".to_string(),
            fixture_ref: None,
            allowed_tools: vec!["read".to_string()],
            allowed_skills: Vec::new(),
            verification_commands: vec![],
            scoring_rules: serde_json::json!({"expected_contains": format!("ok {t}")}),
            max_iterations: Some((t % 5) as i64 + 1),
            timeout_seconds: Some(60 + t as i64),
            protected_paths: vec![],
            command_policy: CommandPolicy::default(),
            network_policy: NetworkPolicy::default(),
            attachments: Vec::new(),
            allow_tools_on_image_turns: false,
            harness_features: Vec::new(),
            created_at: at,
            updated_at: at,
        });
    }
    store
        .upsert_benchmark(&crate::BenchmarkDefinition {
            benchmark_id: id.to_string(),
            name: format!("bench {id}"),
            description: Some(format!("catalog fixture {id}")),
            version: 1,
            cell_concurrency: None,
            created_at: at,
            updated_at: at,
            tasks,
        })
        .unwrap();
}

#[test]
fn list_benchmarks_groups_tasks_exactly_like_per_benchmark_reads() {
    // The catalog read groups every benchmark's tasks in one round-trip; the
    // per-benchmark read stays the single-benchmark path. Both must agree
    // exactly — definition order, task order (ordinal), and payload — across
    // a no-task benchmark, a small one, and a many-task one.
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    let base = chrono::Utc::now();
    for (id, count) in [("cat-empty", 0usize), ("cat-two", 2), ("cat-many", 5)] {
        seed_catalog_benchmark(&store, id, count, base);
    }

    let listed = store.list_benchmarks().unwrap();
    assert_eq!(listed.len(), 3, "every seeded definition is listed");
    let by_id: std::collections::HashMap<&str, usize> = listed
        .iter()
        .map(|b| (b.benchmark_id.as_str(), b.tasks.len()))
        .collect();
    assert_eq!(by_id.get("cat-empty"), Some(&0));
    assert_eq!(by_id.get("cat-two"), Some(&2));
    assert_eq!(by_id.get("cat-many"), Some(&5));

    let conn = store.conn().unwrap();
    for (id, count) in [("cat-empty", 0usize), ("cat-two", 2), ("cat-many", 5)] {
        let definition = listed.iter().find(|b| b.benchmark_id == id).unwrap();
        assert_eq!(definition.tasks.len(), count, "{id} task count");
        let per_benchmark = super::benchmark::read_benchmark_tasks(&conn, id).unwrap();
        let listed_json = serde_json::to_value(&definition.tasks).unwrap();
        let reference_json = serde_json::to_value(&per_benchmark).unwrap();
        assert_eq!(
            listed_json, reference_json,
            "{id} grouped tasks must equal the per-benchmark read"
        );
        // The single-benchmark path (get_benchmark) shares the same read.
        let single = store.get_benchmark(id).unwrap().unwrap();
        assert_eq!(
            serde_json::to_value(&single.tasks).unwrap(),
            reference_json,
            "{id} grouped tasks must equal the single-benchmark read"
        );
    }
}

#[test]
#[ignore = "timing probe: seeds a 200-benchmark catalog through the store; run with `cargo test -p memory --release -- --ignored probe_catalog_list_timing --nocapture` when re-measuring the catalog read path"]
fn probe_catalog_list_timing() {
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();

    // 200 benchmarks x 5 tasks = 1,000 task rows; the catalog read serves
    // the desktop authoring panel and the CLI list.
    let base = chrono::Utc::now() - chrono::Duration::seconds(1_200);
    for b in 0..200 {
        seed_catalog_benchmark(
            &store,
            &format!("probe-{b:03}"),
            5,
            base + chrono::Duration::seconds(b),
        );
    }

    let mut samples: Vec<u128> = Vec::new();
    for pass in 0..8 {
        let start = std::time::Instant::now();
        let listed = store.list_benchmarks().unwrap();
        let us = start.elapsed().as_micros();
        if pass == 0 {
            assert_eq!(listed.len(), 200, "definition count");
            assert_eq!(
                listed.iter().map(|b| b.tasks.len()).sum::<usize>(),
                1_000,
                "task count"
            );
            continue;
        }
        samples.push(us);
    }
    samples.sort();
    println!(
        "list_benchmarks (200 defs / 1,000 tasks): min {}µs p50 {}µs max {}µs",
        samples[0], samples[3], samples[6]
    );
}

/// One captured provider call — the durable per-call usage frame the run
/// row's totals are summed from.
fn write_usage_frame(
    store: &SqliteMemoryStore,
    session: &str,
    run_id: &str,
    event_id: &str,
    payload: serde_json::Value,
) {
    store
        .record_agent_run_event(&AgentRunEventRecord {
            event_id: event_id.to_string(),
            run_id: run_id.to_string(),
            session_id: session.to_string(),
            name: "oxloop.usage.captured".to_string(),
            iteration: Some(1),
            message: "Captured provider usage for this model turn".to_string(),
            payload,
            created_at: chrono::Utc::now(),
        })
        .unwrap();
}

/// A run row carrying the usage one execution reported.
fn usage_run(
    run_id: &str,
    session: &str,
    prompt_tokens: usize,
    completion_tokens: usize,
) -> AgentRunRecord {
    AgentRunRecord {
        harness_snapshot_id: None,
        thinking_style: None,
        reasoning_effort: None,
        final_message_id: None,
        run_id: run_id.to_string(),
        session_id: session.to_string(),
        channel: "chat".to_string(),
        user_id: None,
        model: "m".to_string(),
        thread_id: session.to_string(),
        route_mode: None,
        requested_agent: None,
        selected_agent: None,
        status: "completed".to_string(),
        started_at: chrono::Utc::now(),
        finished_at: Some(chrono::Utc::now()),
        final_response: Some("done".to_string()),
        final_reasoning: None,
        error: None,
        total_tool_calls: 0,
        steps: Vec::new(),
        events: Vec::new(),
        command_approvals: Vec::new(),
        prompt_tokens,
        completion_tokens,
        total_tokens: prompt_tokens + completion_tokens,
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
    }
}

/// The run row's usage totals ride the run's usage frames: a run executed
/// more than once carries EVERY execution's calls, not only the slice its
/// last execution reported. The row is written per execution, so the
/// frame sum is what keeps the durable bill whole.
#[test]
fn a_rerun_row_carries_every_executions_usage() {
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    let session = "s-rerun".to_string();
    store
        .upsert_session_metadata(&session, &SessionMetadata::new())
        .unwrap();

    // The run's row lands first, as a live run's does; its usage frames
    // follow as the provider calls come back.
    store
        .record_agent_run(&usage_run("r-rerun", &session, 200, 20))
        .unwrap();

    // Two executions of one run: the first call reported a reasoning count
    // and a cache breakdown, the second reported neither and came from a
    // provider that counts its total from components.
    write_usage_frame(
        &store,
        &session,
        "r-rerun",
        "e-1",
        serde_json::json!({
            "prompt_tokens": 100,
            "completion_tokens": 10,
            "total_tokens": 110,
            "reasoning_tokens": 5,
            "cached_input_tokens": 40,
            "cache_write_tokens": 7,
            "cache_miss_tokens": 60,
            "provider_attempts": 2,
            "provider_retry_count": 1,
            "total_tokens_source": "provider_reported",
            "visible_reasoning_tokens_estimate": 3,
        }),
    );
    write_usage_frame(
        &store,
        &session,
        "r-rerun",
        "e-2",
        serde_json::json!({
            "prompt_tokens": 200,
            "completion_tokens": 20,
            "total_tokens": 220,
            "reasoning_tokens": null,
            "cached_input_tokens": null,
            "cache_write_tokens": null,
            "cache_miss_tokens": null,
            "provider_attempts": 1,
            "provider_retry_count": 0,
            "total_tokens_source": "provider_components",
            "visible_reasoning_tokens_estimate": 0,
        }),
    );

    // The terminal write carries the LAST execution's slice — the shape a
    // re-executed run arrives in.
    store
        .record_agent_run(&usage_run("r-rerun", &session, 200, 20))
        .unwrap();

    let stored = store.get_agent_run("r-rerun").unwrap().expect("run row");
    assert_eq!(stored.prompt_tokens, 300, "both executions' prompts");
    assert_eq!(stored.completion_tokens, 30, "both executions' completions");
    assert_eq!(stored.total_tokens, 330, "both executions' totals");
    assert_eq!(
        stored.reported_reasoning_tokens, 5,
        "the reported reasoning"
    );
    assert!(
        !stored.reasoning_tokens_complete,
        "one call never reported a reasoning count"
    );
    assert_eq!(stored.estimated_reasoning_tokens, 3, "the visible estimate");
    assert_eq!(stored.cached_input_tokens, 40, "the reported cache hits");
    assert_eq!(stored.cache_write_tokens, 7, "the reported cache writes");
    assert_eq!(
        stored.cache_breakdown_calls, 1,
        "one call reported a breakdown"
    );
    assert_eq!(stored.cache_miss_tokens, 60, "the reported cache misses");
    assert_eq!(stored.provider_attempts, Some(3), "both calls' attempts");
    assert_eq!(stored.provider_retry_count, Some(1), "both calls' retries");
    assert_eq!(stored.usage_source, "mixed", "two provenances");
}

/// A run the store holds no usage frames for keeps the totals its own
/// trajectory reported — the store has no per-call record to sum.
#[test]
fn a_run_without_usage_frames_keeps_its_own_totals() {
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    let session = "s-no-frames".to_string();
    store
        .upsert_session_metadata(&session, &SessionMetadata::new())
        .unwrap();

    let mut run = usage_run("r-no-frames", &session, 42, 7);
    run.cached_input_tokens = 9;
    run.cache_breakdown_calls = 1;
    store.record_agent_run(&run).unwrap();

    let stored = store
        .get_agent_run("r-no-frames")
        .unwrap()
        .expect("run row");
    assert_eq!(stored.prompt_tokens, 42);
    assert_eq!(stored.completion_tokens, 7);
    assert_eq!(stored.total_tokens, 49);
    assert_eq!(stored.cached_input_tokens, 9);
    assert_eq!(stored.cache_breakdown_calls, 1);
}

/// loop-hygiene baselines — per completed run, the persisted
/// iteration spread and the transcript-side longest identical-repeat chain.
/// Failed runs are excluded; completed runs sharing one session reuse one
/// chain computation.
#[test]
fn loop_hygiene_baselines_count_iterations_and_repeat_chains() {
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    let session = "s-hygiene".to_string();
    store
        .upsert_session_metadata(&session, &SessionMetadata::new())
        .unwrap();

    // The transcript: three identical reads back-to-back (chain 3), then two
    // distinct calls (chains of 1 each).
    for (name, path) in [
        ("read", "a.rs"),
        ("read", "a.rs"),
        ("read", "a.rs"),
        ("edit", "a.rs"),
        ("read", "b.rs"),
    ] {
        let mut message = Message::assistant("working");
        message.tool_calls = Some(vec![shared::types::ToolCall {
            id: format!("call-{name}-{path}"),
            name: name.to_string(),
            arguments: serde_json::json!({ "path": path }),
        }]);
        store.append_message(&session, &message).unwrap();
    }

    let mut failed = usage_run("r-failed", &session, 1, 1);
    failed.status = "failed".to_string();
    store.record_agent_run(&failed).unwrap();
    store
        .record_agent_run(&usage_run("r-one", &session, 1, 1))
        .unwrap();
    store
        .record_agent_run(&usage_run("r-two", &session, 1, 1))
        .unwrap();

    // Iterations come from the runs' persisted events. The duplicated
    // iteration on r-one must not inflate the distinct count; the untimed
    // event on r-two (no iteration) must not count at all.
    for (event_id, run_id, iteration) in [
        ("h-e1", "r-one", Some(0usize)),
        ("h-e2", "r-one", Some(1usize)),
        ("h-e3", "r-one", Some(1usize)),
        ("h-e4", "r-two", Some(0usize)),
        ("h-e5", "r-two", None),
    ] {
        store
            .record_agent_run_event(&AgentRunEventRecord {
                event_id: event_id.to_string(),
                run_id: run_id.to_string(),
                session_id: session.clone(),
                name: "oxloop.iteration".to_string(),
                iteration,
                message: String::new(),
                payload: serde_json::json!({}),
                created_at: chrono::Utc::now(),
            })
            .unwrap();
    }

    let baselines = store.read_loop_hygiene_baselines(10).unwrap();
    assert_eq!(baselines.len(), 2, "the failed run is excluded");
    let r_one = baselines.iter().find(|row| row.run_id == "r-one").unwrap();
    assert_eq!(r_one.iterations, 2, "distinct iterations only");
    assert_eq!(r_one.max_iteration, Some(1));
    assert_eq!(r_one.longest_repeat_chain, 3, "three identical reads");
    assert_eq!(r_one.chain_tool_name.as_deref(), Some("read"));
    let r_two = baselines.iter().find(|row| row.run_id == "r-two").unwrap();
    assert_eq!(r_two.iterations, 1);
    assert_eq!(r_two.max_iteration, Some(0));
    assert_eq!(
        r_two.longest_repeat_chain, 3,
        "the session chain is shared across its completed runs"
    );
}

/// a recorded run round-trips its first-build section sizes and
/// tool-surface byte size; pre-v100 rows read back as unmeasured (empty /
/// None) rather than failing the read.
#[test]
fn run_rows_round_trip_section_sizes_and_tool_surface_bytes() {
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    let session = "s-section-sizes".to_string();
    store
        .upsert_session_metadata(&session, &SessionMetadata::new())
        .unwrap();

    let mut run = usage_run("r-sized", &session, 10, 5);
    run.prompt_section_sizes = vec![
        RunSectionSize {
            name: "Instructions from AGENTS.md".to_string(),
            serialized_chars: 4_200,
            estimated_tokens: 1_050,
            cache_hint: "stable".to_string(),
        },
        RunSectionSize {
            name: "Repository map".to_string(),
            serialized_chars: 3_100,
            estimated_tokens: 775,
            cache_hint: "volatile".to_string(),
        },
    ];
    run.tool_surface_bytes = Some(19_071);
    store.record_agent_run(&run).unwrap();

    let stored = store.get_agent_run("r-sized").unwrap().expect("run row");
    assert_eq!(stored.prompt_section_sizes.len(), 2);
    assert_eq!(
        stored.prompt_section_sizes[0].name,
        "Instructions from AGENTS.md"
    );
    assert_eq!(stored.prompt_section_sizes[0].serialized_chars, 4_200);
    assert_eq!(stored.prompt_section_sizes[0].cache_hint, "stable");
    assert_eq!(stored.prompt_section_sizes[1].cache_hint, "volatile");
    assert_eq!(stored.tool_surface_bytes, Some(19_071));

    // A pre-v100-shaped record (no accounting) round-trips as unmeasured.
    let bare = usage_run("r-bare", &session, 1, 1);
    store.record_agent_run(&bare).unwrap();
    let stored = store.get_agent_run("r-bare").unwrap().expect("run row");
    assert!(stored.prompt_section_sizes.is_empty());
    assert_eq!(stored.tool_surface_bytes, None);
}
