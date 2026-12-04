//! Engine + tool tests for the repo-index family: the ported `self_test`
//! fixture, the incremental-refresh contract, the pressure tiers, and the
//! kill switch.

use super::*;
use std::path::Path;

/// A temp git repo with the Python `self_test`'s fixture content, plus a few
/// files that give the ranking, the per-file cap, and the language patterns
/// something to discriminate.
fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path();
    git(root, &["init", "--quiet"]);
    git(root, &["config", "user.email", "test@oxagent.local"]);
    git(root, &["config", "user.name", "OxAgent Test"]);
    std::fs::create_dir_all(root.join("src")).expect("src dir");
    std::fs::write(
        root.join("src/lib.rs"),
        "pub struct BenchmarkRun;\n\npub fn persist_benchmark_progress() {\n    save_run();\n}\n",
    )
    .expect("fixture file");
    std::fs::write(
        root.join("src/other.rs"),
        "pub fn persist_benchmark_again() {\n    save_run();\n}\n\npub fn unrelated_helper() {}\n",
    )
    .expect("second fixture file");
    std::fs::write(
        root.join("queries.sql"),
        "-- name: recent_runs\nSELECT id FROM runs;\n",
    )
    .expect("sql fixture");
    git(root, &["add", "src/lib.rs", "src/other.rs", "queries.sql"]);
    dir
}

fn git(root: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .status()
        .expect("git runs");
    assert!(status.success(), "git {args:?} failed: {status}");
}

fn index_for(root: &Path) -> RepoIndex {
    RepoIndex::open(root).expect("index opens")
}

fn matches(payload: &serde_json::Value) -> &Vec<serde_json::Value> {
    payload["matches"].as_array().expect("matches array")
}

fn ctx(workspace: PathBuf) -> ToolContext {
    ToolContext {
        session_id: "repo-index-test".to_string(),
        user_id: None,
        channel: "test".to_string(),
        workspace,
        config: Arc::new(config::Config::default()),
        run_id: None,
        tool_call_id: None,
        approval_broker: None,
        approved_command_prefixes: Vec::new(),
        command_policy: None,
        context_pressure: Default::default(),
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
        plan_mode: false,
        process_jobs: None,
    }
}

#[test]
fn context_symbols_and_map_find_the_fixture() {
    // The ported `self_test`: context finds the file, symbols find the line,
    // map lists it.
    let dir = fixture();
    let mut index = index_for(dir.path());
    let rows = Limits::for_pressure(ContextPressure::Normal);

    let context = index
        .context(
            "persist benchmark progress",
            None,
            rows.context,
            &rows,
            false,
        )
        .expect("context query runs");
    assert_eq!(matches(&context)[0]["path"], "src/lib.rs");

    let symbols = index
        .symbols("persist_benchmark_progress", None, rows.symbols)
        .expect("symbols query runs");
    assert_eq!(matches(&symbols)[0]["line"], 3);

    let map = index.map(None, rows.map).expect("map query runs");
    let paths: Vec<String> = map["files"]
        .as_array()
        .expect("files")
        .iter()
        .map(|file| file["path"].as_str().unwrap_or_default().to_string())
        .collect();
    assert!(paths.contains(&"src/lib.rs".to_string()), "{paths:?}");
}

#[test]
fn sql_name_markers_are_indexed() {
    // A `-- name:` query has no generic tool home; the family is where it
    // becomes findable.
    let dir = fixture();
    let mut index = index_for(dir.path());
    let found = index
        .symbols("recent_runs", None, 30)
        .expect("symbols query runs");
    assert_eq!(matches(&found)[0]["path"], "queries.sql");
    assert_eq!(matches(&found)[0]["kind"], "query");
}

#[test]
fn refresh_reports_counters_and_reindexes_a_changed_file() {
    let dir = fixture();
    let mut index = index_for(dir.path());
    let first = index.refresh(true).expect("first refresh");
    assert_eq!(first.files, 3);
    assert_eq!(first.changed, 3);
    assert_eq!(first.removed, 0);

    // Same bytes, same stamp: nothing to do.
    let quiet = index.refresh(true).expect("second refresh");
    assert_eq!(quiet.changed, 0);

    std::fs::write(
        dir.path().join("src/lib.rs"),
        "pub fn persist_benchmark_progress() {\n    save_run();\n}\npub fn added_later() {}\n",
    )
    .expect("rewrite fixture");
    let changed = index.refresh(true).expect("third refresh");
    assert_eq!(changed.changed, 1);

    // Re-indexing replaces a file's rows wholesale, so a symbol the bytes no
    // longer declare has no row left to match.
    let symbols = index.symbols("BenchmarkRun", None, 30).expect("symbols");
    assert!(
        matches(&symbols).is_empty(),
        "stale symbol survived: {symbols}"
    );
    let added = index.symbols("added_later", None, 30).expect("symbols");
    assert_eq!(matches(&added)[0]["path"], "src/lib.rs");
}

#[test]
fn removed_files_lose_every_row() {
    let dir = fixture();
    let mut index = index_for(dir.path());
    index.refresh(true).expect("first refresh");
    std::fs::remove_file(dir.path().join("src/other.rs")).expect("remove file");
    let counters = index.refresh(true).expect("refresh after removal");
    assert_eq!(counters.removed, 1);
    let map = index.map(None, 80).expect("map");
    let paths: Vec<String> = map["files"]
        .as_array()
        .expect("files")
        .iter()
        .map(|file| file["path"].as_str().unwrap_or_default().to_string())
        .collect();
    assert!(!paths.contains(&"src/other.rs".to_string()), "{paths:?}");
}

#[test]
fn a_non_utf8_file_is_skipped_without_failing_the_pass() {
    let dir = fixture();
    std::fs::write(dir.path().join("src/blob.rs"), [0xff, 0xfe, 0x00, 0x41]).expect("write bytes");
    git(dir.path(), &["add", "src/blob.rs"]);
    let mut index = index_for(dir.path());
    let counters = index.refresh(true).expect("refresh");
    // The file is in the corpus, but undecodable files contribute no rows.
    assert_eq!(counters.files, 4);
    let map = index.map(None, 80).expect("map");
    let paths: Vec<String> = map["files"]
        .as_array()
        .expect("files")
        .iter()
        .map(|file| file["path"].as_str().unwrap_or_default().to_string())
        .collect();
    assert!(!paths.contains(&"src/blob.rs".to_string()), "{paths:?}");
}

#[test]
fn a_burst_of_calls_shares_one_walk() {
    // The debounce is what keeps a turn's burst from re-walking the repo.
    let dir = fixture();
    let mut index = index_for(dir.path());
    let first = index.refresh(false).expect("first refresh");
    assert_eq!(first.changed, 3);
    std::fs::write(
        dir.path().join("src/lib.rs"),
        "pub fn persist_benchmark_progress() {}\n",
    )
    .expect("rewrite");
    let debounced = index.refresh(false).expect("debounced refresh");
    assert_eq!(debounced.changed, 0, "the debounce did not hold");
    // Past the window the change lands.
    let forced = index.refresh(true).expect("forced refresh");
    assert_eq!(forced.changed, 1);
}

#[test]
fn the_index_directory_is_excluded_locally() {
    // A foreign repo must not show `.oxagent/` as untracked forever.
    let dir = fixture();
    let _index = index_for(dir.path());
    let exclude = std::fs::read_to_string(dir.path().join(".git/info/exclude"))
        .expect("exclude file written");
    assert!(
        exclude.contains(".oxagent/"),
        "index dir not excluded: {exclude}"
    );
    // Idempotent: a second open does not append a duplicate line.
    let _second = index_for(dir.path());
    let again = std::fs::read_to_string(dir.path().join(".git/info/exclude")).expect("exclude");
    assert_eq!(again.matches(".oxagent/").count(), 1, "{again}");
}

#[test]
fn a_scope_outside_the_repository_is_rejected() {
    assert!(normalize_scope("../elsewhere").is_err());
    assert!(normalize_scope("/etc").is_err());
    assert_eq!(
        normalize_scope("src").expect("scope"),
        Some("src".to_string())
    );
    assert_eq!(
        normalize_scope("./src/").expect("scope"),
        Some("src".to_string())
    );
    assert_eq!(normalize_scope("").expect("scope"), None);
}

#[test]
fn pressure_tiers_scale_the_rows_and_drop_bodies_at_red() {
    let dir = fixture();
    let mut index = index_for(dir.path());
    for tier in [
        ContextPressure::Normal,
        ContextPressure::Amber,
        ContextPressure::Red,
    ] {
        let rows = Limits::for_pressure(tier);
        let payload = index
            .context("persist benchmark", None, CONTEXT_LIMIT_MAX, &rows, false)
            .expect("context query runs");
        let found = matches(&payload);
        assert!(
            found.len() <= rows.context,
            "{tier:?} returned {} rows over cap {}",
            found.len(),
            rows.context
        );
        let carries_body = found[0].get("content").is_some();
        assert_eq!(
            carries_body, rows.bodies,
            "{tier:?} body presence disagrees with the tier"
        );
    }
    assert_eq!(Limits::for_pressure(ContextPressure::Normal).context, 8);
    assert_eq!(Limits::for_pressure(ContextPressure::Amber).context, 4);
    assert_eq!(Limits::for_pressure(ContextPressure::Red).context, 4);
}

#[test]
fn compact_drops_content_bodies_at_any_tier() {
    let dir = fixture();
    let mut index = index_for(dir.path());
    let rows = Limits::for_pressure(ContextPressure::Normal);
    let payload = index
        .context("persist benchmark", None, 8, &rows, true)
        .expect("compact query runs");
    assert!(
        matches(&payload)[0].get("content").is_none(),
        "compact rows still carry bodies: {payload}"
    );
}

#[test]
fn the_flag_is_the_kill_switch() {
    // The acceptance criterion: with `[agent.loop] repo_index = false` not one
    // name is registered.
    let on = repo_index_tools(&Arc::new(config::Config::default()));
    let names: Vec<&str> = on.iter().map(|tool| tool.name()).collect();
    assert_eq!(names, vec!["repo_context", "repo_symbols", "repo_map"]);

    let mut config = config::Config::default();
    config.agent.loop_config.repo_index = false;
    let off = repo_index_tools(&Arc::new(config));
    assert!(off.is_empty(), "flag-off still registered {off:?}");
}

#[test]
fn the_family_is_read_only() {
    // Plan mode clamps mutations, so a mutation-class tool here would be
    // unusable exactly when the model is planning.
    for tool in repo_index_tools(&Arc::new(config::Config::default())) {
        assert!(!tool.is_mutation(), "{} claims to mutate", tool.name());
    }
}

#[tokio::test]
async fn a_non_git_workspace_says_so_instead_of_failing() {
    let dir = tempfile::tempdir().expect("temp dir");
    let result = RepoContextTool
        .execute(
            ctx(dir.path().to_path_buf()),
            serde_json::json!({"query": "anything"}),
        )
        .await
        .expect("a non-repo workspace is a model-visible result, not an error");
    assert_eq!(result.error, None);
    assert!(
        result.output.contains("Not a git repository"),
        "{}",
        result.output
    );
    assert_eq!(result.data.expect("data")["reason"], "not_a_git_repository");
}

#[tokio::test]
async fn a_git_workspace_answers_through_the_tool() {
    let dir = fixture();
    let result = RepoMapTool
        .execute(
            ctx(dir.path().to_path_buf()),
            serde_json::json!({"limit": 10}),
        )
        .await
        .expect("repo_map runs");
    let data = result.data.expect("data");
    assert_eq!(data["pressure"], "normal");
    let paths: Vec<String> = data["files"]
        .as_array()
        .expect("files")
        .iter()
        .map(|file| file["path"].as_str().unwrap_or_default().to_string())
        .collect();
    assert!(paths.contains(&"src/lib.rs".to_string()), "{paths:?}");
}

#[tokio::test]
async fn responses_carry_the_pressure_tier_they_served_under() {
    let dir = fixture();
    let mut call = ctx(dir.path().to_path_buf());
    call.context_pressure = ContextPressure::Red;
    let result = RepoSymbolsTool
        .execute(call, serde_json::json!({"query": "persist"}))
        .await
        .expect("repo_symbols runs");
    assert_eq!(result.data.expect("data")["pressure"], "red");
}

#[test]
fn query_terms_fold_identifiers_and_drop_stop_words() {
    let terms = query_terms("How does the persist_benchmarkProgress work");
    assert!(terms.contains(&"persist".to_string()), "{terms:?}");
    assert!(terms.contains(&"benchmark".to_string()), "{terms:?}");
    assert!(terms.contains(&"progress".to_string()), "{terms:?}");
    assert!(!terms.contains(&"how".to_string()), "{terms:?}");
    assert!(!terms.contains(&"the".to_string()), "{terms:?}");
    assert!(query_terms("the a of").is_empty());
    // Long queries cannot widen the match past the cap.
    let long = (0..40)
        .map(|index| format!("term{index}"))
        .collect::<Vec<_>>()
        .join(" ");
    assert_eq!(query_terms(&long).len(), MAX_QUERY_TERMS);
}

#[test]
fn camel_splitting_handles_runs_and_boundaries() {
    assert_eq!(
        camel_parts("persistBenchmarkProgress"),
        ["persist", "Benchmark", "Progress"]
    );
    assert_eq!(camel_parts("HTTPServer"), ["HTTP", "Server"]);
    assert_eq!(camel_parts("A1B"), ["A", "1", "B"]);
    assert_eq!(camel_parts("lowercase"), ["lowercase"]);
}

#[test]
fn exact_symbol_hint_points_at_the_known_definition() {
    let dir = fixture();
    let mut index = index_for(dir.path());
    let found = index
        .symbols("persist_benchmark_progress", None, 5)
        .expect("symbols query warms the index");
    assert_eq!(matches(&found)[0]["path"], "src/lib.rs");
    drop(index);
    let hint = exact_symbol_hint(dir.path(), "persist_benchmark_progress").expect("hint");
    assert_eq!(
        hint,
        "repo_context: `persist_benchmark_progress` — src/lib.rs:3"
    );
}

#[test]
fn exact_symbol_hint_stays_silent_without_an_index_or_a_plain_identifier() {
    let dir = fixture();
    // No index built on this workspace yet: the hint never builds one.
    assert!(exact_symbol_hint(dir.path(), "persist_benchmark_progress").is_none());
    let mut index = index_for(dir.path());
    index.refresh(true).expect("build index");
    drop(index);
    assert!(exact_symbol_hint(dir.path(), "fn persist(").is_none());
    assert!(exact_symbol_hint(dir.path(), "src/lib.rs").is_none());
    assert!(exact_symbol_hint(dir.path(), "ab").is_none());
}
