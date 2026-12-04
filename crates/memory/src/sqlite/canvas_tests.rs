use super::*;
use shared::canvas::{CanvasTab, CANVAS_KIND_BROWSER, CANVAS_KIND_HTML, CANVAS_KIND_MARKDOWN};
use tempfile::tempdir;

fn canvas_store() -> (tempfile::TempDir, SqliteMemoryStore) {
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    (dir, store)
}

fn tab(session_id: &str, kind: &str, title: &str) -> CanvasTab {
    let now = chrono::Utc::now();
    CanvasTab {
        id: uuid::Uuid::new_v4().to_string(),
        session_id: session_id.to_string(),
        kind: kind.to_string(),
        title: title.to_string(),
        url: (kind == CANVAS_KIND_BROWSER).then(|| "http://127.0.0.1:8080".to_string()),
        content_path: (kind != CANVAS_KIND_BROWSER)
            .then(|| format!(".oxagent/canvas/{session_id}/{title}.txt")),
        source: "agent".to_string(),
        created_at: now,
        updated_at: now,
    }
}

#[test]
fn tabs_round_trip_in_creation_order_and_are_session_scoped() {
    let (_dir, store) = canvas_store();
    store
        .upsert_session_metadata(&"s1".to_string(), &SessionMetadata::new())
        .unwrap();
    store
        .upsert_session_metadata(&"s2".to_string(), &SessionMetadata::new())
        .unwrap();

    let first = tab("s1", CANVAS_KIND_HTML, "Landing page");
    // No delay between the tabs: the stored timestamp carries sub-second
    // precision, so two writes in a row are already distinct and the
    // oldest-first ordering is deterministic.
    let second = tab("s1", CANVAS_KIND_BROWSER, "Dev server");
    let other = tab("s2", CANVAS_KIND_MARKDOWN, "Report");
    for entry in [&first, &second, &other] {
        store.upsert_canvas_tab(entry).unwrap();
    }

    let rows = store.list_canvas_tabs("s1").unwrap();
    assert_eq!(rows.len(), 2, "session scoping");
    assert_eq!(rows[0].id, first.id, "oldest first");
    assert_eq!(rows[1].url.as_deref(), Some("http://127.0.0.1:8080"));
    assert!(rows[0].content_path.is_some());

    let one = store.get_canvas_tab("s1", &first.id).unwrap().unwrap();
    assert_eq!(one.title, "Landing page");
    assert!(
        store.get_canvas_tab("s2", &first.id).unwrap().is_none(),
        "an id must never resolve across sessions"
    );
    assert!(store.get_canvas_tab("s1", "missing").unwrap().is_none());
}

#[test]
fn delete_clear_and_prune_follow_the_row_lifecycle() {
    let (_dir, store) = canvas_store();
    store
        .upsert_session_metadata(&"s1".to_string(), &SessionMetadata::new())
        .unwrap();

    let mut tabs = Vec::new();
    for index in 0..4 {
        let entry = tab("s1", CANVAS_KIND_HTML, &format!("tab-{index}"));
        store.upsert_canvas_tab(&entry).unwrap();
        tabs.push(entry);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    // Retention keeps the newest N (strip order preserved on the survivors).
    let pruned = store.prune_canvas_tabs("s1", 2).unwrap();
    assert_eq!(
        pruned.iter().map(|t| t.id.clone()).collect::<Vec<_>>(),
        vec![tabs[0].id.clone(), tabs[1].id.clone()],
        "the two oldest tabs go"
    );
    let rows = store.list_canvas_tabs("s1").unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].id, tabs[2].id);
    // Idempotent under the cap.
    assert!(store.prune_canvas_tabs("s1", 2).unwrap().is_empty());

    // Single delete; absent rows are a no-op.
    assert!(store.delete_canvas_tab("s1", &tabs[2].id).unwrap());
    assert!(!store.delete_canvas_tab("s1", &tabs[2].id).unwrap());

    // Clear returns the removed rows (the caller unlinks their files).
    let cleared = store.clear_canvas_tabs("s1").unwrap();
    assert_eq!(cleared.len(), 1);
    assert!(store.list_canvas_tabs("s1").unwrap().is_empty());
    assert!(store.clear_canvas_tabs("s1").unwrap().is_empty());
}

#[test]
fn tabs_cascade_on_session_delete() {
    let (_dir, store) = canvas_store();
    store
        .upsert_session_metadata(&"doomed".to_string(), &SessionMetadata::new())
        .unwrap();
    let entry = tab("doomed", CANVAS_KIND_HTML, "Artifact");
    store.upsert_canvas_tab(&entry).unwrap();

    let conn = store.conn().unwrap();
    conn.execute("DELETE FROM sessions WHERE id = 'doomed'", [])
        .unwrap();
    drop(conn);

    assert!(store.list_canvas_tabs("doomed").unwrap().is_empty());
}

#[test]
fn v54_migration_creates_the_canvas_tabs_table() {
    // A real v53 database (no canvas_tabs table) gains it on upgrade, and a
    // tab written post-upgrade round-trips.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    conn.execute("DROP TABLE IF EXISTS canvas_tabs", [])
        .unwrap();
    conn.execute(
        // Unconditional: see the v48 rewind note in prompt_drafts_tests.
        "DELETE FROM schema_migrations",
        [],
    )
    .unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![53])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();
    assert_eq!(store.schema_version().unwrap(), SQLITE_SCHEMA_VERSION);

    store
        .upsert_session_metadata(&"s1".to_string(), &SessionMetadata::new())
        .unwrap();
    let entry = tab("s1", CANVAS_KIND_HTML, "Post-upgrade");
    store.upsert_canvas_tab(&entry).unwrap();
    let rows = store.list_canvas_tabs("s1").unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].title, "Post-upgrade");
}
