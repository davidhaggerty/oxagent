use super::*;
use tempfile::tempdir;

fn feedback_entry(session_id: &str, text: &str) -> SessionFeedback {
    SessionFeedback {
        id: uuid::Uuid::new_v4().to_string(),
        session_id: session_id.to_string(),
        text: text.to_string(),
        created_at: chrono::Utc::now(),
    }
}

fn seed_store() -> (tempfile::TempDir, SqliteMemoryStore) {
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    store
        .upsert_session_metadata(&"s".to_string(), &SessionMetadata::new())
        .unwrap();
    store
        .append_message(&"s".to_string(), &Message::user("first user turn"))
        .unwrap();
    store
        .append_message(&"s".to_string(), &Message::assistant("first answer"))
        .unwrap();
    store
        .append_message(&"s".to_string(), &Message::user("second user turn"))
        .unwrap();
    store
        .append_message(&"s".to_string(), &Message::assistant("second answer"))
        .unwrap();
    (dir, store)
}

/// The wire `Message` carries the persisted row id so the desktop can key
/// feedback by message, not by transcript position.
#[test]
fn history_messages_carry_their_persisted_ids() {
    let (_dir, store) = seed_store();
    let history = store.read_messages(&"s".to_string()).unwrap();
    assert_eq!(history.len(), 4);
    let ids: Vec<Option<i64>> = history.iter().map(|m| m.id).collect();
    assert!(
        ids.iter().all(Option::is_some),
        "every persisted row has an id: {ids:?}"
    );
    assert!(ids[0] < ids[1] && ids[1] < ids[2] && ids[2] < ids[3]);
}

#[test]
fn put_validates_the_target_is_an_assistant_message() {
    let (_dir, store) = seed_store();
    let history = store.read_messages(&"s".to_string()).unwrap();
    let user_id = history[0].id.unwrap();
    assert!(!store
        .message_is_assistant(&"s".to_string(), user_id)
        .unwrap());
    assert!(store
        .message_is_assistant(&"s".to_string(), history[1].id.unwrap())
        .unwrap());
    assert!(!store
        .message_is_assistant(&"s".to_string(), 999_999)
        .unwrap());
}

#[test]
fn put_upserts_and_preserves_created_at() {
    let (_dir, store) = seed_store();
    let history = store.read_messages(&"s".to_string()).unwrap();
    let assistant_id = history[1].id.unwrap();

    let first = store
        .put_message_feedback(
            &"s".to_string(),
            assistant_id,
            FeedbackRating::Positive,
            Some("clear and fast"),
        )
        .unwrap();
    assert_eq!(first.rating, FeedbackRating::Positive);
    assert_eq!(first.note.as_deref(), Some("clear and fast"));
    assert_eq!(first.created_at, first.updated_at);

    // Re-rate: rating + note replaced, created_at untouched.
    let second = store
        .put_message_feedback(
            &"s".to_string(),
            assistant_id,
            FeedbackRating::Negative,
            None,
        )
        .unwrap();
    assert_eq!(second.rating, FeedbackRating::Negative);
    assert_eq!(second.note, None, "omitted note clears the stored one");
    assert_eq!(
        second.created_at, first.created_at,
        "created_at survives re-rating"
    );
    assert!(
        second.updated_at >= first.updated_at,
        "updated_at never moves backward"
    );
}

#[test]
fn list_is_oldest_first_and_delete_is_an_absent_noop() {
    let (_dir, store) = seed_store();
    let history = store.read_messages(&"s".to_string()).unwrap();
    let a1 = history[1].id.unwrap();
    let a2 = history[3].id.unwrap();
    store
        .put_message_feedback(&"s".to_string(), a2, FeedbackRating::Negative, Some("late"))
        .unwrap();
    store
        .put_message_feedback(&"s".to_string(), a1, FeedbackRating::Positive, None)
        .unwrap();
    let rows = store.read_message_feedback(&"s".to_string()).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].message_id, a2, "creation order (a2 rated first)");
    assert_eq!(rows[1].message_id, a1);

    store.delete_message_feedback(&"s".to_string(), a1).unwrap();
    store.delete_message_feedback(&"s".to_string(), a1).unwrap(); // no-op
    let rows = store.read_message_feedback(&"s".to_string()).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].message_id, a2);
}

#[test]
fn session_feedback_round_trips_newest_first_and_delete_is_a_noop() {
    let (_dir, store) = seed_store();
    let session = "s".to_string();
    let first = feedback_entry(&session, "the planner felt slow");
    store.insert_session_feedback(&session, &first).unwrap();
    let second = feedback_entry(&session, "/plan felt slow");
    store.insert_session_feedback(&session, &second).unwrap();

    let entries = store.read_session_feedback(&session).unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].id, second.id, "newest first");
    assert_eq!(entries[1].id, first.id);
    assert_eq!(entries[1].text, "the planner felt slow");
    assert!(entries[0].created_at >= entries[1].created_at);

    store.delete_session_feedback(&session, &first.id).unwrap();
    store.delete_session_feedback(&session, &first.id).unwrap(); // no-op
    let entries = store.read_session_feedback(&session).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].id, second.id);
}

#[test]
fn v45_migration_creates_the_session_feedback_table() {
    // A real v44 database (no session-feedback table) gains it on
    // upgrade; a pre-upgrade session stays recordable.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    conn.execute(
        "INSERT INTO sessions (id, created_at, updated_at) VALUES ('s', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
        [],
    )
    .unwrap();
    conn.execute("DROP TABLE IF EXISTS session_feedback", [])
        .unwrap();
    // Rolling back below v46 must also shed its ALTER-added column, or the
    // upgrade chain would re-add it and fail on the duplicate.
    conn.execute(
        "ALTER TABLE provider_profiles DROP COLUMN context_window_tokens",
        [],
    )
    .unwrap();
    conn.execute("ALTER TABLE messages DROP COLUMN reasoning_ms", [])
        .unwrap();
    conn.execute(
        // Unconditional: the INSERT below re-stamps the rewind target, and a
        // version-list DELETE here would silently strand the fresh stamp
        // whenever SQLITE_SCHEMA_VERSION moves (the v51 bump broke this).
        "DELETE FROM schema_migrations",
        [],
    )
    .unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![44])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();
    store
        .insert_session_feedback(
            &"s".to_string(),
            &feedback_entry("s", "pre-upgrade session feedback"),
        )
        .unwrap();
    let entries = store.read_session_feedback(&"s".to_string()).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].text, "pre-upgrade session feedback");
}

#[test]
fn v44_migration_creates_the_message_feedback_table() {
    // A real v43 database (no feedback table) gains it on upgrade; the
    // pre-upgrade assistant message stays rateable.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    conn.execute(
        "INSERT INTO sessions (id, created_at, updated_at) VALUES ('s', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO messages (session_id, role, content, timestamp, tool_calls_json, tool_results_json, attachments_json)
         VALUES ('s', 'assistant', 'pre-upgrade answer', '2026-01-01T00:00:00Z', '[]', '[]', '[]')",
        [],
    )
    .unwrap();
    conn.execute("DROP TABLE IF EXISTS message_feedback", [])
        .unwrap();
    // Rolling back below v46 must also shed its ALTER-added column, or the
    // upgrade chain would re-add it and fail on the duplicate; same for
    // v47's reasoning-duration column.
    conn.execute(
        "ALTER TABLE provider_profiles DROP COLUMN context_window_tokens",
        [],
    )
    .unwrap();
    conn.execute("ALTER TABLE messages DROP COLUMN reasoning_ms", [])
        .unwrap();
    conn.execute(
        // Unconditional: see the v44 rewind note above.
        "DELETE FROM schema_migrations",
        [],
    )
    .unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![43])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();

    let history = store.read_messages(&"s".to_string()).unwrap();
    let assistant_id = history[0].id.unwrap();
    let row = store
        .put_message_feedback(
            &"s".to_string(),
            assistant_id,
            FeedbackRating::Positive,
            None,
        )
        .unwrap();
    assert_eq!(row.rating, FeedbackRating::Positive);
    assert_eq!(
        store.read_message_feedback(&"s".to_string()).unwrap().len(),
        1
    );
}

#[test]
fn v45_migration_adds_context_window_tokens_to_provider_profiles() {
    // A real v45 database (profiles without the context-window column)
    // gains it on upgrade; the pre-upgrade row survives with NULL
    // (catalog-or-global resolution), and an explicit window round-trips.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    conn.execute(
        "INSERT INTO provider_profiles (id, display_name, base_url, model)
         VALUES ('p', 'P', 'https://api.deepseek.com/v1', 'deepseek-v4-flash')",
        [],
    )
    .unwrap();
    conn.execute(
        "ALTER TABLE provider_profiles DROP COLUMN context_window_tokens",
        [],
    )
    .unwrap();
    // Rolling back below v47 must also shed its ALTER-added column, or
    // the upgrade chain would re-add it and fail on the duplicate.
    conn.execute("ALTER TABLE messages DROP COLUMN reasoning_ms", [])
        .unwrap();
    conn.execute(
        // Unconditional: see the v44 rewind note above.
        "DELETE FROM schema_migrations",
        [],
    )
    .unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![45])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();
    assert_eq!(store.schema_version().unwrap(), SQLITE_SCHEMA_VERSION);

    let profiles = store.list_provider_profiles().unwrap();
    assert_eq!(profiles.len(), 1);
    assert_eq!(profiles[0].model, "deepseek-v4-flash");
    assert_eq!(profiles[0].context_window_tokens, None);

    store
        .upsert_provider_profile(
            false,
            "p",
            "P",
            true,
            None,
            "https://api.deepseek.com/v1",
            None,
            "deepseek-v4-flash",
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
            64,
            40,
            4000,
            false,
            "required_for_workspace_tasks",
            true,
            "[]",
            "big",
            0,
            Some(1_000_000),
            None,
            None,
            None,
        )
        .unwrap();
    assert_eq!(
        store.list_provider_profiles().unwrap()[0].context_window_tokens,
        Some(1_000_000)
    );
}

#[test]
fn v46_migration_adds_reasoning_ms_and_round_trips() {
    // A real v46 database (messages without the reasoning-duration
    // column) gains it on upgrade; pre-upgrade rows read back as None,
    // and a new assistant message's measured duration round-trips.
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
        "INSERT INTO messages (session_id, role, content, timestamp)
         VALUES ('s', 'assistant', 'legacy answer', '2026-08-22T00:00:00Z')",
        [],
    )
    .unwrap();
    conn.execute("ALTER TABLE messages DROP COLUMN reasoning_ms", [])
        .unwrap();
    conn.execute(
        // Unconditional: see the v44 rewind note above.
        "DELETE FROM schema_migrations",
        [],
    )
    .unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![46])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();
    assert_eq!(store.schema_version().unwrap(), SQLITE_SCHEMA_VERSION);

    // The pre-v47 row survived and reports no duration.
    let legacy = store.read_messages(&"s".to_string()).unwrap();
    assert_eq!(legacy.len(), 1);
    assert_eq!(legacy[0].content, "legacy answer");
    assert_eq!(legacy[0].reasoning_ms, None);

    // A reasoned turn's duration persists and reads back.
    store
        .append_message(
            &"s".to_string(),
            &shared::types::Message {
                id: None,
                role: shared::types::MessageRole::Assistant,
                content: "new answer".to_string(),
                timestamp: chrono::Utc::now(),
                tool_calls: None,
                tool_results: None,
                attachments: Vec::new(),
                tool_call_id: None,
                reasoning_content: Some("thinking".to_string()),
                reasoning_ms: Some(4_500),
                model: Some("test-model".to_string()),
                held: false,
                origin: None,
            },
        )
        .unwrap();
    let messages = store.read_messages(&"s".to_string()).unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[1].reasoning_content.as_deref(), Some("thinking"));
    assert_eq!(messages[1].reasoning_ms, Some(4_500));
}
