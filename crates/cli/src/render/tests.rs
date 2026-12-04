use super::*;
use crate::test_support::writable_tempdir;

fn comp(model: &str, passed: usize, total: usize) -> runtime::benchmarks::ModelComparison {
    runtime::benchmarks::ModelComparison {
        benchmark_id: "oxmark-14".into(),
        label: None,
        model: model.into(),
        passed,
        total,
        pass_rate: if total > 0 {
            passed as f64 / total as f64
        } else {
            0.0
        },
    }
}

#[test]
fn bar_chart_lists_model_and_pct_below_baseline() {
    // 100% -> 10 filled rows, 80% -> 8, 30% -> 3, 0% -> 0.
    let comps = [
        comp("alpha", 10, 10),
        comp("beta", 8, 10),
        comp("gamma", 3, 10),
        comp("delta", 0, 10),
    ];
    let refs: Vec<_> = comps.iter().collect();
    let lines = render_model_bar_chart(&refs);
    // 10 bar rows + baseline + names + pcts + totals = 14 lines.
    assert_eq!(lines.len(), 14, "10 bars + 4 label rows");

    // Baseline sits at index 10.
    let baseline = &lines[10];
    assert!(
        baseline.chars().all(|c| c == '─' || c == ' '),
        "baseline is a rule"
    );

    // Names beneath.
    let names = &lines[11];
    assert!(names.contains("alpha"));
    assert!(names.contains("delta"));

    // Pct row.
    let pcts = &lines[12];
    assert!(pcts.contains("100%"));
    assert!(pcts.contains("80%"));
    assert!(pcts.contains("30%"));
    assert!(pcts.contains("0%"));

    // Totals last.
    let totals = &lines[13];
    assert!(totals.contains("10/10"));
    assert!(totals.contains("3/10"));
}

#[test]
fn bar_chart_columns_align_to_one_width() {
    // The widest name sets the column width; every bar row is the same
    // length after trim because all columns are padded equally.
    let comps = [comp("a", 1, 1), comp("very-long-model-name", 0, 1)];
    let refs: Vec<_> = comps.iter().collect();
    let lines = render_model_bar_chart(&refs);
    let widths: Vec<usize> = lines[..10].iter().map(|s| s.chars().count()).collect();
    let (min, max) = widths
        .iter()
        .fold((usize::MAX, 0), |(mn, mx), &w| (mn.min(w), mx.max(w)));
    assert_eq!(min, max, "all bar rows share one column width");
}

#[test]
fn bar_chart_empty_comparisons_returns_nothing() {
    assert!(render_model_bar_chart(&[]).is_empty());
}

// ─── sessions list rendering ────────────────────────────────────────────

fn overview(id: &str, title: &str, preview: &str, updated: &str) -> SessionOverview {
    overview_with_root(id, title, preview, updated, None)
}

fn overview_with_root(
    id: &str,
    title: &str,
    preview: &str,
    updated: &str,
    project_root: Option<&str>,
) -> SessionOverview {
    SessionOverview {
        session_id: id.to_string(),
        title: title.to_string(),
        preview: preview.to_string(),
        message_count: 4,
        created_at: None,
        updated_at: Some(updated.to_string()),
        agent_id: None,
        project_root: project_root.map(str::to_string),
        archived: false,
        goal: None,
        pending_checklist: 0,
        in_progress_checklist: 0,
        blocked_checklist: 1,
        pending_inbox: 2,
        guidance: 0,
        schedules: 0,
        enabled_schedules: 0,
        worker_status: "idle".to_string(),
    }
}

#[test]
fn session_list_archived_filter_keeps_only_archived() {
    // --archived narrows the scan tool to the desktop's Archived Threads
    // view: only sessions carrying the `oxagent.archived` flag survive.
    let mut sessions = vec![
        overview("s1", "Active", "…", "2026-08-09T10:00:00Z"),
        overview("s2", "Old", "…", "2026-08-01T10:00:00Z"),
    ];
    sessions[1].archived = true;
    filter_session_overviews(&mut sessions, true, false);
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].session_id, "s2");
}

#[test]
fn session_list_active_filter_keeps_only_active() {
    // --active mirrors the desktop's main list: archived sessions drop out.
    let mut sessions = vec![
        overview("s1", "Active", "…", "2026-08-09T10:00:00Z"),
        overview("s2", "Old", "…", "2026-08-01T10:00:00Z"),
    ];
    sessions[1].archived = true;
    filter_session_overviews(&mut sessions, false, true);
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].session_id, "s1");
}

#[test]
fn session_list_without_filter_keeps_everything() {
    // The default scan stays the "see everything" tool — back-compat.
    let mut sessions = vec![
        overview("s1", "Active", "…", "2026-08-09T10:00:00Z"),
        overview("s2", "Old", "…", "2026-08-01T10:00:00Z"),
    ];
    sessions[1].archived = true;
    filter_session_overviews(&mut sessions, false, false);
    assert_eq!(sessions.len(), 2);
}

#[test]
fn session_list_renders_preview_and_aligned_columns() {
    // Regression: the header advertised a RUNS column rows never filled,
    // so every value shifted one column left of its heading, and the
    // last-message preview (already computed in the overview) was dropped.
    let sessions = vec![
        overview(
            "main",
            "Fix the login flow",
            "investigated the token expiry and wrote a patch",
            "2026-08-09T16:02:31+00:00",
        ),
        overview(
            "archive",
            "Docs pass",
            "No messages yet",
            "2026-08-08T10:00:00+00:00",
        ),
    ];
    let lines = session_list_lines(&sessions, 10);
    let header = &lines[0];
    assert!(
        header.contains("PREVIEW"),
        "header must carry a PREVIEW column: {header}"
    );
    assert!(
        header.contains("WORKER"),
        "header must carry a WORKER column: {header}"
    );
    assert!(
        !header.contains("RUNS"),
        "the ghost RUNS column must be gone: {header}"
    );

    let row = &lines[1];
    assert!(
        row.contains("idle"),
        "the worker-status column must render: {row}"
    );
    assert!(
        row.contains("Fix the login flow"),
        "title must render: {row}"
    );
    assert!(
        row.contains("investigated the token expiry"),
        "the preview must render so a scan shows what the thread is about: {row}"
    );
    // Columns align when the row's title/preview start where the header's
    // TITLE/PREVIEW labels start (shared ROW_FORMAT makes this structural).
    assert_eq!(
        row.find("Fix the login flow"),
        header.find("TITLE"),
        "title column must align with its heading"
    );
    assert_eq!(
        row.find("investigated the token expiry"),
        header.find("PREVIEW"),
        "preview column must align with its heading"
    );
}

#[test]
fn session_list_truncates_preview_and_notes_more_sessions() {
    let long_preview = "x".repeat(200);
    let sessions = vec![
        overview("main", "Title", &long_preview, "2026-08-09T16:02:31+00:00"),
        overview(
            "second",
            "Second",
            "another preview",
            "2026-08-09T15:00:00+00:00",
        ),
    ];
    // limit 1: one row renders and the "more" line still fires.
    let lines = session_list_lines(&sessions, 1);
    assert_eq!(lines.len(), 3, "header + row + more-line");
    let header = &lines[0];
    let row = &lines[1];
    assert!(
        row.contains("x..."),
        "preview must be truncated with an ellipsis: {row}"
    );
    let preview_start = header.find("PREVIEW").expect("header has PREVIEW");
    assert!(
        row[preview_start..].starts_with('x'),
        "the preview must start exactly at its column: {row}"
    );
    assert!(
        lines[2].starts_with("... 1 more session(s)"),
        "limit must be honored: {}",
        lines[2]
    );
}

#[test]
fn session_list_shows_the_project_column() {
    // The desktop sidebar groups threads by project basename; the CLI list
    // must carry the same scan signal (and "-" for sessions without a root).
    let sessions = vec![
        overview_with_root(
            "main",
            "Fix the login flow",
            "wrote a patch",
            "2026-08-09T16:02:31+00:00",
            Some("/Users/me/dev/oxagent"),
        ),
        overview(
            "solo",
            "Docs pass",
            "No messages yet",
            "2026-08-08T10:00:00+00:00",
        ),
    ];
    let lines = session_list_lines(&sessions, 10);
    let header = &lines[0];
    assert!(
        header.contains("PROJECT"),
        "header must carry PROJECT: {header}"
    );

    let row = &lines[1];
    assert!(
        row.contains("oxagent"),
        "the project basename must render: {row}"
    );
    assert_eq!(
        row.find("oxagent"),
        header.find("PROJECT"),
        "the project column must align with its heading"
    );
    // The no-root session renders "-" in the project column.
    let solo = &lines[2];
    let project_start = header.find("PROJECT").unwrap();
    assert!(
        solo[project_start..].trim_start().starts_with('-'),
        "no project root must render '-': {solo}"
    );
}

// --- per-session override lines (CLI parity with Session Settings) ---

#[test]
fn temperature_read_shows_value_and_default() {
    let value = serde_json::json!({
        "session_id": "s1", "temperature": 0.7, "default": 0.9, "metadata_key": "k"
    });
    let lines = override_lines(
        "s1",
        &value,
        "temperature",
        Some("default"),
        "temperature",
        "<0.0-2.0>",
    );
    assert_eq!(lines[0], "Session s1: temperature 0.7 (default 0.9).");
    assert!(lines[1].contains("default"));
}

#[test]
fn temperature_unset_read_falls_back_to_default() {
    let value = serde_json::json!({
        "session_id": "s1", "temperature": null, "default": 0.9, "metadata_key": "k"
    });
    let lines = override_lines(
        "s1",
        &value,
        "temperature",
        Some("default"),
        "temperature",
        "<0.0-2.0>",
    );
    assert_eq!(
        lines[0],
        "Session s1: temperature unset — using default 0.9."
    );
    assert!(lines[1].contains("default"));
}

#[test]
fn temperature_set_and_clear_render_updated_lines() {
    let set = serde_json::json!({
        "session_id": "s1", "temperature": 0.5, "previous": null, "updated": true
    });
    let cleared = serde_json::json!({
        "session_id": "s1", "temperature": null, "previous": 0.5, "updated": true
    });
    let set_lines = override_lines(
        "s1",
        &set,
        "temperature",
        Some("default"),
        "temperature",
        "<0.0-2.0>",
    );
    assert_eq!(set_lines[0], "Session s1: temperature set to 0.5.");
    let clear_lines = override_lines(
        "s1",
        &cleared,
        "temperature",
        Some("default"),
        "temperature",
        "<0.0-2.0>",
    );
    assert_eq!(clear_lines[0], "Session s1: temperature override cleared.");
}

#[test]
fn approval_policy_read_uses_configured_field() {
    let value = serde_json::json!({
        "session_id": "s1",
        "approval_policy": null,
        "configured_approval_policy": "prompt",
        "approval_policy_metadata_key": "k",
    });
    let lines = override_lines(
        "s1",
        &value,
        "approval_policy",
        Some("configured_approval_policy"),
        "approval policy",
        "prompt|workspace|unattended",
    );
    assert_eq!(
        lines[0],
        "Session s1: approval policy unset — using default prompt."
    );
    assert!(lines[1].contains("prompt|workspace|unattended"));
}

#[test]
fn recovery_profile_read_uses_value_shape() {
    let value = serde_json::json!({ "value": "daily-driver", "default": "daily-driver" });
    let lines = override_lines(
        "s1",
        &value,
        "value",
        Some("default"),
        "recovery profile",
        "<profile>",
    );
    assert_eq!(
        lines[0],
        "Session s1: recovery profile daily-driver (default daily-driver)."
    );
}

#[test]
fn sandbox_and_max_history_window_reads_render() {
    let sandbox = serde_json::json!({
        "session_id": "s1",
        "sandbox_mode": "full-access",
        "configured_sandbox_mode": "non-main",
        "sandbox_mode_metadata_key": "k",
    });
    let window = serde_json::json!({
        "session_id": "s1",
        "max_history_window": null,
        "default": 40,
        "metadata_key": "k",
    });
    let sandbox_lines = override_lines(
        "s1",
        &sandbox,
        "sandbox_mode",
        Some("configured_sandbox_mode"),
        "sandbox mode",
        "non-main|full-access",
    );
    assert_eq!(
        sandbox_lines[0],
        "Session s1: sandbox mode full-access (default non-main)."
    );
    let window_lines = override_lines(
        "s1",
        &window,
        "max_history_window",
        Some("default"),
        "max-history-window",
        "<N>",
    );
    assert_eq!(
        window_lines[0],
        "Session s1: max-history-window unset — using default 40."
    );
}

#[test]
fn override_lines_unknown_shape_renders_unset_without_default() {
    let value = serde_json::json!({ "session_id": "s1" });
    let lines = override_lines(
        "s1",
        &value,
        "temperature",
        Some("default"),
        "temperature",
        "<0.0-2.0>",
    );
    assert_eq!(lines[0], "Session s1: temperature unset.");
    assert!(lines[1].contains("Use `temperature <session> <0.0-2.0>`"));
}

// ── run_uncertainty_label ──

#[test]
fn uncertainty_label_single_sample_flags_no_ci() {
    // The honesty contract: a default (n=1) run renders the explicit
    // caveat, never a CI over cells.
    let meta = serde_json::json!({
        "samples": 1,
        "score_ci": { "low": 0.2, "high": 0.8, "samples": 14 }
    });
    assert_eq!(run_uncertainty_label(&meta), "n=1 no CI");
}

#[test]
fn uncertainty_label_absent_metadata_means_single_sample() {
    // Runs whose metadata predates the sample-count field executed at the
    // runner's default of one — same label as an explicit n=1.
    assert_eq!(run_uncertainty_label(&serde_json::json!({})), "n=1 no CI");
}

#[test]
fn uncertainty_label_multi_sample_shows_ci() {
    let meta = serde_json::json!({
        "samples": 3,
        "score_ci": { "low": 0.214, "high": 0.714, "samples": 14 }
    });
    assert_eq!(run_uncertainty_label(&meta), "n=3 CI [21–71%]");
}

#[test]
fn uncertainty_label_multi_sample_without_ci_reports_count() {
    let meta = serde_json::json!({ "samples": 3 });
    assert_eq!(run_uncertainty_label(&meta), "n=3 (no CI)");
}

#[test]
fn session_approvals_printer_shows_rows_with_age_and_expiry() {
    // The printer must render every row the route emits: id, tool, age,
    // remaining lifetime, and the command preview — the operator's only
    // way to discover the approval id a resolve call needs.
    let value = serde_json::json!({
        "session_id": "s1",
        "count": 2,
        "approvals": [
            {
                "id": "a-1",
                "tool_name": "process_exec",
                "command": "npm test",
                "reason": "process_exec requested command execution",
                "requested_at": "2026-08-12T00:00:00+00:00",
                "age_seconds": 120,
                "expires_in_seconds": 1680,
            },
            {
                "id": "a-2",
                "tool_name": "mcp__proof__write_proof",
                "command": "MCP tool `write_proof` — {\"content\":\"x\"}",
                "reason": "mcp__proof__write_proof requested external mutation",
                "requested_at": "2026-08-12T00:00:00+00:00",
                "age_seconds": 5,
                "expires_in_seconds": 1795,
            },
        ],
    });
    let mut out = Vec::new();
    print_session_approvals_to(&mut out, "s1", &value);
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("2 pending approval(s)"));
    assert!(text.contains("a-1"));
    assert!(text.contains("process_exec"));
    assert!(text.contains("age 120s"));
    assert!(text.contains("expires in 1680s"));
    assert!(text.contains("a-2"));
    assert!(text.contains("write_proof"));
}

#[test]
fn drafts_list_printer_shows_id_title_tags_and_excerpt() {
    let value = serde_json::json!({
        "drafts": [
            { "id": "0b6ee2c1-full", "title": "Code review pass", "body": "Review the diff and list risks.", "tags": ["review", "code"] },
            { "id": "11111111-full", "title": "Plain", "body": "", "tags": [] },
        ],
        "draft_count": 2,
    });
    let mut out = Vec::new();
    print_drafts_list_to(&mut out, &value).unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("2 prompt draft(s) (newest first)"));
    assert!(text.contains("0b6ee2c1  Code review pass  [review, code]"));
    assert!(text.contains("Review the diff and list risks."));
    assert!(text.contains("11111111  Plain"));
    assert!(text.contains("`oxagent drafts show <id>`"));
}

#[test]
fn drafts_list_printer_handles_empty_store() {
    let mut out = Vec::new();
    print_drafts_list_to(
        &mut out,
        &serde_json::json!({ "drafts": [], "draft_count": 0 }),
    )
    .unwrap();
    assert!(String::from_utf8(out)
        .unwrap()
        .contains("No prompt drafts saved yet"));
}

#[test]
fn draft_show_printer_prints_the_full_body() {
    let value = serde_json::json!({
        "draft": {
            "id": "d-1", "title": "Explain failure", "tags": ["triage"],
            "body": "line one\nline two", "updated_at": "2026-08-24T10:00:00Z",
        }
    });
    let mut out = Vec::new();
    print_draft_show_to(&mut out, "d-1", &value).unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("Prompt draft d-1 — Explain failure  [triage]"));
    assert!(text.contains("Updated 2026-08-24T10:00:00Z"));
    assert!(
        text.contains("line one\nline two"),
        "body is verbatim, not flattened"
    );
}

#[test]
fn draft_saved_printer_names_the_draft_and_id() {
    let value = serde_json::json!({ "draft": { "id": "d-2", "title": "Saved" } });
    let mut out = Vec::new();
    print_draft_saved_to(&mut out, &value).unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("Prompt draft saved: Saved (id d-2)"));
    assert!(text.contains("#"));
}

#[test]
fn session_approvals_printer_empty_payload_says_none() {
    let value = serde_json::json!({ "session_id": "s1", "count": 0, "approvals": [] });
    let mut out = Vec::new();
    print_session_approvals_to(&mut out, "s1", &value);
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("no pending approvals"));
}

#[test]
fn undo_printer_shows_reverted_paths_and_the_nothing_case() {
    let value = serde_json::json!({
        "session_id": "s1",
        "undid": true,
        "reverted": ["a.txt", "b.rs"],
        "checkpoint": "abc123def456",
        "message": "Undid the last edit: 2 path(s) reverted (checkpoint abc123def456).",
    });
    let mut out = Vec::new();
    print_session_undo_to(&mut out, "s1", &value);
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("Undid the last edit: 2 path(s)"), "{text}");
    assert!(text.contains("reverted a.txt"), "{text}");
    assert!(text.contains("reverted b.rs"), "{text}");

    let nothing = serde_json::json!({
        "session_id": "s1",
        "undid": false,
        "reverted": [],
        "checkpoint": null,
        "message": "Nothing to undo — no edit has been checkpointed in this workspace yet.",
    });
    let mut out = Vec::new();
    print_session_undo_to(&mut out, "s1", &nothing);
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("Nothing to undo"), "{text}");
    assert!(!text.contains("reverted"), "{text}");
}

#[test]
fn diff_printer_shows_the_diff_and_the_no_changes_case() {
    let value = serde_json::json!({
        "session_id": "s1",
        "diff": "diff --git a/a.txt b/a.txt\n+added",
        "truncated": false,
    });
    let mut out = Vec::new();
    print_session_diff_to(&mut out, "s1", &value);
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("diff since the last checkpoint"), "{text}");
    assert!(text.contains("diff --git a/a.txt"), "{text}");

    // Truncation note appears only when the 8k cap applied.
    let truncated = serde_json::json!({
        "session_id": "s1",
        "diff": "…",
        "truncated": true,
    });
    let mut out = Vec::new();
    print_session_diff_to(&mut out, "s1", &truncated);
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("diff truncated"), "{text}");

    let empty = serde_json::json!({ "session_id": "s1", "diff": "", "truncated": false });
    let mut out = Vec::new();
    print_session_diff_to(&mut out, "s1", &empty);
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("no un-checkpointed changes"), "{text}");
}

#[test]
fn clear_printer_shows_the_truncated_count() {
    let value = serde_json::json!({
        "session_id": "s1",
        "cleared": 7,
        "message": "Cleared 7 messages from the session transcript. The goal and session settings are kept.",
    });
    let mut out = Vec::new();
    print_session_clear_to(&mut out, "s1", &value);
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("Cleared 7 messages"), "{text}");
}

#[test]
fn init_printer_shows_written_and_already_exists_cases() {
    let written = serde_json::json!({
        "session_id": "s1",
        "written": true,
        "path": "/ws/AGENTS.md",
        "message": "Created /ws/AGENTS.md from the detected project stack — edit it to fit, and the agent will load it on every context build.",
    });
    let mut out = Vec::new();
    print_session_init_to(&mut out, "s1", &written);
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("Created /ws/AGENTS.md"), "{text}");

    let existing = serde_json::json!({
        "session_id": "s1",
        "written": false,
        "path": "/ws/AGENTS.md",
        "message": "/ws/AGENTS.md already exists — left untouched. Delete it and run /init again to regenerate from the detected stack.",
    });
    let mut out = Vec::new();
    print_session_init_to(&mut out, "s1", &existing);
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("already exists — left untouched"), "{text}");
}

#[test]
fn write_export_writes_to_file_with_trailing_newline() {
    let dir = writable_tempdir();
    let path = dir.path().join("export.json");
    write_export("{\"session_id\":\"s1\"}", Some(&path)).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        text, "{\"session_id\":\"s1\"}\n",
        "file export must end with a newline"
    );
}
#[test]
fn print_gateway_message_search_hits_renders_hits_and_empty_state() {
    let value = serde_json::json!({
        "query": "deadlock",
        "hits": [
            {
                "session_id": "s-1",
                "title": "Auth fixes",
                "role": "assistant",
                "snippet": "the 401 deadlock happens in the proxy",
                "timestamp": "2026-08-14T09:00:00Z",
            }
        ],
        "count": 1,
    });
    let text = gateway_message_search_hits_text("deadlock", &value);
    assert!(text.contains("Searching messages for: deadlock"), "{text}");
    assert!(text.contains("s-1"), "{text}");
    assert!(text.contains("Auth fixes"), "{text}");
    assert!(
        text.contains("the 401 deadlock happens in the proxy"),
        "{text}"
    );

    let empty = serde_json::json!({ "query": "deadlock", "hits": [], "count": 0 });
    assert!(gateway_message_search_hits_text("deadlock", &empty).contains("No messages matched."));
}

#[test]
fn print_session_feedback_renders_entries_newest_first_and_empty_state() {
    let value = serde_json::json!({
        "session_id": "s1",
        "feedback": [
            { "id": "b", "text": "/plan felt slow", "created_at": "2026-08-14T09:00:00Z" },
            { "id": "a", "text": "the planner felt slow", "created_at": "2026-08-14T08:00:00Z" },
        ],
    });
    let text = session_feedback_text("s1", &value);
    assert!(
        text.contains("Feedback for session s1 (newest first):"),
        "{text}"
    );
    assert!(text.contains("/plan felt slow"), "{text}");
    assert!(text.contains("the planner felt slow"), "{text}");
    assert!(text.contains("2026-08-14T09:00:00Z"), "{text}");
    let first_line = text.lines().nth(1).unwrap();
    assert!(
        first_line.starts_with("  1 ·"),
        "newest entry first: {first_line}"
    );

    let empty = serde_json::json!({ "session_id": "s1", "feedback": [] });
    assert!(session_feedback_text("s1", &empty).contains("No feedback in session s1 yet."));
}
#[test]
fn print_session_inbox_renders_items_and_empty_state() {
    let value = serde_json::json!({
        "session_id": "s1",
        "work": {
            "inbox": [
                { "id": "i-1", "message": "Morning standup brief", "status": "pending", "created_at": "2026-08-14T09:00:00Z", "source": "runtime_schedule" },
                { "id": "i-2", "message": "old processed note", "status": "processed", "created_at": "2026-08-13T09:00:00Z", "processed_at": "2026-08-13T09:05:00Z" },
            ]
        }
    });
    let text = inbox_text("s1", &value);
    assert!(text.contains("Inbox for session s1:"), "{text}");
    assert!(text.contains("[pending] Morning standup brief"), "{text}");
    assert!(text.contains("[processed] old processed note"), "{text}");
    assert!(text.contains("i-1"), "{text}");

    let empty = serde_json::json!({ "session_id": "s1", "work": { "inbox": [] } });
    assert!(inbox_text("s1", &empty).contains("(empty)"));
}

#[test]
fn print_session_inbox_dismissed_renders_the_remaining_list() {
    let value = serde_json::json!({
        "session_id": "s1",
        "item_id": "i-1",
        "deleted": true,
        "inbox": [
            { "id": "i-2", "message": "old processed note", "status": "processed", "created_at": "2026-08-13T09:00:00Z", "processed_at": "2026-08-13T09:05:00Z" },
        ],
    });
    let text = inbox_dismissed_text("s1", &value);
    assert!(text.contains("Dismissed inbox item i-1"), "{text}");
    assert!(text.contains("(1 remaining)"), "{text}");
    assert!(text.contains("[processed] old processed note"), "{text}");
    assert!(
        !text.contains("Morning standup brief"),
        "dismissed item gone: {text}"
    );
}
#[test]
fn print_session_schedules_renders_rows_and_empty_state() {
    let value = serde_json::json!({
        "session_id": "s1",
        "schedules": [
            { "id": "s-1", "title": "Morning standup brief", "schedule": "30 8 * * mon-fri", "delivery": "inbox", "enabled": true, "next_run_at": "2026-08-17T08:30:00Z", "created_at": "2026-08-14T09:00:00Z", "updated_at": "2026-08-14T09:00:00Z" },
            { "id": "s-2", "title": "Weekly cleanup", "schedule": "0 9 * * 1", "delivery": "task", "enabled": false, "next_run_at": null, "created_at": "2026-08-14T09:00:00Z", "updated_at": "2026-08-14T09:00:00Z" },
        ],
    });
    let text = schedules_text("s1", &value);
    assert!(text.contains("Schedules for session s1:"), "{text}");
    assert!(text.contains("[enabled] Morning standup brief — 30 8 * * mon-fri (inbox message, next 2026-08-17T08:30:00Z)"), "{text}");
    assert!(
        text.contains("[disabled] Weekly cleanup — 0 9 * * 1 (checklist item)"),
        "{text}"
    );

    let empty = serde_json::json!({ "session_id": "s1", "schedules": [] });
    assert!(schedules_text("s1", &empty).contains("(none)"));
}

#[test]
fn filter_session_overviews_by_title_is_case_insensitive_substring() {
    fn overview(title: &str) -> SessionOverview {
        SessionOverview {
            session_id: title.to_string(),
            title: title.to_string(),
            preview: String::new(),
            message_count: 0,
            created_at: None,
            updated_at: None,
            agent_id: None,
            project_root: None,
            archived: false,
            goal: None,
            pending_checklist: 0,
            in_progress_checklist: 0,
            blocked_checklist: 0,
            pending_inbox: 0,
            guidance: 0,
            schedules: 0,
            enabled_schedules: 0,
            worker_status: String::new(),
        }
    }
    let mut sessions = vec![
        overview("Auth fixes"),
        overview("Benchmark tweaks"),
        overview("auth proxy notes"),
    ];
    filter_session_overviews_by_title(&mut sessions, "AUTH");
    assert_eq!(
        sessions.len(),
        2,
        "case-insensitive substring: {sessions:?}"
    );
    assert!(sessions
        .iter()
        .all(|s| s.title.to_lowercase().contains("auth")));
    filter_session_overviews_by_title(&mut sessions, "nope");
    assert!(sessions.is_empty());
}
#[test]
fn export_markdown_renders_the_transcript() {
    let value = serde_json::json!({
        "session_id": "s1",
        "exported_at": "2026-08-14T10:00:00Z",
        "message_count": 3,
        "session": { "title": "Auth fixes" },
        "messages": [
            { "role": "user", "content": "How do I fix the 401?", "timestamp": "2026-08-14T09:00:00Z" },
            { "role": "assistant", "content": "Check the proxy config.", "timestamp": "2026-08-14T09:00:05Z" },
            { "role": "tool", "content": "file contents", "tool_results": [{ "tool_name": "read", "output": "file contents" }], "timestamp": "2026-08-14T09:00:06Z" },
        ],
    });
    let md = export_markdown(&value);
    assert!(md.contains("# Auth fixes"), "{md}");
    assert!(
        md.contains("_Exported 2026-08-14T10:00:00Z · 3 messages_"),
        "{md}"
    );
    assert!(md.contains("### user"), "{md}");
    assert!(md.contains("```\nCheck the proxy config.\n```"), "{md}");
    assert!(md.contains("> **read**"), "{md}");
    assert!(md.contains("> file contents"), "{md}");

    // Empty messages array survives.
    let empty =
        serde_json::json!({ "session_id": "s1", "messages": [], "session": { "title": "Empty" } });
    assert!(export_markdown(&empty).contains("0 messages"));

    // The feedback appendix renders when the payload carries annotations.
    let with_feedback = serde_json::json!({
        "session_id": "s1",
        "messages": [],
        "session": { "title": "Auth fixes" },
        "message_feedback": [
            { "session_id": "s1", "message_id": 2, "rating": "positive", "note": "clear and fast", "created_at": "2026-08-14T09:00:00Z", "updated_at": "2026-08-14T09:00:00Z" },
        ],
        "session_feedback": [
            { "id": "f-1", "session_id": "s1", "text": "the planner felt slow", "created_at": "2026-08-14T09:05:00Z" },
        ],
    });
    let md = export_markdown(&with_feedback);
    assert!(md.contains("## Feedback"), "{md}");
    assert!(md.contains("the planner felt slow"), "{md}");
    assert!(md.contains("👍 message 2 — clear and fast"), "{md}");
}
#[test]
fn print_session_system_prompt_renders_read_set_and_clear() {
    let read = serde_json::json!({ "session_id": "s1", "system_prompt": "Be terse." });
    let text = session_system_prompt_text("s1", false, None, &read);
    assert!(!text.contains("No system-prompt override"), "{text}");
    assert!(text.contains("Be terse."), "{text}");

    let absent = serde_json::json!({ "session_id": "s1", "system_prompt": null });
    assert!(session_system_prompt_text("s1", false, None, &absent)
        .contains("No system-prompt override"));

    let set = serde_json::json!({ "session_id": "s1", "system_prompt": "New prompt" });
    let text = session_system_prompt_text("s1", false, Some("New prompt"), &set);
    assert!(text.contains("set for session s1"), "{text}");

    assert!(session_system_prompt_text("s1", true, None, &set).contains("cleared for session s1"));
}
#[test]
fn session_briefing_text_renders_headline_goal_actions_and_alerts() {
    let value = serde_json::json!({
        "session_id": "s1",
        "briefing": {
            "session_id": "s1",
            "headline": "Fix the 401 deadlock in the proxy.",
            "goal": "Ship the auth fix",
            "rendered": "…",
            "token_estimate": 120,
            "next_actions": ["Reproduce the deadlock", "Patch the proxy"],
            "guidance": ["style: terse"],
            "recent_outcomes": [],
            "alerts": ["2 pending inbox updates"],
            "updated_at": "2026-08-14T10:00:00Z",
        },
    });
    let text = session_briefing_text("s1", &value);
    assert!(text.contains("Briefing for session s1:"), "{text}");
    assert!(
        text.contains("Fix the 401 deadlock in the proxy."),
        "{text}"
    );
    assert!(text.contains("Goal: Ship the auth fix"), "{text}");
    assert!(text.contains("Next: Reproduce the deadlock"), "{text}");
    assert!(text.contains("! 2 pending inbox updates"), "{text}");
    assert!(text.contains("Updated: 2026-08-14T10:00:00Z"), "{text}");

    let empty = serde_json::json!({ "session_id": "s1", "briefing": { "headline": "" } });
    assert!(session_briefing_text("s1", &empty).contains("(no briefing content)"));
}
#[test]
fn session_briefing_text_renders_the_workspace_pickup_preview() {
    // The payload's workspace_context surfaces in the CLI read —
    // root plus the instruction files the agent will pick up.
    let value = serde_json::json!({
        "session_id": "s1",
        "briefing": { "headline": "No work yet", "updated_at": "2026-09-01T10:00:00Z" },
        "workspace_context": {
            "root": "/repo",
            "rendered": "Workspace Brief\nRoot: /repo\nInstructions from AGENTS.md:\n…",
            "git_state": "Git: branch main, clean",
            "instructions": ["AGENTS.md", "crates/agent/AGENTS.md"],
        },
    });
    let text = session_briefing_text("s1", &value);
    assert!(text.contains("Workspace: /repo"), "{text}");
    assert!(
        text.contains("Instructions: AGENTS.md, crates/agent/AGENTS.md"),
        "{text}"
    );

    // A null preview (no workspace attached) renders no workspace lines.
    let null_preview = serde_json::json!({
        "session_id": "s1",
        "briefing": { "headline": "No work yet" },
        "workspace_context": serde_json::Value::Null,
    });
    let text = session_briefing_text("s1", &null_preview);
    assert!(!text.contains("Workspace:"), "{text}");
    assert!(!text.contains("Instructions:"), "{text}");
}
#[test]
fn session_tasks_text_renders_goal_items_and_worker() {
    let value = serde_json::json!({
        "session_id": "s1",
        "goal": "Ship the auth fix",
        "checklist": [
            { "id": "c-1", "title": "Reproduce the deadlock", "status": "in_progress", "outcome": null },
            { "id": "c-2", "title": "Patch the proxy", "status": "done", "outcome": "wrote the fix" },
        ],
        "worker": { "status": "idle", "auto_run": false },
    });
    let text = session_tasks_text("s1", &value);
    assert!(text.contains("Tasks for session s1:"), "{text}");
    assert!(text.contains("Goal: Ship the auth fix"), "{text}");
    assert!(
        text.contains("[in_progress] Reproduce the deadlock"),
        "{text}"
    );
    assert!(
        text.contains("[done] Patch the proxy — wrote the fix"),
        "{text}"
    );
    assert!(text.contains("Worker: idle"), "{text}");

    let empty =
        serde_json::json!({ "session_id": "s1", "checklist": [], "worker": { "status": "idle" } });
    assert!(session_tasks_text("s1", &empty).contains("(empty)"));
}
#[test]
fn session_guidance_text_renders_entries_and_empty_state() {
    let value = serde_json::json!({
        "session_id": "s1",
        "guidance": [
            { "id": "g-1", "name": "Style", "guidance": "Be terse in replies.", "tags": ["style"] },
        ],
    });
    let text = session_guidance_text("s1", &value);
    assert!(text.contains("Guidance for session s1:"), "{text}");
    assert!(text.contains("Style: Be terse in replies."), "{text}");

    let empty = serde_json::json!({ "session_id": "s1", "guidance": [] });
    assert!(session_guidance_text("s1", &empty).contains("(none)"));
}

#[test]
fn swarm_uptake_printer_renders_rollups_and_names_dataless_runs() {
    // Zero runs: a clear empty line, not an empty table.
    let mut out = Vec::new();
    print_session_swarm_uptake_to(&mut out, "s1", &serde_json::json!({ "runs": [] }));
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("No swarm runs for session s1 yet."), "{text}");

    // A populated run renders uptake, outcomes, and the flow snapshot.
    let populated = serde_json::json!({
        "runs": [
            {
                "swarm_run_id": "run-1",
                "goal": "ship the thing",
                "status": "completed",
                "rollup": {
                    "children_recorded": 3,
                    "children_posted": 2,
                    "channel_posts": 5,
                    "channel_reads": 4,
                    "channel_automatic_deliveries": 6,
                    "completed_children": 2,
                    "max_iterations_children": 0,
                    "cancelled_children": 0,
                    "failed_children": 1,
                    "waves_retained": 1,
                    "flow": { "width": 3, "max_width": 3, "shrinks": 1, "grows": 0, "requeues": 0 },
                },
            },
            {
                "swarm_run_id": "run-2",
                "goal": "older record",
                "status": "failed",
                "rollup": serde_json::Value::Null,
            },
        ]
    });
    let mut out = Vec::new();
    print_session_swarm_uptake_to(&mut out, "s1", &populated);
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("2/3 children posted, 5 note(s)"), "{text}");
    assert!(text.contains("outcomes: 2 completed"), "{text}");
    assert!(
        text.contains("flow (final): width 3, 1 shrink(s)"),
        "{text}"
    );
    assert!(
        text.contains("no mechanics rollup (no wave drained, or a pre-rollup record)"),
        "a dataless run says so instead of rendering zeros: {text}"
    );
}

#[test]
fn swarm_board_printer_cites_live_vs_trail_and_groups_multi_wave() {
    // The durable-trail read (#758) must state it is history, not a live
    // board — the same shape in both modes, an explicit mode line.
    let trail = serde_json::json!({
        "session_id": "s1",
        "historical": true,
        "waves": [
            { "wave": 0, "notes": [
                { "seq": 1, "author": "worker-1", "at": "2026-08-25T10:00:00Z", "message": "claiming src/lib.rs" },
            ] },
            { "wave": 1, "notes": [
                { "seq": 2, "author": "operator (steer)", "at": "2026-08-25T10:01:00Z", "message": "use bar instead" },
            ] },
        ],
    });
    let mut out = Vec::new();
    print_session_swarm_board_to(&mut out, "s1", &trail);
    let text = String::from_utf8(out).unwrap();
    assert!(
        text.contains("Wave channel for session s1 (durable trail):"),
        "{text}"
    );
    // Multi-wave boards carry the 1-based wave labels.
    assert!(text.contains("  Wave 1"), "{text}");
    assert!(text.contains("  Wave 2"), "{text}");
    assert!(
        text.contains("  worker-1 · claiming src/lib.rs · 10:00:00"),
        "{text}"
    );
    assert!(
        text.contains("  operator (steer) · use bar instead · 10:01:00"),
        "{text}"
    );

    // Live read: mode line flips, single wave gets no label chrome.
    let live = serde_json::json!({
        "session_id": "s1",
        "historical": false,
        "waves": [
            { "wave": 0, "notes": [
                { "seq": 1, "author": "worker-1", "message": "claiming src/lib.rs" },
            ] },
        ],
    });
    let mut out = Vec::new();
    print_session_swarm_board_to(&mut out, "s1", &live);
    let text = String::from_utf8(out).unwrap();
    assert!(
        text.contains("Wave channel for session s1 (live board):"),
        "{text}"
    );
    assert!(!text.contains("  Wave 1"), "{text}");
    assert!(text.contains("  worker-1 · claiming src/lib.rs"), "{text}");

    // Empty board: the honest no-notes line, not a bare header.
    let empty = serde_json::json!({ "session_id": "s1", "historical": false, "waves": [] });
    let mut out = Vec::new();
    print_session_swarm_board_to(&mut out, "s1", &empty);
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("No wave notes in session s1 yet."), "{text}");
}

#[test]
fn router_runs_printer_lists_decisions_like_the_live_launch_line() {
    let value = serde_json::json!({
        "session_id": "s1",
        "runs": [
            {
                "router_run_id": "rr-2",
                "message_excerpt": "fix the failing test",
                "status": "failed",
                "chosen_agent": "big-1",
                "chosen_role": "big",
                "strategy": "prompt",
                "confidence": 0.87,
                "rationale": "coding-heavy failure, needs the big brain",
                "created_at": "2026-08-25T10:00:00Z",
                "error": "provider timeout",
            },
            {
                "router_run_id": "rr-1",
                "message_excerpt": "sort the list",
                "status": "completed",
                "chosen_agent": "small-2",
                "chosen_role": "small",
                "strategy": "deterministic",
                "confidence": 0.0,
                "rationale": "",
                "created_at": "2026-08-25T09:00:00Z",
                "error": null,
            },
        ],
    });
    let mut out = Vec::new();
    print_session_router_runs_to(&mut out, "s1", &value);
    let text = String::from_utf8(out).unwrap();
    assert!(
        text.contains("Session s1 router decisions (newest first):"),
        "{text}"
    );
    // The row mirrors the launch print: agent (role) · strategy · NN% — rationale.
    assert!(
        text.contains("1 [failed] big-1 (big brain) · prompt · 87% — coding-heavy failure, needs the big brain"),
        "{text}"
    );
    // Empty rationale renders without the dash; excerpt + error lines follow.
    assert!(
        text.contains("2 [completed] small-2 (small brain) · deterministic · 0%"),
        "{text}"
    );
    assert!(text.contains("    fix the failing test"), "{text}");
    assert!(text.contains("    error: provider timeout"), "{text}");

    let empty = serde_json::json!({ "session_id": "s1", "runs": [] });
    let mut out = Vec::new();
    print_session_router_runs_to(&mut out, "s1", &empty);
    let text = String::from_utf8(out).unwrap();
    assert!(
        text.contains("No router decisions for session s1 yet."),
        "{text}"
    );
}
