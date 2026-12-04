use super::*;
use crate::PromptDraftInput;
use tempfile::tempdir;

fn draft_store() -> (tempfile::TempDir, SqliteMemoryStore) {
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    (dir, store)
}

fn draft(title: &str, body: &str, tags: &[&str]) -> PromptDraft {
    PromptDraft::from_input(PromptDraftInput {
        title: title.to_string(),
        body: body.to_string(),
        tags: tags.iter().map(|tag| tag.to_string()).collect(),
    })
    .unwrap()
}

#[test]
fn drafts_round_trip_newest_first_tags_and_all() {
    let (_dir, store) = draft_store();
    let first = draft(
        "Review pass",
        "Review the diff and list risks.",
        &["code", "review"],
    );
    let second = draft(
        "Explain failure",
        "Explain this failure like a detective.",
        &[],
    );

    store.insert_prompt_draft(&first).unwrap();
    store.insert_prompt_draft(&second).unwrap();

    let rows = store.list_prompt_drafts(None).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].id, second.id, "newest first");
    assert_eq!(rows[1].title, "Review pass");
    assert_eq!(rows[1].tags, vec!["code".to_string(), "review".to_string()]);
    assert_eq!(rows[1].body, "Review the diff and list risks.");

    let one = store.get_prompt_draft(&first.id).unwrap().unwrap();
    assert_eq!(one.id, first.id);
    assert!(one.created_at <= one.updated_at);
    assert!(store.get_prompt_draft("missing").unwrap().is_none());
}

#[test]
fn list_query_matches_title_body_and_tags_case_insensitively() {
    let (_dir, store) = draft_store();
    store
        .insert_prompt_draft(&draft("Code Review", "unrelated body", &[]))
        .unwrap();
    store
        .insert_prompt_draft(&draft("Other", "Find the FLAKY test", &[]))
        .unwrap();
    store
        .insert_prompt_draft(&draft("Third", "unrelated", &["triage"]))
        .unwrap();

    let titles = |q: &str| -> Vec<String> {
        store
            .list_prompt_drafts(Some(q))
            .unwrap()
            .into_iter()
            .map(|d| d.title)
            .collect()
    };
    assert_eq!(titles("code rev"), ["Code Review"], "title substring");
    assert_eq!(titles("flaky"), ["Other"], "body substring");
    assert_eq!(titles("TRIAGE"), ["Third"], "tag match, case folded");
    assert_eq!(store.list_prompt_drafts(Some("  ")).unwrap().len(), 3);
    assert_eq!(store.list_prompt_drafts(None).unwrap().len(), 3);
}

#[test]
fn update_preserves_created_at_bumps_updated_and_reports_missing() {
    let (_dir, store) = draft_store();
    let original = draft("Title", "Original body", &["a"]);
    store.insert_prompt_draft(&original).unwrap();

    let replacement = draft("New title", "New body", &["b", "a"]);
    let updated = PromptDraft {
        id: original.id.clone(),
        created_at: original.created_at,
        ..replacement
    };
    let stored = store.update_prompt_draft(&updated).unwrap().unwrap();
    assert_eq!(stored.title, "New title");
    assert_eq!(stored.tags, vec!["b".to_string(), "a".to_string()]);
    assert_eq!(
        stored.created_at, original.created_at,
        "created_at survives"
    );
    assert!(stored.updated_at > original.updated_at, "updated_at bumps");

    let missing = draft("Ghost", "body", &[]);
    assert!(store.update_prompt_draft(&missing).unwrap().is_none());
}

#[test]
fn delete_is_an_absent_noop() {
    let (_dir, store) = draft_store();
    let entry = draft("Gone soon", "body", &[]);
    store.insert_prompt_draft(&entry).unwrap();
    store.delete_prompt_draft(&entry.id).unwrap();
    store.delete_prompt_draft(&entry.id).unwrap(); // no-op
    assert!(store.list_prompt_drafts(None).unwrap().is_empty());
}

#[test]
fn v49_migration_creates_the_prompt_drafts_table() {
    // A real v48 database (no prompt-drafts table) gains it on upgrade,
    // and a draft written post-upgrade round-trips.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    conn.execute("DROP TABLE IF EXISTS prompt_drafts", [])
        .unwrap();
    conn.execute(
        // Unconditional: the INSERT below re-stamps the rewind target, and a
        // version-list DELETE here would silently strand the fresh stamp
        // whenever SQLITE_SCHEMA_VERSION moves (the v51 bump broke this).
        "DELETE FROM schema_migrations",
        [],
    )
    .unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![48])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();
    assert_eq!(store.schema_version().unwrap(), SQLITE_SCHEMA_VERSION);

    let entry = draft("Post-upgrade", "inserted after the v49 merge", &[]);
    store.insert_prompt_draft(&entry).unwrap();
    let rows = store.list_prompt_drafts(None).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].title, "Post-upgrade");
}

#[test]
fn v50_migration_creates_the_swarm_wave_notes_table() {
    // A real v49 database (no swarm-wave-notes table) gains it on
    // upgrade, and a wave persisted post-upgrade round-trips.
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.db");
    let mut conn = open_connection(&path).unwrap();
    initialize_schema(&mut conn).unwrap();
    conn.execute("DROP TABLE IF EXISTS swarm_wave_notes", [])
        .unwrap();
    conn.execute(
        // Unconditional: see the v48 rewind note above.
        "DELETE FROM schema_migrations",
        [],
    )
    .unwrap();
    conn.execute(&sql("insert_schema_migration", &[]), params![49])
        .unwrap();
    drop(conn);

    let store = SqliteMemoryStore::new(&path).unwrap();
    store.initialize().unwrap();
    assert_eq!(store.schema_version().unwrap(), SQLITE_SCHEMA_VERSION);

    store
        .upsert_session_metadata(&"big-1".to_string(), &SessionMetadata::new())
        .unwrap();
    let note = SwarmWaveNoteInput {
        seq: 1,
        author: "worker 1 (small)".to_string(),
        message: "claiming src/lib.rs".to_string(),
        at: chrono::Utc::now(),
    };
    store
        .replace_swarm_wave_notes("big-1", 0, std::slice::from_ref(&note))
        .unwrap();
    let rows = store.list_swarm_wave_notes("big-1").unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].wave, 0);
    assert_eq!(rows[0].message, "claiming src/lib.rs");
}

#[test]
fn swarm_wave_notes_replace_is_idempotent_and_lists_grouped() {
    // The drain-time persist must be idempotent (a replayed drain
    // replaces, never duplicates) and the read groups by wave in post
    // order — the shape the board route serves as history.
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    store
        .upsert_session_metadata(&"big-1".to_string(), &SessionMetadata::new())
        .unwrap();

    let wave0_v1 = (1..=2)
        .map(|seq| SwarmWaveNoteInput {
            seq,
            author: "worker 1".to_string(),
            message: format!("note {seq}"),
            at: chrono::Utc::now(),
        })
        .collect::<Vec<_>>();
    store
        .replace_swarm_wave_notes("big-1", 0, &wave0_v1)
        .unwrap();
    // Replay the same wave with ONE note — the replace must not
    // duplicate or merge; the final state is exactly the new note.
    let wave0_v2 = vec![SwarmWaveNoteInput {
        seq: 1,
        author: "operator (steer)".to_string(),
        message: "prioritize the parser".to_string(),
        at: chrono::Utc::now(),
    }];
    store
        .replace_swarm_wave_notes("big-1", 0, &wave0_v2)
        .unwrap();
    // A second wave stacks without touching wave 0.
    let wave1 = (1..=2)
        .map(|seq| SwarmWaveNoteInput {
            seq,
            author: "worker 2".to_string(),
            message: format!("wave1 note {seq}"),
            at: chrono::Utc::now(),
        })
        .collect::<Vec<_>>();
    store.replace_swarm_wave_notes("big-1", 1, &wave1).unwrap();

    let rows = store.list_swarm_wave_notes("big-1").unwrap();
    assert_eq!(rows.len(), 3, "wave0 replaced (1) + wave1 (2)");
    assert_eq!(rows[0].wave, 0);
    assert_eq!(rows[0].author, "operator (steer)");
    assert_eq!(rows[1].wave, 1);
    assert_eq!(rows[1].seq, 1);
    assert_eq!(rows[2].wave, 1);
    assert_eq!(rows[2].seq, 2);

    // An empty replace clears the wave (a drained board with no notes).
    store.replace_swarm_wave_notes("big-1", 1, &[]).unwrap();
    let rows = store.list_swarm_wave_notes("big-1").unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].wave, 0);
}

#[test]
fn swarm_wave_notes_prune_keeps_newest_waves_and_is_session_scoped() {
    // The drain-time retention (`swarm.wave_retention`) keeps the newest
    // `keep` waves' notes per session and deletes the rest — scoped, so
    // one session's long history never prunes another's trail. Wave
    // indices are unique per session, so "newest" is simply the largest.
    let dir = tempdir().unwrap();
    let store = SqliteMemoryStore::new(dir.path().join("memory.db")).unwrap();
    store.initialize().unwrap();
    for session_id in ["big-1", "big-2"] {
        store
            .upsert_session_metadata(&session_id.to_string(), &SessionMetadata::new())
            .unwrap();
        for wave in 0..4 {
            let notes = (1..=2)
                .map(|seq| SwarmWaveNoteInput {
                    seq,
                    author: "worker 1".to_string(),
                    message: format!("wave {wave} note {seq}"),
                    at: chrono::Utc::now(),
                })
                .collect::<Vec<_>>();
            store
                .replace_swarm_wave_notes(session_id, wave, &notes)
                .unwrap();
        }
    }

    // Keep the newest 2 of 4 waves: waves 0 and 1 (4 notes) go, waves
    // 2 and 3 survive — only for big-1.
    assert_eq!(store.prune_swarm_wave_notes("big-1", 2).unwrap(), 4);
    let rows = store.list_swarm_wave_notes("big-1").unwrap();
    assert_eq!(rows.len(), 4, "two waves of two notes survive");
    assert!(
        rows.iter().all(|row| row.wave >= 2),
        "only waves 2..4 survive"
    );
    // The other session keeps its full trail.
    assert_eq!(store.list_swarm_wave_notes("big-2").unwrap().len(), 8);
    // A keep >= the wave count prunes nothing.
    assert_eq!(store.prune_swarm_wave_notes("big-1", 100).unwrap(), 0);
    // keep = 0 leaves an empty window (config validation rejects 0; the
    // store contract mirrors the receipt family's shape).
    assert_eq!(store.prune_swarm_wave_notes("big-1", 0).unwrap(), 4);
    assert!(store.list_swarm_wave_notes("big-1").unwrap().is_empty());
}
