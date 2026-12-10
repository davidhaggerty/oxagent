//! Sample independence, end to end: one cell runs k samples, and each sample
//! must start from the fixture rather than from the previous sample's answer.
//! A cell's workspace is prepared once, so without a reset between samples the
//! second turn opens on the first turn's file — the run that prompted this test
//! (03f99719) had samples 2 and 3 both begin "there is already a substantial
//! pagoda.html", so its maj@3 voted on one artifact reviewed three times.
use super::*;
use chrono::Utc;
use memory::{BenchmarkDefinition, Memory};
use shared::command_policy::{CommandPolicy, NetworkPolicy};
use shared::types::{AgentResponse, SESSION_PROJECT_ROOT_KEY};

/// Records whether the cell workspace already held the answer when each turn
/// began, then writes its own — the read-then-write an agent actually does.
struct SampleAgent {
    memory: Arc<Store>,
    saw_prior_answer: std::sync::Mutex<Vec<bool>>,
}

#[async_trait::async_trait]
impl BenchmarkAgentInvoker for SampleAgent {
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
                Error::Gateway("scripted agent: session project_root not stamped".to_string())
            })?;
        let answer = std::path::Path::new(&workspace).join("pagoda.html");
        let turn = {
            let mut seen = self.saw_prior_answer.lock().unwrap();
            seen.push(answer.exists());
            seen.len()
        };
        std::fs::write(&answer, format!("<!doctype html>sample {turn}"))
            .map_err(|error| Error::Gateway(format!("scripted write failed: {error}")))?;
        let content = format!("wrote pagoda.html for sample {turn}");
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
async fn every_sample_starts_from_the_fixture_not_the_previous_answer() {
    let dir = tempfile::tempdir().unwrap();
    let memory = Memory::load_persistent(&dir.path().join("sample_e2e.db"))
        .await
        .unwrap();
    let now = Utc::now();
    let task = BenchmarkTask {
        additional_write_roots: Vec::new(),
        task_id: "sample-e2e:pagoda".to_string(),
        benchmark_id: "sample-e2e".to_string(),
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
        max_iterations: Some(1),
        timeout_seconds: Some(120),
        protected_paths: vec![".git".to_string()],
        command_policy: CommandPolicy::default(),
        network_policy: NetworkPolicy::default(),
        attachments: vec![],
        allow_tools_on_image_turns: false,
        harness_features: Vec::new(),
        turn_text_char_cap: None,
        render_check: None,
        created_at: now,
        updated_at: now,
    };
    memory
        .upsert_benchmark(BenchmarkDefinition {
            benchmark_id: "sample-e2e".to_string(),
            name: "Sample E2E".to_string(),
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

    let run_id = format!("run-sample-e2e-{}", std::process::id());
    let run = BenchmarkRun {
        run_id: run_id.clone(),
        benchmark_id: "sample-e2e".to_string(),
        status: "queued".to_string(),
        target_agents: vec!["scripted".to_string()],
        started_at: now,
        finished_at: None,
        score: 0.0,
        passed: 0,
        failed: 0,
        metadata: serde_json::json!({ "samples": 2 }),
        created_at: now,
        updated_at: now,
        label: None,
        definition_version: None,
        task_runs: vec![],
    };
    memory.upsert_benchmark_run(run.clone()).await.unwrap();
    let benchmark = memory
        .get_benchmark("sample-e2e")
        .await
        .unwrap()
        .expect("definition exists");

    let invoker = SampleAgent {
        memory: Arc::clone(&memory),
        saw_prior_answer: std::sync::Mutex::new(Vec::new()),
    };
    let artifacts = dir.path().join("artifacts");
    let ctx = BenchmarkRunContext {
        pricing: Arc::new(|_: &str| None),
        cell_concurrency: 1,
        memory: Arc::clone(&memory),
        scheduler: BenchmarkScheduler::new(1),
        invoker: &invoker,
        supervisor: None,
        generation_id: 0,
        workspace_root: dir.path().to_path_buf(),
        artifacts_root: Some(artifacts.clone()),
    };
    run_benchmark(
        &ctx,
        benchmark,
        run.clone(),
        vec!["scripted".to_string()],
        None,
        HashMap::new(),
    )
    .await
    .expect("run succeeds");

    let saw_prior_answer = invoker.saw_prior_answer.lock().unwrap().clone();
    assert_eq!(saw_prior_answer.len(), 2, "both samples ran");
    assert_eq!(
        saw_prior_answer,
        vec![false, false],
        "each sample starts from the fixture; a `true` means the previous sample's answer leaked into it"
    );
    let result = memory
        .get_benchmark_run(&run.run_id)
        .await
        .unwrap()
        .unwrap();
    let samples = result.task_runs[0].scoring_details["sample_executions"]
        .as_array()
        .expect("separate execution records");
    assert_eq!(samples.len(), 2);
    for (index, sample) in samples.iter().enumerate() {
        assert_eq!(sample["index"], index);
        assert!(sample["session_id"]
            .as_str()
            .unwrap()
            .ends_with(&format!(":s{index}")));
        let artifact_id = sample["artifact_id"].as_str().unwrap();
        let (bytes, _) = crate::artifacts::read_cell_artifact(
            &artifacts,
            &run.run_id,
            artifact_id,
            "pagoda.html",
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(bytes).unwrap(),
            format!("<!doctype html>sample {}", index + 1)
        );
    }
}
