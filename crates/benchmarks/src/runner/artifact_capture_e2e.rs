//! Inline cells that can write must be isolated, and their output must be
//! captured — the pagoda-scene regression. An inline task allowing `write`
//! prepared no workspace (the gate only counted `workspace.*` and
//! `process_exec`), so the cell wrote into the live configured workspace and
//! the capture block — keyed on a prepared cell — never ran: every run showed
//! "NOT CAPTURED" no matter which binary built it.
use super::*;
use chrono::Utc;
use memory::{BenchmarkDefinition, Memory};
use shared::command_policy::{CommandPolicy, NetworkPolicy};
use shared::types::{AgentResponse, SESSION_PROJECT_ROOT_KEY};

fn inline_write_task() -> BenchmarkTask {
    let now = Utc::now();
    BenchmarkTask {
        additional_write_roots: Vec::new(),
        turn_text_char_cap: None,
        render_check: None,
        task_id: "artifact-e2e:inline_page".to_string(),
        benchmark_id: "artifact-e2e".to_string(),
        ordinal: 0,
        name: "Inline Page".to_string(),
        description: None,
        prompt: "Write pagoda.html at the workspace root.".to_string(),
        fixture_kind: "inline".to_string(),
        fixture_ref: None,
        allowed_tools: vec!["read".to_string(), "write".to_string(), "edit".to_string()],
        allowed_skills: vec![],
        verification_commands: vec![],
        scoring_rules: serde_json::json!({ "human_review": true }),
        max_iterations: Some(2),
        timeout_seconds: Some(60),
        protected_paths: vec![".git".to_string()],
        command_policy: CommandPolicy::default(),
        network_policy: NetworkPolicy::default(),
        attachments: vec![],
        allow_tools_on_image_turns: false,
        harness_features: Vec::new(),
        created_at: now,
        updated_at: now,
    }
}

/// A unique run id per invocation: cell workspaces live under the shared temp
/// benchmark root and `prepare_empty_workspace` refuses an existing cell dir.
fn unique_run_id(label: &str) -> String {
    format!(
        "run-{label}-{}-{}",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    )
}

#[test]
fn inline_mutating_task_prepares_an_empty_isolated_workspace() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("leftover.html"), "earlier cell output").unwrap();
    let task = inline_write_task();
    let run_id = unique_run_id("inline-isolation");

    let prepared = prepare_benchmark_task_workspace(dir.path(), &task, &run_id, 0, 0)
        .expect("inline write task prepares")
        .expect("an inline task that can write must be isolated");
    let workspace = std::path::PathBuf::from(&prepared.workspace_path);
    assert!(
        prepared.base_revision.is_some(),
        "the cell workspace needs a git baseline for changed-file detection"
    );
    assert!(
        workspace.is_dir(),
        "cell workspace must exist: {workspace:?}"
    );
    assert!(
        !workspace.join("leftover.html").exists(),
        "the live configured workspace must not be copied into the cell"
    );
    let entries = std::fs::read_dir(&workspace)
        .unwrap()
        .filter_map(std::result::Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .filter(|name| name != ".git")
        .collect::<Vec<_>>();
    assert!(
        entries.is_empty(),
        "an inline cell starts empty, found {entries:?}"
    );

    // Read-only inline tasks keep the historical path: no workspace, run
    // against the configured one.
    let mut read_only = task.clone();
    read_only.allowed_tools = vec!["read".to_string(), "glob".to_string()];
    read_only.scoring_rules = serde_json::json!({});
    let read_only_run = unique_run_id("inline-readonly");
    let prepared = prepare_benchmark_task_workspace(dir.path(), &read_only, &read_only_run, 0, 0)
        .expect("read-only inline task prepares");
    assert!(
        prepared.is_none(),
        "a read-only inline task still runs against the live workspace"
    );

    std::fs::remove_dir_all(workspace.parent().unwrap()).ok();
}

/// Scripted agent for a write-capable inline cell: resolves the session
/// workspace the way a real tool call does and writes the page there.
struct WritingAgent {
    memory: Arc<Store>,
}

#[async_trait::async_trait]
impl BenchmarkAgentInvoker for WritingAgent {
    async fn process_benchmark_message(
        &self,
        session_id: String,
        _user_message: &str,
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
                Error::Gateway(
                    "scripted agent: the harness did not stamp the session's project_root"
                        .to_string(),
                )
            })?;
        std::fs::write(
            std::path::Path::new(&workspace).join("pagoda.html"),
            "<!doctype html><title>pagoda</title>",
        )
        .map_err(|error| Error::Gateway(format!("scripted write failed: {error}")))?;
        Ok((
            Some("wrote pagoda.html".to_string()),
            AgentResponse {
                content: "wrote pagoda.html".to_string(),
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
async fn inline_write_cell_captures_artifacts() {
    let dir = tempfile::tempdir().unwrap();
    let memory = Memory::load_persistent(&dir.path().join("artifact_e2e.db"))
        .await
        .unwrap();
    let now = Utc::now();
    memory
        .upsert_benchmark(BenchmarkDefinition {
            benchmark_id: "artifact-e2e".to_string(),
            name: "Artifact E2E".to_string(),
            description: None,
            version: 1,
            cell_concurrency: None,
            created_at: now,
            updated_at: now,
            tasks: vec![inline_write_task()],
        })
        .await
        .unwrap();
    let memory = Arc::new(Store::from(memory));

    let run_id = unique_run_id("artifact-e2e");
    let mut run = BenchmarkRun {
        run_id: run_id.clone(),
        benchmark_id: "artifact-e2e".to_string(),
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
    run.metadata = serde_json::json!({ "samples": 1 });
    memory.upsert_benchmark_run(run.clone()).await.unwrap();
    let benchmark = memory
        .get_benchmark("artifact-e2e")
        .await
        .unwrap()
        .expect("definition exists");

    let artifacts_root = tempfile::tempdir().unwrap();
    let invoker = WritingAgent {
        memory: Arc::clone(&memory),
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
        artifacts_root: Some(artifacts_root.path().to_path_buf()),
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

    let cell_id = format!("{run_id}:scripted:Inline Page");
    let manifest = crate::artifacts::read_cell_manifest(artifacts_root.path(), &run_id, &cell_id)
        .expect("manifest read succeeds")
        .expect("the inline write cell must leave a durable artifact manifest");
    assert!(
        manifest.workspace_present,
        "the cell workspace existed at capture time"
    );
    assert_eq!(
        manifest
            .files
            .iter()
            .map(|file| file.path.as_str())
            .collect::<Vec<_>>(),
        vec!["pagoda.html"],
        "the captured file is what the cell wrote"
    );
}
