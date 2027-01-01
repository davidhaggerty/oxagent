//! The render-check nudge, end to end: a cell writes a page that cannot
//! render, the harness loads it in a (scripted, hermetic) headless browser,
//! nudges the agent on the SAME sample session, and the fixed page renders —
//! every round recorded in the cell's scoring details. The browser is a shell
//! script that verdicts the page by its content, so the test is deterministic
//! and needs no real Chrome; the real-browser path is covered by
//! `render_check::tests` on machines that have one.
use super::*;
use chrono::Utc;
use memory::{BenchmarkDefinition, Memory, RenderCheckConfig};
use shared::command_policy::{CommandPolicy, NetworkPolicy};
use shared::types::{AgentResponse, SESSION_PROJECT_ROOT_KEY};
use std::path::{Path, PathBuf};

const BROKEN_PAGE: &str =
    "<!doctype html><html><body><script>const x = (h := 1); // BROKEN</script></body></html>";
const FIXED_PAGE: &str = "<!doctype html><html><body style=\"background:#e8f4fc\"><div style=\"width:200px;height:200px;background:#7fb8d0\"></div></body></html>";

/// `OXAGENT_RENDER_CHECK_BROWSER` is process-global, so the tests that set it
/// take this lock and never observe each other's browser. Async because a test
/// holds it across the run it guards.
static BROWSER_ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A fake chrome-headless-shell that exits without writing a screenshot — the
/// shape a software-GL browser takes on a page too heavy to finish inside its
/// budget.
fn write_silent_browser(dir: &Path) -> PathBuf {
    script_wrapper(dir, "fake-chrome-never-finishes", "process.exit(0);\n")
}

/// A runnable fake browser for this platform. The body is Node so one body
/// serves every platform: a shebang script runs directly on POSIX, and Windows
/// cannot start a script through `CreateProcess`, so a `.cmd` wrapper runs the
/// same body through the interpreter.
#[cfg(not(windows))]
fn script_wrapper(dir: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let script = dir.join(format!("{name}.sh"));
    std::fs::write(&script, format!("#!/usr/bin/env node\n{body}")).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script
}

#[cfg(windows)]
fn script_wrapper(dir: &Path, name: &str, body: &str) -> PathBuf {
    std::fs::write(dir.join(format!("{name}.js")), body).unwrap();
    let wrapper = dir.join(format!("{name}.cmd"));
    std::fs::write(
        &wrapper,
        format!("@echo off\r\nnode \"%~dp0{name}.js\" %*\r\n"),
    )
    .unwrap();
    wrapper
}

/// A JS string literal for a path, with Windows backslashes escaped.
fn js_string(value: &str) -> String {
    let mut quoted = String::from("\"");
    for character in value.chars() {
        match character {
            '\\' => quoted.push_str("\\\\"),
            '"' => quoted.push_str("\\\""),
            _ => quoted.push(character),
        }
    }
    quoted.push('"');
    quoted
}

/// A fake chrome-headless-shell: verdicts the page by its content. A page
/// containing the BROKEN marker "throws" (stderr error + solid-color
/// screenshot); anything else renders (varied screenshot, clean stderr).
fn write_fake_browser(dir: &Path) -> PathBuf {
    let blank = dir.join("blank.png");
    let scene = dir.join("scene.png");
    let mut blank_file = std::fs::File::create(&blank).unwrap();
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        8,
        8,
        image::Rgba([230, 230, 230, 255]),
    ))
    .write_to(&mut blank_file, image::ImageFormat::Png)
    .unwrap();
    let mut checker = image::RgbaImage::new(8, 8);
    for (x, y, pixel) in checker.enumerate_pixels_mut() {
        *pixel = if (x + y) % 2 == 0 {
            image::Rgba([20, 20, 20, 255])
        } else {
            image::Rgba([240, 240, 240, 255])
        };
    }
    let mut scene_file = std::fs::File::create(&scene).unwrap();
    image::DynamicImage::ImageRgba8(checker)
        .write_to(&mut scene_file, image::ImageFormat::Png)
        .unwrap();

    let body = format!(
        r#"const fs = require('fs');
const url = require('url');
let out = '';
let page = '';
for (const arg of process.argv.slice(2)) {{
  if (arg.startsWith('--screenshot=')) {{
    out = arg.slice('--screenshot='.length);
  }} else if (arg.startsWith('file://')) {{
    page = url.fileURLToPath(arg);
  }}
}}
if (!out) {{
  process.exit(0);
}}
let broken = false;
if (page) {{
  try {{
    broken = fs.readFileSync(page, 'utf8').includes('BROKEN');
  }} catch (error) {{
    broken = false;
  }}
}}
if (broken) {{
  fs.writeSync(2, 'Uncaught SyntaxError: unexpected token\n');
  fs.copyFileSync({}, out);
}} else {{
  fs.copyFileSync({}, out);
}}
"#,
        js_string(&blank.to_string_lossy()),
        js_string(&scene.to_string_lossy())
    );
    script_wrapper(dir, "fake-chrome-headless-shell", &body)
}

/// Writes a broken page on the first turn; after the harness's nudge, writes
/// the fixed page. Records every user message it was sent.
struct NudgeAgent {
    memory: Arc<Store>,
    calls: std::sync::Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl BenchmarkAgentInvoker for NudgeAgent {
    async fn process_benchmark_message(
        &self,
        session_id: String,
        user_message: &str,
        _task_ref: Option<&str>,
        _channel: &str,
        _user_id: Option<&str>,
        _requested: Option<&str>,
        _allowed_tools: &[String],
        _allowed_skills: &[String],
        _additional_write_roots: &[String],
        _harness_features: &[String],
        _hermetic_instructions: bool,
        _command_policy: &CommandPolicy,
        _network_policy: NetworkPolicy,
        _temperature_override: Option<f32>,
        _max_iterations: Option<i64>,
        _turn_text_char_cap: Option<usize>,
        _reasoning_effort_override: Option<&str>,
        _builtin_tool_names: &[&'static str],
        _attachments: &[MessageAttachment],
        _allow_tools_on_image_turns: bool,
        _cancellation: tokio_util::sync::CancellationToken,
    ) -> Result<(Option<String>, AgentResponse)> {
        self.calls.lock().unwrap().push(user_message.to_string());
        let workspace = self
            .memory
            .get_session_metadata(&session_id)
            .await
            .and_then(|meta| {
                meta.metadata
                    .get(SESSION_PROJECT_ROOT_KEY)
                    .and_then(|value| value.as_str().map(str::to_string))
            })
            .ok_or_else(|| {
                Error::Gateway("scripted agent: session project_root not stamped".to_string())
            })?;
        let turn = self.calls.lock().unwrap().len();
        let page = if turn == 1 { BROKEN_PAGE } else { FIXED_PAGE };
        std::fs::write(std::path::Path::new(&workspace).join("pagoda.html"), page)
            .map_err(|error| Error::Gateway(format!("scripted write failed: {error}")))?;
        let content = if turn == 1 {
            "wrote pagoda.html".to_string()
        } else {
            "fixed pagoda.html".to_string()
        };
        Ok((
            Some(content.clone()),
            AgentResponse {
                content,
                tool_calls: None,
                tokens_used: Some(10),
                reasoning_content: None,
                files_changed: Some(vec!["pagoda.html".to_string()]),
                commits: None,
                budget_unverified_suites: None,
            },
        ))
    }
}

#[tokio::test]
async fn render_check_nudges_and_records_rounds() {
    let _env = BROWSER_ENV_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let fake_browser = write_fake_browser(dir.path());
    // SAFETY of the process-global env: only this test reads the override
    // (every other render-check test either returns before browser discovery
    // or drives `check_html_with` directly), and the value stays valid for the
    // process lifetime — the temp dir is leaked deliberately.
    std::env::set_var("OXAGENT_RENDER_CHECK_BROWSER", &fake_browser);

    let memory = Memory::load_persistent(&dir.path().join("render_e2e.db"))
        .await
        .unwrap();
    let now = Utc::now();
    let task = BenchmarkTask {
        additional_write_roots: Vec::new(),
        task_id: "render-e2e:pagoda".to_string(),
        benchmark_id: "render-e2e".to_string(),
        ordinal: 0,
        name: "Pagoda".to_string(),
        description: None,
        prompt: "Write pagoda.html at the workspace root.".to_string(),
        fixture_kind: "inline".to_string(),
        fixture_ref: None,
        allowed_tools: vec!["read".to_string(), "write".to_string(), "edit".to_string()],
        allowed_skills: vec![],
        verification_commands: vec![],
        scoring_rules: serde_json::json!({}),
        max_iterations: Some(2),
        timeout_seconds: Some(120),
        protected_paths: vec![".git".to_string()],
        command_policy: CommandPolicy::default(),
        network_policy: NetworkPolicy::default(),
        attachments: vec![],
        allow_tools_on_image_turns: false,
        harness_features: Vec::new(),
        turn_text_char_cap: None,
        render_check: Some(RenderCheckConfig {
            max_nudges: 2,
            files: vec!["pagoda.html".to_string()],
            allow_hosts: vec![],
        }),
        created_at: now,
        updated_at: now,
    };
    memory
        .upsert_benchmark(BenchmarkDefinition {
            benchmark_id: "render-e2e".to_string(),
            name: "Render E2E".to_string(),
            description: None,
            version: 1,
            cell_concurrency: None,
            created_at: now,
            updated_at: now,
            tasks: vec![task],
        })
        .await
        .unwrap();
    let memory = Arc::new(Store::from(memory));

    let run_id = format!("run-render-e2e-{}", std::process::id());
    let run = BenchmarkRun {
        run_id: run_id.clone(),
        benchmark_id: "render-e2e".to_string(),
        status: "queued".to_string(),
        target_agents: vec!["scripted".to_string()],
        started_at: now,
        finished_at: None,
        score: 0.0,
        passed: 0,
        failed: 0,
        metadata: serde_json::json!({ "samples": 1 }),
        created_at: now,
        updated_at: now,
        label: None,
        definition_version: None,
        task_runs: vec![],
    };
    memory.upsert_benchmark_run(run.clone()).await.unwrap();
    let benchmark = memory
        .get_benchmark("render-e2e")
        .await
        .unwrap()
        .expect("definition exists");

    let invoker = NudgeAgent {
        memory: Arc::clone(&memory),
        calls: std::sync::Mutex::new(Vec::new()),
    };
    let ctx = BenchmarkRunContext {
        pricing: Arc::new(|_: &str| None),
        cell_concurrency: 1,
        memory: Arc::clone(&memory),
        scheduler: BenchmarkScheduler::new(1),
        invoker: &invoker,
        supervisor: None,
        generation_id: 0,
        workspace_root: dir.path().to_path_buf(),
        artifacts_root: None,
    };
    run_benchmark(
        &ctx,
        benchmark,
        run,
        vec!["scripted".to_string()],
        None,
        HashMap::new(),
    )
    .await
    .expect("run succeeds");

    // Two invoker turns: the task prompt, then the nudge — and the nudge
    // message names the failure the agent could not see. The guard is scoped
    // so it never crosses the await below.
    let (turn_count, nudge_text) = {
        let calls = invoker.calls.lock().unwrap();
        (calls.len(), calls.get(1).cloned().unwrap_or_default())
    };
    assert_eq!(turn_count, 2, "one nudge turn after the broken page");
    assert!(
        nudge_text.contains("RENDER CHECK FAILED"),
        "nudge names the failure: {nudge_text}"
    );
    // The syntax gate catches the broken page before any browser is spawned,
    // so the nudge quotes the parse error rather than a console line.
    assert!(
        nudge_text.contains("syntax error"),
        "nudge quotes the parse failure: {nudge_text}"
    );

    // The cell's scoring details carry the rounds: round 0 nudged, round 1
    // clean, final verdict rendered.
    let stored = memory
        .get_benchmark_run(&run_id)
        .await
        .unwrap()
        .expect("run stored");
    let cell = &stored.task_runs[0];
    let render = &cell.scoring_details["render_check"];
    assert_eq!(
        render["final_rendered"].as_bool(),
        Some(true),
        "rounds: {render}"
    );
    let rounds = render["rounds"].as_array().expect("rounds array");
    assert_eq!(rounds.len(), 2);
    assert_eq!(rounds[0]["nudged"].as_bool(), Some(true));
    assert_eq!(rounds[1]["nudged"].as_bool(), Some(false));
    assert_eq!(
        rounds[0]["outcomes"][0]["rendered"].as_bool(),
        Some(false),
        "the broken page failed its check"
    );
    assert_eq!(
        rounds[1]["outcomes"][0]["rendered"].as_bool(),
        Some(true),
        "the fixed page passed its check"
    );
}

/// Writes a page that parses and loads on the first turn; records the messages.
struct PageAgent {
    memory: Arc<Store>,
    calls: std::sync::Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl BenchmarkAgentInvoker for PageAgent {
    async fn process_benchmark_message(
        &self,
        session_id: String,
        user_message: &str,
        _task_ref: Option<&str>,
        _channel: &str,
        _user_id: Option<&str>,
        _requested: Option<&str>,
        _allowed_tools: &[String],
        _allowed_skills: &[String],
        _additional_write_roots: &[String],
        _harness_features: &[String],
        _hermetic_instructions: bool,
        _command_policy: &CommandPolicy,
        _network_policy: NetworkPolicy,
        _temperature_override: Option<f32>,
        _max_iterations: Option<i64>,
        _turn_text_char_cap: Option<usize>,
        _reasoning_effort_override: Option<&str>,
        _builtin_tool_names: &[&'static str],
        _attachments: &[MessageAttachment],
        _allow_tools_on_image_turns: bool,
        _cancellation: tokio_util::sync::CancellationToken,
    ) -> Result<(Option<String>, AgentResponse)> {
        self.calls.lock().unwrap().push(user_message.to_string());
        let workspace = self
            .memory
            .get_session_metadata(&session_id)
            .await
            .and_then(|meta| {
                meta.metadata
                    .get(SESSION_PROJECT_ROOT_KEY)
                    .and_then(|value| value.as_str().map(str::to_string))
            })
            .ok_or_else(|| {
                Error::Gateway("scripted agent: session project_root not stamped".to_string())
            })?;
        std::fs::write(
            std::path::Path::new(&workspace).join("pagoda.html"),
            FIXED_PAGE,
        )
        .map_err(|error| Error::Gateway(format!("scripted write failed: {error}")))?;
        let content = "wrote pagoda.html".to_string();
        Ok((
            Some(content.clone()),
            AgentResponse {
                content,
                tool_calls: None,
                tokens_used: Some(10),
                reasoning_content: None,
                files_changed: Some(vec!["pagoda.html".to_string()]),
                commits: None,
                budget_unverified_suites: None,
            },
        ))
    }
}

#[tokio::test]
async fn a_check_the_browser_could_not_finish_nudges_nobody() {
    // A heavy three.js page can outlive a software-GL browser's budget: no
    // screenshot arrives, and that is not a verdict about the page. Nudging on
    // it spends a turn telling the model to fix a page that renders on real
    // hardware (the live pagoda artifact did exactly this).
    let _env = BROWSER_ENV_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let silent_browser = write_silent_browser(dir.path());
    std::env::set_var("OXAGENT_RENDER_CHECK_BROWSER", &silent_browser);

    let memory = Memory::load_persistent(&dir.path().join("render_silent_e2e.db"))
        .await
        .unwrap();
    let now = Utc::now();
    let task = BenchmarkTask {
        additional_write_roots: Vec::new(),
        task_id: "render-silent-e2e:pagoda".to_string(),
        benchmark_id: "render-silent-e2e".to_string(),
        ordinal: 0,
        name: "Pagoda".to_string(),
        description: None,
        prompt: "Write pagoda.html at the workspace root.".to_string(),
        fixture_kind: "inline".to_string(),
        fixture_ref: None,
        allowed_tools: vec!["read".to_string(), "write".to_string(), "edit".to_string()],
        allowed_skills: vec![],
        verification_commands: vec![],
        scoring_rules: serde_json::json!({}),
        max_iterations: Some(2),
        timeout_seconds: Some(120),
        protected_paths: vec![".git".to_string()],
        command_policy: CommandPolicy::default(),
        network_policy: NetworkPolicy::default(),
        attachments: vec![],
        allow_tools_on_image_turns: false,
        harness_features: Vec::new(),
        turn_text_char_cap: None,
        render_check: Some(RenderCheckConfig {
            max_nudges: 2,
            files: vec!["pagoda.html".to_string()],
            allow_hosts: vec![],
        }),
        created_at: now,
        updated_at: now,
    };
    memory
        .upsert_benchmark(BenchmarkDefinition {
            benchmark_id: "render-silent-e2e".to_string(),
            name: "Render Silent E2E".to_string(),
            description: None,
            version: 1,
            cell_concurrency: None,
            created_at: now,
            updated_at: now,
            tasks: vec![task],
        })
        .await
        .unwrap();
    let memory = Arc::new(Store::from(memory));

    let run_id = format!("run-render-silent-e2e-{}", std::process::id());
    let run = BenchmarkRun {
        run_id: run_id.clone(),
        benchmark_id: "render-silent-e2e".to_string(),
        status: "queued".to_string(),
        target_agents: vec!["scripted".to_string()],
        started_at: now,
        finished_at: None,
        score: 0.0,
        passed: 0,
        failed: 0,
        metadata: serde_json::json!({ "samples": 1 }),
        created_at: now,
        updated_at: now,
        label: None,
        definition_version: None,
        task_runs: vec![],
    };
    memory.upsert_benchmark_run(run.clone()).await.unwrap();
    let benchmark = memory
        .get_benchmark("render-silent-e2e")
        .await
        .unwrap()
        .expect("definition exists");

    let invoker = PageAgent {
        memory: Arc::clone(&memory),
        calls: std::sync::Mutex::new(Vec::new()),
    };
    let ctx = BenchmarkRunContext {
        pricing: Arc::new(|_: &str| None),
        cell_concurrency: 1,
        memory: Arc::clone(&memory),
        scheduler: BenchmarkScheduler::new(1),
        invoker: &invoker,
        supervisor: None,
        generation_id: 0,
        workspace_root: dir.path().to_path_buf(),
        artifacts_root: None,
    };
    run_benchmark(
        &ctx,
        benchmark,
        run,
        vec!["scripted".to_string()],
        None,
        HashMap::new(),
    )
    .await
    .expect("run succeeds");

    let turn_count = invoker.calls.lock().unwrap().len();
    assert_eq!(
        turn_count, 1,
        "an unfinished check spends no nudge turn on the model"
    );
    let stored = memory
        .get_benchmark_run(&run_id)
        .await
        .unwrap()
        .expect("run stored");
    let render = &stored.task_runs[0].scoring_details["render_check"];
    assert_eq!(
        render["rounds"][0]["outcomes"][0]["inconclusive"].as_bool(),
        Some(true),
        "the round records that the check never finished: {render}"
    );
}
