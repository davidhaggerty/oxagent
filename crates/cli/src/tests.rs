//! CLI tests (verbatim move of the former inline `mod tests` at the end of
//! `main.rs`). Same module path (`crate::tests`), so `super::*` globs and
//! `crate::` paths resolve identically.

use crate::test_support::writable_tempdir;
#[test]
fn drafts_subcommands_parse() {
    // The save surface: two positionals + repeatable --tag.
    let cli = Cli::try_parse_from([
        "oxagent",
        "drafts",
        "save",
        "Review pass",
        "Review the diff.",
        "--tag",
        "review",
        "--tag",
        "code",
        "--base-url",
        "http://127.0.0.1:18789",
    ])
    .expect("drafts save parses");
    match cli.command {
        Commands::Drafts { action } => match action {
            DraftsAction::Save {
                title,
                body,
                tags,
                base_url,
                ..
            } => {
                assert_eq!(title, "Review pass");
                assert_eq!(body, "Review the diff.");
                assert_eq!(tags, vec!["review".to_string(), "code".to_string()]);
                assert_eq!(base_url.as_deref(), Some("http://127.0.0.1:18789"));
            }
            other => panic!("expected DraftsAction::Save, got {other:?}"),
        },
        other => panic!("expected Drafts command, got {other:?}"),
    }

    let cli = Cli::try_parse_from(["oxagent", "drafts", "list", "--query", "review"])
        .expect("drafts list parses");
    match cli.command {
        Commands::Drafts { action } => match action {
            DraftsAction::List { query, .. } => {
                assert_eq!(query.as_deref(), Some("review"));
            }
            other => panic!("expected DraftsAction::List, got {other:?}"),
        },
        other => panic!("expected Drafts command, got {other:?}"),
    }

    let cli =
        Cli::try_parse_from(["oxagent", "drafts", "delete", "d-1"]).expect("drafts delete parses");
    match cli.command {
        Commands::Drafts { action } => match action {
            DraftsAction::Delete { id, .. } => assert_eq!(id, "d-1"),
            other => panic!("expected DraftsAction::Delete, got {other:?}"),
        },
        other => panic!("expected Drafts command, got {other:?}"),
    }
}

#[test]
fn percent_encode_query_passes_unreserved_and_encodes_the_rest() {
    assert_eq!(percent_encode_query("review"), "review");
    assert_eq!(percent_encode_query("a b&c#d?e"), "a%20b%26c%23d%3Fe");
    assert_eq!(percent_encode_query("héllo"), "h%C3%A9llo");
    assert_eq!(percent_encode_query("-_.~"), "-_.~");
}

#[test]
fn sessions_fork_parses() {
    // The in-process family (delete/rename/archive/unarchive/fork) takes
    // the session id plus --json for machine-readable results.
    let cli = Cli::try_parse_from(["oxagent", "sessions", "fork", "session-1"])
        .expect("sessions fork parses");
    match cli.command {
        Commands::Sessions { action } => match action {
            SessionsAction::Fork { session, json } => {
                assert_eq!(session, "session-1");
                assert!(!json);
            }
            other => panic!("expected SessionsAction::Fork, got {other:?}"),
        },
        other => panic!("expected Sessions command, got {other:?}"),
    }
}

#[test]
fn benchmark_review_parses() {
    // The human-review verb: run + cell selector + verdict, with the operator's
    // note optional (a bare verdict is a valid review).
    let cli = Cli::try_parse_from([
        "oxagent",
        "benchmark",
        "review",
        "run-7",
        "pagoda_five_tier",
        "pass",
        "--note",
        "reads as a pagoda",
    ])
    .expect("benchmark review parses");
    match cli.command {
        Commands::Benchmark { action } => match action {
            BenchmarkAction::Review {
                run_id,
                cell,
                verdict,
                note,
                json,
            } => {
                assert_eq!(run_id, "run-7");
                assert_eq!(cell, "pagoda_five_tier");
                assert_eq!(verdict, "pass");
                assert_eq!(note.as_deref(), Some("reads as a pagoda"));
                assert!(!json);
            }
            other => panic!("expected BenchmarkAction::Review, got {other:?}"),
        },
        other => panic!("expected Benchmark command, got {other:?}"),
    }
}

#[test]
fn benchmark_purge_parses() {
    // The bulk purge verb: exactly one scope — age (--older-than-days) or
    // count (--keep N, each benchmark keeps its N newest terminal runs);
    // --dry-run lists without deleting.
    let cli = Cli::try_parse_from([
        "oxagent",
        "benchmark",
        "purge",
        "--older-than-days",
        "90",
        "--dry-run",
        "--json",
    ])
    .expect("benchmark purge parses");
    match cli.command {
        Commands::Benchmark { action } => match action {
            BenchmarkAction::Purge {
                older_than_days,
                keep,
                dry_run,
                json,
            } => {
                assert_eq!(older_than_days, Some(90));
                assert_eq!(keep, None);
                assert!(dry_run);
                assert!(json);
            }
            other => panic!("expected BenchmarkAction::Purge, got {other:?}"),
        },
        other => panic!("expected Benchmark command, got {other:?}"),
    }

    // The count scope parses alongside the age scope.
    let cli = Cli::try_parse_from(["oxagent", "benchmark", "purge", "--keep", "5"])
        .expect("benchmark purge --keep parses");
    match cli.command {
        Commands::Benchmark { action } => match action {
            BenchmarkAction::Purge { keep, .. } => assert_eq!(keep, Some(5)),
            other => panic!("expected BenchmarkAction::Purge, got {other:?}"),
        },
        other => panic!("expected Benchmark command, got {other:?}"),
    }

    // The two scopes are mutually exclusive at parse time (the runtime
    // also rejects a bare purge with neither — its message names both).
    assert!(
        Cli::try_parse_from([
            "oxagent",
            "benchmark",
            "purge",
            "--older-than-days",
            "90",
            "--keep",
            "5"
        ])
        .is_err(),
        "purge with both scopes must be rejected at parse time"
    );
}

#[test]
fn sessions_in_process_family_parses_json_flag() {
    // Every in-process mutation verb takes --json (fork emits the full
    // ForkSession; the rest emit self-describing results), matching the
    // gateway-backed family's scriptability contract.
    let cases: [(&str, Vec<&str>); 5] = [
        (
            "delete",
            vec!["oxagent", "sessions", "delete", "s1", "--json"],
        ),
        (
            "rename",
            vec!["oxagent", "sessions", "rename", "s1", "New Title", "--json"],
        ),
        (
            "archive",
            vec!["oxagent", "sessions", "archive", "s1", "--json"],
        ),
        (
            "unarchive",
            vec!["oxagent", "sessions", "unarchive", "s1", "--json"],
        ),
        ("fork", vec!["oxagent", "sessions", "fork", "s1", "--json"]),
    ];
    for (verb, argv) in cases {
        let cli = Cli::try_parse_from(argv).unwrap_or_else(|e| panic!("{verb}: {e}"));
        let Commands::Sessions { action } = cli.command else {
            panic!("expected Sessions command for {verb}");
        };
        let json = match action {
            SessionsAction::Delete { json, .. }
            | SessionsAction::Rename { json, .. }
            | SessionsAction::Archive { json, .. }
            | SessionsAction::Unarchive { json, .. }
            | SessionsAction::Fork { json, .. } => json,
            other => panic!("expected an in-process mutation, got {other:?}"),
        };
        assert!(json, "{verb} must accept --json");
    }
}

#[test]
fn agent_continue_conflicts_with_session_and_parses_alone() {
    // Terminal-agent `-c`/`resume` parity: `--continue` resolves the
    // session itself, so an explicit `--session` alongside it is rejected
    // at parse time (before any runtime construction).
    let err = Cli::try_parse_from([
        "oxagent",
        "agent",
        "--continue",
        "--session",
        "s1",
        "-m",
        "hi",
    ])
    .expect_err("--continue + --session must conflict");
    assert!(err.to_string().contains("cannot be used with"), "{err}");

    let cli = Cli::try_parse_from(["oxagent", "agent", "--continue", "-m", "hi"])
        .expect("--continue parses on its own");
    match cli.command {
        Commands::Agent {
            continue_latest, ..
        } => assert!(continue_latest),
        other => panic!("expected Agent command, got {other:?}"),
    }
}

#[test]
fn pick_continue_session_takes_newest_non_archived() {
    use std::collections::HashMap;

    fn meta(archived: bool) -> runtime::memory::SessionMetadata {
        let mut meta = runtime::memory::SessionMetadata::new();
        if archived {
            meta.metadata.insert(
                shared::SESSION_ARCHIVED_KEY.to_string(),
                serde_json::json!(true),
            );
        }
        meta
    }

    // Newest-first ids (the store's ordering); the head is archived, so
    // the pick falls through to the next one.
    let ids = vec!["old-chat".to_string(), "real-latest".to_string()];
    let mut metadata = HashMap::new();
    metadata.insert("old-chat".to_string(), meta(true));
    metadata.insert("real-latest".to_string(), meta(false));
    assert_eq!(pick_continue_session(&ids, &metadata), Some("real-latest"));

    // Everything archived (or no metadata at all) → no pick; the caller
    // falls back to the historical "main" default.
    let all_archived = vec!["a".to_string(), "b".to_string()];
    let mut metadata = HashMap::new();
    metadata.insert("a".to_string(), meta(true));
    metadata.insert("b".to_string(), meta(true));
    assert_eq!(pick_continue_session(&all_archived, &metadata), None);
    assert_eq!(pick_continue_session(&[], &HashMap::new()), None);
}

#[test]
fn agent_resume_conflicts_with_session_and_continue() {
    // Resume picker semantics: `--resume` owns session resolution,
    // so both an explicit `--session` and `--continue` conflict at parse
    // time.
    let err = Cli::try_parse_from([
        "oxagent",
        "agent",
        "--resume",
        "--session",
        "s1",
        "-m",
        "hi",
    ])
    .expect_err("--resume + --session must conflict");
    assert!(err.to_string().contains("cannot be used with"), "{err}");

    let err = Cli::try_parse_from(["oxagent", "agent", "--resume", "--continue", "-m", "hi"])
        .expect_err("--resume + --continue must conflict");
    assert!(err.to_string().contains("cannot be used with"), "{err}");

    let cli = Cli::try_parse_from(["oxagent", "agent", "--resume", "-m", "hi"])
        .expect("--resume parses on its own");
    match cli.command {
        Commands::Agent { resume, .. } => assert!(resume),
        other => panic!("expected Agent command, got {other:?}"),
    }
}

#[test]
fn build_resume_entries_marks_archived_and_caps() {
    fn meta(title: Option<&str>, archived: bool) -> runtime::memory::SessionMetadata {
        let mut meta = runtime::memory::SessionMetadata::new();
        meta.title = title.map(ToString::to_string);
        if archived {
            meta.metadata.insert(
                shared::SESSION_ARCHIVED_KEY.to_string(),
                serde_json::json!(true),
            );
        }
        meta
    }

    // Newest-first ids (the store's ordering), one archived, one
    // untitled, plus more rows than the cap.
    let ids: Vec<String> = (0..4).map(|i| format!("s{i}")).collect();
    let mut metadata = std::collections::HashMap::new();
    metadata.insert("s0".to_string(), meta(Some("Newest chat"), false));
    metadata.insert("s1".to_string(), meta(Some("Old but archived"), true));
    metadata.insert("s2".to_string(), meta(None, false));
    metadata.insert("s3".to_string(), meta(Some("Beyond cap"), false));

    let entries = build_resume_entries(&ids, &metadata, 2);
    assert_eq!(
        entries
            .iter()
            .map(|e| e.session_id.as_str())
            .collect::<Vec<_>>(),
        vec!["s0", "s1"],
        "store order preserved and capped at the requested count"
    );
    assert!(
        entries[0].label.contains("Newest chat"),
        "{:?})",
        entries[0].label
    );
    assert!(
        entries[1].label.contains("[archived]"),
        "{}",
        entries[1].label
    );

    let all = build_resume_entries(&ids, &metadata, 20);
    assert_eq!(all.len(), 4);
    assert!(all[2].label.contains("(untitled)"), "{}", all[2].label);

    // Unknown ids (no metadata row) are skipped rather than crashing the
    // picker.
    let lone = vec!["ghost".to_string()];
    assert!(build_resume_entries(&lone, &metadata, 20).is_empty());
}

#[test]
fn build_model_entries_prepends_auto_and_marks_current_and_default() {
    // The picker always leads with `auto`, then the configured agents in
    // their sorted order — the same shape as `/model`'s text list, so
    // what the picker offers and what the list prints can't diverge.
    let names = vec!["big".to_string(), "small".to_string()];
    let entries = build_model_entries(&names, None, None);
    assert_eq!(
        entries.iter().map(|e| e.model.as_str()).collect::<Vec<_>>(),
        vec!["auto", "big", "small"]
    );
    assert!(
        entries.iter().all(|e| e.label == e.model),
        "no markers without a current or default — {:?}",
        entries.iter().map(|e| e.label.as_str()).collect::<Vec<_>>()
    );

    // The current agent carries `(current)` and wins over `(default)`
    // when they coincide; other rows still show `(default)`.
    let current = Some("small".to_string());
    let default = Some("big".to_string());
    let entries = build_model_entries(&names, current, default.clone());
    let labels = entries.iter().map(|e| e.label.as_str()).collect::<Vec<_>>();
    assert_eq!(labels[0], "auto");
    assert_eq!(labels[1], "big (default)");
    assert_eq!(labels[2], "small (current)");

    // `auto` shows `(default)` when it is the pool default.
    let entries = build_model_entries(&names, None, Some("auto".to_string()));
    assert_eq!(entries[0].label, "auto (default)");
}

#[test]
fn parse_repl_resume_splits_picker_explicit_and_fallthrough() {
    use ReplResumeInput::{Explicit, NotResume, Picker};

    // Bare (with or without surrounding whitespace) opens the picker.
    assert_eq!(parse_repl_resume("/resume"), Picker);
    assert_eq!(parse_repl_resume("  /resume  "), Picker);
    // A trailing-space-only argument is still the bare form.
    assert_eq!(parse_repl_resume("/resume   "), Picker);
    // An explicit id rides along trimmed.
    assert_eq!(
        parse_repl_resume("/resume alpha"),
        Explicit("alpha".to_string())
    );
    assert_eq!(
        parse_repl_resume("  /resume  beta-seed "),
        Explicit("beta-seed".to_string())
    );
    // Everything else falls through to normal dispatch — including
    // near-misses that only share the prefix.
    assert_eq!(parse_repl_resume("hello"), NotResume);
    assert_eq!(parse_repl_resume("resume alpha"), NotResume);
    assert_eq!(parse_repl_resume("/reset"), NotResume);
    assert_eq!(parse_repl_resume("/resumable"), NotResume);
}

#[test]
fn picker_selection_treats_interrupt_as_cancel_and_rest_as_failure() {
    assert_eq!(picker_selection(Ok(Some(2))).unwrap(), Some(2));
    // Esc / 'q' arrive as Ok(None).
    assert_eq!(picker_selection(Ok(None)).unwrap(), None);
    // Ctrl-C arrives as an IO-interrupt error — still a cancel.
    let interrupt = dialoguer::Error::IO(std::io::Error::new(
        std::io::ErrorKind::Interrupted,
        "operation interrupted",
    ));
    assert_eq!(picker_selection(Err(interrupt)).unwrap(), None);
    // Any other failure stays loud.
    let broken = dialoguer::Error::IO(std::io::Error::other("tty gone"));
    let err = picker_selection(Err(broken)).unwrap_err().to_string();
    assert!(err.contains("session picker failed"), "{err}");
}

#[test]
fn repl_history_path_sits_next_to_the_config() {
    assert_eq!(
        repl_history_path(std::path::Path::new("/tmp/oxmark-live/config.toml")),
        std::path::PathBuf::from("/tmp/oxmark-live/repl-history.log")
    );
    // A bare filename (cwd-relative config) still lands in the cwd
    // (Path::join normalizes away the "." prefix).
    assert_eq!(
        repl_history_path(std::path::Path::new("config.toml")),
        std::path::PathBuf::from("repl-history.log")
    );
}

#[test]
fn repl_editor_skips_history_when_not_a_terminal() {
    assert!(repl_editor(false, std::path::Path::new("/nonexistent/repl-history.log")).is_none());
}

#[test]
fn repl_editor_loads_persisted_history() {
    use rustyline::history::History;

    let dir = writable_tempdir();
    let history = dir.path().join("repl-history.log");
    std::fs::write(&history, "first prompt\nsecond prompt\n").unwrap();
    let editor = repl_editor(true, &history).expect("terminal editor");
    assert_eq!(editor.history().len(), 2);
}

#[test]
fn repl_editor_appends_new_entries_to_history_file() {
    let dir = writable_tempdir();
    let history = dir.path().join("repl-history.log");
    append_history_entry(&history);
    let contents = std::fs::read_to_string(&history).unwrap();
    assert!(contents.contains("a new prompt"), "{contents}");
}

/// Environment marker that puts a spawned copy of this test binary into
/// append mode; its value is the history file to write.
const REPL_APPEND_CHILD: &str = "OXAGENT_TEST_REPL_APPEND_CHILD";

/// One first-run append through the editor's persistence path, executed in
/// a child process.
///
/// rustyline's `FileHistory::save()` narrows the PROCESS-wide umask
/// (`0o077`) around its history-file `File::create` whenever the history
/// file does not exist yet — the first-run shape the append test pins —
/// and this crate's suites are one process: a directory created by
/// production code inside that window (`SkillCatalog::create`'s nested
/// `create_dir_all`) materializes `0o600` and every later open inside it
/// fails EACCES. Spawning the append keeps the dance out of this process
/// entirely; the repair helpers in `test_support` stay as defense in depth.
fn append_history_entry(history: &std::path::Path) {
    let exe = std::env::current_exe().expect("test binary path");
    let status = std::process::Command::new(exe)
        .args([
            "--exact",
            "tests::repl_append_child_runs_the_persistence_write",
            "--quiet",
            "--nocapture",
        ])
        .env(REPL_APPEND_CHILD, history)
        // Success chatter is dropped; stderr (a child panic) stays visible.
        .stdout(std::process::Stdio::null())
        .status()
        .expect("spawn the append child");
    assert!(status.success(), "the append child failed: {status}");
}

/// The append itself — the part whose rustyline umask dance must stay out
/// of the parent test process.
fn run_repl_append(history: &std::path::Path) {
    let mut editor = repl_editor(true, history).expect("terminal editor");
    editor.add_history_entry("a new prompt").unwrap();
    editor.append_history(history).unwrap();
}

/// Child-mode entry point for [`append_history_entry`]: a test, so
/// `--exact` has a target, whose whole body is the persistence write. A
/// plain `cargo test` run reaches it without the marker and does nothing —
/// the file the parent asserts on exists only when the parent chose it.
#[test]
fn repl_append_child_runs_the_persistence_write() {
    let Some(path) = std::env::var_os(REPL_APPEND_CHILD) else {
        return;
    };
    run_repl_append(&std::path::PathBuf::from(path));
}

/// The REPL history write must not narrow this process's umask.
///
/// rustyline's `FileHistory::save()` narrows the PROCESS-wide umask
/// (`0o077`) around its history-file `File::create`, and `append()` takes
/// that path whenever the history file does not exist yet — the first-run
/// shape the append test pins. This crate's suites are one process, so a
/// directory created by production code inside that window (e.g.
/// `SkillCatalog::create`'s nested `create_dir_all`) materializes `0o600`
/// and every later open inside it fails EACCES. The write is therefore
/// contained: it must run where its umask dance cannot touch this process.
#[cfg(unix)]
#[test]
fn repl_history_write_never_narrows_this_process_umask() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    let probe_dir = writable_tempdir();
    let probe = probe_dir.path().join("probe");

    // A fresh probe file's mode is the umask at its creation. The check is
    // "group/other bits present": this machine's ordinary umask leaves them,
    // the narrowed window strips them. An operator umask of 0o077 makes the
    // narrowing unobservable and the assertion skips rather than lie.
    let narrowed = |path: &std::path::Path| -> Option<bool> {
        std::fs::remove_file(path).ok();
        let file = std::fs::File::create(path).ok()?;
        let mode = file.metadata().ok()?.permissions().mode();
        Some(mode & 0o077 == 0)
    };
    let mut visible = 0;
    for _ in 0..8 {
        if narrowed(&probe) == Some(false) {
            visible += 1;
        }
    }
    if visible < 4 {
        eprintln!("skipping: this machine's umask hides the narrowing");
        return;
    }

    let stop = Arc::new(AtomicBool::new(false));
    let watcher_stop = Arc::clone(&stop);
    let watcher = std::thread::spawn(move || {
        while !watcher_stop.load(Ordering::Relaxed) {
            if narrowed(&probe) == Some(true) {
                return true;
            }
        }
        false
    });

    let dir = writable_tempdir();
    let history = dir.path().join("repl-history.log");
    for _ in 0..30 {
        append_history_entry(&history);
    }
    stop.store(true, Ordering::Relaxed);
    let saw_narrowed = watcher.join().expect("watcher");
    assert!(
        !saw_narrowed,
        "the REPL history write narrowed this process's umask — a bare \
         create_dir_all running elsewhere in this binary lands 0600 inside \
         that window"
    );
}

#[test]
fn rerun_fidelity_allows_matching_versions() {
    assert_eq!(rerun_fidelity_error("r1", Some(3), 3), None);
    // A run that predates the stamp (no recorded version) is allowed —
    // there is no fidelity contract to enforce.
    assert_eq!(rerun_fidelity_error("r1", None, 3), None);
}

#[test]
fn rerun_fidelity_refuses_a_changed_definition() {
    let reason = rerun_fidelity_error("r1", Some(1), 2).unwrap();
    assert!(reason.contains("r1"), "{reason}");
    assert!(reason.contains("v1 → v2"), "{reason}");
    assert!(reason.contains("measure a different benchmark"), "{reason}");
}

#[test]
fn max_turns_help_matches_the_real_task_budgets() {
    // #525 corrected the desktop hint; the CLI help must not keep citing
    // the #85-era "(2 reasoning, 4 coding)" claim — no current OxMark-14
    // task carries 4 (defaults are 2, long-horizon up to 24).
    let err = Cli::try_parse_from(["oxagent", "benchmark", "run", "--help"]).unwrap_err();
    let help = err.to_string();
    assert!(help.contains("2 for the base OxMark-14 tasks"), "{help}");
    assert!(
        help.contains("up to 24 for the long-horizon ones"),
        "{help}"
    );
    assert!(!help.contains("4 for coding"), "{help}");
}

use super::*;
use crate::render::{message_role_label, message_summary, truncate_text};
use shared::MessageAttachment;

#[test]
fn recent_messages_skip_tool_output() {
    let history = vec![
        Message::user("hello"),
        Message::tool("very long tool output", "workspace_read"),
        Message::assistant("done"),
    ];

    let recent = recent_messages(&history, 10);
    assert_eq!(recent.len(), 2);
    assert_eq!(message_role_label(recent[0].role), "user");
    assert_eq!(message_role_label(recent[1].role), "assistant");
}

#[test]
fn message_summary_falls_back_to_attachments() {
    let message = Message::user_with_attachments(
        "",
        vec![MessageAttachment {
            kind: shared::AttachmentKind::Image,
            name: "diagram.png".to_string(),
            path: ".oxagent/uploads/diagram.png".to_string(),
            mime_type: Some("image/png".to_string()),
            text_excerpt: None,
        }],
    );

    assert_eq!(message_summary(&message, 40), "1 attachment(s)");
}

#[test]
fn truncate_text_uses_ascii_suffix() {
    assert_eq!(
        truncate_text("abcdefghijklmnopqrstuvwxyz", 10),
        "abcdefg..."
    );
}

#[test]
fn api_url_joins_base_and_path() {
    assert_eq!(
        api_url("http://127.0.0.1:18789/", "/api/v1/fleet"),
        "http://127.0.0.1:18789/api/v1/fleet"
    );
    assert_eq!(
        api_url("http://127.0.0.1:18789", "api/v1/fleet"),
        "http://127.0.0.1:18789/api/v1/fleet"
    );
    assert_eq!(
        api_url("https://example.test", "http://127.0.0.1:18789/api/v1/info"),
        "http://127.0.0.1:18789/api/v1/info"
    );
}

#[test]
fn gateway_base_url_uses_loopback_for_wildcard_bind() {
    let mut config = config::Config::default();
    config.gateway.bind = "0.0.0.0".to_string();
    config.gateway.port = 9999;
    assert_eq!(gateway_base_url(&config), "http://127.0.0.1:9999");
}

// Regression: `start_managed_gateway` spawns `oxagent gateway start` with no
// extra flag. Appending an undeclared `--foreground` makes clap reject it,
// killing the child so the health poll can never succeed — breaking
// `gateway start --background` and benchmark auto-start.
#[test]
fn managed_gateway_spawn_args_parse_cleanly() {
    // The exact arg vector `gateway_lifecycle::start_managed_gateway` builds.
    let argv = vec!["oxagent", "gateway", "start", "--config", "/tmp/ox.toml"];
    let parsed = Cli::try_parse_from(argv);
    assert!(
        parsed.is_ok(),
        "managed gateway spawn args must parse, got: {:?}",
        parsed.err()
    );
}

#[test]
fn foreground_flag_is_not_a_valid_argument() {
    let argv = vec!["oxagent", "gateway", "start", "--foreground"];
    let parsed = Cli::try_parse_from(argv);
    assert!(
        parsed.is_err(),
        "--foreground must remain rejected; it is not declared on gateway start"
    );
}

#[test]
fn absolute_project_path_resolves_relative_paths() {
    let resolved = absolute_project_path(PathBuf::from("workspace/project")).unwrap();
    assert!(PathBuf::from(&resolved).is_absolute());
    assert!(resolved.ends_with("workspace/project"));
}

#[test]
fn suggest_similar_finds_prefix_match() {
    let known = vec![
        "oxmark-14".to_string(),
        "oxmark-7".to_string(),
        "mmlu".to_string(),
    ];
    let hint = suggest_similar("oxmark-", &known);
    assert!(hint.contains("oxmark-14"));
    assert!(hint.contains("oxmark-7"));
    assert!(!hint.contains("mmlu"));
    assert!(hint.starts_with("\nDid you mean"));
}

#[test]
fn suggest_similar_finds_substring_match() {
    let known = vec!["oxmark-14".to_string(), "mmlu".to_string()];
    let hint = suggest_similar("14", &known);
    assert!(hint.contains("oxmark-14"));
}

#[test]
fn suggest_similar_empty_when_nothing_close() {
    let known = vec!["oxmark-14".to_string(), "mmlu".to_string()];
    assert_eq!(suggest_similar("nonexistent", &known), "");
}

// confirm_destructive must auto-deny when stdin is not a TTY (the test
// runner pipes stdin) and assume_yes is false — a piped destructive command
// must fail loudly rather than hang on a prompt no one can answer.
#[test]
fn confirm_destructive_denies_without_tty() {
    // stdin is not a TTY under the test harness.
    assert!(!confirm_destructive("delete everything?", false));
}

// --yes / assume_yes short-circuits the prompt regardless of TTY state, so
// scripted/agentic use can confirm destructive actions without hanging.
#[test]
fn confirm_destructive_assumes_yes() {
    assert!(confirm_destructive("delete everything?", true));
}

// The global --yes/-y flag parses on any subcommand and defaults to false.
#[test]
fn yes_flag_parses_globally() {
    let parsed = Cli::try_parse_from(vec!["oxagent", "--yes", "gateway", "stop"]).unwrap();
    assert!(parsed.yes);
    let parsed_short = Cli::try_parse_from(vec!["oxagent", "-y", "gateway", "stop"]).unwrap();
    assert!(parsed_short.yes);
    let default = Cli::try_parse_from(vec!["oxagent", "gateway", "status"]).unwrap();
    assert!(!default.yes);
}

// ─── classified model discovery (provider discover-models) ──────────────

/// Serve one raw HTTP response on an ephemeral port; returns a base URL of
/// the form `http://127.0.0.1:<port>/v1`.
async fn spawn_discovery_server(status_line: &'static str, body: &'static str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = tokio::time::timeout(std::time::Duration::from_millis(500), socket.read(&mut buf))
            .await;
        let response = format!(
            "{status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = socket.write_all(response.as_bytes()).await;
        let _ = socket.flush().await;
    });
    format!("http://{addr}/v1")
}

#[tokio::test]
async fn discover_models_classified_reports_auth_failure() {
    // The CLI must surface the classified reason (a non-zero bail) instead
    // of the historical empty "success" that printed "Discovered 0 model(s)".
    let url = spawn_discovery_server(
        "HTTP/1.1 401 Unauthorized",
        r#"{"error":{"message":"Incorrect API key provided"}}"#,
    )
    .await;
    let error = discover_models_classified(&url, "bad-key", 2)
        .await
        .unwrap_err();
    let message = error.to_string();
    assert!(
        message.contains("model discovery failed:") && message.contains("rejected the API key"),
        "the classified reason must reach the CLI user: {message}"
    );
}

#[tokio::test]
async fn discover_models_classified_returns_catalog_on_success() {
    let url = spawn_discovery_server(
        "HTTP/1.1 200 OK",
        r#"{"data":[{"id":"model-a"},{"id":"model-b"}]}"#,
    )
    .await;
    let models = discover_models_classified(&url, "key", 2)
        .await
        .expect("a healthy catalog must succeed");
    assert_eq!(models, vec!["model-a", "model-b"]);
}

#[test]
fn live_swarm_renderer_flags_the_terminal_frame_and_renders_activity() {
    let mut renderer = crate::swarm::LiveSwarmRenderer::default();

    // Wave progress renders and is not terminal.
    let progress = "event: swarm.progress\ndata: {\"session_id\":\"s1\",\"swarm_run_id\":\"r1\",\"wave_index\":1,\"phase\":\"Started\",\"child_index\":2,\"wave_size\":4,\"specialist\":\"grug\",\"task_preview\":\"do things\"}\n\n";
    assert!(!renderer.render_frame(progress));

    // A child tool completion renders (with the failure glyph on failure).
    let tool_ok = "event: oxloop.event\ndata: {\"schema_version\":1,\"sequence\":1,\"session_id\":\"child\",\"run_id\":\"cr\",\"swarm\":{\"swarm_run_id\":\"r1\",\"wave_index\":1,\"child_index\":2,\"worker_slot\":2,\"profile_id\":\"grug\"},\"activity\":{\"type\":\"tool_completed\",\"tool_call_id\":\"tc-1\",\"tool_name\":\"read\",\"summary\":\"Reading README.md\",\"success\":true,\"duration_ms\":120},\"timestamp\":\"2026-01-01T00:00:00Z\",\"durable\":false}\n\n";
    assert!(!renderer.render_frame(tool_ok));

    // Terminal frame flagged so the caller fetches the final snapshot.
    let completed = "event: swarm.completed\ndata: {\"session_id\":\"s1\",\"swarm_run_id\":\"r1\",\"status\":\"completed\"}\n\n";
    assert!(renderer.render_frame(completed));
}

#[test]
fn live_swarm_renderer_hints_planning_once_per_run() {
    let mut renderer = crate::swarm::LiveSwarmRenderer::default();
    let delta = |seq: u64| {
        format!(
            "event: oxloop.event\ndata: {{\"schema_version\":1,\"sequence\":{seq},\"session_id\":\"s1\",\"run_id\":\"r1\",\"activity\":{{\"type\":\"reasoning_delta\",\"delta\":\"th\",\"accumulated\":\"th\"}},\"timestamp\":\"2026-01-01T00:00:00Z\",\"durable\":false}}\n\n"
        )
    };
    // The first reasoning delta hints; later ones are silent (bounded output).
    assert!(!renderer.render_frame(&delta(1)));
    assert!(!renderer.render_frame(&delta(2)));
}

#[test]
fn swarm_workspace_slug_is_filesystem_safe_and_bounded() {
    assert_eq!(
        swarm_workspace_slug("Build NEON DRIFT — an exciting game!"),
        "build-neon-drift-an-exciting-game"
    );
    // Punctuation collapses to single dashes; edges are trimmed.
    assert_eq!(swarm_workspace_slug("  hello, -- world!!  "), "hello-world");
    // Non-ASCII (the em dash) is not alphanumeric — it becomes a dash.
    assert_eq!(swarm_workspace_slug("café–time"), "caf-time");
    // Capped at 40 chars.
    let long = "x".repeat(120);
    assert_eq!(swarm_workspace_slug(&long).chars().count(), 40);
    // Nothing usable falls back to "run".
    assert_eq!(swarm_workspace_slug("!!! --- ???"), "run");
}

#[test]
fn unique_directory_appends_suffixes_on_collision() {
    let base = writable_tempdir();
    let first = base.path().join("oxmark-swarm-goal");
    assert_eq!(unique_directory(&first), first, "fresh path returned as-is");

    std::fs::create_dir_all(&first).unwrap();
    let second = unique_directory(&first);
    assert_eq!(
        second,
        base.path().join("oxmark-swarm-goal-2"),
        "an existing path rolls to -2"
    );

    std::fs::create_dir_all(&second).unwrap();
    assert_eq!(
        unique_directory(&first),
        base.path().join("oxmark-swarm-goal-3"),
        "further collisions keep counting"
    );
}

#[test]
fn agents_md_documents_the_cli_slash_family_and_it_exists() {
    // The AGENTS.md CLI-parity sentence names exactly these `oxagent sessions`
    // subcommands as the slash commands' CLI siblings: the gateway-backed
    // reads and the in-process mutation family. This pins that every name the
    // documentation promises exists on the real surface — the CLI half of the
    // slash equation (dispatch ≡ help_text ≡ AGENTS.md is pinned by
    // runtime::slash::catalog_tests).
    const ACTIONS_SRC: &str = include_str!("sessions/actions.rs");

    fn kebab(variant: &str) -> String {
        let mut out = String::new();
        for (index, ch) in variant.chars().enumerate() {
            if ch.is_uppercase() {
                if index > 0 {
                    out.push('-');
                }
                out.extend(ch.to_lowercase());
            } else {
                out.push(ch);
            }
        }
        out
    }

    let subcommands: std::collections::BTreeSet<String> = ACTIONS_SRC
        .lines()
        .filter_map(|line| {
            let name = line.trim_start().split([' ', '{', '(']).next()?;
            let first = name.chars().next()?;
            first.is_uppercase().then(|| kebab(name))
        })
        .collect();
    assert!(
        !subcommands.is_empty(),
        "SessionsAction variant extraction found nothing — the parser in this test is broken"
    );

    let documented = [
        "stats",
        "status",
        "compact",
        "model",
        "goal",
        "plan",
        "consults",
        "export",
        "delete",
        "rename",
        "archive",
        "unarchive",
        "fork",
    ];
    let missing: Vec<_> = documented
        .iter()
        .filter(|d| !subcommands.contains(**d))
        .collect();
    assert!(
        missing.is_empty(),
        "AGENTS.md documents these `oxagent sessions` subcommands but the CLI does not have them: {missing:?}"
    );
}

#[test]
fn agent_full_access_flag_parses_and_implies_nothing_about_y() {
    // `--full-access` is additive: it parses alone and alongside `-y`, and
    // plain `-y` still parses without it (the broker-only flag is unchanged).
    for args in [
        vec!["oxagent", "agent", "-m", "hi", "--full-access"],
        vec!["oxagent", "-y", "agent", "-m", "hi", "--full-access"],
        vec!["oxagent", "-y", "agent", "-m", "hi"],
    ] {
        let has_flag = args.contains(&"--full-access");
        let cli = Cli::try_parse_from(args.clone()).expect("agent invocation parses");
        match cli.command {
            Commands::Agent { full_access, .. } => {
                assert_eq!(full_access, has_flag);
            }
            other => panic!("expected Agent command, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn full_access_stamps_both_overrides_and_names_the_clear_command() {
    // `--full-access` = `-y` semantics PLUS both session overrides, written
    // through the same runtime services the gateway PATCH routes call. The
    // store must carry both keys (the composed-mode contract) and the banner
    // must name the session and the exact clear commands.
    let workspace = writable_tempdir();
    let mut config = config::Config::default();
    config.agent.workspace = workspace.path().to_path_buf();
    config.agent.memory_path = PathBuf::from("memory.db");
    let runtime = runtime::RuntimeBuilder::new(config)
        .await
        .unwrap()
        .build()
        .await
        .unwrap();

    let session_id = "full-access-cli-session".to_string();
    let banner = crate::agent::enable_full_access(&runtime, &session_id, "cli")
        .await
        .unwrap();

    // Store assertions: both overrides landed, and the session row was
    // created lazily (no pre-existing "main"-style row required).
    let meta = runtime
        .sessions()
        .metadata(&session_id)
        .await
        .expect("enable_full_access must create the session when missing");
    assert_eq!(
        shared::types::approval_policy_override(&meta),
        Some("unattended"),
        "Full Access requires the unattended approval override"
    );
    assert_eq!(
        shared::types::sandbox_mode_override(&meta),
        Some("full-access"),
        "Full Access requires the full-access sandbox override"
    );

    // Banner assertions: the grant, the session, the clear command, and the
    // honest stickiness note.
    assert!(banner.contains("Full Access"), "{banner}");
    assert!(banner.contains("unsandboxed on this host"), "{banner}");
    assert!(
        banner.contains(&format!("session {session_id}")),
        "{banner}"
    );
    assert!(
        banner.contains(&format!(
            "oxagent sessions approval-policy {session_id} default && oxagent sessions sandbox {session_id} default"
        )),
        "{banner}"
    );
    assert!(banner.contains("persist on the session"), "{banner}");
}

#[test]
fn usage_command_parses_flags() {
    // The usage surface: optional inclusive UTC date bounds, the ASCII
    // calendar toggle, the gateway overrides.
    let cli = Cli::try_parse_from([
        "oxagent",
        "usage",
        "--since",
        "2026-08-01",
        "--until",
        "2026-08-31",
        "--heat",
        "--json",
        "--base-url",
        "http://127.0.0.1:18789",
    ])
    .expect("usage parses");
    match cli.command {
        Commands::Usage {
            since,
            until,
            heat,
            base_url,
            json,
        } => {
            assert_eq!(since.as_deref(), Some("2026-08-01"));
            assert_eq!(until.as_deref(), Some("2026-08-31"));
            assert!(heat);
            assert!(json);
            assert_eq!(base_url.as_deref(), Some("http://127.0.0.1:18789"));
        }
        other => panic!("expected Usage, got {other:?}"),
    }
}

#[test]
fn usage_renderer_prints_totals_na_and_status_disclosure() {
    let value = serde_json::json!({
        "since": null,
        "until": null,
        "interactive": {
            "run_count": 2,
            "prompt_tokens": 1000,
            "completion_tokens": 200,
            "total_tokens": 1200,
            "cached_tokens": 800,
            "cache_write_tokens": 0,
            "cache_miss_tokens": 200,
            "cache_reported_calls": 2,
            "cache_hit_rate_bps": 8000,
            "runs_by_status": {"completed": 1, "failed": 1},
            "models": [
                {"model": "model-a", "run_count": 2, "prompt_tokens": 1000, "completion_tokens": 200, "total_tokens": 1200, "cached_tokens": 800, "cache_write_tokens": 0, "cache_miss_tokens": 200, "cache_reported_calls": 2, "cache_hit_rate_bps": 8000},
                {"model": "model-b", "run_count": 1, "prompt_tokens": 500, "completion_tokens": 100, "total_tokens": 600, "cached_tokens": 0, "cache_write_tokens": 0, "cache_miss_tokens": 0, "cache_reported_calls": 0, "cache_hit_rate_bps": null}
            ]
        },
        "benchmark": {
            "run_count": 4,
            "prompt_tokens": 2000,
            "completion_tokens": 400,
            "total_tokens": 2400,
            "cached_tokens": 0,
            "cache_write_tokens": 0,
            "cache_miss_tokens": 0,
            "cache_reported_calls": 0,
            "cache_hit_rate_bps": null,
            "runs_by_status": {},
            "models": []
        },
        "days": []
    });

    let rendered = crate::render::render_usage(&value, false);
    assert!(rendered.contains("Interactive: 2 run(s)"));
    assert!(rendered.contains("1200 total"));
    assert!(rendered.contains("80.0% hit rate"));
    assert!(rendered.contains("Benchmark: 4 task cell(s)"));
    // Coverage honesty: the unreported rate renders n/a, never 0%.
    assert!(rendered.contains("n/a"));
    // Run-composition disclosure keeps failed spend visible.
    assert!(rendered.contains("1 completed, 1 failed"));
    assert!(rendered.contains("no spend recorded yet"));
}

#[test]
fn usage_heat_calendar_lays_out_week_columns_with_real_weekdays() {
    // 2026-08-03 is a Monday; 2026-08-09 the Sunday of the same week; the
    // next day starts column two. Level 4 = the busiest day in the window.
    let value = serde_json::json!({
        "days": [
            {"date": "2026-08-03", "interactive_runs": 1, "interactive_tokens": 2000, "benchmark_runs": 0, "benchmark_tokens": 0},
            {"date": "2026-08-09", "interactive_runs": 1, "interactive_tokens": 500, "benchmark_runs": 0, "benchmark_tokens": 0},
            {"date": "2026-08-10", "interactive_runs": 0, "interactive_tokens": 0, "benchmark_runs": 0, "benchmark_tokens": 0}
        ]
    });
    // The calendar rides the --heat=true prose path; slice from its header.
    let rendered = crate::render::render_usage(&value, true);
    let calendar = rendered
        .lines()
        .skip_while(|l| !l.starts_with("Daily activity"))
        .collect::<Vec<_>>();
    let lines: Vec<&str> = calendar
        .iter()
        .skip(1)
        .filter(|l| !l.trim().is_empty())
        .copied()
        .collect();
    assert_eq!(lines.len(), 7, "seven weekday rows");
    // Column 1 row 0 (Mon) is the busiest day → the top glyph; column 1 row 6
    // (Sun) is the 500-token day; column 2 exists for the Monday after.
    assert!(lines.iter().all(|l| l.len() >= 2));
    assert!(rendered.contains('█'));
    assert!(rendered.contains('▓') || rendered.contains('▒') || rendered.contains('░'));
}

/// A writer that always fails, standing in for a stderr whose read end is
/// gone (EPIPE after the desktop parent died).
struct AlwaysBrokenPipe;

impl std::io::Write for AlwaysBrokenPipe {
    fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
        Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe))
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe))
    }
}

/// The subscriber writer must swallow write failures — an EPIPE on the
/// gateway's stderr pipe (dead desktop parent) must surface as `Ok` so
/// tracing-subscriber never sees an error and never fires its internal
/// `eprintln!` (which would hit the same broken pipe and abort under
/// `panic = "abort"`).
#[test]
fn lossy_stderr_reports_success_over_a_broken_pipe() {
    use std::io::Write;

    let mut writer = crate::Lossy {
        inner: AlwaysBrokenPipe,
    };
    assert!(writer.write_all(b"diagnostic line\n").is_ok());
    assert!(writer.flush().is_ok());
}

/// The panic hook must classify the std print machinery's broken-pipe panic
/// precisely: those payloads exit quietly (the desktop parent that owned the
/// stderr pipe is already gone), while every other panic keeps its durable
/// panics.log + stderr record.
#[test]
fn broken_pipe_print_panics_are_recognized_exactly() {
    // The exact payload std formats for a dead stderr pipe.
    assert!(crate::is_broken_pipe_print_panic(
        "failed printing to stderr: Broken pipe (os error 32)"
    ));
    // A dead stdout pipe is the same print-panic family.
    assert!(crate::is_broken_pipe_print_panic(
        "failed printing to stdout: Broken pipe (os error 32)"
    ));
    // A print failure that is NOT a broken pipe still records normally.
    assert!(!crate::is_broken_pipe_print_panic(
        "failed printing to stderr: No such device (os error 6)"
    ));
    // Real panics (the reason panics.log exists) never match.
    assert!(!crate::is_broken_pipe_print_panic(
        "called `Option::unwrap()` on a `None` value"
    ));
    assert!(!crate::is_broken_pipe_print_panic(
        "Broken pipe (os error 32)"
    ));
    assert!(!crate::is_broken_pipe_print_panic(""));
}

#[tokio::test]
async fn headless_run_bindings_carry_the_forced_unattended_dial() {
    // The headless drivers (`oxagent run`, benchmark skill-eval) force
    // security.approval_policy = Unattended — nothing is there to answer an
    // approval floater. The bindings' run-scoped override must carry that
    // dial to the tool gate: conflation with swarm.default_approval_policy
    // (default "workspace") parked every shell command on a floater the
    // AgentApprovalBroker polls until its 30-minute timeout.
    let workspace = writable_tempdir();
    let mut config = config::Config::default();
    config.agent.workspace = workspace.path().to_path_buf();
    config.agent.memory_path = PathBuf::from("memory.db");
    config.swarm.default_approval_policy = config::ApprovalPolicy::Workspace;
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    let runtime = runtime::RuntimeBuilder::new(config)
        .await
        .unwrap()
        .build()
        .await
        .unwrap();
    let generation = runtime.generation();
    let bindings = crate::agent::cli_run_bindings(
        &generation,
        "headless-run-session",
        vec![],
        None,
        Some(config::ApprovalPolicy::Unattended),
    );
    assert_eq!(
        bindings.approval_policy_override,
        Some(config::ApprovalPolicy::Unattended),
        "the headless run's forced unattended dial must reach the tool gate"
    );
}

/// Write a discoverable skill package under an explicit scope root.
fn write_skill_at(root: &std::path::Path, name: &str, description: &str) {
    let package = root.join(name);
    crate::test_support::writable_create_dir_all(&package).expect("create skill package dir");
    std::fs::write(
        package.join("SKILL.md"),
        format!(
            "---\nname: {name}\ndescription: {description}\n---\n\n# {name}\n\n{description}\n"
        ),
    )
    .expect("write SKILL.md");
}

/// `oxagent skills list` loads the config straight off disk, where
/// `skills_user_root` / `skills_bundled_root` are `#[serde(skip)]` runtime-only
/// fields the runtime facade populates at startup. Discovering against those
/// unresolved roots scanned the workspace alone — so the operator was told the
/// bundled and user scopes had been checked when neither was ever read.
#[test]
fn skills_list_scopes_the_disk_config_never_carried() {
    use runtime::skills::{SkillCatalog, SkillScope};

    let home = writable_tempdir();
    let user_root = home.path().join(".agents").join("skills");
    write_skill_at(&user_root, "ops-timer", "Poll a timer.");
    let workspace = writable_tempdir();
    let mut disk_config = config::Config::default();
    disk_config.agent.workspace = workspace.path().to_path_buf();
    let _home = crate::test_support::ScopedEnv::set("HOME", home.path().to_str().unwrap());
    #[cfg(windows)]
    {
        // `dirs::home_dir()` calls SHGetKnownFolderPath on Windows, which
        // ignores HOME and USERPROFILE. Pin the user root through the same
        // runtime-only field a pinned deployment uses so the host's real
        // ~/.agents/skills stays out of this fixture.
        disk_config.agent.loop_config.skills_user_root = Some(user_root.clone());
    }

    let config = config_with_resolved_skill_roots(&disk_config);
    assert_eq!(
        config.agent.loop_config.skills_user_root.as_deref(),
        Some(user_root.as_path()),
        "resolved config must point user discovery at the isolated home"
    );
    let catalog = SkillCatalog::discover_all(
        workspace.path(),
        config.agent.loop_config.skills_bundled_root.as_deref(),
        config.agent.loop_config.skills_user_root.as_deref(),
    )
    .expect("discovery succeeds");
    let listed = catalog.list();

    assert!(
        listed
            .iter()
            .any(|summary| summary.name == "ops-timer" && summary.scope == SkillScope::User),
        "a package that exists under ~/.agents/skills must be listed as a user skill; got {:?}",
        listed
    );
}

/// The empty-catalog message may only name scopes discovery actually read: a
/// scope with no resolved root was skipped, and claiming otherwise is the
/// defect this pins.
#[test]
fn skills_empty_message_names_only_the_scopes_it_read() {
    let root = std::env::temp_dir();
    let workspace = root.join("ws");
    let bundled = root.join("state").join("skills-bundled");
    let user = root.join("home").join("op").join(".agents").join("skills");

    let all = describe_scanned_scopes(
        true,
        Some(bundled.as_path()),
        Some(user.as_path()),
        workspace.as_path(),
    );
    assert!(all.contains(&bundled.display().to_string()), "{all}");
    assert!(all.contains(&user.display().to_string()), "{all}");
    let workspace_skills = workspace
        .join(runtime::skills::SKILLS_PATH)
        .display()
        .to_string();
    assert!(all.contains(&workspace_skills), "{all}");
    assert!(!all.contains("unscanned"), "{all}");

    let no_user = describe_scanned_scopes(true, Some(bundled.as_path()), None, workspace.as_path());
    assert!(no_user.contains("user unscanned"), "{no_user}");
    assert!(!no_user.contains(&user.display().to_string()), "{no_user}");

    let feature_off = describe_scanned_scopes(false, None, None, workspace.as_path());
    assert!(
        feature_off.contains("[features] skills is off"),
        "{feature_off}"
    );
    assert!(
        !feature_off.contains(&workspace.display().to_string()),
        "{feature_off}"
    );
}

#[test]
fn disabled_provider_is_not_a_probe_target() {
    let mut config = config::Config::default();
    let agent = config.multi_agent.agents.get_mut("local").unwrap();
    agent.provider.api_mode = runtime::llm_providers::ApiMode::Disabled;
    assert!(default_provider_config(&config).is_none());
    let error = resolve_discovery_target(&config, Some("local"), None).unwrap_err();
    assert!(error.to_string().contains("transport disabled"));
}

// ─── resolve_discovery_target + resolve_skill_scope edge tables ───────────
// Zero-test decision logic in the least-tested crate: both fns sit
// on operator-typed command paths and answer by exact-match rules whose
// failure modes are error-message quality.

fn discovery_config_with_agent(id: &str, base_url: &str) -> config::Config {
    let mut config = config::Config::default();
    let agent = runtime::llm_providers::AgentConfig {
        name: id.to_string(),
        archived: false,
        provider: runtime::llm_providers::ProviderConfig {
            base_url: base_url.to_string(),
            api_key_ref: None,
            model: "test-model".to_string(),
            temperature: 0.0,
            timeout_seconds: 60,
            max_retries: 3,
            provider_type: Some(runtime::llm_providers::ProviderType::Cloud),
            api_mode: runtime::llm_providers::ApiMode::ChatCompletions,
            auth_mode: runtime::llm_providers::AuthMode::ApiKey,
            experimental_text_tool_protocol: false,
            vision: false,
            fallback_providers: Vec::new(),
            request_options: Default::default(),
            headers: Default::default(),
            secret_configured: false,
            stream_output_char_cap: None,
            stream_stall_seconds: None,
            recover_leaked_tool_calls: false,
            reasoning_effort: None,
            thinking_style: None,
        },
        behavior: Default::default(),
        role: Default::default(),
        connection: None,
        name_is_custom: false,
    };
    config.multi_agent.agents.insert(id.to_string(), agent);
    config
}

#[test]
fn discovery_target_demands_exactly_one_argument() {
    let config = config::Config::default();
    let error = resolve_discovery_target(&config, None, None).unwrap_err();
    assert!(error.to_string().contains("--provider"), "{error}");

    let error = resolve_discovery_target(&config, Some("prov"), Some("http://x")).unwrap_err();
    assert!(error.to_string().contains("not both"), "{error}");
}

#[test]
fn discovery_target_names_the_known_providers_on_a_miss() {
    let config = discovery_config_with_agent("primary", "http://primary/v1");
    let error = resolve_discovery_target(&config, Some("nope"), None).unwrap_err();
    assert!(
        error.to_string().contains("'nope' not configured"),
        "{error}"
    );
    assert!(error.to_string().contains("primary"), "{error}");
}

#[test]
fn discovery_target_resolves_a_configured_provider_keylessly() {
    let config = discovery_config_with_agent("primary", "http://primary/v1");
    let (base_url, key) =
        resolve_discovery_target(&config, Some("primary"), None).expect("resolves");
    assert_eq!(base_url, "http://primary/v1");
    // No api_key_ref: the key is empty, and the discover probe runs keyless.
    assert_eq!(key, "");
}

#[test]
fn discovery_target_trims_a_bare_base_url() {
    let config = config::Config::default();
    let (base_url, key) =
        resolve_discovery_target(&config, None, Some("  http://host:1234/v1  ")).expect("resolves");
    assert_eq!(base_url, "http://host:1234/v1");
    assert_eq!(key, "");
}

fn workspace_catalog_with_skill(
    dir: &std::path::Path,
    name: &str,
) -> runtime::skills::SkillCatalog {
    runtime::skills::SkillCatalog::create(
        dir,
        &runtime::skills::SkillDraft {
            name: name.to_string(),
            description: "test skill".to_string(),
            short_description: None,
            when_to_use: None,
            license: None,
            compatibility: None,
            triggers: Vec::new(),
            advertise: true,
            disable_model_invocation: false,
            metadata: Default::default(),
            instructions: "steps".to_string(),
        },
    )
    .expect("skill creates");
    runtime::skills::SkillCatalog::discover(dir).expect("catalog discovers")
}

#[test]
fn skill_scope_rejects_an_unknown_scope_word() {
    let dir = writable_tempdir();
    let catalog = workspace_catalog_with_skill(dir.path(), "fetcher");
    let error = resolve_skill_scope(&catalog, "fetcher", Some("bogus")).unwrap_err();
    assert!(
        error.to_string().contains("unknown scope 'bogus'"),
        "{error}"
    );
}

#[test]
fn skill_scope_defaults_to_the_active_copy() {
    let dir = writable_tempdir();
    let catalog = workspace_catalog_with_skill(dir.path(), "fetcher");
    let scope = resolve_skill_scope(&catalog, "fetcher", None).expect("resolves");
    assert_eq!(scope, runtime::skills::SkillScope::Workspace);

    // A name nothing holds is an error in both argument shapes.
    assert!(resolve_skill_scope(&catalog, "missing", None).is_err());
    assert!(resolve_skill_scope(&catalog, "fetcher", Some("user")).is_err());
}

#[test]
fn skill_scope_precedence_active_copy_wins_requested_scope_reaches_shadows() {
    // The precedence trap the single-scope fixture could not build: the same
    // name held at user AND workspace scope. The active catalog serves the
    // highest-precedence copy, while an explicitly requested scope still
    // reaches a shadowed copy on purpose (greyed-out alternates are
    // addressable, not dead).
    let dir = writable_tempdir();
    let user_root = writable_tempdir();
    let workspace_catalog = workspace_catalog_with_skill(dir.path(), "fetcher");
    let user_skills = user_root.path().join("fetcher");
    std::fs::create_dir_all(&user_skills).unwrap();
    std::fs::write(
        user_skills.join("SKILL.md"),
        "---\nname: fetcher\ndescription: User-scope fetcher.\n---\nUser body.\n",
    )
    .unwrap();
    let catalog =
        runtime::skills::SkillCatalog::discover_all(dir.path(), None, Some(user_root.path()))
            .expect("discovers across scopes");

    // Active catalog: one entry (workspace shadows user), two copies total.
    assert_eq!(workspace_catalog.list().len(), 1);
    assert_eq!(catalog.all_copy_summaries().len(), 2);

    // Default: the active (highest-precedence) copy.
    assert_eq!(
        resolve_skill_scope(&catalog, "fetcher", None).unwrap(),
        runtime::skills::SkillScope::Workspace
    );
    // Explicit scopes reach each copy, shadowed or not.
    assert_eq!(
        resolve_skill_scope(&catalog, "fetcher", Some("user")).unwrap(),
        runtime::skills::SkillScope::User
    );
    assert_eq!(
        resolve_skill_scope(&catalog, "fetcher", Some("workspace")).unwrap(),
        runtime::skills::SkillScope::Workspace
    );
    // A scope holding no copy of the name is still an error.
    assert!(resolve_skill_scope(&catalog, "fetcher", Some("bundled")).is_err());
}

#[test]
fn provider_archive_and_unarchive_parse_with_json_flag() {
    // The profile-archive family mirrors the sessions in-process family: a
    // positional profile id plus --json for machine-readable output.
    let cli = Cli::try_parse_from(["oxagent", "provider", "archive", "opencode", "--json"])
        .expect("provider archive parses");
    match cli.command {
        Commands::Provider { action } => match action {
            ProviderAction::Archive { agent, json } => {
                assert_eq!(agent, "opencode");
                assert!(json, "archive must accept --json");
            }
            other => panic!("expected ProviderAction::Archive, got {other:?}"),
        },
        other => panic!("expected Provider command, got {other:?}"),
    }

    let cli = Cli::try_parse_from(["oxagent", "provider", "unarchive", "opencode"])
        .expect("provider unarchive parses");
    match cli.command {
        Commands::Provider { action } => match action {
            ProviderAction::Unarchive { agent, json } => {
                assert_eq!(agent, "opencode");
                assert!(!json);
            }
            other => panic!("expected ProviderAction::Unarchive, got {other:?}"),
        },
        other => panic!("expected Provider command, got {other:?}"),
    }
}

#[test]
fn first_live_agent_skips_archived_rows_and_the_excluded_id() {
    // The default re-pair walks the hydrated agent map sorted by id, skipping
    // the profile being archived and every row already archived.
    let mut config = discovery_config_with_agent("gamma", "http://gamma/v1");
    let alpha = discovery_config_with_agent("alpha", "http://alpha/v1");
    let beta = discovery_config_with_agent("beta", "http://beta/v1");
    config.multi_agent.agents.extend(alpha.multi_agent.agents);
    config.multi_agent.agents.extend(beta.multi_agent.agents);
    // Config::default() seeds a "local" profile; drop it so the walk reasons
    // only about the profiles this test inserted.
    config.multi_agent.agents.remove("local");
    config.multi_agent.agents.get_mut("beta").unwrap().archived = true;

    assert_eq!(first_live_agent(&config, "beta").as_deref(), Some("alpha"));
    // The id being archived never re-pairs to itself.
    assert_eq!(first_live_agent(&config, "alpha").as_deref(), Some("gamma"));

    // Every other profile archived: nothing to point at, default left alone.
    config.multi_agent.agents.get_mut("alpha").unwrap().archived = true;
    config.multi_agent.agents.get_mut("gamma").unwrap().archived = true;
    assert_eq!(first_live_agent(&config, "alpha"), None);
}

#[tokio::test]
async fn provider_archive_latches_the_store_row_and_repairs_the_default() {
    let workspace = writable_tempdir();
    let mut config = discovery_config_with_agent("keep", "http://keep/v1");
    let spare = discovery_config_with_agent("spare", "http://spare/v1");
    config.multi_agent.agents.extend(spare.multi_agent.agents);
    config.multi_agent.default_agent = Some("keep".to_string());
    // Config::default() seeds a "local" profile; drop it so the store holds
    // exactly the two profiles this test reasons about.
    config.multi_agent.agents.remove("local");
    config.agent.workspace = workspace.path().to_path_buf();
    config.agent.memory_path = PathBuf::from("memory.db");

    let config_path = workspace.path().join("config.toml");
    config.save_to_path(&config_path).expect("save config");
    let config_manager = ConfigManager::new(Some(config_path.clone())).await.unwrap();
    let mut hydrated = config_manager.get().await.clone();
    let store = runtime::open_store(&hydrated).await.unwrap();
    runtime::hydrate_providers(&mut hydrated, &store)
        .await
        .unwrap();

    set_provider_archived(&config_manager, &hydrated, &store, "keep", true, false)
        .await
        .unwrap();

    // The latch lands on the store row (the authoritative source; TOML has
    // no say in it), and only on the archived profile.
    let rows = store.list_provider_profiles().await.unwrap();
    let keep = rows.iter().find(|row| row.id == "keep").expect("keep row");
    assert_eq!(keep.archived, 1, "archiving must latch the store row");
    let spare_row = rows
        .iter()
        .find(|row| row.id == "spare")
        .expect("spare row");
    assert_eq!(
        spare_row.archived, 0,
        "archiving one profile must not touch others"
    );

    // The re-paired default is config-level policy: persisted to the file,
    // never left standing on the retired profile.
    let on_disk: config::Config =
        toml::from_str(&std::fs::read_to_string(&config_path).unwrap()).unwrap();
    assert_eq!(on_disk.multi_agent.default_agent.as_deref(), Some("spare"));
}

#[test]
fn cli_reports_the_build_it_runs() {
    use clap::CommandFactory;
    let command = Cli::command();
    assert_eq!(
        command.get_version(),
        Some(build_info::label()),
        "operators need `oxagent --version` to name the build they run: \
         unpublished builds differ by commit, not by a version digit"
    );
}

#[tokio::test]
async fn sessions_delete_offline_removes_session_and_artifacts() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (workspace, config_path, store) = session_delete_fixture(port).await;
    let session = "delete-regression".to_string();
    let artifacts = [".oxagent/spool", shared::canvas::CANVAS_DIR_NAME].map(|directory| {
        let path = workspace.path().join(directory).join(&session);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("artifact.txt"), "keep until deleted").unwrap();
        path
    });
    drop(listener);

    crate::sessions::command_sessions(
        Some(config_path),
        SessionsAction::Delete {
            session: session.clone(),
            json: true,
        },
        true,
    )
    .await
    .unwrap();

    assert!(!store.session_exists(&session).await);
    assert!(artifacts.iter().all(|path| !path.exists()));
}

#[tokio::test]
async fn sessions_delete_gateway_conflict_preserves_local_session() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (_workspace, config_path, store) = session_delete_fixture(port).await;
    let gateway = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = BufReader::new(socket);
        let mut request_line = String::new();
        socket.read_line(&mut request_line).await.unwrap();
        assert_eq!(
            request_line,
            "DELETE /api/v1/sessions/delete-regression HTTP/1.1\r\n"
        );
        let body = r#"{"error":"Session run has not stopped; retry deletion once it has settled"}"#;
        let response = format!(
            "HTTP/1.1 409 Conflict\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(response.as_bytes()).await.unwrap();
        socket.shutdown().await.unwrap();
    });
    let session = "delete-regression".to_string();
    let error = crate::sessions::command_sessions(
        Some(config_path),
        SessionsAction::Delete {
            session: session.clone(),
            json: true,
        },
        true,
    )
    .await
    .unwrap_err();
    gateway.await.unwrap();

    assert_eq!(
        error
            .downcast_ref::<crate::gateway_client::GatewayHttpError>()
            .unwrap()
            .status,
        reqwest::StatusCode::CONFLICT
    );
    assert!(error
        .to_string()
        .contains("retry deletion once it has settled"));
    assert!(store.session_exists(&session).await);
}

async fn session_delete_fixture(
    port: u16,
) -> (tempfile::TempDir, PathBuf, Arc<runtime::memory::Store>) {
    let workspace = tempfile::tempdir().unwrap();
    let config_path = workspace.path().join("config.toml");
    let mut config = config::Config::default();
    config.gateway.bind = "127.0.0.1".into();
    config.gateway.port = port;
    config.agent.workspace = workspace.path().to_path_buf();
    config.agent.memory_path = workspace.path().join("memory.db");
    config.save_to_path(&config_path).unwrap();
    let store = runtime::open_store(&config).await.unwrap();
    let mut metadata = shared::types::SessionMetadata::new();
    shared::types::apply_project_root(&mut metadata, workspace.path().to_str());
    store
        .create_session("delete-regression".to_string(), metadata)
        .await
        .unwrap();
    (workspace, config_path, store)
}

#[test]
fn sessions_stop_parser_accepts_session_and_gateway_options() {
    let parsed = Cli::try_parse_from([
        "oxagent",
        "sessions",
        "stop",
        "session-1",
        "--base-url",
        "http://localhost:1234",
        "--json",
    ])
    .unwrap();
    assert!(matches!(parsed.command, Commands::Sessions {
        action: SessionsAction::Stop { session, base_url: Some(base_url), json: true },
    } if session == "session-1" && base_url == "http://localhost:1234"));
    assert!(Cli::try_parse_from(["oxagent", "sessions", "stop", "session-1"]).is_ok());
    assert!(Cli::try_parse_from(["oxagent", "sessions", "stop"]).is_err());
}

#[test]
fn db_rollup_parses_with_and_without_a_name() {
    // `oxagent db rollup` is the CLI half of the `memory_query` tool: a name
    // runs that rollup, no name lists the catalog.
    let parsed = Cli::try_parse_from(["oxagent", "db", "rollup", "usage_by_model"]).unwrap();
    let Commands::Db { action } = parsed.command else {
        panic!("expected the db family");
    };
    let DbAction::Rollup {
        name,
        format,
        truncate,
        limit,
    } = action
    else {
        panic!("expected the rollup action");
    };
    assert_eq!(name.as_deref(), Some("usage_by_model"));
    assert_eq!(format, "json");
    assert!(truncate > 0);
    assert_eq!(limit, 0);

    let parsed = Cli::try_parse_from(["oxagent", "db", "rollup"]).unwrap();
    let Commands::Db { action } = parsed.command else {
        panic!("expected the db family");
    };
    assert!(matches!(action, DbAction::Rollup { name: None, .. }));
}

#[tokio::test]
async fn provider_cutover_preserves_legacy_boot_and_requires_an_existing_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let mut legacy = config::Config::default();
    legacy.agent.workspace = dir.path().into();
    legacy.agent.memory_path = dir.path().join("catalog.db");
    let text = format!(
        "# keep this boot setting comment\n{}",
        toml::to_string_pretty(&legacy).unwrap()
    );
    std::fs::write(&path, &text).unwrap();
    let migrate = |dry, keep| {
        config::preflight::migrate_provider_catalog(&path, dry, |before, after| {
            verify_provider_cutover(before, after, keep)
        })
    };
    assert!(migrate(false, false).is_err());
    assert!(!legacy.resolved_memory_path().exists());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    let boot = config::ConfigManager::load_gateway(Some(&path)).unwrap();
    let runtime = runtime::RuntimeBuilder::new(boot.config)
        .await
        .unwrap()
        .build()
        .await
        .unwrap();
    assert!(runtime
        .generation()
        .config
        .multi_agent
        .agents
        .contains_key("local"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    assert!(migrate(true, false).unwrap().backup.is_none());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    let backup = migrate(false, false).unwrap().backup.unwrap();
    assert_eq!(std::fs::read_to_string(backup).unwrap(), text);
    let stripped = std::fs::read_to_string(&path).unwrap();
    assert!(stripped.contains("# keep this boot setting comment"));
    assert!(!stripped.contains("multi_agent.agents"));
    assert!(migrate(false, false).unwrap().backup.is_none());
    let mut resolved = config::Config::load_from_path(&path).unwrap();
    assert_eq!(resolved.multi_agent.catalog_version, Some(1));
    runtime::read_provider_catalog(&mut resolved).unwrap();
    assert_eq!(resolved.multi_agent.default_agent.as_deref(), Some("local"));
    resolved.save_to_path(&path).unwrap();
    assert!(!std::fs::read_to_string(&path)
        .unwrap()
        .contains("multi_agent.agents"));
}

#[tokio::test]
async fn provider_cutover_does_not_overwrite_conflicting_sqlite_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    let mut legacy = config::Config::default();
    legacy.agent.workspace = dir.path().into();
    legacy.agent.memory_path = dir.path().join("catalog.db");
    legacy.save_to_path(&path).unwrap();
    let original = std::fs::read(&path).unwrap();
    let store = runtime::open_store(&legacy).await.unwrap();
    legacy
        .multi_agent
        .agents
        .get_mut("local")
        .unwrap()
        .provider
        .model = "sqlite-model".into();
    runtime::hydrate_providers(&mut legacy, &store)
        .await
        .unwrap();
    let migrate = |dry, keep| {
        config::preflight::migrate_provider_catalog(&path, dry, |before, after| {
            verify_provider_cutover(before, after, keep)
        })
    };
    assert_eq!(migrate(true, true).unwrap().warnings.len(), 1);
    assert!(migrate(false, false).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), original);
    assert!(migrate(false, true).unwrap().backup.is_some());
    let mut resolved = config::Config::load_from_path(&path).unwrap();
    runtime::read_provider_catalog(&mut resolved).unwrap();
    assert_eq!(
        resolved.multi_agent.agents["local"].provider.model,
        "sqlite-model"
    );
}
