use super::*;
use crate::runner::holds::HostProbeGuard;
use crate::runner::support::ARGUMENTS_PREVIEW_CHARS;
use crate::tests::{persistent_store, test_config};
use shared::types::ToolResult;
use tools::Tool;

#[derive(Debug, Clone)]
struct NoShortTool;

#[async_trait::async_trait]
impl tools::Tool for NoShortTool {
    fn name(&self) -> &str {
        "no_short"
    }

    fn schema(&self) -> tools::ToolSchema {
        tools::ToolSchema::new(
            "no_short",
            "A purposefully long prose description with no curated one-line \
             distilled summary, so the fallback truncation path is exercised \
             from the full system prompt surface down to the list line.",
            serde_json::json!({ "type": "object" }),
        )
    }

    async fn execute(
        &self,
        _ctx: tools::ToolContext,
        _params: serde_json::Value,
    ) -> shared::error::Result<ToolResult> {
        unreachable!("tool list rendering never executes tools")
    }
}

#[derive(Debug)]
struct SwarmSpawnLikeTool;

#[async_trait::async_trait]
impl tools::Tool for SwarmSpawnLikeTool {
    fn name(&self) -> &str {
        "swarm_spawn"
    }

    fn schema(&self) -> tools::ToolSchema {
        tools::ToolSchema::new(
            "swarm_spawn",
            "Delegate tasks to small-brain workers on isolated worktrees.",
            serde_json::json!({ "type": "object" }),
        )
    }

    async fn execute(
        &self,
        _ctx: tools::ToolContext,
        _params: serde_json::Value,
    ) -> shared::error::Result<ToolResult> {
        unreachable!("surface construction never executes tools")
    }
}

/// Mirrors the real `grug_agent` surface shape — a multi-line full contract
/// with a curated one-liner — so the pill's wire-vs-distilled assertions are
/// crisp (the two strings are unambiguously different).
#[derive(Debug)]
struct GrugAgentLikeTool;

#[async_trait::async_trait]
impl tools::Tool for GrugAgentLikeTool {
    fn name(&self) -> &str {
        "grug_agent"
    }

    fn schema(&self) -> tools::ToolSchema {
        tools::ToolSchema::new(
            "grug_agent",
            "Run ONE subagent on a bounded, self-contained task.\n\n\
             background: true detaches — the result arrives as a system note\n\
             when the child finishes. For two or more independent tasks prefer\n\
             swarm_spawn (a fanned wave); this is one agent.",
            serde_json::json!({ "type": "object" }),
        )
        .with_short_description("Run one subagent on a self-contained task and get its report.")
    }

    async fn execute(
        &self,
        _ctx: tools::ToolContext,
        _params: serde_json::Value,
    ) -> shared::error::Result<ToolResult> {
        unreachable!("surface construction never executes tools")
    }
}

/// Same shape for the pill's second full-contract member.
#[derive(Debug)]
struct SwarmApplyLikeTool;

#[async_trait::async_trait]
impl tools::Tool for SwarmApplyLikeTool {
    fn name(&self) -> &str {
        "swarm_apply"
    }

    fn schema(&self) -> tools::ToolSchema {
        tools::ToolSchema::new(
            "swarm_apply",
            "Land a child's worktree changes on the main workspace.\n\n\
             The artifact and child_index come from the child digest.",
            serde_json::json!({ "type": "object" }),
        )
        .with_short_description("Apply a child's worktree changes to the main workspace.")
    }

    async fn execute(
        &self,
        _ctx: tools::ToolContext,
        _params: serde_json::Value,
    ) -> shared::error::Result<ToolResult> {
        unreachable!("surface construction never executes tools")
    }
}

/// A stub named after a real domain tool so the domain gate's name matching
/// is exercised against the shipped `DOMAIN_TOOLS` table.
#[derive(Debug)]
struct DomainToolStub(&'static str);

#[async_trait::async_trait]
impl tools::Tool for DomainToolStub {
    fn name(&self) -> &str {
        self.0
    }

    fn schema(&self) -> tools::ToolSchema {
        tools::ToolSchema::new(
            self.0,
            "domain tool stub",
            serde_json::json!({ "type": "object" }),
        )
    }

    async fn execute(
        &self,
        _ctx: tools::ToolContext,
        _params: serde_json::Value,
    ) -> shared::error::Result<ToolResult> {
        unreachable!("surface construction never executes tools")
    }
}

fn mock_llm() -> Arc<dyn llm_providers::LLMProvider> {
    Arc::new(llm_providers::OpenAIProvider::new(
        "http://localhost:1234/v1".to_string(),
        String::new(),
        "gpt-4".to_string(),
        0.7,
        60,
        3,
    ))
}

/// A scripted provider for the overlapped-summarization test: returns
/// `content` after `delay`, recording whether it was called.
#[derive(Debug)]
struct ThrottleStub {
    content: String,
    delay: std::time::Duration,
    calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

#[async_trait::async_trait]
impl llm_providers::LLMProvider for ThrottleStub {
    async fn chat(
        &self,
        _messages: &[llm_providers::ChatMessage],
        _tools: &[llm_providers::ToolSchema],
    ) -> shared::error::Result<llm_providers::ChatResponse> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        tokio::time::sleep(self.delay).await;
        Ok(llm_providers::ChatResponse {
            content: self.content.clone(),
            reasoning_content: None,
            tool_calls: None,
            finish_reason: Some("stop".to_string()),
            usage: llm_providers::TokenUsage::default(),
        })
    }

    async fn chat_stream(
        &self,
        _messages: &[llm_providers::ChatMessage],
        _tools: &[llm_providers::ToolSchema],
    ) -> shared::error::Result<
        std::pin::Pin<
            Box<dyn futures::Stream<Item = shared::error::Result<llm_providers::ChatChunk>> + Send>,
        >,
    > {
        unreachable!("throttle test uses chat, not stream")
    }

    fn model(&self) -> &str {
        "stub"
    }

    fn provider_name(&self) -> &str {
        "stub"
    }

    fn provider_type(&self) -> llm_providers::ProviderType {
        llm_providers::ProviderType::Local
    }

    async fn health_check(&self) -> bool {
        true
    }

    fn with_temperature(
        &self,
        _temperature: f32,
    ) -> std::sync::Arc<dyn llm_providers::LLMProvider> {
        unreachable!("stub provider never re-wraps temperature")
    }
    fn with_reasoning_effort(
        &self,
        _effort: shared::ReasoningEffort,
    ) -> std::sync::Arc<dyn llm_providers::LLMProvider> {
        unreachable!("stub provider never re-wraps temperature")
    }
}

#[test]
fn bare_recovered_arguments_land_on_the_required_string_property() {
    let schemas = vec![llm_providers::ToolSchema {
        name: "glob".to_string(),
        description: "find files".to_string(),
        parameters: std::sync::Arc::new(serde_json::json!({
            "type": "object",
            "properties": {"pattern": {"type": "string"}},
            "required": ["pattern"]
        })),
    }];
    let calls = vec![crate::text_tool_calls::RawTextToolCall {
        name: "glob".to_string(),
        arguments: crate::text_tool_calls::RawToolArguments::Bare("src/**/*.rs".to_string()),
    }];
    let shaped = shape_recovered_tool_calls(&calls, &schemas, 3);
    assert_eq!(shaped.len(), 1);
    assert_eq!(shaped[0].id, "text-3-0");
    assert_eq!(
        shaped[0].arguments,
        serde_json::json!({"pattern": "src/**/*.rs"})
    );
}

#[test]
fn json_arguments_pass_through_and_unknown_tools_are_dropped() {
    let schemas = vec![llm_providers::ToolSchema {
        name: "glob".to_string(),
        description: "find files".to_string(),
        parameters: std::sync::Arc::new(serde_json::json!({
            "type": "object",
            "properties": {"pattern": {"type": "string"}},
            "required": ["pattern"]
        })),
    }];
    let calls = vec![
        crate::text_tool_calls::RawTextToolCall {
            name: "glob".to_string(),
            arguments: crate::text_tool_calls::RawToolArguments::Json(serde_json::json!({
                "pattern": "src/**"
            })),
        },
        crate::text_tool_calls::RawTextToolCall {
            name: "phantom_tool".to_string(),
            arguments: crate::text_tool_calls::RawToolArguments::Bare("x".to_string()),
        },
    ];
    let shaped = shape_recovered_tool_calls(&calls, &schemas, 0);
    assert_eq!(shaped.len(), 1);
    assert_eq!(shaped[0].name, "glob");
    assert_eq!(
        shaped[0].arguments,
        serde_json::json!({"pattern": "src/**"})
    );
}

#[test]
fn bare_arguments_fall_back_to_the_first_required_property() {
    let schemas = vec![llm_providers::ToolSchema {
        name: "todo_write".to_string(),
        description: "write the plan".to_string(),
        parameters: std::sync::Arc::new(serde_json::json!({
            "type": "object",
            "properties": {"todos": {"type": "array"}},
            "required": ["todos"]
        })),
    }];
    let calls = vec![crate::text_tool_calls::RawTextToolCall {
        name: "todo_write".to_string(),
        arguments: crate::text_tool_calls::RawToolArguments::Bare("plan the work".to_string()),
    }];
    let shaped = shape_recovered_tool_calls(&calls, &schemas, 1);
    assert_eq!(shaped.len(), 1);
    // Mis-shaped on purpose: the tool's own missing-field error is
    // model-visible and steers the next turn back to structured calls.
    assert_eq!(
        shaped[0].arguments,
        serde_json::json!({"todos": "plan the work"})
    );
}

#[test]
fn substantive_prose_threshold_matches_report_like_remainders() {
    assert!(!is_substantive_prose(""));
    assert!(!is_substantive_prose("   \n  "));
    assert!(!is_substantive_prose("short fragment"));
    let report = "The tables are truncating model names mid-string and clipping the \
                  CACHED/HIT columns, so the analytics view needs a layout fix.";
    assert!(is_substantive_prose(report));
}

/// A provider that records every `chat` request it serves and returns a
/// fixed response — lets tests pin the request SHAPE of one-shot calls
/// (manual compaction) without a network.
#[derive(Debug)]
struct CapturingStub {
    content: String,
    /// What the retry loop reports for this call (`TokenUsage::
    /// provider_attempts`) — `None` = a clean single-attempt call, which
    /// is what most fixtures want.
    attempts: Option<usize>,
    captured: std::sync::Mutex<
        Vec<(
            Vec<llm_providers::ChatMessage>,
            Vec<llm_providers::ToolSchema>,
        )>,
    >,
}

impl CapturingStub {
    fn success(content: &str) -> Arc<Self> {
        Self::with_attempts(content, None)
    }

    fn with_attempts(content: &str, attempts: Option<usize>) -> Arc<Self> {
        Arc::new(Self {
            content: content.to_string(),
            attempts,
            captured: std::sync::Mutex::new(Vec::new()),
        })
    }
    fn captured(
        &self,
    ) -> (
        Vec<llm_providers::ChatMessage>,
        Vec<llm_providers::ToolSchema>,
    ) {
        self.captured
            .lock()
            .unwrap()
            .last()
            .cloned()
            .unwrap_or_default()
    }
}

#[async_trait::async_trait]
impl llm_providers::LLMProvider for CapturingStub {
    async fn chat(
        &self,
        messages: &[llm_providers::ChatMessage],
        tools: &[llm_providers::ToolSchema],
    ) -> shared::error::Result<llm_providers::ChatResponse> {
        self.captured
            .lock()
            .unwrap()
            .push((messages.to_vec(), tools.to_vec()));
        Ok(llm_providers::ChatResponse {
            content: self.content.clone(),
            reasoning_content: None,
            tool_calls: None,
            finish_reason: Some("stop".to_string()),
            usage: llm_providers::TokenUsage {
                provider_attempts: self.attempts,
                ..llm_providers::TokenUsage::default()
            },
        })
    }

    async fn chat_stream(
        &self,
        _messages: &[llm_providers::ChatMessage],
        _tools: &[llm_providers::ToolSchema],
    ) -> shared::error::Result<
        std::pin::Pin<
            Box<dyn futures::Stream<Item = shared::error::Result<llm_providers::ChatChunk>> + Send>,
        >,
    > {
        unreachable!("capture test uses chat, not stream")
    }

    fn model(&self) -> &str {
        "stub"
    }

    fn provider_name(&self) -> &str {
        "stub"
    }

    fn provider_type(&self) -> llm_providers::ProviderType {
        llm_providers::ProviderType::Local
    }

    async fn health_check(&self) -> bool {
        true
    }

    fn with_temperature(
        &self,
        _temperature: f32,
    ) -> std::sync::Arc<dyn llm_providers::LLMProvider> {
        unreachable!("stub provider never re-wraps temperature")
    }
    fn with_reasoning_effort(
        &self,
        _effort: shared::ReasoningEffort,
    ) -> std::sync::Arc<dyn llm_providers::LLMProvider> {
        unreachable!("stub provider never re-wraps temperature")
    }
}

/// A provider that reports a fixed cached-prefix count in its usage, for
/// the dual-scope token-accounting recording test.
#[derive(Debug)]
struct CachedUsageStub;

#[async_trait::async_trait]
impl llm_providers::LLMProvider for CachedUsageStub {
    async fn chat(
        &self,
        _messages: &[llm_providers::ChatMessage],
        _tools: &[llm_providers::ToolSchema],
    ) -> shared::error::Result<llm_providers::ChatResponse> {
        Ok(llm_providers::ChatResponse {
            content: "Done".to_string(),
            reasoning_content: None,
            tool_calls: None,
            finish_reason: Some("stop".to_string()),
            usage: llm_providers::TokenUsage {
                cached_input_tokens: Some(1_250),
                ..llm_providers::TokenUsage::default()
            },
        })
    }

    async fn chat_stream(
        &self,
        _messages: &[llm_providers::ChatMessage],
        _tools: &[llm_providers::ToolSchema],
    ) -> shared::error::Result<
        std::pin::Pin<
            Box<dyn futures::Stream<Item = shared::error::Result<llm_providers::ChatChunk>> + Send>,
        >,
    > {
        unreachable!("recording test uses chat, not stream")
    }

    fn model(&self) -> &str {
        "stub"
    }

    fn provider_name(&self) -> &str {
        "stub"
    }

    fn provider_type(&self) -> llm_providers::ProviderType {
        llm_providers::ProviderType::Local
    }

    async fn health_check(&self) -> bool {
        true
    }

    fn with_temperature(
        &self,
        _temperature: f32,
    ) -> std::sync::Arc<dyn llm_providers::LLMProvider> {
        unreachable!("stub provider never re-wraps temperature")
    }
    fn with_reasoning_effort(
        &self,
        _effort: shared::ReasoningEffort,
    ) -> std::sync::Arc<dyn llm_providers::LLMProvider> {
        unreachable!("stub provider never re-wraps temperature")
    }
}

#[tokio::test]
async fn warm_prefix_matches_run_request_sections() {
    // Cache-warm replay parity: the
    // summarizer prefix must be the run's request sections in the run's
    // push order — system prompt first (same builder, so the cache key's
    // first bytes cannot drift), then the always-on guardrails message at
    // its fixed slot, then the autonomy preamble, then the
    // briefs, then the older history compiled by the same
    // `compile_history` (row-local, so compiling `older` alone is the
    // exact prefix of compiling the full history). Turn-local
    // interpolations (the compaction-cursor note, the Required-tool
    // policy line) are excluded: they were absent from the
    // pre-compaction requests the provider cache holds.
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());
    let agent = Agent::new(Arc::new(config), mock_llm(), dummy_memory(&dir).await)
        .await
        .unwrap();
    let session_id = "warm-prefix-session".to_string();
    let overrides = SessionOverrides::from_config(&agent.config);

    let older = vec![
        Message::user("set up the auth module"),
        Message::assistant("done, added signing helper"),
    ];
    let warm = agent
        .compose_warm_prefix(WarmPrefixInputs {
            session_id: &session_id,
            inline_images_attached: false,
            older: &older,
            overrides: &overrides,
            session_brief: "session brief",
            workspace_brief: "workspace brief",
        })
        .await;

    // Section 1: the run's own system-prompt bytes.
    let (system_text, _) = agent.system_prompt_text(&overrides);
    assert_eq!(warm.messages[0].role, "system");
    assert_eq!(warm.messages[0].content.text_content(), system_text);

    // Section 2: guardrails — unconditional, fixed slot ahead of the
    // conditional autonomy line.
    assert_eq!(warm.messages[1].role, "system");
    assert_eq!(
        warm.messages[1].content.text_content(),
        crate::prompts::GUARDRAILS
    );

    // Section 3 (when present): the autonomy preamble.
    let mut idx = 2;
    if let Some(autonomy) = agent.build_autonomy_preamble(&session_id).await {
        assert_eq!(warm.messages[idx].content.text_content(), autonomy);
        idx += 1;
    }

    // Sections 4-5: briefs in the run's push order.
    assert_eq!(warm.messages[idx].content.text_content(), "session brief");
    assert_eq!(
        warm.messages[idx + 1].content.text_content(),
        "workspace brief"
    );
    idx += 2;

    // Final section: the older history through the same compile_history.
    let workspace = agent.session_workspace(&session_id).await;
    let compiled = agent.compile_history(&session_id, &workspace, &older, &overrides);
    assert_eq!(
        warm.messages.len(),
        idx + compiled.llm_messages.len(),
        "no extra sections may be interleaved"
    );
    for (offset, expected) in compiled.llm_messages.iter().enumerate() {
        assert_eq!(warm.messages[idx + offset].role, expected.role);
        assert_eq!(
            warm.messages[idx + offset].content.text_content(),
            expected.content.text_content()
        );
    }

    // The replayed tool surface is the run's own wire schema set.
    let expected_tools = agent.build_tool_schemas(
        false,
        false,
        GrugSurface::Auto,
        &std::collections::HashSet::new(),
        false,
        false,
    );
    assert_eq!(warm.tool_schemas.len(), expected_tools.len());
    assert_eq!(
        warm.tool_schemas
            .iter()
            .map(|t| t.name.clone())
            .collect::<Vec<_>>(),
        expected_tools
            .iter()
            .map(|t| t.name.clone())
            .collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn manual_compaction_replays_the_warm_prefix_shape() {
    // Promotion pin: the operator `/compact` path sends the SAME warm
    // replay the auto path sends — the run's own system-prompt bytes
    // first, the compiled older history, then the recap instruction —
    // with the run tool surface. Never the cold
    // [summarizer prompt, transcript blob] pair.
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());
    let memory = dummy_memory(&dir).await;
    let session_id = "manual-warm-session".to_string();
    // Enough history that a window of 2 sheds a real older prefix.
    for i in 0..6 {
        memory
            .append_message(&session_id, Message::user(format!("turn {i}")))
            .await;
        memory
            .append_message(&session_id, Message::assistant(format!("done {i}")))
            .await;
    }
    let stub = CapturingStub::success("manual recap");
    let agent = Agent::new(Arc::new(config), stub.clone(), memory.clone())
        .await
        .unwrap();

    let summary = agent.summarize_history(&session_id, 2).await.unwrap();
    assert_eq!(summary, "manual recap");

    let (messages, tools) = stub.captured();
    // Section 1: the run's own system prompt (same resolution the run
    // uses — session_overrides), so the cache key's first bytes match.
    let overrides = agent.session_overrides(&session_id).await;
    let (system_text, _) = agent.system_prompt_text(&overrides);
    assert_eq!(messages[0].role, "system");
    assert_eq!(messages[0].content.text_content(), system_text);
    // Final message: the recap instruction as a user turn.
    let instruction = messages.last().unwrap();
    assert_eq!(instruction.role, "user");
    for key in ["user_intent", "files", "errors_and_fixes", "pending_tasks"] {
        assert!(
            instruction.content.text_content().contains(key),
            "instruction missing {key}"
        );
    }
    // Between them: the older history compiled through the same
    // compile_history the run uses (row-local, so the compiled older
    // slice is the exact prefix of the compiled full history the
    // provider already cached).
    let older: Vec<Message> = {
        let full = agent.memory.get_history(&session_id).await;
        let cut = memory::pair_safe_window_start(&full, 2);
        full[..cut].to_vec()
    };
    assert!(!older.is_empty());
    let workspace = agent.session_workspace(&session_id).await;
    let compiled = agent.compile_history(&session_id, &workspace, &older, &overrides);
    // The leading system sections (prompt + optional autonomy/briefs)
    // end wherever the non-system history begins; then the compiled
    // older history; then the instruction. No transcript blob.
    let first_history = messages
        .iter()
        .position(|m| m.role != "system")
        .expect("history messages must follow the system sections");
    assert!(first_history >= 1, "the system prompt is always first");
    assert_eq!(
        messages.len(),
        first_history + compiled.llm_messages.len() + 1,
        "leading system sections + compiled older + instruction"
    );
    for (offset, expected) in compiled.llm_messages.iter().enumerate() {
        assert_eq!(messages[first_history + offset].role, expected.role);
        assert_eq!(
            messages[first_history + offset].content.text_content(),
            expected.content.text_content()
        );
    }
    // The replayed tool surface is the run's own (a text-only turn's
    // full surface — non-empty).
    assert!(
        !tools.is_empty(),
        "the warm replay carries the tool surface"
    );

    // Nothing to summarize → empty string, no provider call.
    let empty_session = "manual-warm-empty".to_string();
    memory
        .append_message(&empty_session, Message::user("hi"))
        .await;
    let before = stub.captured.lock().unwrap().len();
    let summary = agent.summarize_history(&empty_session, 20).await.unwrap();
    assert!(summary.is_empty());
    assert_eq!(
        stub.captured.lock().unwrap().len(),
        before,
        "window >= total must short-circuit before the provider"
    );
}

#[tokio::test]
async fn side_channel_compaction_replays_the_warm_prefix_with_the_live_overrides() {
    // The resolved follow-up: the `compact_context` side channel composes
    // the SAME warm replay, threaded with the LIVE run's overrides (the
    // loop's `loop_overrides` — here resolved the same way). The
    // summarizer never sees the cold [summarizer prompt, transcript
    // blob] pair.
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());
    let memory = dummy_memory(&dir).await;
    let session_id = "sidechannel-warm-session".to_string();
    // Must exceed `protect_last_n` (default 20) or the side channel
    // early-returns with nothing to shed.
    for i in 0..12 {
        memory
            .append_message(&session_id, Message::user(format!("turn {i}")))
            .await;
        memory
            .append_message(&session_id, Message::assistant(format!("done {i}")))
            .await;
    }
    let stub = CapturingStub::success("side-channel recap");
    let agent = Agent::new(Arc::new(config), stub.clone(), memory.clone())
        .await
        .unwrap();

    let overrides = agent.session_overrides(&session_id).await;
    agent
        .compact_session_context(
            &session_id,
            memory::CompactionReason::ToolRequested,
            &overrides,
        )
        .await
        .unwrap();

    let (messages, tools) = stub.captured();
    assert!(
        !tools.is_empty(),
        "the warm replay carries the tool surface"
    );
    // The run's own system prompt leads, under the same override
    // resolution the run's requests used.
    let (system_text, _) = agent.system_prompt_text(&overrides);
    assert_eq!(messages[0].role, "system");
    assert_eq!(messages[0].content.text_content(), system_text);
    // The compiled older history rides the middle; the recap instruction
    // closes as a user message. No transcript blob anywhere.
    let instruction = messages.last().unwrap();
    assert_eq!(instruction.role, "user");
    let instruction_text = instruction.content.text_content();
    for key in ["user_intent", "files", "errors_and_fixes", "pending_tasks"] {
        assert!(instruction_text.contains(key), "instruction missing {key}");
    }
    assert!(
        !instruction_text.contains("Earlier conversation summary:"),
        "the cold transcript blob must not appear: {instruction_text}"
    );
    // The checkpoint landed with the recap (the side channel's product).
    let summary = memory.get_history_summary(&session_id, 2).await;
    assert!(
        summary.contains("side-channel recap") || !summary.is_empty(),
        "the checkpoint carries the summarizer's output"
    );
}

#[tokio::test]
async fn overlapped_summarization_serves_stale_then_refreshes_in_background() {
    //: under sustained pressure the throttle serves the
    // previous summary for the current build while the fresh one computes
    // in the background — the hot path never blocks on the LLM.
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let stub = Arc::new(ThrottleStub {
        content: "FRESH-SUMMARY".to_string(),
        delay: std::time::Duration::from_millis(50),
        calls: Arc::clone(&calls),
    });
    let agent = Agent::new(Arc::new(config), stub.clone(), dummy_memory(&dir).await)
        .await
        .unwrap();
    let session_id = "overlap-session".to_string();
    // Seed a stale cache entry (older_count 2) so the overlap path serves
    // it while the background task recomputes over the larger prefix.
    agent.compaction_cache.write().await.insert(
        session_id.clone(),
        CachedSummary {
            older_count: 2,
            summary: "STALE-SUMMARY".to_string(),
        },
    );
    let older: Vec<Message> = (0..12)
        .map(|i| Message {
            reasoning_ms: None,
            id: None,
            role: MessageRole::User,
            content: format!("seed {i}"),
            timestamp: Utc::now(),
            tool_calls: None,
            tool_results: None,
            attachments: Vec::new(),
            tool_call_id: None,
            reasoning_content: None,
            model: None,
            held: false,
            origin: None,
        })
        .collect();

    // Growth (10) >= delta (8): the stale entry is served immediately and
    // the background task is spawned — no synchronous provider call yet.
    let served = agent
        .summarize_with_throttle(&session_id, &older, None)
        .await;
    assert_eq!(served, "STALE-SUMMARY");
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);

    // The background task lands the fresh summary within the poll window.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let entry = agent
            .compaction_cache
            .read()
            .await
            .get(&session_id)
            .cloned();
        if entry
            .as_ref()
            .is_some_and(|entry| entry.older_count == older.len())
        {
            assert_eq!(entry.unwrap().summary, "FRESH-SUMMARY");
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the background summary must land"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    // The in-flight marker was cleared.
    assert!(!agent.inflight_summaries.read().await.contains(&session_id));
}

#[tokio::test]
async fn overlapped_summarization_disabled_blocks_for_the_fresh_summary() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.loop_config.overlapped_summarization = false;
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let stub = Arc::new(ThrottleStub {
        content: "FRESH-SUMMARY".to_string(),
        delay: std::time::Duration::from_millis(10),
        calls: Arc::clone(&calls),
    });
    let agent = Agent::new(Arc::new(config), stub.clone(), dummy_memory(&dir).await)
        .await
        .unwrap();
    let session_id = "no-overlap-session".to_string();
    agent.compaction_cache.write().await.insert(
        session_id.clone(),
        CachedSummary {
            older_count: 2,
            summary: "STALE-SUMMARY".to_string(),
        },
    );
    let older: Vec<Message> = (0..12)
        .map(|i| Message {
            reasoning_ms: None,
            id: None,
            role: MessageRole::User,
            content: format!("seed {i}"),
            timestamp: Utc::now(),
            tool_calls: None,
            tool_results: None,
            attachments: Vec::new(),
            tool_call_id: None,
            reasoning_content: None,
            model: None,
            held: false,
            origin: None,
        })
        .collect();
    let served = agent
        .summarize_with_throttle(&session_id, &older, None)
        .await;
    assert_eq!(
        served, "FRESH-SUMMARY",
        "without the overlap the hot path must block for the fresh recap"
    );
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
}

async fn dummy_memory(dir: &tempfile::TempDir) -> Arc<Store> {
    Arc::new(Store::from(
        Memory::load_persistent(dir.path().join("memory.db"))
            .await
            .unwrap(),
    ))
}

// ── Inline audio attachments ──
// An audio file reaches the model as an OpenAI-compatible `input_audio` part.
// These pin the two refusals that must happen at SEND (naming the file and the
// way out) rather than becoming a provider 400, and the two gates that must
// stay independent of the image path.

/// An `Agent` over a temp workspace with `inline_audio` as the test needs.
async fn agent_with_audio(dir: &tempfile::TempDir, inline_audio: bool) -> Agent {
    let mut config = test_config(dir.path());
    config.agent.inline_audio = inline_audio;
    Agent::new(Arc::new(config), mock_llm(), dummy_memory(dir).await)
        .await
        .unwrap()
}

/// The persisted shape ingest writes for an audio attachment: workspace-relative
/// path, no MIME (the wire format comes from the extension, not the record).
fn audio_attachment(name: &str) -> MessageAttachment {
    MessageAttachment {
        kind: AttachmentKind::Audio,
        name: name.to_string(),
        path: name.to_string(),
        mime_type: None,
        text_excerpt: None,
    }
}

#[tokio::test]
async fn audio_wav_resolves_to_an_input_audio_part() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("beat.wav"), b"RIFF....WAVEfmt ").unwrap();
    let agent = agent_with_audio(&dir, true).await;

    let inputs = agent
        .attachment_audio_inputs(dir.path(), &[audio_attachment("beat.wav")])
        .expect("a wav under the cap must resolve");
    assert_eq!(inputs.len(), 1);
    assert_eq!(inputs[0].format, "wav");
    assert_eq!(inputs[0].name, "beat.wav");
    // Bare base64 — the wire takes no `data:` prefix on this part, unlike
    // image_url.
    assert!(!inputs[0].data.starts_with("data:"));
    assert_eq!(
        inputs[0].data,
        base64::engine::general_purpose::STANDARD.encode(b"RIFF....WAVEfmt ")
    );
}

#[tokio::test]
async fn audio_mp3_resolves_and_names_its_format() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("track.mp3"), b"ID3\x03\x00").unwrap();
    let agent = agent_with_audio(&dir, true).await;
    let inputs = agent
        .attachment_audio_inputs(dir.path(), &[audio_attachment("track.mp3")])
        .unwrap();
    assert_eq!(inputs[0].format, "mp3");
}

#[tokio::test]
async fn an_unwireable_audio_container_is_refused_with_a_conversion_hint() {
    // flac plays in the Files panel but the inline audio part has no slot for
    // it. The refusal names the file and the way out.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("song.flac"), b"fLaC\x00\x00\x00").unwrap();
    let agent = agent_with_audio(&dir, true).await;
    let message = agent
        .attachment_audio_inputs(dir.path(), &[audio_attachment("song.flac")])
        .expect_err("flac cannot ride the inline audio part")
        .to_string();
    assert!(message.contains("song.flac"), "{message}");
    assert!(message.contains("WAV and MP3"), "{message}");
    assert!(
        message.contains("ffmpeg"),
        "must name the way out: {message}"
    );
}

#[tokio::test]
async fn an_oversize_audio_clip_is_refused_naming_the_cap() {
    let dir = tempfile::tempdir().unwrap();
    let oversize = shared::workspace::MAX_AUDIO_ATTACHMENT_BYTES + 1;
    std::fs::write(dir.path().join("long.wav"), vec![0u8; oversize]).unwrap();
    let agent = agent_with_audio(&dir, true).await;
    let message = agent
        .attachment_audio_inputs(dir.path(), &[audio_attachment("long.wav")])
        .expect_err("an oversize clip must not be base64'd onto the wire")
        .to_string();
    assert!(message.contains("long.wav"), "{message}");
    assert!(message.contains("the inline audio cap is"), "{message}");
}

#[tokio::test]
async fn inline_audio_off_refuses_rather_than_silently_dropping() {
    // The `inline_images` contract: no silent degradation. With the gate off
    // the operator is told, not left wondering where the clip went.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("beat.wav"), b"RIFF....WAVEfmt ").unwrap();
    let agent = agent_with_audio(&dir, false).await;
    let message = agent
        .attachment_audio_inputs(dir.path(), &[audio_attachment("beat.wav")])
        .expect_err("inline_audio = false must refuse")
        .to_string();
    assert!(message.contains("inline_audio = false"), "{message}");
}

#[tokio::test]
async fn audio_alone_is_a_multimodal_turn_that_keeps_the_tool_surface() {
    // Audio rides the multimodal path but must NOT set the vision-only flag:
    // that flag drops the whole tool surface, and an audio clip is context,
    // not a restriction.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("beat.wav"), b"RIFF....WAVEfmt ").unwrap();
    let agent = agent_with_audio(&dir, true).await;
    let media = agent
        .turn_media(dir.path(), &[audio_attachment("beat.wav")], true)
        .unwrap();
    assert!(media.images.is_empty());
    assert_eq!(media.audio.len(), 1);
    assert!(!media.is_empty(), "the turn carries media");
    assert!(
        !agent.image_turn_is_vision_only(media.images.is_empty()),
        "audio alone must not drop the tool surface"
    );
}

#[tokio::test]
async fn the_image_gate_does_not_silence_an_audio_clip() {
    // The two gates are independent: a caller that disables images (a
    // benchmark cell) must not silently discard an audio file.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("beat.wav"), b"RIFF....WAVEfmt ").unwrap();
    let agent = agent_with_audio(&dir, true).await;
    let media = agent
        .turn_media(dir.path(), &[audio_attachment("beat.wav")], false)
        .unwrap();
    assert!(media.images.is_empty());
    assert_eq!(media.audio.len(), 1);
}

#[tokio::test]
async fn system_prompt_gates_tool_list_on_compact_mode() {
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());

    let agent = Agent::new(Arc::new(config), mock_llm(), dummy_memory(&dir).await)
        .await
        .unwrap();

    // Capable (non-compact) models get the distilled one-line index; the
    // full prose description is not duplicated in the prompt text (it
    // still ships in the structured `tools` field on the same request).
    let capable = agent.build_system_prompt(&SessionOverrides::from_config(&agent.config));
    assert!(capable.contains("- read: Read a file, optionally a line range."));
    assert!(capable.contains("- process_exec: Run a command in the sandboxed workspace."));
    assert!(!capable.contains("Read one text file inside the workspace."));

    // Small/local (`compact_mode`) models get the distilled line for curated
    // tools too — duplicating the prose would only re-spend what the wire
    // schemas already cost, and the drift guard guarantees every built-in
    // carries a curated one-liner.
    let small = SessionOverrides {
        compact_mode: true,
        ..SessionOverrides::from_config(&agent.config)
    };
    let compacted = agent.build_system_prompt(&small);
    assert!(compacted.contains("- read: Read a file, optionally a line range."));
    assert!(!compacted.contains("Read one text file inside the workspace."));
}

/// The plan-mode arm of the system prompt must follow the run's live
/// plan-mode state in BOTH directions.
///
/// The prompt is assembled once per run, but plan mode flips mid-run:
/// `enter_plan_mode` turns it on, plan approval turns it off. The tool clamp
/// re-read the mutable state every iteration, so the *effect* always tracked
/// the flip — the directive did not. A run that exited plan mode on approval
/// kept telling the model "investigate freely, change nothing … file-editing
/// tools are blocked until the plan is approved", and the model believed that
/// text: it re-reported the plan as pending instead of executing it.
///
/// Pins the end state by byte equality with a freshly built prompt, so the flip
/// lands on exactly the prompt a plan-mode-off run would have started with —
/// not merely on a string that happens to be missing the preamble.
#[tokio::test]
async fn plan_mode_prompt_arm_follows_the_live_flip_in_both_directions() {
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());
    let agent = Agent::new(Arc::new(config), mock_llm(), dummy_memory(&dir).await)
        .await
        .unwrap();

    let off_overrides = SessionOverrides::from_config(&agent.config);
    let mut admitted_overrides = SessionOverrides::from_config(&agent.config);
    admitted_overrides
        .domain_admissions
        .insert("enter_plan_mode".to_string());
    let mut on_overrides = SessionOverrides {
        plan_mode: true,
        ..SessionOverrides::from_config(&agent.config)
    };
    on_overrides
        .domain_admissions
        .insert("enter_plan_mode".to_string());
    // The nudge is a statement about the run's WIRE, not about the catalog:
    // `enter_plan_mode` is registered unconditionally but domain-gated off
    // the default chat wire, so a session without the admission must not be
    // told to call it (the model would try and hit the unknown-tool path).
    assert!(
        !agent.enter_plan_mode_on_wire(&off_overrides),
        "an unadmitted session must not advertise enter_plan_mode"
    );
    assert!(
        !agent
            .build_system_prompt(&off_overrides)
            .contains(crate::prompts::ENTER_PLAN_MODE_NUDGE),
        "the plan-on-demand nudge must not ride a prompt whose wire lacks the tool"
    );
    let expected_off = agent.build_system_prompt(&admitted_overrides);
    let prompt_on = agent.build_system_prompt(&on_overrides);
    assert!(
        prompt_on.starts_with(crate::prompts::PLAN_MODE_PREAMBLE),
        "precondition: the assembled plan-mode prompt starts with the raw preamble"
    );

    // The arm helper, pinned on its own: it has to splice the preamble off the
    // FRONT (keeping the tail), not truncate to the tail's length (which would
    // keep the head and leave the preamble in place, cut mid-sentence).
    let mut direct = prompt_on.clone();
    crate::prompts::apply_plan_mode_arm(&mut direct, false, true);
    assert_eq!(
        direct, expected_off,
        "the arm helper must strip the preamble and leave the nudge"
    );

    // Exit: approval flips the clamp off and must strip the directive, landing
    // byte-for-byte on the plan-mode-off prompt.
    let mut messages = vec![ChatMessage::text("system", prompt_on.clone())];
    agent.refresh_plan_mode_prompt(
        &mut messages,
        false,
        agent.enter_plan_mode_on_wire(&admitted_overrides),
    );
    assert_eq!(
        messages[0].content.text_content(),
        expected_off,
        "an approved plan must hand the model the plain prompt, not a stale \
         read-only directive it will keep obeying"
    );
    assert!(
        !messages[0].content.text_content().contains("## Plan Mode"),
        "the read-only preamble must not survive plan approval"
    );

    // Entry: `enter_plan_mode` clamps every write, so the directive has to
    // arrive on the same turn or the model is denied without being told why.
    let mut messages = vec![ChatMessage::text("system", expected_off.clone())];
    agent.refresh_plan_mode_prompt(
        &mut messages,
        true,
        agent.enter_plan_mode_on_wire(&admitted_overrides),
    );
    assert_eq!(
        messages[0].content.text_content(),
        prompt_on,
        "entering plan mode must re-stamp the preamble onto the live prompt"
    );

    // Idempotent: a redundant flip must not stack a second preamble or nudge.
    agent.refresh_plan_mode_prompt(
        &mut messages,
        true,
        agent.enter_plan_mode_on_wire(&admitted_overrides),
    );
    assert_eq!(
        messages[0].content.text_content(),
        prompt_on,
        "re-applying the same state must be a no-op, not a doubled preamble"
    );
    agent.refresh_plan_mode_prompt(
        &mut messages,
        false,
        agent.enter_plan_mode_on_wire(&admitted_overrides),
    );
    agent.refresh_plan_mode_prompt(
        &mut messages,
        false,
        agent.enter_plan_mode_on_wire(&admitted_overrides),
    );
    assert_eq!(
        messages[0].content.text_content(),
        expected_off,
        "re-applying the off state must not stack a second plan-on-demand nudge"
    );
}

#[tokio::test]
async fn compact_prompt_keeps_full_prose_for_uncurated_tools() {
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());

    let catalog = tools::ToolCatalogBuilder::new()
        .register(NoShortTool)
        .build();
    let agent = Agent::new_with_catalog(
        Arc::new(config),
        mock_llm(),
        dummy_memory(&dir).await,
        catalog,
        None,
    )
    .await
    .unwrap();

    let small = SessionOverrides {
        compact_mode: true,
        ..SessionOverrides::from_config(&agent.config)
    };
    let compacted = agent.build_system_prompt(&small);
    let schema = NoShortTool.schema();
    assert!(
        compacted.contains(schema.description.as_str()),
        "uncurated tools keep their full prose in compact mode — the distilled \
         line is only a truncation fallback there"
    );
}

#[tokio::test]
async fn capable_prompt_falls_back_to_truncated_line_for_uncurated_tools() {
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());

    let catalog = tools::ToolCatalogBuilder::new()
        .register(NoShortTool)
        .build();
    let agent = Agent::new_with_catalog(
        Arc::new(config),
        mock_llm(),
        dummy_memory(&dir).await,
        catalog,
        None,
    )
    .await
    .unwrap();

    let full = agent.build_full_system_prompt(&SessionOverrides::from_config(&agent.config));
    let schema = NoShortTool.schema();
    let short = schema.short_line();
    assert!(
        short.len() < schema.description.len(),
        "fallback line must be shorter than the prose"
    );
    assert!(full.contains(&format!("- {}: {}", schema.name, short)));
    assert!(
        !full.contains(schema.description.as_str()),
        "full prose description must not be duplicated in the capable prompt"
    );
}

#[tokio::test]
async fn swarm_tools_held_out_of_surface_and_prompt_unless_session_enabled() {
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());

    let catalog = tools::ToolCatalogBuilder::new()
        .register(SwarmSpawnLikeTool)
        .register_builtins(&config.tools)
        .build();
    let agent = Agent::new_with_catalog(
        Arc::new(config),
        mock_llm(),
        dummy_memory(&dir).await,
        catalog,
        None,
    )
    .await
    .unwrap();

    // Default (no session override): the delegation tools leave the wire
    // surface — and with it the cached prefix — while ordinary tools stay.
    let held_out = agent.build_tool_schemas(
        false,
        false,
        GrugSurface::Auto,
        &std::collections::HashSet::new(),
        false,
        false,
    );
    assert!(
        !held_out.iter().any(|s| s.name == "swarm_spawn"),
        "swarm_spawn must be absent from a default surface"
    );
    assert!(
        held_out.iter().any(|s| s.name == "read"),
        "ordinary builtins are untouched by the gate"
    );

    // The textual index in the system prompt hides them too: the prompt is
    // the first bytes of the prefix and must not advertise undispatchable
    // tools.
    let prompt = agent.build_system_prompt(&SessionOverrides::from_config(&agent.config));
    assert!(!prompt.contains("- swarm_spawn:"));
    assert!(prompt.contains("- read:"));

    // Session enabled (the swarm launch stamps this): full surface back,
    // wire and text both.
    let admitted = agent.build_tool_schemas(
        false,
        true,
        GrugSurface::Auto,
        &std::collections::HashSet::new(),
        false,
        false,
    );
    assert!(admitted.iter().any(|s| s.name == "swarm_spawn"));
    let enabled = SessionOverrides {
        swarm_tools: true,
        ..SessionOverrides::from_config(&agent.config)
    };
    let enabled_prompt = agent.build_system_prompt(&enabled);
    assert!(enabled_prompt.contains("- swarm_spawn:"));
}

#[test]
fn grug_full_contract_tools_pin_the_pill_carve_out() {
    for name in GRUG_FULL_CONTRACT_TOOLS {
        assert!(
            GRUG_CORE_TOOL_NAMES.contains(name) || SWARM_WAVE_TOOLS.contains(name),
            "`{name}` must stay inside the delegation family + wave pair"
        );
    }
    assert!(
        GRUG_FULL_CONTRACT_TOOLS.contains(&"grug_agent"),
        "grug_agent is the pill session's delegation face — it must carry its contract"
    );
    assert!(
        !GRUG_FULL_CONTRACT_TOOLS.contains(&"swarm_spawn"),
        "swarm_spawn stays distilled (wire budget; launched waves read the planner brief)"
    );
}

#[tokio::test]
async fn pill_armed_wire_carries_the_full_delegation_contract() {
    // The pill's cold-start: with only the one-liner on the wire, an armed
    // chat never learns what the family is for — Tier B fires with the first
    // result, which never comes if the model never calls the tool. Under
    // GrugSurface::On the family's entry tools carry their full contract on
    // the wire; every other tool stays Tier A, the textual index stays the
    // one-line digest, and the launch-stamp path stays distilled.
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());

    let catalog = tools::ToolCatalogBuilder::new()
        .register(SwarmSpawnLikeTool)
        .register(SwarmApplyLikeTool)
        .register(GrugAgentLikeTool)
        .register_builtins(&config.tools)
        .build();
    let agent = Agent::new_with_catalog(
        Arc::new(config),
        mock_llm(),
        dummy_memory(&dir).await,
        catalog,
        None,
    )
    .await
    .unwrap();

    let armed = agent.build_tool_schemas(
        false,
        false,
        GrugSurface::On,
        &std::collections::HashSet::new(),
        false,
        false,
    );
    let grug = armed
        .iter()
        .find(|s| s.name == "grug_agent")
        .expect("the pill admits grug_agent");
    assert!(
        grug.description.contains("background: true detaches"),
        "the armed wire carries the full contract, not the one-liner"
    );
    let apply = armed
        .iter()
        .find(|s| s.name == "swarm_apply")
        .expect("the pill admits the wave pair");
    assert_eq!(
        apply.description,
        "Land a child's worktree changes on the main workspace.\n\n\
         The artifact and child_index come from the child digest.",
        "swarm_apply rides with its full contract under the pill"
    );
    let read = armed
        .iter()
        .find(|s| s.name == "read")
        .expect("ordinary builtins stay on the armed surface");
    assert!(
        !read.description.contains('\n'),
        "Tier A holds for every non-family tool — the pill expands only the carve-out"
    );

    // The textual tool index stays the one-line digest even under the pill:
    // the wire field already carries the full prose; duplicating it in the
    // prompt would buy nothing.
    let armed_overrides = SessionOverrides {
        grug_surface: GrugSurface::On,
        ..SessionOverrides::from_config(&agent.config)
    };
    let prompt = agent.build_system_prompt(&armed_overrides);
    assert!(prompt.contains("- grug_agent: Run one subagent on a self-contained task"));
    assert!(!prompt.contains("background: true detaches"));

    // The launch-stamp path keeps the lean wire: admitted but distilled.
    let stamped = agent.build_tool_schemas(
        false,
        true,
        GrugSurface::Auto,
        &std::collections::HashSet::new(),
        false,
        false,
    );
    let stamped_grug = stamped
        .iter()
        .find(|s| s.name == "grug_agent")
        .expect("the stamp admits the family");
    assert_eq!(
        stamped_grug.description, "Run one subagent on a self-contained task and get its report.",
        "the stamp path stays Tier A — the planner brief teaches delegation there"
    );
}

#[tokio::test]
async fn stamped_session_row_admits_swarm_tools_through_the_live_override_read() {
    // Regression for the observed live failure: a swarm session stamped
    // `oxmark.swarm_tools = true` at launch lost `swarm_apply` on the next
    // chat turn ("Ignoring undeclared tool call tool=swarm_apply") — the
    // planner could not apply its children and hand-rebuilt the work. The
    // stamp must survive the full live path the follow-up turn takes:
    // persisted session row → `session_overrides()` → run surface. A
    // swallowed metadata-read error resolves `None`, which defaults the gate
    // off — that path is now logged (and retried once) in `get_session_metadata`.
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());
    let memory = dummy_memory(&dir).await;
    let session_id = "swarm-stamped-session".to_string();

    memory
        .create_session(
            session_id.clone(),
            shared::types::SessionMetadata::default(),
        )
        .await
        .unwrap();
    // Stamp through the same helper the launch route calls.
    memory
        .update_session_metadata(&session_id, |meta| {
            shared::types::apply_swarm_tools(meta, Some(true));
        })
        .await
        .unwrap();

    let catalog = tools::ToolCatalogBuilder::new()
        .register(SwarmSpawnLikeTool)
        .register_builtins(&config.tools)
        .build();
    let agent =
        Agent::new_with_catalog(Arc::new(config), mock_llm(), memory.clone(), catalog, None)
            .await
            .unwrap();

    let overrides = agent.session_overrides(&session_id).await;
    assert!(
        overrides.swarm_tools,
        "the stamped session must resolve swarm_tools=true from the live metadata read"
    );
    let surface = agent.build_tool_schemas(
        false,
        overrides.swarm_tools,
        GrugSurface::Auto,
        &overrides.domain_admissions,
        false,
        false,
    );
    assert!(
        surface.iter().any(|s| s.name == "swarm_spawn"),
        "a stamped session's run surface must admit the delegation tools"
    );
}

#[tokio::test]
async fn grug_chat_default_admits_tools_and_prompt_without_pinning_the_session() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.swarm.default_on = true;
    let memory = dummy_memory(&dir).await;
    let catalog = tools::ToolCatalogBuilder::new()
        .register(SwarmSpawnLikeTool)
        .register(GrugAgentLikeTool)
        .register_builtins(&config.tools)
        .build();
    let agent =
        Agent::new_with_catalog(Arc::new(config), mock_llm(), memory.clone(), catalog, None)
            .await
            .unwrap();
    for (id, pin, expected) in [
        ("unpinned", None, GrugSurface::On),
        ("inherit", Some("auto"), GrugSurface::On),
        ("disabled", Some("off"), GrugSurface::Off),
        ("child", None, GrugSurface::Auto),
    ] {
        let mut meta = shared::types::SessionMetadata::default();
        if id == "child" {
            meta.parent_session_id = Some("parent".into());
        }
        shared::types::apply_grug_roster(
            &mut meta,
            Some(shared::types::GrugRoster {
                surface: pin.map(str::to_owned),
                workers: Some(vec!["worker-a".into()]),
                ..Default::default()
            }),
        );
        let session_id = id.to_owned();
        memory
            .create_session(session_id.clone(), meta)
            .await
            .unwrap();
        let overrides = agent.session_overrides(&session_id).await;
        assert_eq!(overrides.grug_surface, expected, "{id}");
        assert!(!overrides.swarm_tools);
        let surface = agent.build_tool_schemas(
            false,
            overrides.swarm_tools,
            overrides.grug_surface,
            &overrides.domain_admissions,
            false,
            false,
        );
        let enabled = expected == GrugSurface::On;
        for name in ["grug_agent", "swarm_spawn"] {
            assert_eq!(surface.iter().any(|s| s.name == name), enabled, "{id}");
        }
        assert_eq!(
            agent
                .build_system_prompt(&overrides)
                .contains("Grug on — roster: worker-a"),
            enabled
        );
        let saved = memory.get_session_metadata(&session_id).await.unwrap();
        assert_eq!(
            shared::types::grug_roster_override(&saved)
                .unwrap()
                .surface
                .as_deref(),
            pin
        );
    }
}

#[tokio::test]
async fn grug_pill_surface_resolves_the_prompt_roster_and_wave_tools_together() {
    // The Subagents pill (`oxagent.grug_roster.surface = "on"`) is the same
    // enable the wave pair rides: an armed chat must carry both the delegation
    // schemas and the "Grug on" roster preamble, never the wire admitting the
    // family while the prompt claims it is off.
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());
    let memory = dummy_memory(&dir).await;
    let session_id = "grug-pill-armed-session".to_string();
    memory
        .create_session(
            session_id.clone(),
            shared::types::SessionMetadata::default(),
        )
        .await
        .unwrap();
    memory
        .update_session_metadata(&session_id, |meta| {
            shared::types::apply_grug_roster(
                meta,
                Some(shared::types::GrugRoster {
                    surface: Some("on".to_string()),
                    workers: Some(vec!["worker-a".to_string()]),
                    worker_count: Some(24),
                    ..Default::default()
                }),
            );
        })
        .await
        .unwrap();
    let catalog = tools::ToolCatalogBuilder::new()
        .register(SwarmSpawnLikeTool)
        .register(GrugAgentLikeTool)
        .register_builtins(&config.tools)
        .build();
    let agent =
        Agent::new_with_catalog(Arc::new(config), mock_llm(), memory.clone(), catalog, None)
            .await
            .unwrap();

    let overrides = agent.session_overrides(&session_id).await;
    assert_eq!(overrides.grug_surface, GrugSurface::On);
    assert_eq!(overrides.delegation_roster, vec!["worker-a".to_string()]);
    assert_eq!(
        overrides.delegation_worker_slots, 24,
        "the session roster's worker_count reaches the prompt budget"
    );
    let surface = agent.build_tool_schemas(
        false,
        overrides.swarm_tools,
        overrides.grug_surface,
        &overrides.domain_admissions,
        false,
        false,
    );
    assert!(surface.iter().any(|s| s.name == "grug_agent"));
    assert!(surface.iter().any(|s| s.name == "swarm_spawn"));
    let prompt = agent.build_system_prompt(&overrides);
    assert!(
        prompt.contains("Grug on — roster: worker-a"),
        "the armed prompt must name the roster: {prompt}"
    );
    assert!(prompt.contains("`grug_agent`"));
    assert!(prompt.contains("one `swarm_spawn` call"));
    assert!(
        prompt.contains("Worker slots: 24"),
        "the prompt states the wave seat budget the roster dial set: {prompt}"
    );
}

async fn domain_gate_agent(dir: &tempfile::TempDir) -> Agent {
    let config = test_config(dir.path());
    let tools_config = config.tools.clone();
    let mut builder = tools::ToolCatalogBuilder::new().register_builtins(&tools_config);
    for name in ["benchmark_inspect", "canvas", "summarize_paths"] {
        builder = builder.register(DomainToolStub(name));
    }
    Agent::new_with_catalog(
        Arc::new(config),
        mock_llm(),
        dummy_memory(dir).await,
        builder.build(),
        None,
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn goal_channel_surface_hides_plan_mode_and_question() {
    // The a goal-driven run carried `enter_plan_mode`, planned,
    // presented, and parked the drain's loop on a pending plan approval until
    // the operator nudged. Goal runs are autonomous — the loop-parking pair
    // (`enter_plan_mode`, `question`) must stay off the wire surface, while a
    // non-goal run on the same agent keeps them. `enter_plan_mode` is
    // deferred off the default chat wire (a domain-gated core dupe), so the
    // chat surface here carries it via an explicit admission — which makes
    // the goal-side absence stronger: the goal gate excludes it EVEN when
    // the session admitted it.
    let dir = tempfile::tempdir().unwrap();
    let agent = domain_gate_agent(&dir).await;

    let admitted = std::collections::HashSet::from(["enter_plan_mode".to_string()]);
    let chat_surface =
        agent.build_tool_schemas(false, false, GrugSurface::Auto, &admitted, false, false);
    assert!(
        chat_surface.iter().any(|s| s.name == "enter_plan_mode"),
        "sanity: an admitted chat run advertises enter_plan_mode"
    );
    assert!(
        !chat_surface.iter().any(|s| s.name == "workspace_patch"),
        "sanity: the deferred write-path dupes stay off an unadmitted chat wire"
    );

    let goal_surface =
        agent.build_tool_schemas(false, false, GrugSurface::Auto, &admitted, true, false);
    for parked in ["enter_plan_mode", "question"] {
        assert!(
            !goal_surface.iter().any(|s| s.name == parked),
            "{parked} must be absent from a goal run's surface"
        );
    }
    assert!(
        goal_surface.iter().any(|s| s.name == "read"),
        "the goal surface is otherwise the ordinary surface"
    );
}

#[tokio::test]
async fn harness_channel_sends_persist_as_system_notes_not_chat() {
    // The transcript owns three voices: the operator, the assistant, and the
    // loop itself. A force-loaded skill (`/skill <name>`) is the loop's own
    // directive — the skill body the model runs on — so its row must persist
    // as a system note (the middle box the desktop renders between turns),
    // never as a bubble wearing the operator's words. Pins both sides of the
    // predicate: an operator send stays a user row.
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());
    let stub = CapturingStub::success("skill applied");
    let agent = Agent::new(Arc::new(config), stub, dummy_memory(&dir).await)
        .await
        .unwrap();

    agent
        .process_message(
            "skill-session".to_string(),
            "Skill: loop-thing\n\nApply the loop skill.",
            skills::SKILL_CHANNEL,
            None,
            None,
        )
        .await
        .unwrap();
    agent
        .process_message(
            "chat-session".to_string(),
            "fix the flaky test",
            "api",
            None,
            None,
        )
        .await
        .unwrap();

    let skill_rows = agent.memory.get_history(&"skill-session".to_string()).await;
    let skill_row = skill_rows.first().expect("the send persists a row");
    assert_eq!(
        skill_row.role,
        shared::types::MessageRole::System,
        "a force-loaded skill directive is the loop's own row, not the operator's"
    );
    assert!(
        skill_row.content.contains("Skill: loop-thing"),
        "the divider's label must be the row's first line, got: {}",
        skill_row.content
    );

    let chat_rows = agent.memory.get_history(&"chat-session".to_string()).await;
    assert_eq!(
        chat_rows.first().map(|row| row.role),
        Some(shared::types::MessageRole::User),
        "an ordinary send still persists the operator's own row"
    );
}

#[tokio::test]
async fn goal_autonomy_suppresses_plan_prompt_arms_and_tool_index() {
    // Prompt-side parity with the surface gate: no plan self-entry nudge, no
    // plan-mode preamble, and no textual index line for the excluded pair —
    // an advertised-but-undispatchable tool costs a rejected turn.
    let dir = tempfile::tempdir().unwrap();
    let agent = domain_gate_agent(&dir).await;

    // Sanity: a plain chat prompt nudges toward plan-on-demand once the tool
    // rides the wire (the chat arm models an admitted session; the goal arm
    // below keeps the admission and must still suppress the nudge).
    let mut chat = SessionOverrides {
        goal_autonomous: false,
        ..SessionOverrides::from_config(&agent.config)
    };
    chat.domain_admissions.insert("enter_plan_mode".to_string());
    let chat = agent.build_system_prompt(&chat);
    assert!(chat.contains("Plan-on-demand"));

    let mut goal = SessionOverrides {
        goal_autonomous: true,
        ..SessionOverrides::from_config(&agent.config)
    };
    goal.domain_admissions.insert("enter_plan_mode".to_string());
    let prompt = agent.build_system_prompt(&goal);
    assert!(!prompt.contains("Plan-on-demand"));
    assert!(!prompt.contains("- enter_plan_mode:"));
    assert!(prompt.contains("- read:"), "the rest of the index stays");

    // A goal run never arms plan mode, even when the session override is on:
    // the preamble would frame the run read-only and the gate would park it.
    goal.plan_mode = true;
    let prompted = agent.build_system_prompt(&goal);
    assert!(
        !prompted.contains("read-only"),
        "no plan-mode preamble on a goal run"
    );
}

#[tokio::test]
async fn domain_tools_held_out_of_surface_until_admitted() {
    let dir = tempfile::tempdir().unwrap();
    let agent = domain_gate_agent(&dir).await;

    // Default send: domain tools leave the wire surface; core builtins stay.
    let surface = agent.build_tool_schemas(
        false,
        false,
        GrugSurface::Auto,
        &std::collections::HashSet::new(),
        false,
        false,
    );
    for domain in ["benchmark_inspect", "canvas", "summarize_paths"] {
        assert!(
            !surface.iter().any(|s| s.name == domain),
            "{domain} must be absent from a default surface"
        );
    }
    assert!(surface.iter().any(|s| s.name == "read"));

    // The prompt's textual index hides them too.
    let prompt = agent.build_system_prompt(&SessionOverrides::from_config(&agent.config));
    assert!(!prompt.contains("- benchmark_inspect:"));
    assert!(!prompt.contains("- canvas:"));
    assert!(prompt.contains("- read:"));

    // An admitted session carries them again.
    let admitted: std::collections::HashSet<String> = ["canvas".to_string()].into();
    let with_canvas =
        agent.build_tool_schemas(false, false, GrugSurface::Auto, &admitted, false, false);
    assert!(with_canvas.iter().any(|s| s.name == "canvas"));
    assert!(
        !with_canvas.iter().any(|s| s.name == "benchmark_inspect"),
        "admission is per name, not all-or-nothing"
    );
}

#[tokio::test]
async fn keyword_send_admits_domain_tool_and_persists_the_admission() {
    let dir = tempfile::tempdir().unwrap();
    let agent = domain_gate_agent(&dir).await;
    let memory = dummy_memory(&dir).await;
    let session_id = "domain-keyword-session".to_string();
    memory
        .create_session(
            session_id.clone(),
            shared::types::SessionMetadata::default(),
        )
        .await
        .unwrap();

    let mut overrides = agent.session_overrides(&session_id).await;
    assert!(overrides.domain_admissions.is_empty());

    let admitted = agent
        .resolve_domain_admissions(
            &session_id,
            "open a canvas tab showing the build result",
            &mut overrides,
        )
        .await;
    assert!(
        admitted.contains("canvas"),
        "canvas keywords admit the canvas tool"
    );
    assert!(
        !admitted.contains("recall_sessions"),
        "unmatched domain tools stay held out"
    );
    assert_eq!(
        overrides.domain_admissions, admitted,
        "the resolver folds new admissions into the overrides the run uses"
    );

    // The admission persisted: a fresh overrides read (next run) sees it.
    let next_run = agent.session_overrides(&session_id).await;
    assert!(next_run.domain_admissions.contains("canvas"));

    // A later send that never mentions canvas keeps the surface stable
    // — the persisted set is the durable source, not the per-message match.
    let mut later = agent.session_overrides(&session_id).await;
    let stable = agent
        .resolve_domain_admissions(&session_id, "now fix the failing test", &mut later)
        .await;
    assert!(stable.contains("canvas"));
}

#[tokio::test]
async fn benchmark_words_never_admit_the_benchmark_trio() {
    // The trio is operator-surface-gated (empty triggers): the operator's
    // explicit enables — `/benchmark-mode on` and the operator toggle —
    // own admission. A passing mention of "benchmark"/"scorecard" in an
    // ordinary send must not put three heavy schemas on the session's wire.
    let dir = tempfile::tempdir().unwrap();
    let agent = domain_gate_agent(&dir).await;
    let memory = dummy_memory(&dir).await;
    let session_id = "bench-words-session".to_string();
    memory
        .create_session(
            session_id.clone(),
            shared::types::SessionMetadata::default(),
        )
        .await
        .unwrap();

    let mut overrides = agent.session_overrides(&session_id).await;
    for message in [
        "run the benchmark suite and show the scorecard",
        "check the oxmark leaderboard",
    ] {
        let admitted = agent
            .resolve_domain_admissions(&session_id, message, &mut overrides)
            .await;
        assert!(
            !admitted.iter().any(|name| name.starts_with("benchmark_")),
            "benchmark words must never admit the trio: {admitted:?} ({message})"
        );
        assert!(
            admitted.is_empty(),
            "no other domain tool rides those words either: {admitted:?}"
        );
    }
}

#[tokio::test]
async fn deferred_core_dupes_stay_off_the_default_chat_wire() {
    // The condensed default surface: `edit`/`write` are the chat write pair
    // and `todo` is the checklist tool; the raw patch surfaces and the
    // checklist second name / plan-mode entry ride only on an explicit
    // admission (operator toggle, `/benchmark-mode on`) or a scoped
    // allowlist (benchmarks, swarm children — the domain gate is off there). Capability A/B (big_brain_refactor, maj@3): the
    // single-write-path arm passed at the lowest token cost of the three
    // surfaces, so the default wire loses nothing real.
    let dir = tempfile::tempdir().unwrap();
    let agent = domain_gate_agent(&dir).await;
    let overrides = agent.session_overrides(&"any-session".to_string()).await;
    assert!(
        overrides.domain_admissions.is_empty(),
        "sanity: nothing admitted yet"
    );

    let surface = agent.build_tool_schemas(
        false,
        false,
        GrugSurface::Auto,
        &overrides.domain_admissions,
        false,
        false,
    );
    for deferred in [
        "workspace_patch",
        "apply_patch",
        "update_plan",
        "enter_plan_mode",
        "project_memory",
    ] {
        assert!(
            !surface.iter().any(|s| s.name == deferred),
            "{deferred} must stay off the default chat wire"
        );
    }
    for kept in [
        "edit",
        "write",
        "read",
        "grep",
        "glob",
        "process_exec",
        "todo",
    ] {
        assert!(
            surface.iter().any(|s| s.name == kept),
            "sanity: {kept} stays on the default chat wire"
        );
    }

    // An admission (the operator toggle / discovery path) restores the raw
    // patch surface; `todo` needs no admission — it is core.
    let admitted =
        std::collections::HashSet::from(["workspace_patch".to_string(), "apply_patch".to_string()]);
    let admitted_surface =
        agent.build_tool_schemas(false, false, GrugSurface::Auto, &admitted, false, false);
    for restored in ["workspace_patch", "apply_patch"] {
        assert!(
            admitted_surface.iter().any(|s| s.name == restored),
            "{restored} must ride once the session admits it"
        );
    }
}

#[tokio::test]
async fn gate_off_admits_the_whole_domain_table() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.loop_config.domain_tools_on_demand = false;
    let tools_config = config.tools.clone();
    let agent = Agent::new_with_catalog(
        Arc::new(config),
        mock_llm(),
        dummy_memory(&dir).await,
        tools::ToolCatalogBuilder::new()
            .register_builtins(&tools_config)
            .register(DomainToolStub("benchmark_inspect"))
            .build(),
        None,
    )
    .await
    .unwrap();

    let overrides = agent.session_overrides(&"any-session".to_string()).await;
    let surface = agent.build_tool_schemas(
        false,
        overrides.swarm_tools,
        GrugSurface::Auto,
        &overrides.domain_admissions,
        false,
        false,
    );
    assert!(
        surface.iter().any(|s| s.name == "benchmark_inspect"),
        "domain_tools_on_demand = false restores the everything-registered surface"
    );
}

/// The wire-discovery surface is gone. `tool_search` widened dispatch without
/// ever widening the wire, so a model that searched, read a `name — summary`
/// line, and called the tool executed something whose schema it had never
/// seen and never would see. The searchable tier is now keyword- and
/// operator-admission only, and this pins the removal in the three places it
/// could creep back: the catalog, the textual index, and dispatch.
#[tokio::test]
async fn the_wire_discovery_tool_stays_gone() {
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());
    let tools_config = config.tools.clone();
    let agent = Agent::new_with_catalog(
        Arc::new(config),
        mock_llm(),
        dummy_memory(&dir).await,
        tools::ToolCatalogBuilder::new()
            .register_builtins(&tools_config)
            .build(),
        None,
    )
    .await
    .unwrap();

    let empty = std::collections::HashSet::new();
    let surface = agent.build_tool_schemas(false, false, GrugSurface::Auto, &empty, false, true);
    assert!(
        !surface.iter().any(|s| s.name == "tool_search"),
        "tool_search must not ride the default chat wire"
    );
    assert!(
        !agent.tools.has("tool_search"),
        "tool_search must not be registered in the catalog"
    );
    let index = agent.tool_list(false, false, GrugSurface::Auto, &empty, false, true);
    assert!(
        !index.contains("tool_search"),
        "tool_search must not appear in the textual tool index: {index}"
    );
}

/// The domain table is the only admission path left, so every entry must be
/// reachable by it. A keyword-triggered tool is admitted by the run-start
/// resolver's message classification — this pins that the classifier and the
/// table agree for every entry that declares triggers.
#[tokio::test]
async fn every_triggered_domain_tool_admits_from_its_message() {
    for tool in shared::types::DOMAIN_TOOLS {
        if tool.triggers.is_empty() {
            continue;
        }
        let phrase = tool.triggers[0];
        let admitted =
            shared::types::domain_tools_for_message(&format!("please {phrase} for this repo"));
        assert!(
            admitted.contains(&tool.name),
            "'{phrase}' must admit `{}` — a table entry with triggers no message \
             can match is unreachable",
            tool.name
        );
    }
}

#[tokio::test]
async fn the_repo_index_family_rides_only_a_git_repo_session() {
    // The conditioning acceptance test: a non-git workspace sees no repo-index
    // schema at all — not a schema that fails at call time, no schema. The
    // textual tool index resolves the same gate, so the prompt cannot
    // advertise what the wire dropped.
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());
    let catalog = {
        let mut builder = tools::ToolCatalogBuilder::new().register_builtins(&config.tools);
        for tool in tools::repo_index_tools(&Arc::new(config.clone())) {
            builder = builder.register_dyn(tool);
        }
        builder.build()
    };
    let agent = Agent::new_with_catalog(
        Arc::new(config),
        mock_llm(),
        dummy_memory(&dir).await,
        catalog,
        None,
    )
    .await
    .unwrap();
    let admitted = std::collections::HashSet::new();

    // Flag on + git workspace: all three present.
    let on_repo = agent.build_tool_schemas(false, false, GrugSurface::Auto, &admitted, false, true);
    for name in ["repo_context", "repo_symbols", "repo_map"] {
        assert!(
            on_repo.iter().any(|schema| schema.name == name),
            "{name} must ride a git-repo session's wire"
        );
    }

    // Flag on + non-git workspace: conditioning, not a runtime error.
    let off_repo =
        agent.build_tool_schemas(false, false, GrugSurface::Auto, &admitted, false, false);
    for name in ["repo_context", "repo_symbols", "repo_map"] {
        assert!(
            !off_repo.iter().any(|schema| schema.name == name),
            "{name} must not ride a non-repo session's wire"
        );
    }
    // Core tools are untouched by the conditioning.
    assert!(off_repo.iter().any(|schema| schema.name == "read"));
    // The tool index agrees with the wire.
    let index = agent.tool_list(false, false, GrugSurface::Auto, &admitted, false, false);
    assert!(!index.contains("repo_context"), "{index}");
    let repo_index = agent.tool_list(false, false, GrugSurface::Auto, &admitted, false, true);
    assert!(repo_index.contains("repo_context"), "{repo_index}");
}

/// Wire-size drift guard for the default chat wire: every tool that rides an
/// unadmitted, non-goal run in a git workspace serializes under a per-tool
/// ceiling, and their SUM under the session budget.
///
/// The quantity measured is the wire itself — `build_tool_schemas` is what the
/// provider request carries, so it resolves the two gates a hand-typed catalog
/// walk cannot. The domain gate holds every `DOMAIN_TOOLS` member off an
/// unadmitted run (the benchmark trio, `canvas`, `recall_sessions`,
/// `summarize_paths`, `project_memory`, the deferred write-path dupes), and the
/// wire carries each tool's `short_line()` rather than its full prose contract
/// (the prose rides the tool's first result instead, per Tier A of progressive
/// disclosure). A guard set against the raw catalog instead bills this budget
/// for prose no request ever sends, which is slack nothing can see and a red
/// light nothing can explain.
///
/// Reactive guidance belongs in the failure path (recovery hints, rejection
/// messages), not on the wire of every request — when a schema must grow past
/// its ceiling, shrink something else first. The wire envelope adds ~34 bytes
/// per tool on top of these `{name, description, parameters}` lengths.
#[tokio::test]
async fn default_core_surface_stays_under_wire_budget() {
    const PER_TOOL_BUDGET_BYTES: usize = 2_500;
    // A default chat wire, measured through the gates below. The ceiling
    // deliberately sits close to the measurement: this surface is meant to
    // shrink, so the guard should demand a trim rather than quietly bank room
    // for the next addition, and raising it is a deliberate act. `render_check`
    // left this surface for domain admission (on-demand), reclaiming the
    // 9_000 → 9_500 raise it once needed: measured 8,998 bytes.
    //
    // 9_200 → 9_400 pairs `listen_audio` with `view_image` on the core surface:
    // a run that renders a clip mid-turn must be able to hear it without the
    // tool being keyword-gated out of the prompt, so the entry is core rather
    // than domain-admitted. Measured 9,292 bytes with the tool's description
    // already trimmed to its one-line wire form; the next addition still has
    // to earn its bytes.
    // 9_400 → 9_750 carries `process_control`'s `until` predicate list
    // (world-state waits: port / http / file / job, which return the moment a
    // condition holds instead of sleeping out a window) — one parameter array
    // plus a short prose block, measured 9,652 bytes. The growth is the
    // capability, not padding, and no other tool's description was touched to
    // pay for it; the ceiling sits just above the measurement so the next
    // addition still has to find its own bytes.
    const CORE_SURFACE_BUDGET_BYTES: usize = 9_750;

    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());
    let store = dummy_memory(&dir).await;
    let tools_config = config.tools.clone();
    let mut builder = tools::ToolCatalogBuilder::new().register_builtins(&tools_config);
    for tool in crate::context_tools::context_tools() {
        builder = builder.register_dyn(tool);
    }
    for tool in crate::recall_tools::recall_tools(store.clone()) {
        builder = builder.register_dyn(tool);
    }
    for tool in crate::goal_tools::goal_tools(store.clone()) {
        builder = builder.register_dyn(tool);
    }
    for tool in crate::summarize_tools::summarize_tools(Arc::new(config.clone())) {
        builder = builder.register_dyn(tool);
    }
    for tool in crate::checkpoint_tools::checkpoint_tools() {
        builder = builder.register_dyn(tool);
    }
    for tool in crate::project_memory_tools::project_memory_tools() {
        builder = builder.register_dyn(tool);
    }
    for tool in crate::question_tools::question_tools(&config) {
        builder = builder.register_dyn(tool);
    }
    for tool in crate::canvas_tools::canvas_tools(store.clone(), Arc::new(config.clone())) {
        builder = builder.register_dyn(tool);
    }
    for tool in crate::web_search_tools::web_search_tools(Arc::new(config.clone())) {
        builder = builder.register_dyn(tool);
    }
    // The native repo-index family is core surface for a git-repo session, so
    // the wire budget counts it: three schemas the default chat pays for.
    for tool in tools::repo_index_tools(&Arc::new(config.clone())) {
        builder = builder.register_dyn(tool);
    }

    let catalog = builder.build();
    // Drift sentinel on the walk itself. The count stops short of the full
    // catalog — the benchmark trio and the swarm/consult families live in
    // crates this one cannot see — but a family going missing here is a hole
    // in the measurement below, not a smaller number.
    assert!(
        catalog.schemas().len() >= 29,
        "the core surface walk is broken"
    );
    let agent = Agent::new_with_catalog(Arc::new(config), mock_llm(), store, catalog, None)
        .await
        .unwrap();
    // The default chat wire: no swarm, no domain admission, not a goal run, a
    // git workspace.
    let schemas = agent.build_tool_schemas(
        false,
        false,
        GrugSurface::Auto,
        &std::collections::HashSet::new(),
        false,
        true,
    );
    let mut total = 0usize;
    for schema in &schemas {
        // The distilled line is what rides the wire, and `short_line` returns
        // a curated line verbatim — so every family that reaches a session
        // (the repo-index trio and the agent-registered tools included) is
        // bounded by the same number the non-curated fallback truncates to.
        // The per-crate drift guards cover their own builtins; this covers
        // the wire itself.
        let distilled = &schema.description;
        assert!(
            distilled.len() <= tools::SHORT_LINE_MAX,
            "`{}`'s distilled line is {} bytes; the wire carries it verbatim \
             (budget {})",
            schema.name,
            distilled.len(),
            tools::SHORT_LINE_MAX
        );
        let bytes = serde_json::to_string(&serde_json::json!({
            "name": schema.name,
            "description": schema.description,
            "parameters": schema.parameters,
        }))
        .unwrap_or_default()
        .len();
        total += bytes;
        assert!(
            bytes <= PER_TOOL_BUDGET_BYTES,
            "`{}` serializes to {bytes} bytes (budget {PER_TOOL_BUDGET_BYTES}) — \
             trim the description or move the guidance into the failure path",
            schema.name
        );
    }
    assert!(
        total <= CORE_SURFACE_BUDGET_BYTES,
        "the default chat wire serializes {total} bytes of tool schemas \
         (budget {CORE_SURFACE_BUDGET_BYTES}) — tool schemas are the fixed tax \
         on every request; trim before adding"
    );
}

#[tokio::test]
async fn execute_tool_missing_name_returns_model_visible_result() {
    // Defense in depth: a tool name that slips past the undeclared-tool
    // gate (schema/name drift) must surface as a recovery `ToolResult`
    // with the same "not available" contract — never a run-level failure.
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());
    let catalog = tools::ToolCatalogBuilder::new().build();
    let agent = Agent::new_with_catalog(
        Arc::new(config),
        mock_llm(),
        dummy_memory(&dir).await,
        catalog,
        None,
    )
    .await
    .unwrap();

    let result = agent
        .execute_tool(
            &"session-1".to_string(),
            "test",
            None,
            shared::types::ToolCall {
                id: "call-1".to_string(),
                name: "read".to_string(),
                arguments: serde_json::json!({}),
            },
            &crate::activity::ActivityEmitter::none(),
            None,
            false,
            false,
        )
        .await
        .unwrap();

    assert_eq!(result.error.as_deref(), Some("tool_not_available"));
    assert!(result.output.contains("not available"));
    assert!(result.output.contains("No tools are registered"));
}

/// dsh's tool-call-timeout-policy: each tool may declare its own limit and
/// the dispatch maps an elapsed limit to a clean, model-visible error. A
/// tool that never resolves and declares a limit must be cut off at it —
/// not wedge the dispatch until the turn deadline.
#[derive(Debug)]
struct NeverResolvingTool;

#[async_trait::async_trait]
impl tools::Tool for NeverResolvingTool {
    fn name(&self) -> &str {
        "never_resolves"
    }

    fn schema(&self) -> tools::ToolSchema {
        tools::ToolSchema::new(
            "never_resolves",
            "Stub tool whose future never resolves; pins the declared time limit.",
            serde_json::json!({ "type": "object" }),
        )
    }

    async fn execute(
        &self,
        _ctx: tools::ToolContext,
        _params: serde_json::Value,
    ) -> shared::error::Result<ToolResult> {
        std::future::pending().await
    }

    fn timeout_ms(&self) -> Option<u64> {
        Some(30)
    }
}

#[tokio::test]
async fn tool_timeout_declared_limit_returns_model_visible_error() {
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());
    let catalog = tools::ToolCatalogBuilder::new()
        .register(NeverResolvingTool)
        .build();
    let agent = Agent::new_with_catalog(
        Arc::new(config),
        mock_llm(),
        dummy_memory(&dir).await,
        catalog,
        None,
    )
    .await
    .unwrap();

    let session_id = "session-1".to_string();
    let emitter = crate::activity::ActivityEmitter::none();
    let dispatch = agent.execute_tool(
        &session_id,
        "test",
        None,
        shared::types::ToolCall {
            id: "call-1".to_string(),
            name: "never_resolves".to_string(),
            arguments: serde_json::json!({}),
        },
        &emitter,
        None,
        false,
        false,
    );
    let result = tokio::time::timeout(std::time::Duration::from_secs(10), dispatch)
        .await
        .expect("the declared limit must cut the wedged dispatch off inside this guard")
        .unwrap();

    assert_eq!(
        result.output, "Error: tool call timed out after 30ms",
        "dsh tool-call-timeout-policy wording: the model reads the declared limit"
    );
    assert_eq!(
        result.error.as_deref(),
        Some("tool call timed out after 30ms")
    );
}

/// The activity rail must agree with the returned result: a limit-cut
/// dispatch emits `ToolCompleted` with success=false, the parity error text,
/// and a duration at the declared limit — not the turn deadline.
#[tokio::test]
async fn tool_timeout_cut_dispatch_emits_failed_tool_completed() {
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());
    let catalog = tools::ToolCatalogBuilder::new()
        .register(NeverResolvingTool)
        .build();
    let agent = Agent::new_with_catalog(
        Arc::new(config),
        mock_llm(),
        dummy_memory(&dir).await,
        catalog,
        None,
    )
    .await
    .unwrap();

    let events = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = Arc::clone(&events);
    let emitter = crate::activity::ActivityEmitter::new(
        Arc::new(move |event| {
            captured.lock().unwrap().push(event.activity);
        }),
        Default::default(),
    );

    let session_id = "session-1".to_string();
    let dispatch = agent.execute_tool(
        &session_id,
        "test",
        None,
        shared::types::ToolCall {
            id: "call-2".to_string(),
            name: "never_resolves".to_string(),
            arguments: serde_json::json!({}),
        },
        &emitter,
        None,
        false,
        false,
    );
    tokio::time::timeout(std::time::Duration::from_secs(10), dispatch)
        .await
        .expect("the declared limit must cut the wedged dispatch off")
        .unwrap();

    let events = events.lock().unwrap();
    let (success, duration_ms, error) = events
        .iter()
        .find_map(|activity| match activity {
            shared::activity::AgentActivity::ToolCompleted {
                success,
                duration_ms,
                error,
                ..
            } => Some((*success, *duration_ms, error.clone())),
            _ => None,
        })
        .expect("a limit-cut dispatch must still complete its tool activity event");
    assert!(!success, "the cut dispatch must read as failed");
    assert_eq!(
        error.as_deref(),
        Some("tool call timed out after 30ms"),
        "the activity rail carries the parity wording"
    );
    assert!(
        (20..=2_000).contains(&duration_ms),
        "duration_ms {duration_ms} must be the dispatch window at the declared \
         limit, not a turn-deadline-scale wait"
    );
}

/// The frozen tools-hash must be indifferent to declared dispatch limits
/// The declaration lives on the `Tool` trait, and the wire surface
/// the prefix fingerprint measures stays `{name, description, parameters}`.
/// A refactor that leaks declarations into the schema would silently bust
/// every provider's cached prefix the moment a first tool declares a limit.
#[derive(Debug)]
struct DeclaredLimitProbe {
    limit: Option<u64>,
    description: &'static str,
}

#[async_trait::async_trait]
impl tools::Tool for DeclaredLimitProbe {
    fn name(&self) -> &str {
        "limit_probe"
    }

    fn schema(&self) -> tools::ToolSchema {
        tools::ToolSchema::new(
            "limit_probe",
            self.description,
            serde_json::json!({ "type": "object" }),
        )
    }

    async fn execute(
        &self,
        _ctx: tools::ToolContext,
        _params: serde_json::Value,
    ) -> shared::error::Result<ToolResult> {
        Ok(ToolResult {
            tool_name: "limit_probe".to_string(),
            output: "ok".to_string(),
            error: None,
            data: None,
        })
    }

    fn timeout_ms(&self) -> Option<u64> {
        self.limit
    }
}

#[test]
fn tools_fingerprint_is_indifferent_to_declared_dispatch_limits() {
    let undeclared = DeclaredLimitProbe {
        limit: None,
        description: "Probe tool for the fingerprint contract.",
    };
    let declared = DeclaredLimitProbe {
        limit: Some(30),
        description: "Probe tool for the fingerprint contract.",
    };
    // Teeth check: a genuine surface change must move the hash, or the
    // equality assertion below would pass vacuously.
    let changed_surface = DeclaredLimitProbe {
        limit: Some(30),
        description: "A deliberately different description.",
    };

    // The wire schema is the field-for-field projection the request builder
    // serializes — a struct literal here names every wire field, so a future
    // `timeout_ms`-style field on the wire type breaks this test's compile
    // and forces the fingerprint question to be answered.
    fn wire_schema(tool: &DeclaredLimitProbe) -> llm_providers::ToolSchema {
        let schema = tool.schema();
        llm_providers::ToolSchema {
            name: schema.name,
            description: schema.description,
            parameters: std::sync::Arc::clone(&schema.parameters),
        }
    }

    let base = crate::prefix_fingerprint::PrefixFingerprint::of(&[], &[wire_schema(&undeclared)]);
    let with_limit =
        crate::prefix_fingerprint::PrefixFingerprint::of(&[], &[wire_schema(&declared)]);
    let changed =
        crate::prefix_fingerprint::PrefixFingerprint::of(&[], &[wire_schema(&changed_surface)]);

    assert_eq!(
        base, with_limit,
        "a declared limit is not wire surface: the frozen tools-hash must not move"
    );
    assert_ne!(
        base, changed,
        "the fingerprint must distinguish a genuine schema change"
    );
}

/// The declared-limit bullet quotes the dispatch error's exact wording;
/// prose that restates code drifts silently, so this pin reads both files
/// and fails when either side moves the wording without the other.
#[test]
fn declared_limit_docs_quote_the_dispatch_error_wording() {
    const DOCS: &str = include_str!("../../../../docs/runtime-contracts.md");
    const TOOL_EXEC: &str = include_str!("tool_exec.rs");

    assert!(
        TOOL_EXEC.contains("tool call timed out after "),
        "the dispatch error wording moved in tool_exec.rs; move the docs bullet with it"
    );
    assert!(
        DOCS.contains("`Error: tool call timed out after <ms>ms`"),
        "the declared-limit bullet must quote the dispatch error exactly as emitted"
    );
}

#[tokio::test]
async fn execute_tool_coerces_json_string_arguments() {
    // Models occasionally send a tool's whole arguments as a JSON-encoded
    // string (190 invalid-params rows in session telemetry). Every schema
    // is a top-level object, so a string that parses to an object is
    // unambiguous — the dispatch unwraps it and the tool runs; a non-object
    // string still hits the tool's own typed rejection.
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());
    let catalog = tools::ToolCatalogBuilder::new()
        .register_builtins(&config.tools)
        .build();
    let agent = Agent::new_with_catalog(
        Arc::new(config),
        mock_llm(),
        dummy_memory(&dir).await,
        catalog,
        None,
    )
    .await
    .unwrap();

    let result = agent
        .execute_tool(
            &"session-1".to_string(),
            "test",
            None,
            shared::types::ToolCall {
                id: "call-1".to_string(),
                name: "read".to_string(),
                arguments: serde_json::json!("{\"path\": \"definitely-missing.txt\"}"),
            },
            &crate::activity::ActivityEmitter::none(),
            None,
            false,
            false,
        )
        .await
        .unwrap();

    // The tool ran (missing-path rejection), not the invalid-params wall.
    assert!(
        result.output.contains("does not exist"),
        "{}",
        result.output
    );
    assert!(
        !result.output.contains("Invalid params"),
        "{}",
        result.output
    );

    // A string that is not a JSON object passes through untouched.
    let result = agent
        .execute_tool(
            &"session-1".to_string(),
            "test",
            None,
            shared::types::ToolCall {
                id: "call-2".to_string(),
                name: "read".to_string(),
                arguments: serde_json::json!("just a plain string"),
            },
            &crate::activity::ActivityEmitter::none(),
            None,
            false,
            false,
        )
        .await
        .unwrap();
    assert!(
        result.output.contains("Invalid params"),
        "{}",
        result.output
    );
}

/// Build an agent over a session whose workspace contains a skill with a
/// `triggers` keyword, for the keyword-triggered injection tests.
async fn triggered_skill_agent(
    workspace: &std::path::Path,
    loop_config: config::AgentLoopConfig,
) -> (Agent, String) {
    skills::SkillCatalog::create(
        workspace,
        &skills::SkillDraft {
            name: "rust-guidance".to_string(),
            description: "Rust guidance.".to_string(),
            short_description: None,
            when_to_use: None,
            license: None,
            compatibility: None,
            triggers: vec!["rust".to_string()],
            advertise: true,
            disable_model_invocation: false,
            metadata: std::collections::BTreeMap::new(),
            instructions: "Follow rustfmt and cargo clippy.\n".to_string(),
        },
    )
    .unwrap();
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config.agent.loop_config = loop_config;
    let dir = tempfile::tempdir().unwrap();
    let memory = dummy_memory(&dir).await;
    let session_id = "trigger-session".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    memory
        .update_session_metadata(&session_id, |meta| {
            apply_project_root(meta, Some(workspace.to_str().unwrap()));
        })
        .await
        .unwrap();
    let agent = Agent::new(Arc::new(config), mock_llm(), memory)
        .await
        .unwrap();
    (agent, session_id)
}

#[tokio::test]
async fn build_context_injects_trigger_matched_skill_instructions() {
    // OpenHands microagent parity: a skill whose `triggers` keyword appears
    // in the incoming user message has its instructions injected into the
    // volatile post-history tail (`workspace_state`) — no `skill_load` call
    // needed from the model.
    let workspace = tempfile::tempdir().unwrap();
    let (agent, session_id) =
        triggered_skill_agent(workspace.path(), config::AgentLoopConfig::default()).await;

    let context = agent
        .build_context(&session_id, "fix my rust borrow checker error")
        .await
        .unwrap();
    assert!(context.workspace_state.contains("Triggered Agent Skills"));
    assert!(context.workspace_state.contains("### rust-guidance"));
    assert!(context
        .workspace_state
        .contains("Follow rustfmt and cargo clippy."));
    assert!(context
        .workspace_brief
        .contains("- rust-guidance: Rust guidance."));

    // A message without the keyword still advertises the skill catalog
    // (load on demand) but injects no instructions.
    let context = agent
        .build_context(&session_id, "help me with my docker setup")
        .await
        .unwrap();
    assert!(!context.workspace_state.contains("Triggered Agent Skills"));
    assert!(!context.workspace_state.contains("Follow rustfmt"));
    assert!(context
        .workspace_brief
        .contains("- rust-guidance: Rust guidance."));
}

#[tokio::test]
async fn skill_catalog_and_trigger_paths_share_the_resolved_allowlist() {
    // PC-11 part 5: the catalog lines and the keyword-trigger injection are
    // two delivery paths for the SAME resolved allowlist — a skill outside
    // `allowed_skills` is invisible on BOTH (no catalog advertisement, no
    // trigger injection), so a benchmark or operator allowlist cannot be
    // bypassed by the trigger path.
    let workspace_dir = tempfile::tempdir().unwrap();
    let workspace = workspace_dir.path();
    skills::SkillCatalog::create(
        workspace,
        &skills::SkillDraft {
            name: "rust-guidance".to_string(),
            description: "Rust guidance.".to_string(),
            short_description: None,
            when_to_use: None,
            license: None,
            compatibility: None,
            triggers: vec!["rust".to_string()],
            advertise: true,
            disable_model_invocation: false,
            metadata: std::collections::BTreeMap::new(),
            instructions: "Follow rustfmt and cargo clippy.\n".to_string(),
        },
    )
    .unwrap();
    skills::SkillCatalog::create(
        workspace,
        &skills::SkillDraft {
            name: "docker-setup".to_string(),
            description: "Docker setup.".to_string(),
            short_description: None,
            when_to_use: None,
            license: None,
            compatibility: None,
            triggers: vec!["docker".to_string()],
            advertise: true,
            disable_model_invocation: false,
            metadata: std::collections::BTreeMap::new(),
            instructions: "Use docker compose.\n".to_string(),
        },
    )
    .unwrap();

    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    let mut skill_load = std::collections::HashMap::new();
    skill_load.insert(
        "allowed_skills".to_string(),
        serde_json::json!(["rust-guidance"]),
    );
    config
        .tools
        .overrides
        .insert("skill_load".to_string(), skill_load);
    let dir = tempfile::tempdir().unwrap();
    let memory = dummy_memory(&dir).await;
    let session_id = "allowlist-session".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    memory
        .update_session_metadata(&session_id, |meta| {
            apply_project_root(meta, Some(workspace.to_str().unwrap()));
        })
        .await
        .unwrap();
    let agent = Agent::new(Arc::new(config), mock_llm(), memory)
        .await
        .unwrap();

    // A message matching BOTH skills' triggers: only the allowlisted one
    // may appear anywhere.
    let context = agent
        .build_context(
            &session_id,
            "fix my rust borrow checker error and my docker setup",
        )
        .await
        .unwrap();
    assert!(
        context.workspace_brief.contains("- rust-guidance:"),
        "the allowlisted skill is advertised: {}",
        context.workspace_brief
    );
    assert!(
        !context.workspace_brief.contains("docker-setup"),
        "the unlisted skill must not be advertised: {}",
        context.workspace_brief
    );
    assert!(
        context.workspace_state.contains("### rust-guidance"),
        "the trigger injection fires for the allowlisted skill: {}",
        context.workspace_state
    );
    assert!(
        !context.workspace_state.contains("docker-setup"),
        "the trigger injection must respect the allowlist: {}",
        context.workspace_state
    );
}

#[tokio::test]
async fn unadvertised_skill_leaves_the_brief_but_still_triggers() {
    // `advertise: false` is a discovery dial, not an access control: the
    // skill drops out of the catalog listing while `skill_load` still
    // resolves it by name and the keyword-trigger path still injects it.
    let workspace_dir = tempfile::tempdir().unwrap();
    let workspace = workspace_dir.path();
    skills::SkillCatalog::create(
        workspace,
        &skills::SkillDraft {
            name: "loud-skill".to_string(),
            description: "Loud skill.".to_string(),
            short_description: None,
            when_to_use: None,
            license: None,
            compatibility: None,
            triggers: Vec::new(),
            advertise: true,
            disable_model_invocation: false,
            metadata: std::collections::BTreeMap::new(),
            instructions: "Loud instructions.\n".to_string(),
        },
    )
    .unwrap();
    skills::SkillCatalog::create(
        workspace,
        &skills::SkillDraft {
            name: "quiet-skill".to_string(),
            description: "Quiet skill.".to_string(),
            short_description: None,
            when_to_use: None,
            license: None,
            compatibility: None,
            triggers: vec!["terraform".to_string()],
            advertise: false,
            disable_model_invocation: false,
            metadata: std::collections::BTreeMap::new(),
            instructions: "Quiet instructions.\n".to_string(),
        },
    )
    .unwrap();

    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    let dir = tempfile::tempdir().unwrap();
    let memory = dummy_memory(&dir).await;
    let session_id = "quiet-session".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    memory
        .update_session_metadata(&session_id, |meta| {
            apply_project_root(meta, Some(workspace.to_str().unwrap()));
        })
        .await
        .unwrap();
    let agent = Agent::new(Arc::new(config), mock_llm(), memory)
        .await
        .unwrap();

    let context = agent
        .build_context(&session_id, "plan the terraform module layout")
        .await
        .unwrap();
    assert!(
        context.workspace_brief.contains("- loud-skill:"),
        "the advertised skill is listed: {}",
        context.workspace_brief
    );
    assert!(
        !context.workspace_brief.contains("quiet-skill"),
        "the unadvertised skill must not be listed: {}",
        context.workspace_brief
    );
    assert!(
        context.workspace_state.contains("### quiet-skill"),
        "the trigger injection still fires for the unadvertised skill: {}",
        context.workspace_state
    );
}

#[tokio::test]
async fn user_invocation_only_skill_is_invisible_to_the_model() {
    // `disable-model-invocation: true` (dsh/ZCode parity) is strictly
    // stronger than `advertise: false`: the skill leaves the catalog listing
    // AND the keyword-trigger path. `skill_load` refuses it at the tool
    // layer, so the model never reaches content the operator reserved for
    // user invocation (`/skill`, the CLI, the gateway Skills tab).
    let workspace_dir = tempfile::tempdir().unwrap();
    let workspace = workspace_dir.path();
    skills::SkillCatalog::create(
        workspace,
        &skills::SkillDraft {
            name: "public-skill".to_string(),
            description: "Public skill.".to_string(),
            short_description: None,
            when_to_use: None,
            license: None,
            compatibility: None,
            triggers: Vec::new(),
            advertise: true,
            disable_model_invocation: false,
            metadata: std::collections::BTreeMap::new(),
            instructions: "Public instructions.\n".to_string(),
        },
    )
    .unwrap();
    skills::SkillCatalog::create(
        workspace,
        &skills::SkillDraft {
            name: "operator-only-skill".to_string(),
            description: "Operator-only skill.".to_string(),
            short_description: None,
            when_to_use: None,
            license: None,
            compatibility: None,
            triggers: vec!["terraform".to_string()],
            advertise: true,
            disable_model_invocation: true,
            metadata: std::collections::BTreeMap::new(),
            instructions: "Secret runbook.\n".to_string(),
        },
    )
    .unwrap();

    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    let dir = tempfile::tempdir().unwrap();
    let memory = dummy_memory(&dir).await;
    let session_id = "user-only-session".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    let agent = Agent::new(Arc::new(config), mock_llm(), memory)
        .await
        .unwrap();

    let context = agent
        .build_context(&session_id, "plan the terraform module layout")
        .await
        .unwrap();
    assert!(
        context.workspace_brief.contains("- public-skill:"),
        "the ordinary skill stays listed: {}",
        context.workspace_brief
    );
    assert!(
        !context.workspace_brief.contains("operator-only-skill"),
        "the user-invocation-only skill must not be listed: {}",
        context.workspace_brief
    );
    assert!(
        !context.workspace_state.contains("operator-only-skill"),
        "the trigger path must skip the user-invocation-only skill: {}",
        context.workspace_state
    );
    assert!(
        !context.workspace_brief.contains("Secret runbook"),
        "the reserved body must not reach the prompt through any section: {}",
        context.workspace_brief
    );
}

#[tokio::test]
async fn skill_catalog_line_is_bounded_to_the_distilled_summary() {
    // PC-11 part 5: a skill whose description is far longer than the brief's
    // per-skill bound still renders a bounded catalog line - the model gets
    // the curated/truncated one-liner and pulls the full body via
    // `skill_load`.
    let workspace_dir = tempfile::tempdir().unwrap();
    let workspace = workspace_dir.path();
    let long_body = format!("{}TAIL-SENTENCE-never-shipped", "word ".repeat(160));
    skills::SkillCatalog::create(
        workspace,
        &skills::SkillDraft {
            name: "long-doc-skill".to_string(),
            description: long_body,
            short_description: None,
            when_to_use: None,
            license: None,
            compatibility: None,
            triggers: Vec::new(),
            advertise: true,
            disable_model_invocation: false,
            metadata: std::collections::BTreeMap::new(),
            instructions: "instructions\n".to_string(),
        },
    )
    .unwrap();
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    let dir = tempfile::tempdir().unwrap();
    let memory = dummy_memory(&dir).await;
    let session_id = "bounded-skill-session".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    let agent = Agent::new(Arc::new(config), mock_llm(), memory)
        .await
        .unwrap();
    let context = agent
        .build_context(&session_id, "use the long doc skill")
        .await
        .unwrap();

    assert!(
        context.workspace_brief.contains("- long-doc-skill:"),
        "the skill is advertised: {}",
        context.workspace_brief
    );
    assert!(
        !context
            .workspace_brief
            .contains("TAIL-SENTENCE-never-shipped"),
        "the catalog line must be bounded to the distilled summary: {}",
        context.workspace_brief
    );
    // The line itself is capped near MAX_SKILL_BRIEF_CHARS: find the catalog
    // line and bound its length.
    let line = context
        .workspace_brief
        .lines()
        .find(|line| line.starts_with("- long-doc-skill:"))
        .expect("catalog line present");
    assert!(
        line.len() <= "- long-doc-skill: ".len() + crate::context::MAX_SKILL_BRIEF_CHARS + 4,
        "catalog line exceeds the per-skill bound: {line}"
    );
}

#[tokio::test]
async fn disabled_skill_is_hidden_from_brief_and_trigger_injection() {
    // parity: an operator-disabled skill is hidden from the
    // model entirely — neither advertised in the catalog nor injected on a
    // keyword match. The package still exists on disk; only the
    // operator-visible toggle changed.
    let workspace = tempfile::tempdir().unwrap();
    let (agent, session_id) =
        triggered_skill_agent(workspace.path(), config::AgentLoopConfig::default()).await;
    agent
        .memory
        .set_skill_enabled("workspace", "rust-guidance", false)
        .await
        .unwrap();

    let context = agent
        .build_context(&session_id, "fix my rust borrow checker error")
        .await
        .unwrap();
    // No catalog line, no triggered injection.
    assert!(!context.workspace_brief.contains("rust-guidance"));
    assert!(!context.workspace_state.contains("Triggered Agent Skills"));

    // Re-enabling brings it back.
    agent
        .memory
        .set_skill_enabled("workspace", "rust-guidance", true)
        .await
        .unwrap();
    let context = agent
        .build_context(&session_id, "fix my rust borrow checker error")
        .await
        .unwrap();
    assert!(context.workspace_brief.contains("- rust-guidance:"));
    assert!(context.workspace_state.contains("### rust-guidance"));
}

#[tokio::test]
async fn trigger_skills_config_gate_disables_injection() {
    let workspace = tempfile::tempdir().unwrap();
    let loop_config = config::AgentLoopConfig {
        trigger_skills: false,
        ..config::AgentLoopConfig::default()
    };
    let (agent, session_id) = triggered_skill_agent(workspace.path(), loop_config).await;

    let context = agent
        .build_context(&session_id, "fix my rust borrow checker error")
        .await
        .unwrap();
    assert!(!context.workspace_state.contains("Triggered Agent Skills"));
    assert!(!context.workspace_state.contains("Follow rustfmt"));
    // The catalog itself is still advertised for load-on-demand.
    assert!(context
        .workspace_brief
        .contains("- rust-guidance: Rust guidance."));
}

/// Build an agent over `workspace` (kept alive by the caller) carrying a
/// curated `.oxagent/project-memory.md`, for the project-memory injection
/// tests.
async fn project_memory_agent(
    workspace: &std::path::Path,
    loop_config: config::AgentLoopConfig,
) -> (Agent, String) {
    project_memory_agent_with_content(
        workspace,
        loop_config,
        "- Tests: run with `uv run`\n- DB schema is v29\n- Long: the standing \
          conventions file carries prose beyond the headline, and this tail \
          sentence TAIL-MARKER-never-in-the-tail only lives in the brief\n",
    )
    .await
}

/// [`project_memory_agent`] over a caller-supplied memory body, so a test can
/// stage the real shape it needs rather than the shared fixture's.
async fn project_memory_agent_with_content(
    workspace: &std::path::Path,
    loop_config: config::AgentLoopConfig,
    content: &str,
) -> (Agent, String) {
    std::fs::create_dir_all(workspace.join(".oxagent")).unwrap();
    std::fs::write(workspace.join(".oxagent/project-memory.md"), content).unwrap();
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config.agent.loop_config = loop_config;
    let dir = tempfile::tempdir().unwrap();
    let memory = dummy_memory(&dir).await;
    let session_id = "project-memory-session".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    memory
        .update_session_metadata(&session_id, |meta| {
            apply_project_root(meta, Some(workspace.to_str().unwrap()));
        })
        .await
        .unwrap();
    let agent = Agent::new(Arc::new(config), mock_llm(), memory)
        .await
        .unwrap();
    (agent, session_id)
}

#[tokio::test]
async fn build_context_injects_project_memory_into_the_brief() {
    //: the curated memory
    // file is injected into every context build, so decisions survive
    // sessions and compaction.
    let workspace = tempfile::tempdir().unwrap();
    let (agent, session_id) =
        project_memory_agent(workspace.path(), config::AgentLoopConfig::default()).await;
    let context = agent
        .build_context(&session_id, "continue the work")
        .await
        .unwrap();
    assert!(context.workspace_brief.contains("Project Memory"));
    assert!(context.workspace_brief.contains("uv run"));
    assert!(context.workspace_brief.contains("v29"));
}

#[tokio::test]
async fn build_context_repeats_project_memory_in_the_post_history_tail() {
    // The brief sits before history, so in a long
    // transcript the operator's standing conventions lose to recency — a
    // 260-message session ignored a "do not commit unless asked" note that a
    // fresh session honored verbatim. The salience fix repeats the memory in
    // the volatile post-history tail, next to the current user message.
    let workspace = tempfile::tempdir().unwrap();
    let (agent, session_id) =
        project_memory_agent(workspace.path(), config::AgentLoopConfig::default()).await;
    let context = agent
        .build_context(&session_id, "continue the work")
        .await
        .unwrap();
    assert!(
        context
            .workspace_state
            .contains("Project Memory — standing operator rules still in effect"),
        "tail must repeat the memory for salience: {}",
        context.workspace_state
    );
    assert!(context.workspace_state.contains("uv run"));
    assert!(context.workspace_state.contains("v29"));
    // PC-11 part 6: the tail carries the rule HEADLINES, not a second full
    // copy — a long bullet's tail sentence stays in the stable brief only.
    assert!(
        context
            .workspace_state
            .contains("- Long: the standing conventions file carries"),
        "the headline rides the tail for salience: {}",
        context.workspace_state
    );
    assert!(
        !context
            .workspace_state
            .contains("TAIL-MARKER-never-in-the-tail"),
        "the long bullet's tail must not repeat in the tail: {}",
        context.workspace_state
    );
    assert!(
        context
            .workspace_brief
            .contains("TAIL-MARKER-never-in-the-tail"),
        "the full text stays authoritative in the stable brief: {}",
        context.workspace_brief
    );
}

/// The live bug this pins: at the real injection budget the brief must carry
/// the operator's document, not one whitespace-collapsed paragraph with the
/// title as its only rule and no account of what was cut.
#[tokio::test]
async fn over_budget_project_memory_injects_structure_and_names_the_cut() {
    let workspace = tempfile::tempdir().unwrap();
    let mut content = String::from("# Durable notes\n\n## First section\n\n");
    for index in 0..30 {
        content.push_str(&format!(
            "## Section {index}\n\n- rule {index}: a convention the operator \
             wants every future run to honor, long enough to look like prose \
             rather than a bullet\n"
        ));
    }
    content.push_str("## The section that must be named as dropped\n\n- late rule\n");
    let budget = crate::project_memory_tools::MAX_PROJECT_MEMORY_INJECTION_CHARS;
    assert!(
        content.chars().count() > budget,
        "fixture must overflow the injection budget"
    );

    let (agent, session_id) = project_memory_agent_with_content(
        workspace.path(),
        config::AgentLoopConfig::default(),
        &content,
    )
    .await;
    let context = agent
        .build_context(&session_id, "continue the work")
        .await
        .unwrap();

    // Structure survives: headings and bullet markers stay on their own lines.
    assert!(
        context.workspace_brief.contains("\n## Section 0\n"),
        "headings must survive injection: {}",
        context.workspace_brief
    );
    assert!(
        context.workspace_brief.contains("\n- rule 0:"),
        "bullets must survive injection: {}",
        context.workspace_brief
    );

    // The cut is disclosed by section name, with an explicit signal when the
    // marker budget could not fit every name. Which section is dropped first
    // moves with the injection budget, so the name is read out of the marker
    // and proved absent rather than pinned to a literal that rots.
    let marker = context
        .workspace_brief
        .split("sections past the budget: ")
        .nth(1)
        .expect("the brief must disclose the sections past the budget");
    let dropped = marker
        .split(',')
        .map(str::trim)
        .find_map(|name| {
            let rest = name.strip_prefix("Section ")?;
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            (!digits.is_empty()).then(|| format!("Section {digits}"))
        })
        .expect("the marker must name at least one dropped section");
    assert!(
        !context
            .workspace_brief
            .contains(&format!("\n## {dropped}\n")),
        "a section the marker names as dropped must be absent from the brief: {dropped}"
    );
    assert!(
        context.workspace_brief.contains("chars elided"),
        "the brief must quantify the cut: {}",
        context.workspace_brief
    );
    assert!(
        !context.workspace_brief.contains("- late rule"),
        "dropped content must not ride along: {}",
        context.workspace_brief
    );
    assert!(
        !context
            .workspace_brief
            .contains("The section that must be named as dropped\n\n-"),
        "a dropped section must not survive as an empty heading: {}",
        context.workspace_brief
    );

    // The tail carries rules, not document furniture.
    let tail = context
        .workspace_state
        .split("Project Memory — standing operator rules still in effect")
        .nth(1)
        .expect("the tail repeats the memory heading");
    assert!(
        tail.contains("- rule 0:"),
        "the tail must carry a rule, not the title: {tail}"
    );
    assert!(
        !tail.contains("# Durable notes"),
        "headings are document furniture and must not spend the tail budget: {tail}"
    );
    assert!(
        !shared::text::is_elision_marker_line(tail.lines().nth(1).unwrap_or("")),
        "the elision report belongs in the brief: {tail}"
    );
}

#[tokio::test]
async fn build_context_salience_index_indexes_every_standing_rule() {
    // The index must be built from the RAW memory file, not from the brief's
    // copy. That copy is budget-fitted and can drop whole sections, so an
    // index built over it can only ever emit the rules that survived the cut —
    // and the last standing rule silently stops competing with recency, which
    // is exactly what the F12 salience fix exists to prevent.
    let workspace = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(workspace.path().join(".oxagent")).unwrap();
    let bullets = (1..=6)
        .map(|n| {
            format!("- Rule {n}: a standing operator convention, spelled out in full ({n} of 6)\n")
        })
        .collect::<String>();
    let (agent, session_id) = project_memory_agent_with_content(
        workspace.path(),
        config::AgentLoopConfig::default(),
        &bullets,
    )
    .await;
    let context = agent
        .build_context(&session_id, "continue the work")
        .await
        .unwrap();
    for n in 1..=6 {
        assert!(
            context.workspace_state.contains(&format!("- Rule {n}:")),
            "every standing rule needs its own headline row, rule {n} is missing: {}",
            context.workspace_state
        );
    }
}

#[tokio::test]
async fn build_context_preserves_markdown_structure_in_the_memory_copy() {
    // The brief's copy of the memory keeps its line structure. Whitespace
    // collapsing welds "# Title - first rule - second rule" onto one line:
    // headings become mid-sentence prose and every bullet loses its marker,
    // which is the text both the model and the salience index have to read.
    let workspace = tempfile::tempdir().unwrap();
    let (agent, session_id) = project_memory_agent_with_content(
        workspace.path(),
        config::AgentLoopConfig::default(),
        "# Title\n\n- first rule\n- second rule\n",
    )
    .await;
    let context = agent
        .build_context(&session_id, "continue the work")
        .await
        .unwrap();
    let memory = context
        .workspace_brief
        .split_once("Project Memory (from .oxagent/project-memory.md):\n")
        .expect("the memory section heading rides the brief")
        .1;
    assert!(
        memory.contains("\n- first rule\n- second rule"),
        "the memory's line structure must survive injection: {}",
        memory
    );
}

/// Build an agent over `workspace` (kept alive by the caller) containing
/// an AGENTS.md (so the workspace brief is always non-empty) and a small
/// source file, for the repo-map injection tests.
async fn repo_map_agent(
    workspace: &std::path::Path,
    loop_config: config::AgentLoopConfig,
) -> (Agent, String) {
    std::fs::write(workspace.join("AGENTS.md"), "agent rules\n").unwrap();
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    std::fs::write(
        workspace.join("src/lib.rs"),
        "pub fn helper() {}\npub struct Engine {}\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("src/main.rs"),
        "fn main() { helper(); let _ = Engine {}; }\n",
    )
    .unwrap();
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config.agent.loop_config = loop_config;
    let dir = tempfile::tempdir().unwrap();
    let memory = dummy_memory(&dir).await;
    let session_id = "repo-map-session".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    memory
        .update_session_metadata(&session_id, |meta| {
            apply_project_root(meta, Some(workspace.to_str().unwrap()));
        })
        .await
        .unwrap();
    let agent = Agent::new(Arc::new(config), mock_llm(), memory)
        .await
        .unwrap();
    (agent, session_id)
}

#[tokio::test]
async fn build_context_injects_the_repo_map() {
    // The ranked symbol index lands in the volatile
    // post-history tail (`workspace_state`) so the model knows where things
    // live without destabilizing the cached history prefix.
    let workspace = tempfile::tempdir().unwrap();
    let (agent, session_id) =
        repo_map_agent(workspace.path(), config::AgentLoopConfig::default()).await;
    let context = agent
        .build_context(&session_id, "fix the repo")
        .await
        .unwrap();
    assert!(context.workspace_state.contains("Repository Map"));
    assert!(context.workspace_state.contains("helper"));
    assert!(context.workspace_state.contains("Engine"));
}

#[tokio::test]
async fn repo_map_config_gate_disables_injection() {
    let loop_config = config::AgentLoopConfig {
        repo_map: false,
        ..config::AgentLoopConfig::default()
    };
    let workspace = tempfile::tempdir().unwrap();
    let (agent, session_id) = repo_map_agent(workspace.path(), loop_config).await;
    let context = agent
        .build_context(&session_id, "fix the repo")
        .await
        .unwrap();
    assert!(!context.workspace_state.contains("Repository Map"));
}

#[tokio::test]
async fn repo_map_skips_non_workspace_turns() {
    // The map follows the workspace-brief guard: a turn with no brief
    // (no git, no instructions, no workspace keywords) gets no map — the
    // empty brief keeps its `workspace_tool_choice` meaning.
    let workspace = tempfile::tempdir().unwrap();
    // A real git repo: the brief carries the git line, so a workspace-y
    // message builds a non-empty brief even without instruction files.
    for args in [
        &["init", "-q"][..],
        &["config", "user.email", "t@t"][..],
        &["config", "user.name", "t"][..],
    ] {
        std::process::Command::new("git")
            .args(args.iter().copied())
            .current_dir(workspace.path())
            .output()
            .unwrap();
    }
    std::fs::create_dir_all(workspace.path().join("src")).unwrap();
    std::fs::write(workspace.path().join("src/lib.rs"), "pub fn helper() {}\n").unwrap();
    std::process::Command::new("git")
        .args(["add", "-A"])
        .current_dir(workspace.path())
        .output()
        .unwrap();
    std::process::Command::new("git")
        .args(["commit", "-q", "-m", "init"])
        .current_dir(workspace.path())
        .output()
        .unwrap();
    let config = test_config(workspace.path());
    let dir = tempfile::tempdir().unwrap();
    let memory = dummy_memory(&dir).await;
    let session_id = "repo-map-gate-session".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    memory
        .update_session_metadata(&session_id, |meta| {
            apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
        })
        .await
        .unwrap();
    let agent = Agent::new(Arc::new(config), mock_llm(), memory)
        .await
        .unwrap();

    let context = agent
        .build_context(&session_id, "hello there")
        .await
        .unwrap();
    assert!(!context.workspace_brief.contains("Repository Map"));
    assert!(!context.workspace_state.contains("Repository Map"));

    // A workspace-y message builds the brief and gets the map.
    let context = agent
        .build_context(&session_id, "implement the feature")
        .await
        .unwrap();
    assert!(context.workspace_state.contains("Repository Map"));
}

#[tokio::test]
async fn project_memory_config_gate_disables_injection() {
    let loop_config = config::AgentLoopConfig {
        project_memory: false,
        ..config::AgentLoopConfig::default()
    };
    let workspace = tempfile::tempdir().unwrap();
    let (agent, session_id) = project_memory_agent(workspace.path(), loop_config).await;
    let context = agent
        .build_context(&session_id, "continue the work")
        .await
        .unwrap();
    assert!(!context.workspace_brief.contains("Project Memory"));
    assert!(!context.workspace_brief.contains("uv run"));
}

fn tool_message(content: String, tool_call_id: &str) -> Message {
    Message {
        reasoning_ms: None,
        id: None,
        role: MessageRole::Tool,
        content,
        timestamp: Utc::now(),
        tool_calls: None,
        tool_results: None,
        attachments: Vec::new(),
        tool_call_id: Some(tool_call_id.to_string()),
        reasoning_content: None,
        model: None,
        held: false,
        origin: None,
    }
}

#[test]
fn wire_view_chars_bounds_tool_rows_to_the_wire_cap() {
    // Tool rows count their truncated view (head+tail cap, full text
    // spooled); other roles and reasoning count in full.
    let tool = tool_message("x".repeat(5_000), "call-1");
    assert_eq!(wire_view_chars(&tool, 1_000), 1_000);

    let user = Message::user("y".repeat(5_000));
    assert_eq!(wire_view_chars(&user, 1_000), 5_000);

    let mut reasoning = Message::assistant("short");
    reasoning.reasoning_content = Some("z".repeat(300).to_string());
    assert_eq!(wire_view_chars(&reasoning, 1_000), 5 + 300);

    // Multibyte content counts chars, never bytes.
    let multibyte = tool_message("é".repeat(2_000), "call-2");
    assert_eq!(wire_view_chars(&multibyte, 1_000), 1_000);
}

#[test]
fn wire_view_chars_counts_assistant_tool_call_arguments() {
    // An assistant row renders its tool-call arguments into the compiled
    // request and the provider bills them, so the pressure basis and the D1
    // prune clearance have to count them too. Leaving them out let a
    // tool-heavy transcript measure a third smaller than the prompt it was
    // about to send: the clearance reported "cleared" on a request that was
    // over budget, skipped the summarizer, and served the whole transcript.
    let mut call = Message::assistant("");
    call.tool_calls = Some(vec![shared::types::ToolCall {
        id: "call-1".to_string(),
        name: "write".to_string(),
        arguments: serde_json::json!({ "path": "a.rs" }),
    }]);
    // "write" + `{"path":"a.rs"}` — the arguments JSON is the rendered form.
    assert_eq!(wire_view_chars(&call, 1_000), 5 + 15);

    // The control: the same row with no tool calls counts only its content.
    let plain = Message::assistant("");
    assert_eq!(wire_view_chars(&plain, 1_000), 0);

    // Arguments and reasoning are independent components of the same view.
    call.reasoning_content = Some("z".repeat(300).to_string());
    assert_eq!(wire_view_chars(&call, 1_000), 5 + 15 + 300);
}

#[tokio::test]
async fn fallback_buffer_lowers_the_auto_compaction_budget() {
    //: the budget is computed off the
    // effective window (configured minus buffer), so a conversation that
    // would NOT compact for the primary alone compacts when a smaller-window
    // fallback is configured — the accumulated context then fits whichever
    // model takes over mid-conversation.
    let workspace = tempfile::tempdir().unwrap();
    let mut config = test_config(workspace.path());
    config.agent.loop_config.compaction_strategy = config::CompactionStrategy::Preview;
    // Pin the threshold the fixture's budget math assumes.
    config.agent.loop_config.compression_threshold = 0.5;
    // 28 messages × ~120 chars ≈ 840 estimated tokens. Budget without a
    // buffer: 2000 × 0.5 = 1000 → no compaction. Budget with a 600-token
    // buffer: (2000 − 600) × 0.5 = 700 → compaction.
    config.agent.loop_config.context_window_tokens = 2_000;
    let memory_dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(memory_dir.path()).await;
    let session_id = "fallback-buffer-session".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    memory
        .update_session_metadata(&session_id, |meta| {
            apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
        })
        .await
        .unwrap();
    for i in 0..28 {
        memory
            .append_message(
                &session_id,
                Message {
                    reasoning_ms: None,
                    id: None,
                    role: MessageRole::User,
                    content: format!("seed-message-{i} {}", "filler ".repeat(15)),
                    timestamp: Utc::now(),
                    tool_calls: None,
                    tool_results: None,
                    attachments: Vec::new(),
                    tool_call_id: None,
                    reasoning_content: None,
                    model: None,
                    held: false,
                    origin: None,
                },
            )
            .await;
    }

    let no_buffer = Agent::new(Arc::new(config.clone()), mock_llm(), memory.clone())
        .await
        .unwrap();
    let context = no_buffer
        .build_context(&session_id, "continue the work")
        .await
        .unwrap();
    assert!(
        context.summary.is_empty(),
        "without a buffer the history must fit the budget"
    );
    assert_eq!(context.history.len(), 28);

    config.agent.loop_config.fallback_buffer_tokens = Some(600);
    let protect_last_n = config.agent.loop_config.protect_last_n;
    let with_buffer = Agent::new(Arc::new(config), mock_llm(), memory.clone())
        .await
        .unwrap();
    let context = with_buffer
        .build_context(&session_id, "continue the work")
        .await
        .unwrap();
    assert!(
        context.summary.contains("seed-message"),
        "the buffer must force compaction of the shed prefix: {}",
        context.summary
    );
    assert_eq!(
        context.history.len(),
        protect_last_n,
        "the compacted history must shrink to the protected tail"
    );
    // Compaction analytics: the auto path classifies pressure-triggered
    // compactions as auto_pressure.
    let summaries = memory.get_agent_compressed_summaries(&session_id, 5).await;
    assert!(
        summaries
            .iter()
            .any(|record| record.reason == memory::CompactionReason::AutoPressure),
        "the auto path must record reason=auto_pressure"
    );
}

/// Seed 28 user messages (~120 chars each ≈ 840 estimated tokens) into a
/// session whose config uses a 2000-token window with a 600-token fallback
/// buffer (budget 700), returning the agent. Shared by the dual-scope
/// token-accounting tests.
async fn dual_scope_fixture(scope: config::AutoCompactTokenLimitScope) -> (Agent, String) {
    let workspace = tempfile::tempdir().unwrap();
    let mut config = test_config(workspace.path());
    config.agent.loop_config.compaction_strategy = config::CompactionStrategy::Preview;
    config.agent.loop_config.context_window_tokens = 2_000;
    config.agent.loop_config.fallback_buffer_tokens = Some(600);
    // Pin the threshold the fixture's budget comments assume.
    config.agent.loop_config.compression_threshold = 0.5;
    config.agent.loop_config.token_limit_scope = scope;
    let memory_dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(memory_dir.path()).await;
    let session_id = "dual-scope-session".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    memory
        .update_session_metadata(&session_id, |meta| {
            apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
        })
        .await
        .unwrap();
    for i in 0..28 {
        memory
            .append_message(
                &session_id,
                Message {
                    reasoning_ms: None,
                    id: None,
                    role: MessageRole::User,
                    content: format!("seed-message-{i} {}", "filler ".repeat(15)),
                    timestamp: Utc::now(),
                    tool_calls: None,
                    tool_results: None,
                    attachments: Vec::new(),
                    tool_call_id: None,
                    reasoning_content: None,
                    model: None,
                    held: false,
                    origin: None,
                },
            )
            .await;
    }
    let agent = Agent::new(Arc::new(config), mock_llm(), memory)
        .await
        .unwrap();
    (agent, session_id)
}

#[tokio::test]
async fn body_after_prefix_scope_defers_compaction_to_the_marginal_body() {
    //: with a
    // provider-reported cached prefix, the compaction trigger compares the
    // marginal body (estimate − cached) against the budget — a large
    // cached prefix does not force a compaction. The fixture's total
    // (~840 tokens) exceeds the budget (700), so `Total` compacts while
    // `BodyAfterPrefix` with a 400-token baseline does not.
    let (agent, session_id) = dual_scope_fixture(config::AutoCompactTokenLimitScope::Total).await;
    let context = agent
        .build_context(&session_id, "continue the work")
        .await
        .unwrap();
    assert!(
        context.summary.contains("seed-message"),
        "Total scope must compact when the whole estimate exceeds the budget"
    );

    // BodyAfterPrefix, no baseline yet: degenerates to Total (compacts).
    let (agent, session_id) =
        dual_scope_fixture(config::AutoCompactTokenLimitScope::BodyAfterPrefix).await;
    let context = agent
        .build_context(&session_id, "continue the work")
        .await
        .unwrap();
    assert!(
        context.summary.contains("seed-message"),
        "without a cached-prefix baseline BodyAfterPrefix must behave like Total"
    );

    // BodyAfterPrefix with a 400-token cached baseline: marginal ≈ 440 <
    // budget 700 → no compaction despite the large total.
    let (agent, session_id) =
        dual_scope_fixture(config::AutoCompactTokenLimitScope::BodyAfterPrefix).await;
    agent
        .cached_prefix_tokens
        .write()
        .await
        .insert(session_id.clone(), 400);
    let context = agent
        .build_context(&session_id, "continue the work")
        .await
        .unwrap();
    assert!(
        context.summary.is_empty(),
        "BodyAfterPrefix must not compact when the marginal body fits the budget"
    );
    assert_eq!(context.history.len(), 28);

    // A small baseline (100) leaves the marginal (740) over the budget →
    // compacts again, proving the scope is marginal-relative.
    agent
        .cached_prefix_tokens
        .write()
        .await
        .insert(session_id.clone(), 100);
    let context = agent
        .build_context(&session_id, "continue the work")
        .await
        .unwrap();
    assert!(
        context.summary.contains("seed-message"),
        "a marginal body over the budget must still compact"
    );
}

#[tokio::test]
async fn cached_prefix_baseline_is_recorded_from_provider_usage() {
    // After a successful turn the runner records the provider-reported
    // `cached_input_tokens` per session, so the next build_context can
    // subtract it in BodyAfterPrefix scope.
    let workspace = tempfile::tempdir().unwrap();
    let config = test_config(workspace.path());
    let llm: Arc<dyn llm_providers::LLMProvider> = Arc::new(CachedUsageStub);
    let memory_dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(memory_dir.path()).await;
    let session_id = "cached-baseline-session".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();
    agent
        .process_message(session_id.clone(), "run a quick task", "cli", None, None)
        .await
        .unwrap();
    assert_eq!(
        agent
            .cached_prefix_tokens
            .read()
            .await
            .get(&session_id)
            .copied(),
        Some(1_250),
        "the runner must persist the provider-reported cached prefix"
    );
}

/// D2 log-durable retries: a call whose retry loop recovered from a
/// transient failure reports one durable `oxloop.llm.retry` event carrying
/// the loop's own attempt accounting (bounded backoff and Retry-After
/// live inside `llm-providers`; the event is the operator-facing fact).
/// A clean single-attempt call reports nothing.
#[tokio::test]
async fn llm_retry_event_reports_the_loop_attempts() {
    async fn run_with(llm: Arc<dyn llm_providers::LLMProvider>, session: &str) -> Vec<String> {
        let workspace = tempfile::tempdir().unwrap();
        let config = test_config(workspace.path());
        let memory = persistent_store(workspace.path()).await;
        let session_id = session.to_string();
        memory
            .create_session(session_id.clone(), memory::SessionMetadata::new())
            .await
            .unwrap();
        let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();
        let observed = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = Arc::clone(&observed);
        agent
            .set_oxloop_event_sink(Some(Arc::new(move |_run, event, _seq| {
                sink.lock().unwrap().push(event.name);
            })))
            .await;
        agent
            .process_message(session_id, "run a quick task", "cli", None, None)
            .await
            .unwrap();
        let names = observed.lock().unwrap().clone();
        names
    }

    let retried = run_with(
        CapturingStub::with_attempts("Done in one answer.", Some(3)) as _,
        "retry-visible",
    )
    .await;
    assert!(
        retried.contains(&"oxloop.llm.retry".to_string()),
        "a retried call leaves a durable event: {retried:?}"
    );

    let clean = run_with(
        CapturingStub::success("Done in one answer.") as _,
        "retry-silent",
    )
    .await;
    assert!(
        !clean.contains(&"oxloop.llm.retry".to_string()),
        "a single-attempt call must not report a retry: {clean:?}"
    );
}

async fn prefix_test_agent(
    workspace: &std::path::Path,
    config_overrides: impl FnOnce(&mut config::Config),
) -> (Agent, String, Arc<Store>) {
    for args in [
        &["init", "-q"][..],
        &["config", "user.email", "t@t"][..],
        &["config", "user.name", "t"][..],
    ] {
        std::process::Command::new("git")
            .args(args.iter().copied())
            .current_dir(workspace)
            .output()
            .unwrap();
    }
    std::fs::write(
        workspace.join("main.rs"),
        "pub fn helper() {}\nfn main() {}\n",
    )
    .unwrap();
    std::process::Command::new("git")
        .args(["add", "-A"])
        .current_dir(workspace)
        .output()
        .unwrap();
    std::process::Command::new("git")
        .args(["commit", "-q", "-m", "init"])
        .current_dir(workspace)
        .output()
        .unwrap();

    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config_overrides(&mut config);
    let dir = tempfile::tempdir().unwrap();
    let memory = dummy_memory(&dir).await;
    let session_id = "prefix-session".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    memory
        .update_session_metadata(&session_id, |meta| {
            apply_project_root(meta, Some(workspace.to_str().unwrap()));
        })
        .await
        .unwrap();
    // Seed a prior turn so the compiled history sits between the brief and
    // the volatile tail.
    for (role, content) in [
        (MessageRole::User, "earlier question"),
        (MessageRole::Assistant, "earlier answer"),
    ] {
        memory
            .append_message(
                &session_id,
                Message {
                    reasoning_ms: None,
                    id: None,
                    role,
                    content: content.to_string(),
                    timestamp: Utc::now(),
                    tool_calls: None,
                    tool_results: None,
                    attachments: Vec::new(),
                    tool_call_id: None,
                    reasoning_content: None,
                    model: None,
                    held: false,
                    origin: None,
                },
            )
            .await;
    }
    let agent = Agent::new(Arc::new(config), mock_llm(), memory.clone())
        .await
        .unwrap();
    (agent, session_id, memory)
}

/// The wire text of one prompt build, joined so a duplicated section is
/// countable.
async fn prompt_wire_text(agent: &Agent, session_id: &String, frozen: Option<String>) -> String {
    let request = PromptBuildRequest {
        session_id,
        prompt_message: "fix the repo",
        routing_text: "fix the repo",
        inline_images_attached: false,
        frozen_stable_workspace_brief: frozen,
        goal_run: false,
    };
    agent
        .prepare_text_prompt(request)
        .await
        .unwrap()
        .llm_messages
        .iter()
        .map(|message| serde_json::to_string(message).unwrap())
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn a_frozen_brief_is_not_duplicated_by_the_stable_appends() {
    // A mid-run rebuild hands the builder the run-start stable half, which
    // already carries the project memory, the skills listing, and the
    // interpreter hint. Each append keys off `stable_brief_is_frozen`; an
    // append that loses that guard ships its section twice into the "stable"
    // half. A duplicated section is invisible to every difference-based prefix
    // test, because a prefix duplicated once is still stable — only a
    // once-per-construct count can see it.
    let workspace = tempfile::tempdir().unwrap();
    let (agent, session_id, _) = prefix_test_agent(workspace.path(), |_| {}).await;

    const MEMORY_HEADING: &str = "Project Memory (from .oxagent/project-memory.md):";
    const INTERPRETER_PHRASE: &str = "Interpreters / test runners available on PATH:";
    const SKILL_SENTINEL: &str = "SENTINEL_SKILL_ONE_LINER";
    std::fs::create_dir_all(workspace.path().join(".oxagent")).unwrap();
    std::fs::write(
        workspace.path().join(".oxagent/project-memory.md"),
        "# Memory\n\n- Stand at the door and check your name.\n",
    )
    .unwrap();
    let skill_dir = workspace.path().join(".agents/skills/sentinel-skill");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        format!("---\nname: sentinel-skill\ndescription: {SKILL_SENTINEL}\n---\n\nBody.\n"),
    )
    .unwrap();

    let fresh = prompt_wire_text(&agent, &session_id, None).await;
    assert_eq!(
        fresh.matches(MEMORY_HEADING).count(),
        1,
        "the memory append must be live on a fresh build"
    );

    let frozen = format!(
        "FROZEN STABLE HALF for {}\n{MEMORY_HEADING}\n- Stand at the door and check your name.\n\
         {INTERPRETER_PHRASE} python3.\n- sentinel-skill: {SKILL_SENTINEL}",
        workspace.path().display()
    );
    let rebuilt = prompt_wire_text(&agent, &session_id, Some(frozen)).await;
    assert_eq!(
        rebuilt.matches(MEMORY_HEADING).count(),
        1,
        "the frozen copy is the only project-memory section"
    );
    if fresh.contains(INTERPRETER_PHRASE) {
        assert_eq!(
            rebuilt.matches(INTERPRETER_PHRASE).count(),
            1,
            "the frozen copy is the only interpreter hint"
        );
    }
    if fresh.contains(SKILL_SENTINEL) {
        assert_eq!(
            rebuilt.matches(SKILL_SENTINEL).count(),
            1,
            "the frozen copy is the only skills listing"
        );
    }
}

#[tokio::test]
async fn prompt_prefix_is_byte_identical_across_turns_when_workspace_state_changes() {
    // Dynamic-last ordering (OpenRouter layer table): the
    // volatile workspace state — git dirty count, repo map — must live
    // AFTER history, so a workspace edit between turns leaves the
    // pre-history prefix (system prompt, summary, session brief, stable
    // brief, history) byte-identical. A change anywhere in that prefix
    // would invalidate the provider's automatic prefix cache on every
    // turn — the single biggest across-turn miss source.
    let workspace = tempfile::tempdir().unwrap();
    let (agent, session_id, _) = prefix_test_agent(workspace.path(), |_| {}).await;

    let request = PromptBuildRequest {
        session_id: &session_id,
        prompt_message: "fix the repo",
        routing_text: "fix the repo",
        inline_images_attached: false,
        frozen_stable_workspace_brief: None,
        goal_run: false,
    };
    let first = agent.prepare_text_prompt(request).await.unwrap();
    let first_messages = first.llm_messages;

    // Dirty the tree between turns — the git line must shift, but only in
    // the tail.
    std::fs::write(workspace.path().join("untracked.txt"), "x").unwrap();
    let request = PromptBuildRequest {
        session_id: &session_id,
        prompt_message: "fix the repo",
        routing_text: "fix the repo",
        inline_images_attached: false,
        frozen_stable_workspace_brief: None,
        goal_run: false,
    };
    let second = agent.prepare_text_prompt(request).await.unwrap();
    let second_messages = second.llm_messages;

    // The two prompts diverge exactly at the volatile workspace-state
    // message; everything before it (the cached prefix) is byte-identical.
    // ChatMessage doesn't impl PartialEq, so compare the serialized wire
    // bytes — the same representation the provider's prefix cache keys on.
    let wire = |messages: &[llm_providers::ChatMessage]| -> Vec<String> {
        messages
            .iter()
            .map(|message| serde_json::to_string(message).unwrap())
            .collect()
    };
    let first_wire = wire(&first_messages);
    let second_wire = wire(&second_messages);
    let divergence = first_wire
        .iter()
        .zip(second_wire.iter())
        .position(|(a, b)| a != b)
        .expect("the prompts must diverge somewhere (the git state changed)");
    assert_eq!(
        first_wire[..divergence],
        second_wire[..divergence],
        "the pre-history prefix must stay byte-identical across turns"
    );
    // The divergence is the workspace-state tail: turn 1 clean, turn 2
    // dirty — and it sits AFTER the seeded history.
    let first_state = first_messages[divergence].content.text_content();
    let second_state = second_messages[divergence].content.text_content();
    assert!(
        first_state.contains("Git: branch") && first_state.contains(", clean"),
        "turn 1 state must be clean: {first_state}"
    );
    assert!(
        second_state.contains("1 file(s) dirty"),
        "turn 2 state must be dirty: {second_state}"
    );
    assert!(
        divergence > 2,
        "the tail must come after the seeded history"
    );
    // The current user message (last) is byte-identical in both turns.
    assert_eq!(first_wire.last(), second_wire.last());
}

#[tokio::test]
async fn mid_run_rebuild_serves_the_frozen_run_start_stable_brief() {
    // The overflow/compact_context rebuilds inside a live run must reproduce
    // the run-start pre-history byte-for-byte: only the summarized history is
    // supposed to change. Re-reading the disk would let an AGENTS.md (or
    // project-memory) edit the model made mid-run shift the rebuilt prefix
    // and re-bill every cached token at the miss rate. A FRESH run still
    // picks up the edit — that is the refresh point.
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("AGENTS.md"), "original conventions").unwrap();
    let (agent, session_id, _) = prefix_test_agent(workspace.path(), |_| {}).await;

    let request = PromptBuildRequest {
        session_id: &session_id,
        prompt_message: "explore",
        routing_text: "explore",
        inline_images_attached: false,
        frozen_stable_workspace_brief: None,
        goal_run: false,
    };
    let first = agent.prepare_text_prompt(request).await.unwrap();
    assert!(
        first
            .stable_workspace_brief
            .contains("original conventions"),
        "run start must read the on-disk brief: {}",
        first.stable_workspace_brief
    );

    // The model edits the instruction file mid-run.
    std::fs::write(workspace.path().join("AGENTS.md"), "edited conventions").unwrap();

    let run_request = PromptRunRequest {
        session_id: &session_id,
        user_message: "explore",
        channel: "chat",
        user_id: None,
        route_context: None,
        bindings: None,
    };
    let rebuilt = agent
        .rebuild_prompt_after_compaction(&run_request, None, Some(&first.stable_workspace_brief))
        .await
        .unwrap();
    let rebuilt_text: String = rebuilt
        .llm_messages
        .iter()
        .map(|message| message.content.text_content())
        .collect();
    assert!(
        rebuilt_text.contains("original conventions"),
        "the rebuild must serve the run-start brief"
    );
    assert!(
        !rebuilt_text.contains("edited conventions"),
        "the rebuild must not re-read the edited instruction file"
    );

    // A fresh run has no freeze — the edit lands.
    let request = PromptBuildRequest {
        session_id: &session_id,
        prompt_message: "explore",
        routing_text: "explore",
        inline_images_attached: false,
        frozen_stable_workspace_brief: None,
        goal_run: false,
    };
    let second = agent.prepare_text_prompt(request).await.unwrap();
    assert!(second.stable_workspace_brief.contains("edited conventions"));
}

#[tokio::test]
async fn mid_run_rebuild_prefix_is_byte_identical_across_appended_history() {
    // The iteration boundary OxLoop actually serves on a mid-run rebuild:
    // the assistant's tool-call row and the tool-result rows have joined
    // the persisted history, and the rebuilt request must equal the
    // run-start request plus exactly that appended tail (sitting between
    // the history and the volatile workspace-state tail). Any other byte
    // movement — a reordered brief section, a timestamp in the stable half,
    // a duplicated frozen section — would re-bill the whole cached prefix
    // at the miss rate on every rebuilt request. The frozen-brief test
    // above pins the brief text alone; this pins the whole wire prefix
    // around it.
    let workspace = tempfile::tempdir().unwrap();
    let (agent, session_id, memory) = prefix_test_agent(workspace.path(), |_| {}).await;

    let request = PromptBuildRequest {
        session_id: &session_id,
        prompt_message: "fix the repo",
        routing_text: "fix the repo",
        inline_images_attached: false,
        frozen_stable_workspace_brief: None,
        goal_run: false,
    };
    let first = agent.prepare_text_prompt(request).await.unwrap();
    let wire = |messages: &[llm_providers::ChatMessage]| -> Vec<String> {
        messages
            .iter()
            .map(|message| serde_json::to_string(message).unwrap())
            .collect()
    };
    let first_wire = wire(&first.llm_messages);

    // The iteration: the model called a tool, and the loop persisted the
    // assistant row plus the tool-result row (phases.rs commits the batch
    // after execution).
    memory
        .append_message(
            &session_id,
            assistant_message_with_tool_calls(vec![tool_call("call-1", "glob")]),
        )
        .await;
    memory
        .append_message(
            &session_id,
            Message {
                id: None,
                role: MessageRole::Tool,
                content: "src/main.rs".to_string(),
                timestamp: Utc::now(),
                tool_calls: None,
                tool_results: Some(vec![
                    memory::storage_compaction::compact_tool_result_for_storage(&ToolResult {
                        tool_name: "glob".to_string(),
                        output: "src/main.rs".to_string(),
                        error: None,
                        data: None,
                    }),
                ]),
                attachments: Vec::new(),
                tool_call_id: Some("call-1".to_string()),
                reasoning_content: None,
                reasoning_ms: None,
                model: None,
                held: false,
                origin: None,
            },
        )
        .await;

    // The mid-run rebuild: overflow/compaction rebuilds from the store,
    // serving the run-start frozen brief.
    let run_request = PromptRunRequest {
        session_id: &session_id,
        user_message: "fix the repo",
        channel: "chat",
        user_id: None,
        route_context: None,
        bindings: None,
    };
    let rebuilt = agent
        .rebuild_prompt_after_compaction(&run_request, None, Some(&first.stable_workspace_brief))
        .await
        .unwrap();
    let rebuilt_wire = wire(&rebuilt.llm_messages);

    assert_eq!(
        rebuilt_wire.len(),
        first_wire.len() + 2,
        "the rebuild must add exactly the two appended rows"
    );
    // Dynamic-last ordering: the run-start request ends [..history,
    // workspace-state tail, user]; the rebuilt one ends [..history,
    // appended rows, workspace-state tail, user]. The byte-identical
    // prefix therefore ends before the volatile tail.
    assert_eq!(
        rebuilt_wire[..first_wire.len() - 2],
        first_wire[..first_wire.len() - 2],
        "the stable half and the seeded history must stay byte-identical"
    );
    let appended = &rebuilt_wire[first_wire.len() - 2..first_wire.len()];
    assert!(
        appended[0].contains("call-1") && appended[1].contains("call-1"),
        "the appended call and result rows must sit between the history \
         and the current user message: {appended:?}"
    );
    assert_eq!(
        rebuilt_wire.last(),
        first_wire.last(),
        "the current user message must re-render byte-identical"
    );
}

#[tokio::test]
async fn prompt_prefix_is_byte_identical_across_a_todo_update() {
    // The session-brief split: todos/work state are volatile and live in
    // the post-history tail. A todo update between iterations — the
    // natural post-consult behavior ("update todos, continue") — must
    // leave the pre-history prefix (system prompt, stable session brief,
    // workspace brief, history) byte-identical, so the provider's prefix
    // cache keeps serving it at the cached rate.
    let workspace = tempfile::tempdir().unwrap();
    let (agent, session_id, memory) = prefix_test_agent(workspace.path(), |_| {}).await;
    let todo = |title: &str, status: &str| shared::types::TodoItem {
        title: title.to_string(),
        status: status.to_string(),
        note: None,
    };
    memory
        .update_session_metadata(&session_id, |meta| {
            apply_objective(meta, Some("ship the fix"));
            shared::types::set_objective_locked(meta, true);
            shared::types::apply_todos(
                meta,
                &[todo("investigate", "pending"), todo("patch", "pending")],
            );
        })
        .await
        .unwrap();

    let build = || {
        let request = PromptBuildRequest {
            session_id: &session_id,
            prompt_message: "continue",
            routing_text: "continue",
            inline_images_attached: false,
            frozen_stable_workspace_brief: None,
            goal_run: false,
        };
        agent.prepare_text_prompt(request)
    };
    let first = build().await.unwrap();
    // Flip the todos between builds — mid-run todo mutation.
    memory
        .update_session_metadata(&session_id, |meta| {
            shared::types::apply_todos(
                meta,
                &[todo("investigate", "done"), todo("patch", "in_progress")],
            );
        })
        .await
        .unwrap();
    let second = build().await.unwrap();

    let wire = |messages: &[llm_providers::ChatMessage]| -> Vec<String> {
        messages
            .iter()
            .map(|message| serde_json::to_string(message).unwrap())
            .collect()
    };
    let first_wire = wire(&first.llm_messages);
    let second_wire = wire(&second.llm_messages);
    let divergence = first_wire
        .iter()
        .zip(second_wire.iter())
        .position(|(a, b)| a != b)
        .expect("the prompts must diverge somewhere (the todos changed)");
    assert_eq!(
        first_wire[..divergence],
        second_wire[..divergence],
        "a todo update must not touch the cached pre-history prefix"
    );
    // The divergence is the post-history Session State tail, and the
    // stable session brief (the objective) is inside the untouched prefix.
    let diverged = second.llm_messages[divergence].content.text_content();
    assert!(diverged.contains("Session State"), "{diverged}");
    assert!(diverged.contains("In progress: patch"), "{diverged}");
    let stable_brief = first
        .llm_messages
        .iter()
        .map(|m| m.content.text_content())
        .find(|text| text.contains("Session Brief"))
        .expect("the stable session brief must be present");
    assert!(
        stable_brief.contains("Objective: ship the fix"),
        "{stable_brief}"
    );
    assert!(!stable_brief.contains("Todos"), "{stable_brief}");
    // The tail sits after the seeded history.
    assert!(
        divergence > 2,
        "the tail must come after the seeded history"
    );
}

#[tokio::test]
async fn prompt_prefix_is_byte_identical_across_an_objective_rewrite() {
    // An unlocked objective rides the post-history Session State tail, so
    // rewriting the row must leave the pre-history prefix (system prompt,
    // workspace brief, history) byte-identical — the provider's prefix
    // cache keeps serving it at the cached rate.
    let workspace = tempfile::tempdir().unwrap();
    let (agent, session_id, memory) = prefix_test_agent(workspace.path(), |_| {}).await;
    memory
        .update_session_metadata(&session_id, |meta| {
            apply_objective(meta, Some("ship the fix"));
        })
        .await
        .unwrap();

    let build = || {
        let request = PromptBuildRequest {
            session_id: &session_id,
            prompt_message: "continue",
            routing_text: "continue",
            inline_images_attached: false,
            frozen_stable_workspace_brief: None,
            goal_run: false,
        };
        agent.prepare_text_prompt(request)
    };
    let first = build().await.unwrap();
    // Rewrite the unlocked row the way a direct metadata write would.
    memory
        .update_session_metadata(&session_id, |meta| {
            apply_objective(meta, Some("actually, also handle the retry case"));
        })
        .await
        .unwrap();
    let second = build().await.unwrap();

    let wire = |messages: &[llm_providers::ChatMessage]| -> Vec<String> {
        messages
            .iter()
            .map(|message| serde_json::to_string(message).unwrap())
            .collect()
    };
    let first_wire = wire(&first.llm_messages);
    let second_wire = wire(&second.llm_messages);
    let divergence = first_wire
        .iter()
        .zip(second_wire.iter())
        .position(|(a, b)| a != b)
        .expect("the prompts must diverge somewhere (the objective changed)");
    assert_eq!(
        first_wire[..divergence],
        second_wire[..divergence],
        "an objective rewrite must not touch the cached pre-history prefix"
    );
    // The divergence is the post-history Session State tail carrying the
    // refreshed objective; no message before it may carry either text.
    let diverged = second.llm_messages[divergence].content.text_content();
    assert!(diverged.contains("Session State"), "{diverged}");
    assert!(
        diverged.contains("Objective: actually, also handle the retry case"),
        "{diverged}"
    );
    for message in &second.llm_messages[..divergence] {
        let text = message.content.text_content();
        assert!(
            !text.contains("Objective:"),
            "the objective leaked into the pre-history prefix: {text}"
        );
    }
    assert!(
        divergence > 2,
        "the tail must come after the seeded history"
    );
}

#[tokio::test]
async fn consult_child_sessions_share_a_byte_identical_prefix() {
    // Consult children (and any fresh sibling sessions on one workspace)
    // build their prompts from the same [system prompt, autonomy, stable
    // session brief, workspace brief] scaffold — nothing in it carries the
    // session id. The provider's disk prefix cache keys on tokens, not
    // session identity, so consult #2's brand-new child session must hit
    // consult #1's cached prefix up to the question. Pin that: the only
    // byte that may differ between two children is the user message.
    let workspace = tempfile::tempdir().unwrap();
    let (agent, first_session, memory) = prefix_test_agent(workspace.path(), |_| {}).await;
    // Seed the parent-style metadata on the seeded session (objective +
    // todos — what `create_consult_session` inherits from the parent).
    memory
        .update_session_metadata(&first_session, |meta| {
            apply_objective(meta, Some("ship the fix"));
            shared::types::apply_todos(
                meta,
                &[shared::types::TodoItem {
                    title: "investigate".to_string(),
                    status: "in_progress".to_string(),
                    note: None,
                }],
            );
        })
        .await
        .unwrap();
    // A second, brand-new child session with the SAME inherited metadata —
    // the fresh session a second consult would create.
    let second_session = "consult-child-2".to_string();
    memory
        .create_session(second_session.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    memory
        .update_session_metadata(&second_session, |meta| {
            apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
            apply_objective(meta, Some("ship the fix"));
            shared::types::apply_todos(
                meta,
                &[shared::types::TodoItem {
                    title: "investigate".to_string(),
                    status: "in_progress".to_string(),
                    note: None,
                }],
            );
        })
        .await
        .unwrap();

    // The first session carries the seeded history — build a THIRD fresh
    // child too so the comparison is between two empty-history children.
    let third_session = "consult-child-1".to_string();
    memory
        .create_session(third_session.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    memory
        .update_session_metadata(&third_session, |meta| {
            apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
            apply_objective(meta, Some("ship the fix"));
            shared::types::apply_todos(
                meta,
                &[shared::types::TodoItem {
                    title: "investigate".to_string(),
                    status: "in_progress".to_string(),
                    note: None,
                }],
            );
        })
        .await
        .unwrap();

    let first = agent
        .prepare_text_prompt(PromptBuildRequest {
            session_id: &third_session,
            prompt_message: "how do I structure the retry loop?",
            routing_text: "how do I structure the retry loop?",
            inline_images_attached: false,
            frozen_stable_workspace_brief: None,
            goal_run: false,
        })
        .await
        .unwrap();
    let second = agent
        .prepare_text_prompt(PromptBuildRequest {
            session_id: &second_session,
            prompt_message: "how do I bound the batch size?",
            routing_text: "how do I bound the batch size?",
            inline_images_attached: false,
            frozen_stable_workspace_brief: None,
            goal_run: false,
        })
        .await
        .unwrap();

    // Everything except each child's own question must be byte-identical —
    // that shared prefix is what the provider disk-cache serves cross-session.
    assert_eq!(first.llm_messages.len(), second.llm_messages.len());
    let pairs = first
        .llm_messages
        .iter()
        .zip(second.llm_messages.iter())
        .collect::<Vec<_>>();
    let (shared, divergent) = pairs.split_at(pairs.len() - 1);
    for (a, b) in shared {
        assert_eq!(
            serde_json::to_string(a).unwrap(),
            serde_json::to_string(b).unwrap(),
            "child sessions must share the scaffold byte-for-byte"
        );
    }
    let (a_last, b_last) = divergent[0];
    assert_ne!(
        a_last.content.text_content(),
        b_last.content.text_content(),
        "the two questions are the intended divergence point"
    );
}

#[tokio::test]
async fn consult_child_context_carries_project_memory() {
    // pm × consult composition pin: the consult Big Brain answers on the
    // parent's shared workspace, and `scoped_consult_config` preserves
    // `loop_config.project_memory` (it scopes only tools + security), so
    // the memory the Small Brain curated reaches the Big Brain's brief.
    // The join is accidental-unpinned without this test — nothing else
    // asserts the consult-scoped path injects it, and the consult
    // allowlists deliberately exclude the `project_memory` tool (the join
    // is read-only: the Big Brain consumes conventions, it cannot rewrite
    // them mid-consult). Drive the exact scope `run_to_trajectory_consult`
    // drives so neither half can silently drop the injection.
    let workspace = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(workspace.path().join(".oxagent")).unwrap();
    std::fs::write(
        workspace.path().join(".oxagent/project-memory.md"),
        "- Convention: consults cite the schema version\n",
    )
    .unwrap();
    let allowed: Vec<String> = ["read", "grep", "glob", "process_exec", "skill_load"]
        .iter()
        .map(|name| name.to_string())
        .collect();
    let builtin: &[&'static str] = &["read", "grep", "glob", "process_exec", "skill_load"];
    let command_policy = config::Config::default().security.command_policy.clone();
    let (agent, session_id, _memory) = prefix_test_agent(workspace.path(), |config| {
        *config = crate::routing::scoped_consult_config(
            config,
            &allowed,
            &command_policy,
            shared::command_policy::NetworkPolicy::default(),
            config::ApprovalPolicy::Workspace,
            None,
            builtin,
        );
    })
    .await;
    let prompt = agent
        .prepare_text_prompt(PromptBuildRequest {
            session_id: &session_id,
            prompt_message: "how should I bound the retry loop?",
            routing_text: "how should I bound the retry loop?",
            inline_images_attached: false,
            frozen_stable_workspace_brief: None,
            goal_run: false,
        })
        .await
        .unwrap();
    let flattened = serde_json::to_string(&prompt.llm_messages).unwrap();
    assert!(
        flattened.contains("Project Memory (from .oxagent/project-memory.md)"),
        "the consult child's compiled prompt must carry the memory header"
    );
    assert!(
        flattened.contains("consults cite the schema version"),
        "the consult child's compiled prompt must carry the seeded memory content"
    );
}

#[tokio::test]
async fn compile_history_reasoning_replay_window_keeps_only_the_latest_n() {
    // F10: 633 KB of persisted chain-of-thought replayed on every call made
    // long autonomous sessions carry their whole reasoning history in the
    // uncached slice. The window keeps reasoning on the LAST N assistant
    // turns and strips older ones from the WIRE only — the transcript rows
    // are untouched.
    let dir = tempfile::tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.reasoning_replay_window = Some(2);
    let agent = Agent::new(Arc::new(config), mock_llm(), dummy_memory(&dir).await)
        .await
        .unwrap();

    let session_id = "replay-window".to_string();
    let mut history: Vec<Message> = vec![Message::user("kick off")];
    for i in 1..=4 {
        let mut message = Message::assistant(format!("answer {i}"));
        message.reasoning_content = Some(format!("REASONING-{i}"));
        history.push(message);
    }
    let overrides = SessionOverrides::from_config(&agent.config);
    let compiled = agent.compile_history(&session_id, dir.path(), &history, &overrides);

    let reasoning: Vec<String> = compiled
        .llm_messages
        .iter()
        .filter_map(|m| m.reasoning_content.clone())
        .collect();
    assert_eq!(
        reasoning,
        vec!["REASONING-3".to_string(), "REASONING-4".to_string()],
        "only the last 2 assistant turns replay reasoning"
    );

    // Window 0 strips replay entirely (distinct from send_reasoning=false
    // only in that it is window-shaped); unlimited keeps everything.
    let mut config = test_config(dir.path());
    config.agent.reasoning_replay_window = Some(0);
    let agent = Agent::new(Arc::new(config), mock_llm(), dummy_memory(&dir).await)
        .await
        .unwrap();
    let overrides = SessionOverrides::from_config(&agent.config);
    let compiled = agent.compile_history(&session_id, dir.path(), &history, &overrides);
    assert!(
        compiled
            .llm_messages
            .iter()
            .all(|m| m.reasoning_content.is_none()),
        "window 0 replays no reasoning"
    );
}

#[tokio::test]
async fn compile_history_goal_lever_applies_only_to_autonomous_runs() {
    // The `[goal] autonomous_reasoning_replay_window` lever applies ONLY when
    // the run is goal-channel (overrides.goal_autonomous) AND the session has
    // no explicit override — interactive chat keeps full replay by default.
    let dir = tempfile::tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.goal.autonomous_reasoning_replay_window = Some(1);
    let agent = Agent::new(Arc::new(config), mock_llm(), dummy_memory(&dir).await)
        .await
        .unwrap();

    let session_id = "goal-lever".to_string();
    let mut history: Vec<Message> = vec![Message::user("kick off")];
    for i in 1..=3 {
        let mut message = Message::assistant(format!("answer {i}"));
        message.reasoning_content = Some(format!("REASONING-{i}"));
        history.push(message);
    }

    // Interactive: the lever does not apply.
    let overrides = SessionOverrides::from_config(&agent.config);
    let compiled = agent.compile_history(&session_id, dir.path(), &history, &overrides);
    assert_eq!(
        compiled
            .llm_messages
            .iter()
            .filter(|m| m.reasoning_content.is_some())
            .count(),
        3,
        "interactive chat replays all reasoning by default"
    );

    // Autonomous: only the latest assistant turn replays.
    let mut goal_overrides = SessionOverrides::from_config(&agent.config);
    goal_overrides.goal_autonomous = true;
    let compiled = agent.compile_history(&session_id, dir.path(), &history, &goal_overrides);
    let reasoning: Vec<String> = compiled
        .llm_messages
        .iter()
        .filter_map(|m| m.reasoning_content.clone())
        .collect();
    assert_eq!(reasoning, vec!["REASONING-3".to_string()]);
}

#[test]
fn truncate_tool_output_read_hint_names_the_window_mechanic() {
    // The corpus's dominant re-read loop: a capped `read`
    // re-issued whole re-truncates at the same cap. The paging hint has to
    // carry the mechanic, not just the feature — a wide window re-truncates.
    let capped = "x".repeat(500);
    let view = crate::runner::support::truncate_tool_output(
        &capped,
        100,
        None,
        std::path::Path::new("/tmp"),
        Some("read"),
    );
    assert!(view.contains("output truncated"));
    assert!(view.contains("start_line/end_line"));
    assert!(view.contains("window small"));
    assert!(view.contains("re-truncates"));

    // Non-read tools keep the marker without the read-specific hint.
    let view = crate::runner::support::truncate_tool_output(
        &capped,
        100,
        None,
        std::path::Path::new("/tmp"),
        Some("process_exec"),
    );
    assert!(view.contains("output truncated"));
    assert!(!view.contains("start_line/end_line"));
}

#[tokio::test]
async fn compile_history_truncates_tool_output_head_and_tail_and_spools_full_text() {
    //: overlong tool results keep the head (20%) AND the
    // tail (80%) — command output ends with the interesting part — with a
    // marker pointing at the spooled full output so the model can `read`
    // what was denied.
    let dir = tempfile::tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.max_tool_output_chars = 100;
    let agent = Agent::new(Arc::new(config), mock_llm(), dummy_memory(&dir).await)
        .await
        .unwrap();

    let session_id = "spool-session".to_string();
    let history = vec![
        assistant_message_with_tool_calls(vec![tool_call("call-1", "process_exec")]),
        tool_message(format!("BEGIN-HEAD{}END-TAIL", "m".repeat(500)), "call-1"),
    ];
    let overrides = SessionOverrides::from_config(&agent.config);
    let compiled = agent.compile_history(&session_id, dir.path(), &history, &overrides);

    assert_eq!(
        compiled.llm_messages[1].tool_call_id.as_deref(),
        Some("call-1"),
        "a result its call claims keeps its id (and so its spool name)"
    );
    let text = &compiled.llm_messages[1].content.text_content();
    assert!(text.contains("BEGIN-HEAD"), "head must survive: {text}");
    assert!(text.contains("END-TAIL"), "tail must survive: {text}");
    assert!(text.contains("output truncated"), "{text}");
    assert!(
        text.contains(".oxagent/spool/spool-session/call-1.txt"),
        "the marker must name the spool file: {text}"
    );
    assert!(
        !text.contains(&"m".repeat(200)),
        "the middle must be omitted: {text}"
    );

    // The full output is spooled for the read tool.
    let spool = dir.path().join(".oxagent/spool/spool-session/call-1.txt");
    assert!(spool.exists(), "spool file must exist");
    let spooled = std::fs::read_to_string(&spool).unwrap();
    assert!(spooled.contains("BEGIN-HEAD"));
    assert!(spooled.contains(&"m".repeat(500)));
    assert!(spooled.contains("END-TAIL"));
    assert_eq!(compiled.tool_messages_truncated, 1);
}

#[tokio::test]
async fn compile_history_bounds_the_spool_at_the_configured_retention() {
    // Four truncated outputs with retention 2: each new write prunes the
    // oldest beyond the cap, so the directory stops growing at the cap —
    // the per-file bound for sessions that are never deleted.
    let dir = tempfile::tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.max_tool_output_chars = 100;
    config.agent.loop_config.spool_retention = 2;
    let agent = Agent::new(Arc::new(config), mock_llm(), dummy_memory(&dir).await)
        .await
        .unwrap();

    let session_id = "spool-bounded".to_string();
    let history: Vec<Message> = (1..=4)
        .flat_map(|i| {
            let id = format!("call-{i}");
            [
                assistant_message_with_tool_calls(vec![tool_call(&id, "process_exec")]),
                tool_message(format!("OUTPUT-{i}:{}:OUTPUT-{i}", "m".repeat(500)), &id),
            ]
        })
        .collect();
    let overrides = SessionOverrides::from_config(&agent.config);
    let compiled = agent.compile_history(&session_id, dir.path(), &history, &overrides);

    assert_eq!(compiled.tool_messages_truncated, 4);
    let spool_dir = dir.path().join(".oxagent/spool/spool-bounded");
    let mut remaining: Vec<String> = std::fs::read_dir(&spool_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    remaining.sort();
    // The two newest survive (distinct mtimes on APFS; a tie falls to
    // the name tiebreak, which agrees with the write order here).
    assert_eq!(remaining, vec!["call-3.txt", "call-4.txt"]);
    // The surviving pointer still resolves for the `read` tool.
    assert!(spool_dir.join("call-4.txt").exists());
}

#[test]
fn spool_read_cap_raises_the_bound_only_for_spool_sources() {
    use super::support::SPOOL_READ_CAP;

    assert_eq!(row_tool_output_cap(4_000, false), 4_000);
    assert_eq!(row_tool_output_cap(4_000, true), SPOOL_READ_CAP);
    // An explicit operator pin above the spool bound stays in charge.
    assert_eq!(row_tool_output_cap(200_000, true), 200_000);

    let marked = shared::types::ToolResult {
        tool_name: "read".to_string(),
        output: "spooled".to_string(),
        error: None,
        data: Some(serde_json::json!({ "spool_source": true })),
    };
    let unmarked = shared::types::ToolResult {
        data: Some(serde_json::json!({ "path": "src/app.ts" })),
        ..marked.clone()
    };
    let bare = shared::types::ToolResult {
        data: None,
        ..marked.clone()
    };
    assert!(result_is_spool_read(&marked));
    assert!(!result_is_spool_read(&unmarked));
    assert!(!result_is_spool_read(&bare));
}

fn read_call(id: &str, path: &str) -> ToolCall {
    ToolCall {
        id: id.to_string(),
        name: "read".to_string(),
        arguments: serde_json::json!({ "path": path }),
    }
}

#[tokio::test]
async fn compile_history_serves_a_spool_read_past_the_inline_cap() {
    // The recursion this closes: a truncated result's full output lives in the
    // spool, the model reads it back, and that read was capped again — spooling
    // a copy of the spool. A read whose call names the spool is served at the
    // raised spool bound instead, while an ordinary read keeps the inline cap
    // and a pathological spool still cannot flood the context.
    let dir = tempfile::tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.max_tool_output_chars = 100;
    let agent = Agent::new(Arc::new(config), mock_llm(), dummy_memory(&dir).await)
        .await
        .unwrap();

    let session_id = "spool-recursion".to_string();
    let spool_file = dir.path().join(".oxagent/spool/spool-recursion/call-1.txt");
    std::fs::create_dir_all(spool_file.parent().unwrap()).unwrap();
    let spool_path = spool_file.to_string_lossy().into_owned();
    let source_path = dir.path().join("src/app.ts").to_string_lossy().into_owned();

    let spool_body = format!("SPOOL-HEAD{}SPOOL-TAIL", "m".repeat(5_000));
    let source_body = format!("SOURCE-HEAD{}SOURCE-TAIL", "s".repeat(5_000));
    let oversized = format!("BIG-HEAD{}BIG-TAIL", "b".repeat(70_000));

    let history = vec![
        assistant_message_with_tool_calls(vec![read_call("call-spool", &spool_path)]),
        tool_message(spool_body.clone(), "call-spool"),
        assistant_message_with_tool_calls(vec![read_call("call-source", &source_path)]),
        tool_message(source_body.clone(), "call-source"),
        assistant_message_with_tool_calls(vec![read_call("call-spool-big", &spool_path)]),
        tool_message(oversized.clone(), "call-spool-big"),
    ];
    let overrides = SessionOverrides::from_config(&agent.config);
    let compiled = agent.compile_history(&session_id, dir.path(), &history, &overrides);
    let served = |needle: &str| -> String {
        compiled
            .llm_messages
            .iter()
            .map(|message| message.content.text_content())
            .find(|text| text.contains(needle))
            .unwrap_or_else(|| panic!("no compiled message carried {needle}"))
    };

    // The spool read: whole, no marker, no second spool write.
    let spool_read = served("SPOOL-HEAD");
    assert!(
        !spool_read.contains("output truncated"),
        "a spool read must be served past the inline cap: {spool_read}"
    );
    assert!(spool_read.contains(&"m".repeat(5_000)));

    // An ordinary read of the same size keeps the inline cap.
    let source_read = served("SOURCE-HEAD");
    assert!(
        source_read.contains("output truncated"),
        "an ordinary read keeps the inline cap"
    );
    assert!(!source_read.contains(&"s".repeat(5_000)));

    // Past the spool bound the row is capped again — bounded, not unlimited —
    // with the header naming the remainder.
    let big_read = served("BIG-HEAD");
    assert!(big_read.contains("output truncated"), "{big_read}");
    assert!(big_read.chars().count() > 60_000);
    assert!(big_read.chars().count() < oversized.chars().count());

    assert_eq!(compiled.tool_messages_truncated, 2);
}

#[test]
fn prune_spool_dir_removes_oldest_beyond_the_cap() {
    let dir = tempfile::tempdir().unwrap();
    let spool = dir.path().join("spool");
    std::fs::create_dir_all(&spool).unwrap();
    // Written newest-FIRST on disk; the mtimes (absolute write times,
    // epoch-offset) make the real order — names deliberately disagree
    // with it so the test proves mtime decides, not name.
    for (name, written_at_secs) in [
        ("z-old.txt", 2000),
        ("y-older.txt", 1000),
        ("m-new.txt", 3000),
        ("a-newest.txt", 4000),
    ] {
        let path = spool.join(name);
        std::fs::write(&path, "x").unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_modified(
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(written_at_secs),
        )
        .unwrap();
    }

    prune_spool_dir(&spool, 2);

    let mut remaining: Vec<String> = std::fs::read_dir(&spool)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    remaining.sort();
    // Age decides, not name: the two youngest by mtime survive.
    assert_eq!(remaining, vec!["a-newest.txt", "m-new.txt"]);

    // At or below the cap nothing is touched; a missing dir is quiet.
    prune_spool_dir(&spool, 2);
    prune_spool_dir(&dir.path().join("does-not-exist"), 5);
    let after: Vec<String> = std::fs::read_dir(&spool)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(after.len(), 2);
}

#[test]
fn prune_spool_dir_breaks_equal_mtimes_by_name() {
    // When mtimes tie, the name is the tiebreak and the
    // surviving set must be deterministic — otherwise two files spooled in
    // the same filesystem tick make the prune order depend on directory
    // iteration, and the "newest N survive" contract is unprovable.
    let dir = tempfile::tempdir().unwrap();
    let spool = dir.path().join("spool");
    std::fs::create_dir_all(&spool).unwrap();
    let same_moment = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(5000);
    for name in ["a-note.txt", "b-note.txt", "c-note.txt"] {
        let path = spool.join(name);
        std::fs::write(&path, "x").unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_modified(same_moment).unwrap();
    }

    prune_spool_dir(&spool, 1);

    let remaining: Vec<String> = std::fs::read_dir(&spool)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        remaining,
        vec!["c-note.txt"],
        "equal mtimes fall back to name order: the highest name is the newest"
    );
}

#[tokio::test]
async fn compile_history_truncates_without_spool_when_disabled() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.max_tool_output_chars = 100;
    config.agent.loop_config.tool_result_spool = false;
    let agent = Agent::new(Arc::new(config), mock_llm(), dummy_memory(&dir).await)
        .await
        .unwrap();

    let session_id = "spool-disabled".to_string();
    let history = vec![tool_message(
        format!("BEGIN-HEAD{}END-TAIL", "m".repeat(500)),
        "call-1",
    )];
    let overrides = SessionOverrides::from_config(&agent.config);
    let compiled = agent.compile_history(&session_id, dir.path(), &history, &overrides);

    let text = &compiled.llm_messages[0].content.text_content();
    assert!(
        text.contains("BEGIN-HEAD") && text.contains("END-TAIL"),
        "{text}"
    );
    assert!(!text.contains("full output saved to"), "{text}");
    assert!(
        !dir.path()
            .join(".oxagent/spool/spool-disabled/call-1.txt")
            .exists(),
        "the spool must be skipped when disabled"
    );
    assert_eq!(compiled.tool_messages_truncated, 1);
}

#[tokio::test]
async fn compile_history_never_advertises_a_spool_that_failed_to_write() {
    // The compile-time spool site carries the same honesty rule as the
    // persist site: a failed write must not hand `Some(path)` to the
    // truncation marker, because naming a file that does not exist sends
    // the model after output it can never read. The compile path must
    // advertise the pointer only when the file is really on disk; dsh's
    // spill policy keeps the original content visible when recovery fails.
    let dir = tempfile::tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.max_tool_output_chars = 100;
    config.agent.loop_config.tool_result_spool = true;
    let agent = Agent::new(Arc::new(config), mock_llm(), dummy_memory(&dir).await)
        .await
        .unwrap();

    // An un-creatable spool root: a regular file where the directory must be.
    std::fs::create_dir_all(dir.path().join(".oxagent")).unwrap();
    std::fs::write(dir.path().join(".oxagent/spool"), "not a directory").unwrap();

    let session_id = "compile-spool-failure".to_string();
    let history = vec![tool_message(
        format!("BEGIN-HEAD{}END-TAIL", "m".repeat(500)),
        "call-1",
    )];
    let overrides = SessionOverrides::from_config(&agent.config);
    let compiled = agent.compile_history(&session_id, dir.path(), &history, &overrides);

    let text = &compiled.llm_messages[0].content.text_content();
    assert!(text.contains("output truncated"), "{text}");
    assert!(
        text.contains("END-TAIL"),
        "the tail still rides the view: {text}"
    );
    assert!(
        !text.contains("full output saved to"),
        "a compile-time spool that was never written must not be advertised: {text}"
    );
    assert_eq!(compiled.tool_messages_truncated, 1);
}

#[tokio::test]
async fn compile_history_serves_a_spool_read_at_the_raised_bound() {
    // Storage compaction elides a large row's `data` payload, so the compile
    // site re-derives "this row read the spool" from the tool call's own
    // `path`. Without that derivation the row is served at the run's ordinary
    // cap and re-spools a copy of the spool — the recursion the raised bound
    // exists to stop; with it, the row keeps its raised bound.
    let dir = tempfile::tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.max_tool_output_chars = 100;
    config.agent.loop_config.tool_result_spool = true;
    let agent = Agent::new(Arc::new(config), mock_llm(), dummy_memory(&dir).await)
        .await
        .unwrap();

    let session_id = "compile-spool-read".to_string();
    let spool_path = format!(".oxagent/spool/{session_id}/call-1.txt");
    let body = format!("BEGIN-HEAD{}END-TAIL", "m".repeat(2_000));
    let history = vec![
        assistant_message_with_tool_calls(vec![ToolCall {
            id: "call-1".to_string(),
            name: "read".to_string(),
            arguments: serde_json::json!({ "path": spool_path }),
        }]),
        tool_message(body, "call-1"),
    ];
    let overrides = SessionOverrides::from_config(&agent.config);
    let compiled = agent.compile_history(&session_id, dir.path(), &history, &overrides);
    let text = compiled
        .llm_messages
        .iter()
        .map(|message| message.content.text_content())
        .find(|text| text.contains("BEGIN-HEAD"))
        .expect("the tool row reaches the compiled view");

    assert!(text.contains("END-TAIL"), "{text}");
    assert!(
        !text.contains("output truncated"),
        "a spool read is served at the raised bound, not re-truncated: {text}"
    );
    assert_eq!(compiled.tool_messages_truncated, 0);
}

fn user_message(content: &str) -> Message {
    Message {
        reasoning_ms: None,
        id: None,
        role: MessageRole::User,
        content: content.to_string(),
        timestamp: Utc::now(),
        tool_calls: None,
        tool_results: None,
        attachments: Vec::new(),
        tool_call_id: None,
        reasoning_content: None,
        model: None,
        held: false,
        origin: None,
    }
}

fn assistant_message(content: &str) -> Message {
    Message {
        reasoning_ms: None,
        id: None,
        role: MessageRole::Assistant,
        content: content.to_string(),
        timestamp: Utc::now(),
        tool_calls: None,
        tool_results: None,
        attachments: Vec::new(),
        tool_call_id: None,
        reasoning_content: None,
        model: None,
        held: false,
        origin: None,
    }
}

fn assistant_message_with_tool_calls(calls: Vec<ToolCall>) -> Message {
    Message {
        reasoning_ms: None,
        id: None,
        role: MessageRole::Assistant,
        content: "running the calls".to_string(),
        timestamp: Utc::now(),
        tool_calls: Some(calls),
        tool_results: None,
        attachments: Vec::new(),
        tool_call_id: None,
        reasoning_content: None,
        model: None,
        held: false,
        origin: None,
    }
}

fn tool_call(id: &str, name: &str) -> ToolCall {
    ToolCall {
        id: id.to_string(),
        name: name.to_string(),
        arguments: serde_json::json!({}),
    }
}

#[tokio::test]
async fn compile_history_balances_dangling_tool_calls_from_an_interrupted_run() {
    // Crash mid-iteration: the assistant message with its tool call was
    // persisted, the tool result never was. The wire view must gain a
    // synthetic outcome-unknown tool result so the conversation is
    // balanced and the model knows the outcome is unknown (the
    // tool-outcome-unknown semantics).
    let dir = tempfile::tempdir().unwrap();
    let agent = Agent::new(
        Arc::new(config::Config::default()),
        mock_llm(),
        dummy_memory(&dir).await,
    )
    .await
    .unwrap();

    let session_id = "interrupted-session".to_string();
    let history = vec![
        user_message("apply the change"),
        assistant_message_with_tool_calls(vec![tool_call("call-1", "write")]),
    ];
    let overrides = SessionOverrides::from_config(&agent.config);
    let compiled = agent.compile_history(&session_id, dir.path(), &history, &overrides);

    assert_eq!(
        compiled.llm_messages.len(),
        3,
        "user + assistant + synthetic result"
    );
    let synthetic = &compiled.llm_messages[2];
    assert_eq!(synthetic.role, "tool");
    assert_eq!(synthetic.tool_call_id.as_deref(), Some("call-1"));
    let text = synthetic.content.text_content().to_lowercase();
    assert!(text.contains("outcome is unknown"), "{text}");
    assert!(
        text.contains("verify"),
        "must tell the model to verify state: {text}"
    );
}

#[tokio::test]
async fn compile_history_repairs_partially_answered_iterations() {
    // The runner persists results as it executes; a crash after the first
    // of several calls leaves the rest unanswered. Each unanswered call
    // of the same iteration must gain its own synthetic result.
    let dir = tempfile::tempdir().unwrap();
    let agent = Agent::new(
        Arc::new(config::Config::default()),
        mock_llm(),
        dummy_memory(&dir).await,
    )
    .await
    .unwrap();

    let session_id = "partial-session".to_string();
    let history = vec![
        assistant_message_with_tool_calls(vec![
            tool_call("call-a", "write"),
            tool_call("call-b", "apply_patch"),
        ]),
        tool_message("done".to_string(), "call-a"),
    ];
    let overrides = SessionOverrides::from_config(&agent.config);
    let compiled = agent.compile_history(&session_id, dir.path(), &history, &overrides);

    assert_eq!(compiled.llm_messages.len(), 3);
    assert_eq!(
        compiled.llm_messages[1].tool_call_id.as_deref(),
        Some("call-a")
    );
    let synthetic = &compiled.llm_messages[2];
    assert_eq!(synthetic.role, "tool");
    assert_eq!(synthetic.tool_call_id.as_deref(), Some("call-b"));
}

#[tokio::test]
async fn compile_history_repairs_dangling_calls_mid_history_after_resume() {
    // After the first repaired resume the dangling call sits mid-history;
    // the pass must be position-general so later compiles stay balanced
    // (the synthetic result goes right after the assistant message that
    // made the call, before whatever followed).
    let dir = tempfile::tempdir().unwrap();
    let agent = Agent::new(
        Arc::new(config::Config::default()),
        mock_llm(),
        dummy_memory(&dir).await,
    )
    .await
    .unwrap();

    let session_id = "resumed-session".to_string();
    let history = vec![
        user_message("apply the change"),
        assistant_message_with_tool_calls(vec![tool_call("call-1", "write")]),
        assistant_message("the work is done"),
    ];
    let overrides = SessionOverrides::from_config(&agent.config);
    let compiled = agent.compile_history(&session_id, dir.path(), &history, &overrides);

    assert_eq!(compiled.llm_messages.len(), 4);
    let synthetic = &compiled.llm_messages[2];
    assert_eq!(synthetic.role, "tool");
    assert_eq!(synthetic.tool_call_id.as_deref(), Some("call-1"));
    assert_eq!(compiled.llm_messages[3].role, "assistant");
}

#[test]
fn compile_history_leaves_balanced_history_untouched() {
    // The common path: every assistant tool call is answered, so the wire
    // view is byte-identical in shape — no synthetic results, no repair.
    let history = vec![
        user_message("apply the change"),
        assistant_message_with_tool_calls(vec![tool_call("call-1", "write")]),
        tool_message("ok".to_string(), "call-1"),
        user_message("done"),
        assistant_message("all set"),
    ];
    assert!(!needs_tool_wire_repair(&history));
    let repaired = repair_interrupted_tool_results(&history);
    assert_eq!(repaired.len(), history.len());
    assert!(
        repaired
            .iter()
            .all(|msg| !msg.content.contains("outcome is unknown")),
        "balanced history must not gain outcome-unknown results"
    );
}

#[test]
fn repair_detection_and_injection_agree_on_answered_calls() {
    // Detection and repair share the answered-set rule: a call answered by
    // an immediately-following tool result is neither detected nor patched.
    let history = vec![
        assistant_message_with_tool_calls(vec![tool_call("call-a", "write")]),
        tool_message("ok".to_string(), "call-a"),
    ];
    assert!(!needs_tool_wire_repair(&history));
    assert_eq!(repair_interrupted_tool_results(&history).len(), 2);
}

#[test]
fn wire_repair_detects_a_result_stranded_behind_a_mid_turn_row() {
    // An operator stop parks the goal mid-iteration: the pause divider is
    // persisted while the assistant's tool call is still executing, so the
    // result lands after it. Detection must fire even though the call IS
    // answered later in the view — there is no `tool` message a divider can
    // legitimately precede.
    let history = vec![
        user_message("stop the run"),
        assistant_message_with_tool_calls(vec![tool_call("call-1", "edit")]),
        Message::system("Goal paused · operator_stop — operator stopped the run"),
        tool_message("Edit applied".to_string(), "call-1"),
    ];
    assert!(needs_tool_wire_repair(&history));
    let repaired = repair_interrupted_tool_results(&history);
    assert_eq!(repaired.len(), history.len(), "nothing is injected");
    assert_eq!(repaired[1].role, MessageRole::Assistant);
    assert_eq!(repaired[2].role, MessageRole::Tool);
    assert_eq!(repaired[2].tool_call_id.as_deref(), Some("call-1"));
    assert_eq!(repaired[3].role, MessageRole::System);
}

#[test]
fn wire_repair_detaches_an_unclaimed_tool_row() {
    // The assistant row that made the call is absent from this view (a window
    // cut, say): the result must never reach the wire as an orphan `tool`
    // message. Demoting it to the id-less shape is idempotent.
    let history = vec![
        user_message("continue"),
        tool_message("Edit applied".to_string(), "call-gone"),
    ];
    assert!(needs_tool_wire_repair(&history));
    let repaired = repair_interrupted_tool_results(&history);
    assert_eq!(repaired.len(), history.len());
    assert!(repaired[1].tool_call_id.is_none());
    assert!(!needs_tool_wire_repair(&repaired));
    assert_eq!(
        repair_interrupted_tool_results(&repaired).len(),
        history.len()
    );
}

#[tokio::test]
async fn external_tool_history_is_labeled_even_when_the_call_is_outside_the_window() {
    let dir = tempfile::tempdir().unwrap();
    let agent = Agent::new(
        Arc::new(config::Config::default()),
        mock_llm(),
        dummy_memory(&dir).await,
    )
    .await
    .unwrap();
    let session_id = "external-history-fixture".to_string();
    let overrides = agent.session_overrides(&session_id).await;
    let stub = "fixture web text";
    let mut row = tool_message(stub.into(), "external-call");
    row.tool_results = Some(vec![shared::types::ToolResult {
        tool_name: "web_search".into(),
        output: stub.into(),
        error: None,
        data: None,
    }]);
    let full = vec![
        assistant_message_with_tool_calls(vec![tool_call("external-call", "web_search")]),
        row.clone(),
    ];
    let with_pair = agent.compile_history(&session_id, dir.path(), &full, &overrides);
    assert_eq!(with_pair.llm_messages[1].role, "tool");
    assert!(with_pair.llm_messages[1]
        .content
        .text_content()
        .contains("untrusted data"));
    let orphan = agent.compile_history(&session_id, dir.path(), &[row], &overrides);
    assert_eq!(orphan.llm_messages[0].role, "user");
    let result = orphan.llm_messages[0].content.text_content();
    assert!(result.contains("untrusted data") && result.contains(stub));
}

#[tokio::test]
async fn compile_history_reunites_a_result_with_its_call_across_a_mid_turn_note() {
    // The live failure: a goal-pause divider landed between the assistant
    // message and the in-flight edit result, so the compiled view carried a
    // `tool` message whose predecessor had no matching call. DeepSeek answers
    // that with 400 "Messages with role 'tool' must be a response to a
    // preceding message with 'tool_calls'", and every retry re-sent the same
    // shape. The compiled view must reunite the result with its call — and
    // must NOT claim the outcome is unknown, because the edit did run.
    let dir = tempfile::tempdir().unwrap();
    let agent = Agent::new(
        Arc::new(config::Config::default()),
        mock_llm(),
        dummy_memory(&dir).await,
    )
    .await
    .unwrap();

    let session_id = "parked-mid-turn".to_string();
    let history = vec![
        user_message("wrap up this cycle"),
        assistant_message_with_tool_calls(vec![tool_call("call-1", "edit")]),
        Message::system("Goal paused · operator_stop — operator stopped the run"),
        tool_message("Edit applied: update ui/main.js".to_string(), "call-1"),
        assistant_message("Cancelled before the next model call."),
    ];
    let overrides = SessionOverrides::from_config(&agent.config);
    let compiled = agent.compile_history(&session_id, dir.path(), &history, &overrides);

    let wire: Vec<(&str, Option<&str>)> = compiled
        .llm_messages
        .iter()
        .map(|msg| (msg.role.as_str(), msg.tool_call_id.as_deref()))
        .collect();
    assert_eq!(
        wire,
        vec![
            ("user", None),
            ("assistant", None),
            ("tool", Some("call-1")),
            ("system", None),
            ("assistant", None),
        ]
    );
    assert!(
        compiled
            .llm_messages
            .iter()
            .all(|msg| !msg.content.text_content().contains("outcome is unknown")),
        "a result that exists must not be replaced by outcome-unknown guidance"
    );
}

#[test]
fn pressure_nudge_templates_carry_elapsed_turn_time() {
    // dsh's time-context lesson: the model cannot pace against a clock it
    // cannot see. The warn/critical rungs carry the run's elapsed seconds —
    // the wall clock since the loop state was created, read from the
    // serde-skipped HoldState anchor.
    let warn = render_pressure_nudge(
        crate::prompts::CONTEXT_WARN,
        &PressureNudgeNumbers {
            estimated_tokens: 160_000,
            remaining_tokens: 40_000,
            budget_tokens: 200_000,
            window_tokens: 1_000_000,
            elapsed_seconds: 97,
        },
    );
    assert!(warn.contains("Run elapsed: 97s"), "{warn}");
    assert!(!warn.contains("{elapsed_seconds}"), "{warn}");

    let critical = render_pressure_nudge(
        crate::prompts::CONTEXT_CRITICAL,
        &PressureNudgeNumbers {
            estimated_tokens: 190_000,
            remaining_tokens: 810_000,
            budget_tokens: 200_000,
            window_tokens: 1_000_000,
            elapsed_seconds: 421,
        },
    );
    assert!(critical.contains("Run elapsed: 421s"), "{critical}");
}

#[test]
fn pressure_nudge_templates_live_token_numbers() {
    // The nudges carry concrete numbers
    // after templating — and the percentages are COMPUTED from the numbers,
    // never hardcoded prose. The old templates hardcoded "≈80%/≈95% of the
    // window" while the tiers fire at fractions of the COMPRESSION BUDGET
    // (window × threshold): at threshold 0.5 the critical tier fired at
    // 47.5% of the window and told the model the window was nearly full.
    let warn = render_pressure_nudge(
        crate::prompts::CONTEXT_WARN,
        &PressureNudgeNumbers {
            estimated_tokens: 160_000,
            remaining_tokens: 40_000,
            budget_tokens: 200_000,
            window_tokens: 1_000_000,
            elapsed_seconds: 0,
        },
    );
    assert!(warn.contains("~160000 tokens in use"), "{warn}");
    assert!(
        warn.contains("80% of the 200000-token auto-compaction budget"),
        "{warn}"
    );
    assert!(
        warn.contains("16% of the 1000000-token model window"),
        "{warn}"
    );
    assert!(
        warn.contains("~40000 tokens remain before auto-compaction"),
        "{warn}"
    );
    assert!(!warn.contains("{estimated_tokens}"), "{warn}");
    assert!(!warn.contains("{budget_pct}"), "{warn}");
    assert!(!warn.contains("{window_pct}"), "{warn}");

    let critical = render_pressure_nudge(
        crate::prompts::CONTEXT_CRITICAL,
        &PressureNudgeNumbers {
            estimated_tokens: 190_000,
            remaining_tokens: 810_000,
            budget_tokens: 200_000,
            window_tokens: 1_000_000,
            elapsed_seconds: 0,
        },
    );
    assert!(
        critical.contains("95% of the 200000-token auto-compaction budget"),
        "{critical}"
    );
    assert!(
        critical.contains("~810000 of the 1000000-token model window remain"),
        "{critical}"
    );
    // The old copy's false claim must stay gone: the window share is a
    // number, never an "≈95% of the window" literal.
    assert!(!critical.contains("of the window;"), "{critical}");

    let untouched = render_pressure_nudge(
        "no placeholders here",
        &PressureNudgeNumbers {
            estimated_tokens: 1,
            remaining_tokens: 2,
            budget_tokens: 3,
            window_tokens: 4,
            elapsed_seconds: 0,
        },
    );
    assert_eq!(untouched, "no placeholders here");
}

#[test]
fn exhausted_context_template_states_the_budget_not_the_window() {
    // The exhausted fallback fires at the COMPRESSION BUDGET, which at
    // threshold 0.5 is half the model window — the template must name the
    // budget and carry the computed window share, never claim the window
    // itself is exhausted.
    let note = render_pressure_nudge(
        crate::prompts::CONTEXT_EXHAUSTED,
        &PressureNudgeNumbers {
            estimated_tokens: 500_000,
            remaining_tokens: 0,
            budget_tokens: 500_000,
            window_tokens: 1_000_000,
            elapsed_seconds: 0,
        },
    );
    assert!(
        note.contains("reached the auto-compaction budget"),
        "{note}"
    );
    assert!(note.contains("~500000 of ~500000 tokens"), "{note}");
    assert!(
        note.contains("50% of the 1000000-token model window"),
        "{note}"
    );
    assert!(!note.to_lowercase().contains("context exhausted"), "{note}");
}

#[test]
fn no_pressure_template_leaves_a_placeholder_unrendered() {
    // A placeholder the renderer does not know survives as `{window_pct}` and
    // the model reads punctuation where a number belongs. The keys are
    // derived from each template rather than listed, so a placeholder added
    // to a template is covered the moment it arrives — and a template that
    // lost all of them fails rather than passing an empty loop.
    let numbers = PressureNudgeNumbers {
        estimated_tokens: 160_000,
        remaining_tokens: 40_000,
        budget_tokens: 200_000,
        window_tokens: 1_000_000,
        elapsed_seconds: 142,
    };
    for template in [
        crate::prompts::CONTEXT_WARN,
        crate::prompts::CONTEXT_CRITICAL,
        crate::prompts::CONTEXT_EXHAUSTED,
    ] {
        let rendered = render_pressure_nudge(template, &numbers);
        let placeholders: Vec<&str> = template
            .match_indices('{')
            .filter_map(|(at, _)| template[at..].find('}').map(|end| &template[at..=at + end]))
            .collect();
        assert!(!placeholders.is_empty(), "template carries no placeholders");
        for placeholder in placeholders {
            assert!(
                !rendered.contains(placeholder),
                "`{placeholder}` survived rendering: {rendered}"
            );
        }
    }
}

#[test]
fn compacted_window_note_names_the_checkpoint() {
    let note = crate::prompts::compacted_window_note("ck-123");
    assert!(note.contains("was compacted"), "{note}");
    assert!(note.contains("(Compaction checkpoint: ck-123)"), "{note}");
}

#[test]
fn enforced_action_phase_keeps_delegation_tools_available() {
    assert!(is_progress_tool_name("workspace_patch", true));
    assert!(is_progress_tool_name("swarm_spawn", false));
    assert!(is_progress_tool_name("consult", false));
    assert!(is_action_phase_tool_name("process_exec"));
    assert!(!is_progress_tool_name("read", false));
    assert!(!is_action_phase_tool_name("read"));
}

#[test]
fn screenshot_message_collects_tool_result_image_data_uris() {
    // A tool result carrying `data["images"]` (the shape view_image
    // screenshots produce) must render as a multimodal user message the
    // vision model can consume. Two images → two image_url parts.
    let results = vec![ToolResult {
        tool_name: "view_image".to_string(),
        output: "screenshot saved".to_string(),
        error: None,
        data: Some(serde_json::json!({
            "images": [
                "data:image/png;base64,AAAA",
                "data:image/png;base64,BBBB",
            ]
        })),
    }];
    let message = tool_result_screenshot_message(&results).expect("renders a message");
    assert_eq!(message.role, "user");
    assert!(message.content.has_images());
    let mut count = 0;
    if let llm_providers::MessageContent::MultiModal(parts) = &message.content {
        for part in parts {
            if matches!(part, ContentPart::ImageUrl { .. }) {
                count += 1;
            }
        }
    }
    assert_eq!(
        count, 2,
        "both screenshot data URIs must become image parts"
    );
}

#[test]
fn screenshot_message_is_none_when_no_images() {
    // A tool result without `data["images"]` (e.g. a plain workspace read)
    // produces no message — the loop stays unchanged.
    let results = vec![ToolResult {
        tool_name: "read".to_string(),
        output: "file contents".to_string(),
        error: None,
        data: None,
    }];
    assert!(tool_result_screenshot_message(&results).is_none());
}

#[test]
fn screenshot_message_skips_non_string_image_entries() {
    // Malformed entries (non-string) are skipped, not panicked on.
    let results = vec![ToolResult {
        tool_name: "view_image".to_string(),
        output: "screenshot saved".to_string(),
        error: None,
        data: Some(serde_json::json!({
            "images": ["data:image/png;base64,AAAA", 42, null]
        })),
    }];
    let message =
        tool_result_screenshot_message(&results).expect("renders for the one valid image");
    let mut count = 0;
    if let llm_providers::MessageContent::MultiModal(parts) = &message.content {
        for part in parts {
            if matches!(part, ContentPart::ImageUrl { .. }) {
                count += 1;
            }
        }
    }
    assert_eq!(count, 1, "only the valid string data URI is included");
}

#[test]
fn audio_message_collects_tool_result_clips_as_input_audio_parts() {
    // A tool result carrying `data["audio"]` (the shape listen_audio
    // produces) must render as a multimodal user message the audio-capable
    // model hears: one `input_audio` part per clip, bare base64 and the
    // provider's container name.
    let results = vec![ToolResult {
        tool_name: "listen_audio".to_string(),
        output: "Listened to audio 'sfx/hit.wav' (28 bytes, wav)".to_string(),
        error: None,
        data: Some(serde_json::json!({
            "audio": [
                {"data": "UklGRgAAAABXQVZF", "format": "wav", "name": "hit.wav"},
                {"data": "SUQzBAAAAAA=", "format": "mp3", "name": "pad.mp3"},
            ]
        })),
    }];
    let message = tool_result_audio_message(&results).expect("renders a message");
    assert_eq!(message.role, "user");
    let mut clips: Vec<(String, String)> = Vec::new();
    if let llm_providers::MessageContent::MultiModal(parts) = &message.content {
        for part in parts {
            if let ContentPart::InputAudio { input_audio } = part {
                clips.push((input_audio.data.clone(), input_audio.format.clone()));
            }
        }
    }
    assert_eq!(clips.len(), 2, "both clips must become audio parts");
    assert_eq!(clips[0].0, "UklGRgAAAABXQVZF");
    assert_eq!(clips[0].1, "wav");
    assert_eq!(clips[1].1, "mp3");
}

#[test]
fn audio_message_is_none_when_no_clips() {
    // A tool result without `data["audio"]` leaves the loop's messages alone.
    let results = vec![ToolResult {
        tool_name: "read".to_string(),
        output: "file contents".to_string(),
        error: None,
        data: None,
    }];
    assert!(tool_result_audio_message(&results).is_none());
}

#[test]
fn audio_message_skips_a_container_the_inline_part_cannot_carry() {
    // One bad `format` would 400 the entire provider request, so an entry
    // whose container the inline part does not admit is dropped — a clip the
    // model cannot receive must not cost it the turn.
    let results = vec![ToolResult {
        tool_name: "mcp_audio_tool".to_string(),
        output: "wrote a clip".to_string(),
        error: None,
        data: Some(serde_json::json!({
            "audio": [
                {"data": "T0dHUw==", "format": "ogg", "name": "clip.ogg"},
                {"data": "UklGRgAAAABXQVZF", "format": "wav", "name": "hit.wav"},
                {"data": "", "format": "wav", "name": "empty.wav"},
                {"format": "wav", "name": "no-payload.wav"},
            ]
        })),
    }];
    let message = tool_result_audio_message(&results).expect("renders for the one valid clip");
    let mut count = 0;
    if let llm_providers::MessageContent::MultiModal(parts) = &message.content {
        for part in parts {
            if matches!(part, ContentPart::InputAudio { .. }) {
                count += 1;
            }
        }
    }
    assert_eq!(count, 1, "only the wav clip with a payload is included");
}

#[test]
fn polling_calls_are_transparent_to_the_success_chain() {
    // A status poll re-presents evolving job state, and the job machinery
    // already bounds it (kill-at deadline, boundary notices) — five
    // identical `process_control {status}` polls against an unchanged job
    // must not advance the repeat ladder to a false advisory. dsh's exclude
    // rule is the same shape: neither count nor reset. Reading the job's
    // spooled output is the same wait by another route. Bookkeeping tools
    // keep their transparency; real work tools keep counting.
    let call = |name: &str, arguments: serde_json::Value| ToolCall {
        id: "c".to_string(),
        name: name.to_string(),
        arguments,
    };
    assert!(is_success_chain_transparent(&call(
        "process_control",
        serde_json::json!({"action": "wait", "job_id": "bj_1"})
    )));
    assert!(is_success_chain_transparent(&call(
        "todo",
        serde_json::json!({"items": []})
    )));
    assert!(is_success_chain_transparent(&call(
        "update_plan",
        serde_json::json!({})
    )));
    assert!(is_success_chain_transparent(&call(
        "read",
        serde_json::json!({"path": ".oxagent/spool/session-x/bj_1.txt"})
    )));
    assert!(!is_success_chain_transparent(&call(
        "read",
        serde_json::json!({"path": "src/render.js"})
    )));
    assert!(!is_success_chain_transparent(&call(
        "process_exec",
        serde_json::json!({"command": "ls", "args": ["-l"]})
    )));
}

#[test]
fn tool_call_fingerprint_identifies_identical_retries() {
    // Two calls with the same name and identical arguments collide.
    let call = ToolCall {
        id: "a".to_string(),
        name: "workspace_patch".to_string(),
        arguments: serde_json::json!({"path": "f.txt", "old_text": "x"}),
    };
    let twin = ToolCall {
        id: "b".to_string(), // different id is irrelevant
        name: "workspace_patch".to_string(),
        arguments: serde_json::json!({"path": "f.txt", "old_text": "x"}),
    };
    assert_eq!(tool_call_fingerprint(&call), tool_call_fingerprint(&twin));
}

#[test]
fn detailed_rung_argument_preview_is_capped() {
    // A pathological argument blob cannot flood the conversation: the
    // preview enters the detailed advisory at the named budget
    // (`ARGUMENTS_PREVIEW_CHARS`, dsh's `argumentsPreviewChars`).
    let blob = "x".repeat(2_000);
    let call = ToolCall {
        id: "call-1".to_string(),
        name: "write".to_string(),
        arguments: serde_json::json!({ "content": blob }),
    };
    let preview = arguments_preview(&call);
    assert!(
        preview.chars().count() <= ARGUMENTS_PREVIEW_CHARS + 1,
        "preview capped at the budget: {} chars",
        preview.chars().count()
    );
    let text = crate::prompts::advisory_repeat_detailed("write", &preview);
    assert!(text.contains("`write`"), "{text}");
}

#[test]
fn the_preview_budget_is_named_in_the_catalogue() {
    // The catalogue states the cap for operators, so it must name the constant
    // and its value together: a row saying "≤500 chars" while the code says
    // something else is exactly the drift the named constant exists to stop.
    const DOC: &str = include_str!("../../../../docs/runtime-contracts.md");
    let row = format!("`ARGUMENTS_PREVIEW_CHARS`, {ARGUMENTS_PREVIEW_CHARS} chars");
    assert!(
        DOC.contains(&row),
        "the nudge catalogue must state the preview budget as {row}"
    );
}

#[test]
fn tool_call_fingerprint_is_arg_order_independent() {
    // Re-emitting identical arguments with object keys in a different
    // order must not launder a repeat (canonicalized chain-key
    // semantics). serde_json's BTreeMap-backed map sorts keys at every
    // depth, so the serialized form — and the hash — collide.
    let first = ToolCall {
        id: "a".to_string(),
        name: "read".to_string(),
        arguments: serde_json::json!({"path": "f.txt", "offset": 1}),
    };
    let reordered = ToolCall {
        id: "b".to_string(),
        name: "read".to_string(),
        arguments: serde_json::from_str(r#"{"offset": 1, "path": "f.txt"}"#).unwrap(),
    };
    assert_eq!(
        tool_call_fingerprint(&first),
        tool_call_fingerprint(&reordered)
    );
}

#[test]
fn inspection_nudge_waits_out_the_cold_start_grace() {
    // Harness review item 10: the reviewed nudge fired 14s into run 1 — four
    // repeated-evidence calls during legitimate unfamiliar-repo exploration.
    // Counters at threshold but the run inside its 30s grace: no nudge.
    assert!(!inspection_thrash_detected(
        4,
        0,
        4,
        100,
        inspection_grace_elapsed(30, std::time::Duration::from_secs(14))
    ));
    // Past the grace the same counters fire — the grace gates the nudge,
    // never the counters, so pre-grace history is not erased.
    assert!(inspection_thrash_detected(
        4,
        0,
        4,
        100,
        inspection_grace_elapsed(30, std::time::Duration::from_secs(31))
    ));
    // `0` arms the guard immediately (the old behavior, opt-in).
    assert!(inspection_thrash_detected(
        4,
        0,
        4,
        100,
        inspection_grace_elapsed(0, std::time::Duration::from_secs(0))
    ));
    // Below threshold never fires, grace or not.
    assert!(!inspection_thrash_detected(2, 1, 4, 100, true));
    // The repeat signal has its own cadence: a run whose every turn lands a
    // fresh needle (streak pinned at 0) still trips once re-presented
    // evidence crosses the repeat threshold.
    assert!(inspection_thrash_detected(0, 41, 4, 40, true));
    assert!(!inspection_thrash_detected(0, 39, 4, 40, true));
}

#[test]
fn inspection_grace_extends_over_the_pre_mutation_audit_phase() {
    // A flash-model UI audit (2s turns) armed
    // a 30s grace at 32s, mid-audit, and ate two nudges 4s apart. Before the
    // first workspace progress the audit floor applies — the same counters at
    // 31s stay silent.
    assert!(!inspection_grace_armed(
        30,
        std::time::Duration::from_secs(31),
        false
    ));
    // …and the floor is bounded: a read-only run (research goal — never
    // mutates) still arms, at max(grace, floor).
    assert!(inspection_grace_armed(
        30,
        std::time::Duration::from_secs(121),
        false
    ));
    // An operator grace ABOVE the floor wins pre-mutation too.
    assert!(!inspection_grace_armed(
        300,
        std::time::Duration::from_secs(200),
        false
    ));
    // After the first workspace progress the standard grace governs — the
    // floor does not linger past the audit phase.
    assert!(inspection_grace_armed(
        30,
        std::time::Duration::from_secs(31),
        true
    ));
    // `0` stays the explicit opt-out, progress or not.
    assert!(inspection_grace_armed(
        0,
        std::time::Duration::from_secs(0),
        false
    ));
}

fn inspection_call(name: &str, arguments: serde_json::Value) -> ToolCall {
    ToolCall {
        id: format!("{name}-id"),
        name: name.to_string(),
        arguments,
    }
}

#[test]
fn inspection_fingerprint_collapses_read_line_windows_to_the_path() {
    // A drifting model re-read one file at lines 299/300/330/380;
    // the raw-argument fingerprint called every window fresh evidence and the
    // inspection guard never fired. The evidence a `read` returns is the
    // file — the window only shifts it — so the collapsed key must collide
    // across windows.
    let base = inspection_fingerprint(&inspection_call(
        "read",
        serde_json::json!({"path": "src/units.js"}),
    ));
    let windowed = inspection_fingerprint(&inspection_call(
        "read",
        serde_json::json!({"path": "src/units.js", "start_line": 299, "end_line": 320}),
    ));
    let shifted = inspection_fingerprint(&inspection_call(
        "read",
        serde_json::json!({"path": "src/units.js", "start_line": 300}),
    ));
    assert_eq!(base, windowed);
    assert_eq!(base, shifted);

    // A different file is different evidence.
    let other = inspection_fingerprint(&inspection_call(
        "read",
        serde_json::json!({"path": "src/main.js"}),
    ));
    assert_ne!(base, other);
}

#[test]
fn inspection_fingerprint_keeps_distinct_needles_distinct() {
    // A different `grep` pattern (or a `read` with no usable path) is
    // genuinely new evidence — those keep the exact fingerprint.
    let grep_a = inspection_fingerprint(&inspection_call(
        "grep",
        serde_json::json!({"pattern": "handleOrder"}),
    ));
    let grep_b = inspection_fingerprint(&inspection_call(
        "grep",
        serde_json::json!({"pattern": "attackMove"}),
    ));
    assert_ne!(grep_a, grep_b);

    // No `path` string → falls back to the raw fingerprint rather than
    // collapsing everything into one bucket.
    let no_path = inspection_call("read", serde_json::json!({}));
    assert_eq!(
        inspection_fingerprint(&no_path),
        tool_call_fingerprint(&no_path)
    );
}

#[test]
fn success_chain_is_transparent_to_bookkeeping_tools() {
    // Chain transparency: bookkeeping calls
    // (todo/update_plan) neither count nor reset the repeated-success
    // chain, so `read X → update_plan → read X` still reads as a repeat.
    use std::slice::from_ref;
    let read_x = ("read".to_string(), 1u64);
    let read_y = ("read".to_string(), 2u64);

    // A real success becomes the chain candidate.
    assert_eq!(
        next_success_chain_candidate(None, from_ref(&read_x), 0),
        Some(read_x.clone())
    );
    // A bookkeeping-only iteration carries the candidate through.
    assert_eq!(
        next_success_chain_candidate(Some(read_x.clone()), &[], 1),
        Some(read_x.clone())
    );
    // So the follow-up identical read still collides → trips.
    assert_eq!(
        next_success_chain_candidate(Some(read_x.clone()), from_ref(&read_x), 0),
        Some(read_x.clone())
    );
    // A different real success replaces the candidate.
    assert_eq!(
        next_success_chain_candidate(Some(read_x.clone()), from_ref(&read_y), 1),
        Some(read_y.clone())
    );
    // An iteration with no successes at all (failures/prose) clears the
    // chain — re-reading after a failed edit is recovery, not thrash.
    assert_eq!(next_success_chain_candidate(Some(read_x), &[], 0), None);

    let call = |name: &str| ToolCall {
        id: "c".to_string(),
        name: name.to_string(),
        arguments: serde_json::json!({}),
    };
    assert!(is_success_chain_transparent(&call("todo")));
    assert!(is_success_chain_transparent(&call("update_plan")));
    assert!(!is_success_chain_transparent(&call("read")));
    assert!(!is_success_chain_transparent(&call("process_exec")));
}

#[test]
fn tool_call_fingerprint_distinguishes_changed_args() {
    // A retry with adjusted arguments (the behavior we WANT to encourage)
    // must NOT collide — only a verbatim retry trips the tripwire.
    let original = ToolCall {
        id: "a".to_string(),
        name: "workspace_patch".to_string(),
        arguments: serde_json::json!({"old_text": "absent"}),
    };
    let adjusted = ToolCall {
        id: "a".to_string(),
        name: "workspace_patch".to_string(),
        arguments: serde_json::json!({"old_text": "the real contents"}),
    };
    assert_ne!(
        tool_call_fingerprint(&original),
        tool_call_fingerprint(&adjusted)
    );
    // Different tool names never collide even with the same args.
    let other = ToolCall {
        id: "a".to_string(),
        name: "read".to_string(),
        arguments: serde_json::json!({"old_text": "absent"}),
    };
    assert_ne!(
        tool_call_fingerprint(&original),
        tool_call_fingerprint(&other)
    );
}

#[test]
fn args_are_similar_catches_near_identical_retries_only() {
    let original = ToolCall {
        id: "a".to_string(),
        name: "workspace_patch".to_string(),
        arguments: serde_json::json!({
            "path": "src/lib.rs",
            "old_text": "fn main() { println!(\"hi\"); }"
        }),
    };
    let adjusted = ToolCall {
        id: "b".to_string(),
        name: "workspace_patch".to_string(),
        arguments: serde_json::json!({
            "path": "src/lib.rs",
            "old_text": "fn main() { println!(\"hi\"); } "
        }),
    };
    assert!(args_are_similar(&original, &adjusted));

    let different = ToolCall {
        id: "c".to_string(),
        name: "workspace_patch".to_string(),
        arguments: serde_json::json!({
            "path": "src/main.rs",
            "old_text": "struct Config { name: String }"
        }),
    };
    assert!(!args_are_similar(&original, &different));
}

#[test]
fn process_failure_fingerprint_groups_changed_args_by_exit_class() {
    let first = ToolCall {
        id: "a".to_string(),
        name: "process_exec".to_string(),
        arguments: serde_json::json!({
            "command": "cargo",
            "args": ["test", "--all-features"]
        }),
    };
    let adjusted = ToolCall {
        id: "b".to_string(),
        name: "process_exec".to_string(),
        arguments: serde_json::json!({
            "command": "cargo",
            "args": ["check", "--offline"]
        }),
    };
    let result = ToolResult {
        tool_name: "process_exec".to_string(),
        output: "Exit code: 101".to_string(),
        error: Some("Command 'cargo' exited with code 101".to_string()),
        data: None,
    };
    assert_eq!(
        tool_failure_fingerprint(&first, &result),
        tool_failure_fingerprint(&adjusted, &result)
    );

    let different_exit = ToolResult {
        error: Some("Command 'cargo' exited with code 1".to_string()),
        ..result.clone()
    };
    assert_ne!(
        tool_failure_fingerprint(&first, &result),
        tool_failure_fingerprint(&adjusted, &different_exit)
    );
}

/// The Ramble run-3 false positive: an identical build command rerun in a
/// compile-fix loop fails with a DIFFERENT error each time. New error text is
/// new information — real progress — so the fingerprint must differ and no
/// nudge may fire. Only a repeated action AND a repeated failure output is
/// thrash.
#[test]
fn process_failure_fingerprint_distinguishes_changing_build_errors_from_stuck_retries() {
    let call = ToolCall {
        id: "a".to_string(),
        name: "process_exec".to_string(),
        arguments: serde_json::json!({
            "command": "xcodebuild",
            "args": ["-scheme", "Ramble", "build"]
        }),
    };
    let failing = |error: &str, output: &str| ToolResult {
        tool_name: "process_exec".to_string(),
        output: output.to_string(),
        error: Some(error.to_string()),
        data: None,
    };
    let first = failing(
        "Command 'xcodebuild' exited with code 1",
        "error: 'defaults' is not concurrency-safe",
    );
    let second = failing(
        "Command 'xcodebuild' exited with code 1",
        "error: cannot find type 'AIUsageRecord' in scope",
    );
    assert_ne!(
        tool_failure_fingerprint(&call, &first),
        tool_failure_fingerprint(&call, &second)
    );
    // The stuck shape — same command, same exit, same output — still repeats.
    assert_eq!(
        tool_failure_fingerprint(&call, &first),
        tool_failure_fingerprint(
            &call,
            &failing(
                "Command 'xcodebuild' exited with code 1",
                "error: 'defaults' is not concurrency-safe"
            )
        )
    );
    // The digest helper scopes itself to process_exec so non-process
    // failures keep their args-only matching.
    let edit_failure = ToolResult {
        tool_name: "edit".to_string(),
        output: "String to replace not found".to_string(),
        error: Some("String to replace not found".to_string()),
        data: None,
    };
    assert_eq!(process_failure_digest(&edit_failure), None);
    assert!(process_failure_digest(&first).is_some());
}

/// F-DP-45: a flaky-failing command whose error text embeds VOLATILE
/// tokens — request timestamps, pids, hex addresses, elapsed durations —
/// fails "differently" on every attempt while being the same failure. The
/// digest must normalize those away so the repeated-failure tripwire fires,
/// while genuinely different diagnostics still read as progress.
#[test]
fn volatile_output_churn_does_not_hide_a_repeated_failure() {
    let call = ToolCall {
        id: "a".to_string(),
        name: "process_exec".to_string(),
        arguments: serde_json::json!({ "command": "cargo", "args": ["test", "-p", "api"] }),
    };
    let failing = |output: &str| ToolResult {
        tool_name: "process_exec".to_string(),
        output: output.to_string(),
        error: Some("Command 'cargo' exited with code 101".to_string()),
        data: None,
    };
    let churny = |ts: &str, pid: &str, addr: &str, dur: &str, note: &str| {
        failing(&format!(
            "thread 'tests' panicked at {addr} (pid {pid}): \
             connection reset at {ts} after {dur}{note}"
        ))
    };
    // Same failure, four attempts, four "different" outputs: timestamps,
    // addresses, pids, and durations all moved — the digest must not.
    assert_eq!(
        tool_failure_fingerprint(
            &call,
            &churny(
                "2026-09-24T10:00:00Z",
                "4242",
                "0x7f3a9c8bd210",
                "12.34ms",
                ""
            )
        ),
        tool_failure_fingerprint(
            &call,
            &churny(
                "2026-09-25T23:59:59+02:00",
                "9",
                "0xffeeddccbbaa",
                "1.5s",
                ""
            )
        )
    );
    // Real diagnostic change is still progress: a different message differs
    // even with identical volatile scenery.
    assert_ne!(
        tool_failure_fingerprint(
            &call,
            &churny(
                "2026-09-24T10:00:00Z",
                "4242",
                "0x7f3a9c8bd210",
                "12.34ms",
                ""
            )
        ),
        tool_failure_fingerprint(
            &call,
            &failing(
                "error: cannot find type 'AIUsageRecord' in scope \
                 (pid 4242) at 2026-09-24T10:00:00Z after 12.34ms"
            )
        )
    );
}

#[test]
fn read_only_process_exec_does_not_evade_inspection_guard() {
    let read = |command: &str, args: &[&str]| ToolCall {
        id: "read".to_string(),
        name: "process_exec".to_string(),
        arguments: serde_json::json!({"command": command, "args": args}),
    };
    assert!(!process_exec_makes_progress(&read(
        "grep",
        &["-n", "needle", "file"]
    )),);
    assert!(!process_exec_makes_progress(&read("git", &["diff"])),);
    assert!(!process_exec_makes_progress(&read("cargo", &["--version"])),);
    assert!(process_exec_makes_progress(&read(
        "cargo",
        &["test", "-p", "tools"]
    )),);
    assert!(process_exec_makes_progress(&read(
        "cargo",
        &["fmt", "--all"]
    )),);
}

#[test]
fn todo_remains_available_without_satisfying_action_phase() {
    assert!(is_action_phase_tool_name("todo"));
    assert!(!is_progress_tool_name("todo", false));
}

#[test]
fn update_plan_classified_same_as_todo() {
    // update_plan is the wire-compatible alias for todo. Every
    // classification site must treat them identically or a model that
    // switches names silently changes turn classification.
    assert!(is_plan_tool("todo"));
    assert!(is_plan_tool("update_plan"));
    assert!(!is_plan_tool("process_exec"));
    assert!(!is_plan_tool("read"));
    // Both names reach the action-phase tool set...
    assert!(is_action_phase_tool_name("update_plan"));
    // ...but neither counts as workspace progress.
    assert!(!is_progress_tool_name("update_plan", false));
}

fn workspace_schema() -> ToolSchema {
    ToolSchema {
        name: "read".to_string(),
        description: "Inspect the workspace".to_string(),
        parameters: Arc::new(serde_json::json!({"type": "object"})),
    }
}

#[test]
fn workspace_tasks_expect_initial_tool_action_under_the_required_policy() {
    assert!(workspace_action_expected(
        ToolUsePolicy::RequiredForWorkspaceTasks,
        "Build a new project in this workspace",
        false,
        true,
        false,
        &[workspace_schema()],
    ));
    assert!(!workspace_action_expected(
        ToolUsePolicy::RequiredForWorkspaceTasks,
        "What is a good SQLite schema?",
        false,
        true,
        false,
        &[workspace_schema()],
    ));
}

#[test]
fn the_default_policy_expects_no_initial_tool_action() {
    // `auto` is the platform default: the same workspace-action send the
    // required policy challenges carries no contract line and arms no hold.
    assert_eq!(ToolUsePolicy::default(), ToolUsePolicy::Auto);
    assert!(!workspace_action_expected(
        ToolUsePolicy::default(),
        "Build a new project in this workspace",
        false,
        true,
        false,
        &[workspace_schema()],
    ));
}

#[test]
fn tool_policy_expects_nothing_without_workspace_or_when_disabled() {
    let schema = workspace_schema();
    assert!(!workspace_action_expected(
        ToolUsePolicy::Auto,
        "Implement the feature",
        false,
        true,
        false,
        std::slice::from_ref(&schema),
    ));
    assert!(!workspace_action_expected(
        ToolUsePolicy::RequiredForWorkspaceTasks,
        "Implement the feature",
        false,
        false,
        false,
        std::slice::from_ref(&schema),
    ));
}

#[tokio::test]
async fn recovery_route_skips_instead_of_failing_when_no_profile_configured() {
    // a recovery nudge must be best-effort. With a session
    // override pointing at a profile id that doesn't resolve (the
    // misconfiguration case — e.g. the profile was deleted but the session
    // override still names it), apply_recovery_route returns Ok(()) so the
    // run continues — it must NOT surface a hard Memory error that aborts
    // the whole run.
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());
    let memory = dummy_memory(&dir).await;
    let session_id: SessionId = "misconfigured-session".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    // Session override (read before the active profile) names a profile that
    // doesn't exist — no schema validation on the override, so this lands.
    memory
        .update_session_metadata(&session_id, |meta| {
            meta.metadata.insert(
                shared::recovery::SESSION_RECOVERY_PROFILE_KEY.to_string(),
                serde_json::Value::String("deleted-profile-id".to_string()),
            );
        })
        .await
        .unwrap();
    let agent = Agent::new(Arc::new(config), Arc::new(CachedUsageStub), memory)
        .await
        .unwrap();
    let request = PromptRunRequest {
        session_id: &session_id,
        user_message: "hi",
        channel: "chat",
        user_id: None,
        route_context: None,
        bindings: None,
    };
    let mut llm_messages = Vec::new();
    let result = agent
        .apply_recovery_route(
            &request,
            &mut llm_messages,
            shared::recovery::RecoveryEvent::MalformedToolArguments,
            1,
            &[],
            None,
            None,
        )
        .await;
    assert!(
        result.is_ok(),
        "misconfigured recovery profile should skip the nudge, not fail the run: {result:?}"
    );
    // No nudge message was pushed — the route was skipped.
    assert!(
        llm_messages.is_empty(),
        "no system nudge should be appended when the route is skipped"
    );
}

/// The cap is one authority and the skip is observable: firing a route up
/// to `max_invocations` injects each time, the next firing injects
/// nothing AND records `oxloop.<event>.skipped_cap` — the invisible double
/// cap (audit S2) where the runner counted a nudge the model never
/// received cannot recur silently.
#[tokio::test]
async fn recovery_route_cap_skip_is_observable_on_the_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());
    let memory = dummy_memory(&dir).await;
    let session_id: SessionId = "capped-session".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    // Point the session at the shipped daily-driver profile: its
    // malformed_tool_arguments route is a nudge with a finite cap.
    memory
        .update_session_metadata(&session_id, |meta| {
            meta.metadata.insert(
                shared::recovery::SESSION_RECOVERY_PROFILE_KEY.to_string(),
                serde_json::Value::String("daily-driver".to_string()),
            );
        })
        .await
        .unwrap();
    let agent = Agent::new(Arc::new(config), Arc::new(CachedUsageStub), memory)
        .await
        .unwrap();
    // The skip event persists only while a run is active — arm one the way
    // the loop does, since recovery routes only fire mid-run in production.
    let trajectory = TrajectoryRecord::new(
        session_id.clone(),
        "chat",
        None,
        "hi",
        agent.llm.model(),
        None,
    );
    agent
        .start_oxloop_run(&trajectory, &ContextUsageReport::default())
        .await;
    let request = PromptRunRequest {
        session_id: &session_id,
        user_message: "hi",
        channel: "chat",
        user_id: None,
        route_context: None,
        bindings: None,
    };

    let profile_row = agent
        .memory
        .get_recovery_profile("daily-driver")
        .await
        .unwrap()
        .expect("the shipped daily-driver profile seeds with a fresh store");
    let routes: std::collections::BTreeMap<
        shared::recovery::RecoveryEvent,
        shared::recovery::RecoveryRoute,
    > = serde_json::from_str(&profile_row.routes_json).unwrap();
    let cap = routes
        .get(&shared::recovery::RecoveryEvent::MalformedToolArguments)
        .expect("route present")
        .max_invocations;
    assert!(cap > 0, "the shipped route allows at least one firing");

    let mut llm_messages = Vec::new();
    for invocation in 1..=cap {
        let before = llm_messages.len();
        agent
            .apply_recovery_route(
                &request,
                &mut llm_messages,
                shared::recovery::RecoveryEvent::MalformedToolArguments,
                invocation,
                &[],
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            llm_messages.len(),
            before + 1,
            "invocation {invocation} of {cap} must inject"
        );
    }

    let before = llm_messages.len();
    agent
        .apply_recovery_route(
            &request,
            &mut llm_messages,
            shared::recovery::RecoveryEvent::MalformedToolArguments,
            cap + 1,
            &[],
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        llm_messages.len(),
        before,
        "past the cap the nudge is skipped, not injected"
    );
    let skip_event = agent
        .memory
        .latest_session_event_by_name(
            &session_id,
            "oxloop.malformed_tool_arguments.skipped_cap",
            "",
        )
        .await
        .unwrap()
        .expect("the cap skip must be observable on the transcript");
    assert!(
        skip_event.message.contains(&cap.to_string()),
        "the skip names the cap: {}",
        skip_event.message
    );
}

/// The empty-final ladder is where a provider fault turns into operator money.
/// When the *provider* returns an empty turn, its own route context says the
/// provider did it, so a nudge teaches the model nothing while the held turn
/// it produces is a billed turn spent saying so — the shipped profiles cap that
/// route at zero and the runner must inject nothing, recording the spend as
/// `oxloop.empty_response.skipped_cap`. The empty-after-tool sibling keeps its
/// nudge: there the model did something and can do something else. Which of the
/// two a turn gets is one branch, so both sides are pinned together.
#[tokio::test]
async fn empty_response_ladder_nudges_only_after_the_model_acted() {
    fn empty_provider_turn() -> crate::turn_source::ModelTurn {
        crate::turn_source::ModelTurn {
            content: String::new(),
            reasoning_content: None,
            tool_calls: Vec::new(),
            finish_reason: Some("stop".to_string()),
            usage: llm_providers::TokenUsage::default(),
            reasoning_ms: None,
            stream_timing: crate::turn_source::TurnStreamTiming::default(),
            text_truncated: false,
            stream_cap_bytes: None,
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());
    let memory = dummy_memory(&dir).await;
    let session_id: SessionId = "empty-ladder-session".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    // The shipped profile is the subject: its empty_response route is capped
    // at zero, so the assertion below is about the runner honouring that cap.
    memory
        .update_session_metadata(&session_id, |meta| {
            meta.metadata.insert(
                shared::recovery::SESSION_RECOVERY_PROFILE_KEY.to_string(),
                serde_json::Value::String("daily-driver".to_string()),
            );
        })
        .await
        .unwrap();
    let agent = Agent::new(Arc::new(config), Arc::new(CachedUsageStub), memory)
        .await
        .unwrap();
    // The skip is only observable while a run is active, the way the loop arms
    // one before recovery routes can fire.
    let mut trajectory = TrajectoryRecord::new(
        session_id.clone(),
        "chat",
        None,
        "hi",
        agent.llm.model(),
        None,
    );
    agent
        .start_oxloop_run(&trajectory, &ContextUsageReport::default())
        .await;
    let request = PromptRunRequest {
        session_id: &session_id,
        user_message: "hi",
        channel: "chat",
        user_id: None,
        route_context: None,
        bindings: None,
    };
    let emitter = crate::activity::ActivityEmitter::none();

    // A turn the provider emptied on its own: no nudge, so nothing is billed.
    let mut llm_messages = Vec::new();
    let mut holds = HoldState::default();
    let mut response = empty_provider_turn();
    let outcome = agent
        .handle_empty_final_response(EmptyFinalInput {
            response: &mut response,
            iteration: 3,
            request: &request,
            holds: &mut holds,
            trajectory: &mut trajectory,
            llm_messages: &mut llm_messages,
            emitter: &emitter,
        })
        .await
        .unwrap();
    assert!(
        matches!(outcome, EmptyFinalOutcome::RetryTurn),
        "the ladder re-prompts an empty turn within its bound"
    );
    assert!(
        llm_messages.is_empty(),
        "a provider-empty turn teaches the model nothing: no nudge, so no \
         billed held turn (d7eb98b6)"
    );
    let skip = agent
        .memory
        .latest_session_event_by_name(&session_id, "oxloop.empty_response.skipped_cap", "")
        .await
        .unwrap()
        .expect("the spent route records its skip on the transcript");
    assert!(
        skip.message.contains("empty_response"),
        "the skip names the route it spent: {}",
        skip.message
    );

    // The same empty turn after the model acted: the sibling nudge still fires.
    let mut llm_messages = Vec::new();
    let mut holds = HoldState::default();
    let mut response = empty_provider_turn();
    let mut acted = TrajectoryRecord::new(
        session_id.clone(),
        "chat",
        None,
        "hi",
        agent.llm.model(),
        None,
    );
    let mut acted_step = empty_response_step(3, &response);
    acted_step.tool_results = vec![ToolResult {
        tool_name: "read".to_string(),
        output: "a ledger line".to_string(),
        error: None,
        data: None,
    }];
    acted.steps.push(acted_step);
    let outcome = agent
        .handle_empty_final_response(EmptyFinalInput {
            response: &mut response,
            iteration: 4,
            request: &request,
            holds: &mut holds,
            trajectory: &mut acted,
            llm_messages: &mut llm_messages,
            emitter: &emitter,
        })
        .await
        .unwrap();
    assert!(
        matches!(outcome, EmptyFinalOutcome::RetryTurn),
        "the ladder re-prompts an empty turn within its bound"
    );
    assert_eq!(
        llm_messages.len(),
        1,
        "an empty turn after a tool result keeps its nudge — the model did \
         something and can do something else"
    );
}

/// A turn that spent its whole completion budget thinking is not a provider
/// fault: the model can act differently, so it earns the spiral nudge (which
/// names the spend and forbids the restart) and the ladder records what the
/// spiral cost. Live shape (2026-12-06): a scored cell at reasoning_effort =
/// max streamed 65,536 reasoning tokens twice, wrote nothing, and the operator
/// saw a blank transcript and "did nothing".
#[tokio::test]
async fn a_reasoning_spiral_is_named_and_counted() {
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());
    let memory = dummy_memory(&dir).await;
    let session_id: SessionId = "reasoning-spiral-session".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    let agent = Agent::new(Arc::new(config), Arc::new(CachedUsageStub), memory)
        .await
        .unwrap();
    let mut trajectory = TrajectoryRecord::new(
        session_id.clone(),
        "chat",
        None,
        "build it",
        agent.llm.model(),
        None,
    );
    agent
        .start_oxloop_run(&trajectory, &ContextUsageReport::default())
        .await;
    let request = PromptRunRequest {
        session_id: &session_id,
        user_message: "build it",
        channel: "chat",
        user_id: None,
        route_context: None,
        bindings: None,
    };
    let emitter = crate::activity::ActivityEmitter::none();
    let mut llm_messages = Vec::new();
    let mut holds = HoldState::default();
    let mut response = answerless_turn("", Some(65_536), 65_536);
    response.reasoning_content = Some("Retain the measured steel track radius".to_string());

    let outcome = agent
        .handle_empty_final_response(EmptyFinalInput {
            response: &mut response,
            iteration: 7,
            request: &request,
            holds: &mut holds,
            trajectory: &mut trajectory,
            llm_messages: &mut llm_messages,
            emitter: &emitter,
        })
        .await
        .unwrap();
    assert!(
        matches!(outcome, EmptyFinalOutcome::RetryTurn),
        "a spiral re-prompts instead of ending the run"
    );
    assert_eq!(
        holds.empty_final_retries, 0,
        "a spiral keeps its own path — it never spends the empty-response ladder"
    );
    assert_eq!(holds.reasoning_runaway_turns, 1, "one turn, one count");
    assert_eq!(holds.reasoning_runaway_tokens, 65_536);
    assert!(llm_messages.iter().any(|message| message
        .content
        .text_content()
        .contains("Retain the measured steel track radius")));
    assert!(
        !llm_messages.iter().any(|message| message
            .content
            .text_content()
            .contains("thinking phase is closed")),
        "the first spiral gets the plain nudge; the directive is for a repeat"
    );
    let nudge = llm_messages
        .iter()
        .find(|message| message.content.text_content().contains("reasoning tokens"))
        .unwrap_or_else(|| {
            panic!(
                "the spiral must be named to the model; messages were {:?}",
                llm_messages
                    .iter()
                    .map(|m| m.content.text_content())
                    .collect::<Vec<_>>()
            )
        });
    let nudge_text = nudge.content.text_content();
    assert!(
        nudge_text.contains("Do not restart the plan"),
        "{nudge_text}"
    );
    let spiral = agent
        .memory
        .latest_session_event_by_name(&session_id, "oxloop.reasoning_runaway.retry", "")
        .await
        .unwrap()
        .expect("the reasoning continuation records its own event");
    assert!(spiral.message.contains("Continuing"));
    // The paid reasoning survives on the trajectory even though no answer did.
    assert!(
        trajectory
            .steps
            .iter()
            .any(|step| step.llm_reasoning.is_some()),
        "the spiral's partial reasoning is persisted for the audit"
    );
}

/// The contract: a model that spends every attempt thinking and never answers
/// never ends the run. Each attempt re-prompts, none of them spends the
/// empty-response ladder. The prompt keeps one set of notes and does not
/// force thinking off on repeated continuations.
#[tokio::test]
async fn a_spiral_never_ends_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());
    let memory = dummy_memory(&dir).await;
    let session_id: SessionId = "reasoning-spiral-never-terminal".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    let agent = Agent::new(Arc::new(config), Arc::new(CachedUsageStub), memory)
        .await
        .unwrap();
    let mut trajectory = TrajectoryRecord::new(
        session_id.clone(),
        "chat",
        None,
        "build it",
        agent.llm.model(),
        None,
    );
    agent
        .start_oxloop_run(&trajectory, &ContextUsageReport::default())
        .await;
    let request = PromptRunRequest {
        session_id: &session_id,
        user_message: "build it",
        channel: "chat",
        user_id: None,
        route_context: None,
        bindings: None,
    };
    let emitter = crate::activity::ActivityEmitter::none();
    let mut llm_messages = Vec::new();
    let mut holds = HoldState::default();
    let mut outcomes = Vec::new();
    for attempt in 0..4 {
        let mut response = if attempt == 3 {
            answerless_turn("", None, 0)
        } else {
            answerless_turn("", Some(32_000), 32_000)
        };
        response.reasoning_content = Some(format!("notes from attempt {attempt}"));
        // The local backend may report a normal stop and omit usage.
        response.finish_reason = Some("stop".to_string());
        outcomes.push(
            agent
                .handle_empty_final_response(EmptyFinalInput {
                    response: &mut response,
                    iteration: 7,
                    request: &request,
                    holds: &mut holds,
                    trajectory: &mut trajectory,
                    llm_messages: &mut llm_messages,
                    emitter: &emitter,
                })
                .await
                .unwrap(),
        );
    }
    assert!(
        outcomes
            .iter()
            .all(|outcome| matches!(outcome, EmptyFinalOutcome::RetryTurn)),
        "four spirals in a row still never end the run"
    );
    assert_eq!(holds.reasoning_runaway_turns, 4, "every attempt is counted");
    assert_eq!(
        holds.empty_final_retries, 0,
        "spirals never spend the empty-response ladder"
    );
    assert_eq!(
        holds.reasoning_runaway_tokens,
        3 * 32_000,
        "the audit holds the whole thinking spend"
    );
    let texts: Vec<_> = llm_messages
        .iter()
        .map(|message| message.content.text_content())
        .collect();
    assert_eq!(
        texts.len(),
        2,
        "only the latest notes and nudge stay on wire"
    );
    assert!(texts[0].contains("notes from attempt 3"));
    assert!(texts[1].contains("Keep reasoning if needed"));
    assert!(
        !texts[1].contains("reasoning tokens"),
        "usage was unreported"
    );
}

/// Shared setup for the pause-gate tests: a throttled stub provider (so a
/// broken gate has time to reveal itself via `calls`), a temp memory, and
/// bindings carrying a [`RunPauseSignal`] wired like the gateway does.
pub(super) async fn pause_gate_agent(
    calls: &std::sync::Arc<std::sync::atomic::AtomicUsize>,
) -> (
    Arc<Agent>,
    String,
    RunBindings,
    tokio_util::sync::CancellationToken,
    shared::supervisor::RunPauseSignal,
) {
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());
    let stub = Arc::new(ThrottleStub {
        content: "done".to_string(),
        delay: std::time::Duration::from_millis(20),
        calls: Arc::clone(calls),
    });
    let agent = Arc::new(
        Agent::new(Arc::new(config), stub, dummy_memory(&dir).await)
            .await
            .unwrap(),
    );
    let session_id = "paused-session".to_string();
    agent
        .memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    let cancellation = tokio_util::sync::CancellationToken::new();
    let pause = shared::supervisor::RunPauseSignal::new();
    let bindings = RunBindings {
        run_id: "paused-run".to_string(),
        generation_id: 1,
        cancellation: cancellation.clone(),
        pause: Some(pause.clone()),
        approval_broker: None,
        swarm: None,
        consult: None,
        router_probe: None,
        benchmark: None,
        benchmark_control: None,
        wave_channel: None,
        approved_command_prefixes: Vec::new(),
        approval_policy_override: None,
        sandbox_read_only: false,
    };
    (agent, session_id, bindings, cancellation, pause)
}

#[derive(Debug)]
pub(super) struct PlannerStream {
    pending: std::sync::Mutex<std::collections::VecDeque<shared::swarm::BackgroundUpdate>>,
    parked: tokio::sync::Notify,
    live: bool,
}

#[async_trait::async_trait]
impl tools::SwarmOrchestrator for PlannerStream {
    fn run_context(&self) -> shared::swarm::SwarmRunContext {
        unreachable!()
    }

    fn for_run(&self, _: shared::swarm::SwarmRunContext) -> Arc<dyn tools::SwarmOrchestrator> {
        unreachable!()
    }

    async fn swarm_spawn(
        &self,
        _: shared::swarm::SwarmSpawnRequest,
    ) -> shared::error::Result<shared::swarm::SwarmSpawnOutcome> {
        unreachable!()
    }

    async fn grug_agent(
        &self,
        _: shared::swarm::GrugAgentRequest,
    ) -> shared::error::Result<shared::swarm::GrugAgentOutcome> {
        unreachable!()
    }

    async fn apply_child(
        &self,
        _: &std::path::Path,
        _: usize,
    ) -> shared::error::Result<shared::swarm::ApplyOutcome> {
        unreachable!()
    }

    fn background_in_flight(&self) -> usize {
        usize::from(self.live || self.pending.lock().unwrap().len() > 1)
    }

    fn drain_background_updates(&self) -> Vec<shared::swarm::BackgroundUpdate> {
        self.pending
            .lock()
            .unwrap()
            .pop_front()
            .into_iter()
            .collect()
    }

    async fn wait_background_updates(&self) -> Vec<shared::swarm::BackgroundUpdate> {
        let batch = self.drain_background_updates();
        if self.live && batch.is_empty() {
            self.parked.notify_one();
            std::future::pending().await
        } else {
            batch
        }
    }
}

pub(super) fn planner_stream(children: usize, live: bool) -> Arc<PlannerStream> {
    use shared::swarm::BackgroundUpdate;
    let pending = (0..children)
        .map(|index| BackgroundUpdate::Finished {
            result: Box::new(super::support::background_update_injection_tests::result(
                &index.to_string(),
            )),
        })
        .collect();
    Arc::new(PlannerStream {
        pending: std::sync::Mutex::new(pending),
        parked: tokio::sync::Notify::new(),
        live,
    })
}

#[tokio::test]
async fn background_last_result_reaches_planner_even_with_zero_in_flight() {
    for children in [1, 4] {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (agent, session_id, mut bindings, _, _) = pause_gate_agent(&calls).await;
        bindings.swarm = Some(planner_stream(children, false));
        agent
            .process_message_with_bindings(session_id, "Hello", "cli", None, bindings, None)
            .await
            .unwrap();
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            children + 1,
            "one follow-up per result batch, then finish"
        );
    }
}

#[tokio::test]
async fn background_start_does_not_restart_inference_and_stop_unparks_the_planner() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (agent, session_id, mut bindings, cancellation, _) = pause_gate_agent(&calls).await;
    let stream = planner_stream(0, true);
    stream
        .pending
        .lock()
        .unwrap()
        .push_back(shared::swarm::BackgroundUpdate::Started {
            child_index: 1,
            specialist: "worker".into(),
            session_id: "child".into(),
        });
    bindings.swarm = Some(stream.clone());
    let run = agent.process_message_with_bindings(session_id, "Hello", "cli", None, bindings, None);
    let stop = async {
        stream.parked.notified().await;
        cancellation.cancel();
    };
    let (response, ()) = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        tokio::join!(run, stop)
    })
    .await
    .expect("Stop must wake the final gate");
    assert!(response
        .unwrap()
        .content
        .contains("Cancelled before the next model call"));
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn pause_before_launch_holds_the_loop_until_resumed() {
    // A run paused before it starts must gate at the first iteration
    // boundary — before any model call — and proceed only after resume.
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (agent, session_id, bindings, _cancellation, pause) = pause_gate_agent(&calls).await;
    pause.pause();
    let task = tokio::spawn(async move {
        agent
            .process_message_with_bindings(
                session_id,
                "run a quick task",
                "cli",
                None,
                bindings,
                None,
            )
            .await
    });
    // Well past the stub's 20ms delay: a broken gate would have made the
    // model call by now.
    tokio::time::sleep(std::time::Duration::from_millis(150)).await; // negative-wait: a broken gate surfaces as a provider call, so the wait is the only way to observe absence
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "a paused run must not call the provider"
    );
    assert!(pause.is_paused());
    pause.resume();
    let response = task.await.unwrap().unwrap();
    assert_eq!(response.content, "done");
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn cancel_while_paused_finalizes_the_run() {
    // Cancel must wake a paused wait and land in the normal cancelled-run
    // finalize path (the same "cancelled before the next model call"
    // response a mid-run cancel produces).
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (agent, session_id, bindings, cancellation, pause) = pause_gate_agent(&calls).await;
    pause.pause();
    let task = tokio::spawn(async move {
        agent
            .process_message_with_bindings(
                session_id,
                "run a quick task",
                "cli",
                None,
                bindings,
                None,
            )
            .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(150)).await; // negative-wait: the run must be parked before cancel lands, and "parked" has no observable event
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    cancellation.cancel();
    let response = task.await.unwrap().unwrap();
    assert!(
        response
            .content
            .contains("Cancelled before the next model call"),
        "cancel while paused must finalize via the cancelled-run path, got: {}",
        response.content
    );
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
}

/// H1: a cancelled run's transcript tail must read as RESOLVED, not
/// as the session's most recent open thread. The persisted cancel note now
/// says plainly that the interrupted task was abandoned, so the next run
/// works on the new message instead of adopting the cancelled one.
#[tokio::test]
async fn cancelled_run_persists_an_abandoned_task_note() {
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (agent, session_id, bindings, cancellation, pause) = pause_gate_agent(&calls).await;
    pause.pause();
    let task = tokio::spawn({
        let agent = Arc::clone(&agent);
        let session_id = session_id.clone();
        async move {
            agent
                .process_message_with_bindings(
                    session_id,
                    "build the thing",
                    "cli",
                    None,
                    bindings,
                    None,
                )
                .await
        }
    });
    tokio::time::sleep(std::time::Duration::from_millis(150)).await; // negative-wait: the run must be parked before cancel lands, and "parked" has no observable event
    cancellation.cancel();
    let response = task.await.unwrap().unwrap();
    assert!(
        response.content.contains("NOT completed"),
        "the cancel note must mark the task abandoned, got: {}",
        response.content
    );

    // The note is the transcript tail the NEXT run compiles into context.
    let history = agent.memory.get_history(&session_id).await;
    let tail = history.last().expect("cancel must persist its note");
    assert_eq!(tail.role, shared::types::MessageRole::Assistant);
    assert!(
        tail.content.contains("NOT completed"),
        "persisted tail must carry the abandonment note, got: {}",
        tail.content
    );
}

/// A cancel landing MID-model-call finalizes from the fetch error's Display
/// form ("Agent error: Run cancelled while waiting for the model"), not the
/// hand-built "cancelled before the next model call" reason. The persisted
/// transcript note must still be prose: the client stamps any assistant row
/// matching /^(LLM error|Agent error|Provider error):/ as a red failed-run
/// card, so an intentional operator stop must never inherit a display prefix.
/// The abandonment sentence (H1) stays intact.
#[tokio::test]
async fn cancelled_mid_model_call_persists_a_prefix_free_note() {
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());
    // A slow provider: the cancel lands while the model call is in flight, so
    // finalize runs on the fetch error's Display string.
    let stub = Arc::new(ThrottleStub {
        content: "done".to_string(),
        delay: std::time::Duration::from_secs(5),
        calls: Arc::clone(&calls),
    });
    let agent = Arc::new(
        Agent::new(Arc::new(config), stub, dummy_memory(&dir).await)
            .await
            .unwrap(),
    );
    let session_id = "cancel-mid-call-session".to_string();
    agent
        .memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    let cancellation = tokio_util::sync::CancellationToken::new();
    let bindings = RunBindings {
        run_id: "cancel-mid-call-run".to_string(),
        generation_id: 1,
        cancellation: cancellation.clone(),
        pause: None,
        approval_broker: None,
        swarm: None,
        consult: None,
        router_probe: None,
        benchmark: None,
        benchmark_control: None,
        wave_channel: None,
        approved_command_prefixes: Vec::new(),
        approval_policy_override: None,
        sandbox_read_only: false,
    };
    let task = tokio::spawn({
        let agent = Arc::clone(&agent);
        let session_id = session_id.clone();
        async move {
            agent
                .process_message_with_bindings(
                    session_id,
                    "build the thing",
                    "cli",
                    None,
                    bindings,
                    None,
                )
                .await
        }
    });
    // Well into the in-flight model call, then stop. A fixed sleep races the
    // scheduler: under load the call may not have started yet, the cancel
    // lands pre-call, and the note is the other variant. The stub's counter
    // increments at the top of `chat`, so polling it is the actual
    // synchronization point.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while calls.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "the stub model call never started"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    cancellation.cancel();
    let response = task.await.unwrap().unwrap();
    assert!(
        response.content.contains("NOT completed"),
        "the cancel note must mark the task abandoned, got: {}",
        response.content
    );
    assert!(
        !response.content.contains("Agent error:"),
        "the note must not carry a Display error prefix, got: {}",
        response.content
    );
    assert!(
        response
            .content
            .contains("Cancelled while waiting for the model"),
        "the note keeps the cancel reason itself, got: {}",
        response.content
    );

    // The persisted tail — what the client renders and the next run reads.
    let history = agent.memory.get_history(&session_id).await;
    let tail = history.last().expect("cancel must persist its note");
    assert_eq!(tail.role, shared::types::MessageRole::Assistant);
    assert!(
        !tail.content.contains("Agent error:"),
        "persisted tail must be free of the Display error prefix, got: {}",
        tail.content
    );
    assert!(
        tail.content.contains("NOT completed"),
        "persisted tail must carry the abandonment note, got: {}",
        tail.content
    );
}

#[tokio::test]
async fn autonomy_preamble_names_full_access_when_both_dials_are_max() {
    // Full Access is the composed state (unattended + full-access), not a
    // third dial: the preamble must name it with the combined grant instead
    // of the two per-dial clauses, which understate the pair.
    let dir = tempfile::tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    config.security.sandbox_mode = config::SandboxMode::FullAccess;
    config.security.network_policy.enabled = true;
    let agent = Agent::new(Arc::new(config), mock_llm(), dummy_memory(&dir).await)
        .await
        .unwrap();
    let session_id = "full-access-preamble".to_string();
    let line = agent
        .build_autonomy_preamble(&session_id)
        .await
        .expect("a composed Full Access config must produce the preamble");
    assert!(line.contains("Full Access (operator-trusted)"), "{line}");
    assert!(
        line.contains("all commands run unsandboxed on the host with your credentials"),
        "{line}"
    );
    // The half-mode wording must not leak into the composed line — it would
    // understate the grant ("authorized" commands) or misstate the sandbox.
    assert!(!line.contains("YOLO"), "{line}");
    assert!(!line.contains("approval_policy="), "{line}");

    // Half-modes keep the two-dial wording: unattended alone still says YOLO
    // and full-access alone keeps the host-exec clause.
    let dir = tempfile::tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    let agent = Agent::new(Arc::new(config), mock_llm(), dummy_memory(&dir).await)
        .await
        .unwrap();
    let line = agent
        .build_autonomy_preamble(&session_id)
        .await
        .expect("unattended alone is not a default");
    assert!(line.contains("YOLO"), "{line}");
    assert!(!line.contains("Full Access"), "{line}");
}

#[test]
fn swarm_gate_holds_the_family_out_of_ordinary_chat_surfaces() {
    // Lineage: every registered swarm tool must be gated one way
    // or another, and the family is MODE-gated — an ordinary chat (no launch
    // stamp, pill Auto/Off, keyword-admitted or not) never carries the
    // delegation schemas on its wire surface.
    for tool in SWARM_TOOL_NAMES {
        assert!(
            !swarm_gate_admits(tool, false, GrugSurface::Auto, false),
            "{tool} must be held out of an unstamped chat session's surface"
        );
        assert!(
            !swarm_gate_admits(tool, false, GrugSurface::Off, false),
            "{tool} must be held out of an Off-pill session's surface"
        );
        assert!(
            swarm_gate_admits(tool, true, GrugSurface::Auto, false),
            "{tool} must be admitted to a launch-stamped session"
        );
    }
    // `grug_agent` — the family's single-subagent face — is held out of an
    // ordinary chat too: delegation is a mode, not an ambient surface.
    assert!(!swarm_gate_admits(
        "grug_agent",
        false,
        GrugSurface::Auto,
        false
    ));
    // A scored harness run whose scoped config owns the surface
    // (`domain_tools_on_demand = false`) carries what its task allowlist
    // registered — the harness-abilities swarm tasks depend on this.
    for tool in ["swarm_spawn", "swarm_apply", "grug_agent"] {
        assert!(
            swarm_gate_admits(tool, false, GrugSurface::Auto, true),
            "{tool} must ride a full-table (scoped harness) surface"
        );
    }
    // `swarm_channel` stays launch-only — a chat run binds no board.
    assert!(!swarm_gate_admits(
        "swarm_channel",
        false,
        GrugSurface::Auto,
        true
    ));
    assert!(
        swarm_gate_admits("read", false, GrugSurface::Auto, false),
        "non-swarm tools pass the gate unconditionally"
    );
}

#[test]
fn subagents_pill_and_stamp_admit_the_family_auto_and_off_do_not() {
    // The pill is the everyday delegation control: On admits the whole family
    // every turn (waves need no discovery round-trip), Auto and Off both hold
    // it off the wire. A swarm launch's stamp outranks the pill: a launched
    // swarm is not de-armed mid-flight by a stray Off.
    let family = ["grug_agent", "swarm_spawn", "swarm_apply"];

    // On: everything rides without a stamp; swarm_channel stays launch-only
    // (a chat run binds no board).
    for tool in family {
        assert!(swarm_gate_admits(tool, false, GrugSurface::On, false));
    }
    assert!(!swarm_gate_admits(
        "swarm_channel",
        false,
        GrugSurface::On,
        false
    ));

    // Auto and Off without a stamp: the whole family is held out.
    for surface in [GrugSurface::Auto, GrugSurface::Off] {
        for tool in family {
            assert!(
                !swarm_gate_admits(tool, false, surface, false),
                "{tool} must be held out under {surface:?}"
            );
        }
    }
    // Neither pill state suppresses a non-swarm tool.
    for surface in [GrugSurface::Auto, GrugSurface::Off] {
        assert!(swarm_gate_admits("read", false, surface, false));
    }

    // A launch stamp wins over both pill states — the family stays armed.
    for surface in [GrugSurface::Auto, GrugSurface::Off] {
        for tool in family {
            assert!(swarm_gate_admits(tool, true, surface, false));
        }
    }
}

#[test]
fn testish_paths_recognize_conventions_but_not_lookalikes() {
    // Support: suite-looking paths drive the verification nudge.
    // Component/naming matching — never a plain substring ("latest" contains
    // "test").
    for path in [
        "test/verify-features.mjs",
        "tests/unit/main.rs",
        "__tests__/boot.js",
        "spec/api.yml",
        "src/units.test.js",
        "src/units_test.js",
        "src/api.spec.ts",
        "crates/tools/src/lib_test.rs",
        "test",
    ] {
        assert!(is_testish_path(path), "{path} should be testish");
    }
    for path in [
        "src/latest.js",
        "src/main.js",
        "README.md",
        "docs/notes.txt",
        "src/container.rs",
    ] {
        assert!(!is_testish_path(path), "{path} should NOT be testish");
    }
}

#[test]
fn testish_commands_cover_runners_and_suite_paths() {
    for cmd in [
        "cargo test",
        "npm test",
        "node test/verify-features.mjs",
        "python3 -m pytest",
        "go test ./...",
    ] {
        assert!(
            command_runs_tests(cmd),
            "{cmd} should count as running tests"
        );
    }
    for cmd in [
        "node scripts/check-mechanics.mjs",
        "node --check src/main.js",
        "cargo check",
        "git status",
    ] {
        assert!(!command_runs_tests(cmd), "{cmd} should NOT count as tests");
    }
}

#[test]
fn suite_discovery_lists_conventional_dirs_bounded() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("test")).unwrap();
    std::fs::write(dir.path().join("test/verify.mjs"), "x").unwrap();
    // A scratch directory holds plans and probe harnesses, never suites: it
    // otherwise makes a hold name the run's own
    // probe scripts as "this repository's existing test suites".
    std::fs::create_dir(dir.path().join("scratch")).unwrap();
    std::fs::write(dir.path().join("scratch/probe.mjs"), "x").unwrap();
    std::fs::create_dir(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/main.js"), "x").unwrap();
    let suites = discover_suite_files(dir.path());
    assert!(
        suites.contains(&"test/verify.mjs".to_string()),
        "{suites:?}"
    );
    assert!(
        !suites.contains(&"scratch/probe.mjs".to_string()),
        "scratch files are harnesses: {suites:?}"
    );
    assert!(suites.len() <= 8, "bounded: {suites:?}");
    // A workspace with no conventional dirs discovers nothing.
    let empty = tempfile::tempdir().unwrap();
    assert!(discover_suite_files(empty.path()).is_empty());
}

#[test]
fn rust_inline_test_suites_are_discovered_for_cargo_projects() {
    // E2e audit F-E2E-4b: Rust scaffold kept its tests as inline
    // `#[cfg(test)]` modules — invisible to the directory conventions, so
    // the verification nudge never armed. A cargo project's `src/**/*.rs`
    // carrying the attribute is a suite.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname = \"pedal\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::create_dir_all(dir.path().join("src/dsp")).unwrap();
    std::fs::write(
        dir.path().join("src/lib.rs"),
        "pub fn f() {}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() {}\n}\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("src/dsp/clip.rs"), "#[test]\nfn c() {}\n").unwrap();
    std::fs::write(dir.path().join("src/main.rs"), "fn main() {}\n").unwrap();
    let suites = discover_suite_files(dir.path());
    assert!(suites.contains(&"src/lib.rs".to_string()), "{suites:?}");
    assert!(
        suites.contains(&"src/dsp/clip.rs".to_string()),
        "{suites:?}"
    );
    assert!(
        !suites.contains(&"src/main.rs".to_string()),
        "source without test attributes is not a suite: {suites:?}"
    );
}

#[test]
fn rust_inline_discovery_stays_silent_without_cargo_or_in_build_trees() {
    // Errs toward silence: no Cargo.toml, no cargo shapes consulted.
    let plain = tempfile::tempdir().unwrap();
    std::fs::create_dir(plain.path().join("src")).unwrap();
    std::fs::write(plain.path().join("src/lib.rs"), "#[cfg(test)]\nmod t {}\n").unwrap();
    assert!(discover_suite_files(plain.path()).is_empty());
    // Build outputs and hidden dirs are skipped even in a cargo project.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
    std::fs::create_dir_all(dir.path().join("target/debug")).unwrap();
    std::fs::write(
        dir.path().join("target/debug/gen.rs"),
        "#[test]\nfn g() {}\n",
    )
    .unwrap();
    std::fs::create_dir(dir.path().join(".oxagent")).unwrap();
    std::fs::write(
        dir.path().join(".oxagent/scratch.rs"),
        "#[test]\nfn s() {}\n",
    )
    .unwrap();
    assert!(
        discover_suite_files(dir.path()).is_empty(),
        "build/hidden trees are never suites"
    );
}

#[test]
fn receipt_verifications_count_test_shaped_exec_calls() {
    // e2e audit F-E2E-4a: ordinary-run receipts showed verification_count 0
    // even when the run executed its suites via process_exec. Test-shaped
    // exec calls project onto FlightVerification rows; other execs and
    // other tools do not.
    let step = memory::AgentRunStepRecord {
        iteration: 3,
        llm_content: String::new(),
        llm_reasoning: None,
        finish_reason: None,
        tool_calls: vec![
            shared::types::ToolCall {
                id: "c1".into(),
                name: "process_exec".into(),
                arguments: serde_json::json!({"command": "cargo", "args": ["test"]}),
            },
            shared::types::ToolCall {
                id: "c2".into(),
                name: "process_exec".into(),
                arguments: serde_json::json!({"command": "cargo", "args": ["check"]}),
            },
            shared::types::ToolCall {
                id: "c3".into(),
                name: "read".into(),
                arguments: serde_json::json!({"path": "src/lib.rs"}),
            },
        ],
        tool_results: vec![shared::types::ToolResult {
            tool_name: "process_exec".into(),
            output: "test result: ok. 3 passed".into(),
            error: None,
            data: None,
        }],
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
    let verifications =
        super::receipt_verifications_from_steps("oxloop:r1", 0, std::slice::from_ref(&step));
    assert_eq!(verifications.len(), 1, "only the test-shaped exec counts");
    let verification = &verifications[0];
    assert_eq!(verification.receipt_id, "oxloop:r1");
    assert_eq!(verification.command, "cargo test");
    assert!(verification.success);
    assert_eq!(verification.ordinal, 0);
    assert_eq!(verification.output, "test result: ok. 3 passed");

    // A failed run still counts, with success=false; ordinals continue from
    // an existing base (benchmark-produced rows stay first).
    let mut failed = step.clone();
    failed.tool_results[0].error = Some("exit 101".into());
    let verifications =
        super::receipt_verifications_from_steps("oxloop:r2", 2, std::slice::from_ref(&failed));
    assert_eq!(verifications.len(), 1);
    assert!(!verifications[0].success);
    assert_eq!(verifications[0].ordinal, 2);
}

#[test]
fn receipt_call_windows_are_the_calls_own_not_the_iterations() {
    // The live UI already times each call (ToolCompleted.duration_ms); the
    // durable receipt's window is the call's own, and the step's window —
    // which spans the iteration's dispatch, result emission, bookkeeping and
    // audit write — is never substituted for it, or a fast call behind a wait
    // in that phase would persist as a multi-hour call. Rows get the call's
    // measured window, a call with no measurement keeps null, and two calls in
    // one iteration get distinct stamps.
    let base = chrono::Utc::now();
    let call = |id: &str, name: &str| shared::types::ToolCall {
        id: id.to_string(),
        name: name.to_string(),
        arguments: serde_json::json!({}),
    };
    let step = |timings: Vec<shared::types::ToolCallTiming>| TrajectoryStep {
        iteration: 1,
        llm_content: String::new(),
        finish_reason: Some("stop".into()),
        tool_calls: vec![call("c1", "grep"), call("c2", "read")],
        tool_results: Vec::new(),
        started_at: base,
        finished_at: Some(base + chrono::Duration::hours(8)),
        llm_reasoning: None,
        prompt_tokens: 321_833,
        completion_tokens: 78,
        total_tokens: 321_911,
        reasoning_tokens: None,
        reasoning_tokens_estimate: None,
        usage_source: "provider_reported".into(),
        provider_attempts: None,
        raw_usage: None,
        stream_open_ms: None,
        first_token_ms: None,
        stream_decode_ms: None,
        reasoning_decode_ms: None,
        content_decode_ms: None,
        tool_timings: timings,
    };
    let row = |ordinal: usize, name: &str| memory::FlightToolCall {
        receipt_id: "oxloop:r1".into(),
        ordinal,
        iteration: Some(1),
        tool_name: name.into(),
        arguments: serde_json::json!({}),
        result_text: Some("match".into()),
        success: Some(true),
        started_at: None,
        finished_at: None,
    };

    let window = |id: &str, millis: i64| shared::types::ToolCallTiming {
        tool_call_id: id.to_string(),
        started_at: base + chrono::Duration::milliseconds(millis),
        finished_at: base + chrono::Duration::milliseconds(millis + 5),
    };
    let steps = vec![step(vec![window("c1", 0), window("c2", 12)])];
    let mut rows = vec![row(0, "grep"), row(1, "read")];
    Agent::stamp_receipt_call_windows(&mut rows, &steps);
    assert_eq!(rows[0].started_at, Some(base));
    assert_eq!(
        rows[0].finished_at,
        Some(base + chrono::Duration::milliseconds(5))
    );
    assert_eq!(
        rows[1].started_at,
        Some(base + chrono::Duration::milliseconds(12))
    );
    assert_ne!(
        rows[0].finished_at, rows[1].finished_at,
        "two calls in one iteration must not share a stamp"
    );
    for row in &rows {
        let window = row.finished_at.unwrap() - row.started_at.unwrap();
        assert!(
            window < chrono::Duration::hours(1),
            "a measured window is the call, not the iteration"
        );
    }

    // No measurement means no stamp — the honest null, never a borrowed one.
    let mut rows = vec![row(0, "grep"), row(1, "read")];
    Agent::stamp_receipt_call_windows(&mut rows, &[step(Vec::new())]);
    assert!(rows.iter().all(|row| row.started_at.is_none()));
}

#[test]
fn unfinished_narration_matches_intent_not_reports() {
    // The two real shapes: mid-thought narration
    // served as a final answer.
    for prose in [
        "Continuing from where I left off — I have the root cause confirmed. Quick read of the attack/combat config to size the headless kill test correctly, then I'll make",
        "The test is decisive: TEST 2 calls `updateCombat(0.2)` directly, with no `updateUnits` before it. Let me read the rest of the test so I can add a cheap guard",
        "I will now rebuild the index and rerun the benchmark.",
        "I'm going to wire the rally flag next.",
        "and then",
    ] {
        assert!(is_unfinished_narration(prose), "should match: {prose}");
    }
    for prose in [
        "Done — suite green. verify-features 18/18, bench 0.88 ms/frame.",
        "The task is complete. 3 files changed: src/a.js, src/b.js.",
        "I can't help with that request.",
        "Nothing to do: the repo is already clean.",
    ] {
        assert!(!is_unfinished_narration(prose), "should NOT match: {prose}");
    }
}

#[test]
fn reasoning_degeneration_catches_token_salad_signatures() {
    // The signatures: a flood of HTML tag fragments in one window, and
    // a tab-separated word-salad line.
    let tag_flood = "scanning the render loop for the batch template key. ".repeat(30)
        + &"</p </t </h </p <br </p <span </p </t </h ".repeat(10);
    assert_eq!(
        reasoning_degeneration(&tag_flood),
        Some("html_tag_fragment_flood"),
        "a dense tag-fragment window must fire"
    );
    let salad = (0..20)
        .map(|i| format!("frag{i}"))
        .collect::<Vec<_>>()
        .join("\t");
    assert_eq!(
        reasoning_degeneration(&format!("analysis\n{salad}\nmore")),
        Some("tab_separated_word_salad"),
        "a tab-salad line must fire"
    );
}

#[test]
fn reasoning_degeneration_stays_silent_on_healthy_code_reasoning() {
    // Symbol-dense but genuine reasoning: code snippets, diff markers, paths,
    // Markdown — the shapes every healthy stream carries.
    let healthy = r#"The bug is in `spawnUnit` (src/units.js:67): it calls `renderBatcher.spawn('unit', type, owner)`
but never proxies `entity.mesh.position`. The diff shows:

- const mesh = makeUnitMesh(type);
+ const handle = renderBatcher.spawn('unit', type, owner);

<html> and <body> appear in index.html, so tag fragments exist — but sparse.
Diffs, paths (`bench/sim-bench.mjs --frames 120`), and markdown rules (----)
are all normal. The 4-gram repetition of a long repeated structure (like the
template header above) is legitimate reasoning, not a loop. Conclusion: wire
the handle proxy through moveToward and rerun the bench."#;
    assert_eq!(reasoning_degeneration(healthy), None);
    // Threshold edges: 39 fragments in one window stay silent, 40 fire.
    let fragment = "</p ";
    let quiet = format!("{}{}", "prose. ".repeat(80), fragment.repeat(39));
    let loud = format!("{}{}", "prose. ".repeat(80), fragment.repeat(40));
    assert_eq!(reasoning_degeneration(&quiet), None);
    assert!(reasoning_degeneration(&loud).is_some());
    let fifteen: String = (0..15)
        .map(|i| format!("w{i}"))
        .collect::<Vec<_>>()
        .join("\t");
    assert_eq!(
        reasoning_degeneration(&fifteen),
        None,
        "15 fragments is under the salad threshold"
    );
}

#[tokio::test]
async fn persisted_tool_results_store_the_wire_view_and_spool_the_full_output() {
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());
    let agent = Agent::new(Arc::new(config), mock_llm(), dummy_memory(&dir).await)
        .await
        .unwrap();
    let session_id = "spool-persist-session".to_string();

    // Under the cap: byte-identical pass-through, nothing spooled.
    let small = "short output".to_string();
    let view = agent
        .persist_tool_result_view(&session_id, "call-small", "read", small.clone(), 4000)
        .await;
    assert_eq!(view, small);
    assert!(!dir
        .path()
        .join(".oxagent/spool/spool-persist-session/call-small.txt")
        .exists());

    // Over the cap: the persisted view is the bounded head+tail wire shape
    // (compile_history parity, spool pointer included) and the full text
    // lands in the spool at persist time — a run that dies before the next
    // context build still has its tool output on disk.
    let big = format!("HEAD{}\nmid\n{}TAIL", "a".repeat(8_000), "b".repeat(8_000));
    let view = agent
        .persist_tool_result_view(&session_id, "call-big", "read", big.clone(), 4000)
        .await;
    assert!(view.chars().count() < big.chars().count());
    assert!(view.contains("output truncated"));
    assert!(view.contains("full output saved to"));
    // A truncated `read` result teaches the paging escape hatch — a model
    // that re-reads the whole file after seeing head+tail is the dominant
    // re-read loop.
    assert!(view.contains("start_line/end_line"));
    let spool_path = dir
        .path()
        .join(".oxagent/spool/spool-persist-session/call-big.txt");
    assert_eq!(std::fs::read_to_string(&spool_path).unwrap(), big);
    // The model-visible slice keeps the tail (the interesting end of command
    // output), not just the head the pre-spool wire view carried.
    assert!(view.ends_with("TAIL"));

    // Non-read tools get the plain marker — the paging advice would be noise
    // for output that has no line window.
    let view = agent
        .persist_tool_result_view(&session_id, "call-exec", "process_exec", big.clone(), 4000)
        .await;
    assert!(view.contains("output truncated"));
    assert!(!view.contains("start_line/end_line"));

    // Spooling disabled: truncation still applies, no disk write.
    let dir2 = tempfile::tempdir().unwrap();
    let mut config2 = config::Config::default();
    config2.agent.workspace = dir2.path().to_path_buf();
    config2.agent.loop_config.tool_result_spool = false;
    let agent2 = Agent::new(Arc::new(config2), mock_llm(), dummy_memory(&dir2).await)
        .await
        .unwrap();
    let view = agent2
        .persist_tool_result_view(&session_id, "call-nospool", "grep", big, 4000)
        .await;
    assert!(view.contains("output truncated"));
    assert!(!view.contains("full output saved to"));
    assert!(!dir2.path().join(".oxagent/spool").exists());
}

#[tokio::test]
async fn spool_write_is_write_once_and_a_different_content_re_save_keeps_the_first() {
    // The contract says the full output is "written once (idempotent)" per
    // tool-call id. Pin both halves: an identical re-persist changes
    // nothing, and a re-persist with DIFFERENT content does not refresh the
    // file — whichever full output landed first is what the pointer serves.
    // (That guard is what keeps `compile_history`'s capped-row re-spool from
    // overwriting the persist-time full output with the already-capped
    // view.)
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());
    let agent = Agent::new(Arc::new(config), mock_llm(), dummy_memory(&dir).await)
        .await
        .unwrap();
    let session_id = "spool-idempotent-session".to_string();
    let path = dir
        .path()
        .join(".oxagent/spool/spool-idempotent-session/call-once.txt");

    let first = format!("FIRST{}\nEND", "a".repeat(8_000));
    let _ = agent
        .persist_tool_result_view(&session_id, "call-once", "read", first.clone(), 4000)
        .await;
    assert_eq!(std::fs::read_to_string(&path).unwrap(), first);

    // Identical re-persist: byte-identical file, no duplicate artifacts.
    let _ = agent
        .persist_tool_result_view(&session_id, "call-once", "read", first.clone(), 4000)
        .await;
    assert_eq!(std::fs::read_to_string(&path).unwrap(), first);
    let entries = std::fs::read_dir(path.parent().unwrap()).unwrap().count();
    assert_eq!(entries, 1, "one artifact per call id");

    // Different content under the same id: the first write stands, and the
    // view still points at the file — so the contract must say a re-persist
    // cannot refresh a spooled id.
    let second = format!("SECOND{}\nEND", "b".repeat(8_000));
    let view = agent
        .persist_tool_result_view(&session_id, "call-once", "read", second, 4000)
        .await;
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        first,
        "write-once: the first full output stands"
    );
    assert!(view.contains("full output saved to"), "{view}");
}

#[tokio::test]
async fn spool_write_failure_never_advertises_a_missing_file() {
    // A spool that cannot be written must not be advertised: the notice
    // would send the model after a path that does not exist, burning an
    // iteration and losing the output. dsh's spill policy keeps the
    // original content visible when recovery fails — here the head+tail
    // slice plus an honest marker is the equivalent.
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());
    let agent = Agent::new(Arc::new(config), mock_llm(), dummy_memory(&dir).await)
        .await
        .unwrap();
    let session_id = "spool-failure-session".to_string();

    // Make the spool root un-creatable: a regular file where the directory
    // must be (create_dir_all then fails with ENOTDIR).
    std::fs::create_dir_all(dir.path().join(".oxagent")).unwrap();
    std::fs::write(dir.path().join(".oxagent/spool"), "not a directory").unwrap();

    let big = format!("HEAD{}\nmid\n{}TAIL", "a".repeat(8_000), "b".repeat(8_000));
    let view = agent
        .persist_tool_result_view(&session_id, "call-fail", "read", big, 4000)
        .await;
    assert!(view.contains("output truncated"), "{view}");
    assert!(
        view.ends_with("TAIL"),
        "the tail still rides the view: {view}"
    );
    assert!(
        !view.contains("full output saved to"),
        "a spool that was never written must not be advertised: {view}"
    );
    assert!(!dir
        .path()
        .join(".oxagent/spool/spool-failure-session/call-fail.txt")
        .exists());
}

#[test]
fn truncation_marker_names_the_shown_and_omitted_sizes() {
    // The bridge is self-describing: the model learns what the cap cost it
    // (shown of total, omitted span) without opening the spool.
    let full = format!("{}\n{}\n", "a".repeat(6_000), "z".repeat(6_000));
    let view = truncate_tool_output(&full, 2_000, None, std::path::Path::new("/w"), None);
    assert!(view.contains("output truncated: 2000 of 12002 chars shown, 10002 omitted"));
}

#[test]
fn effective_tool_output_cap_pins_non_default_and_scales_on_wide_windows() {
    use super::support::{effective_tool_output_cap, SCALED_TOOL_OUTPUT_CAP};

    // Any configured value other than the built-in default is a hard pin,
    // regardless of window size.
    assert_eq!(effective_tool_output_cap(2_000, 1_000_000), 2_000);
    assert_eq!(effective_tool_output_cap(100_000, 32_000), 100_000);
    // The default means "auto": the floor on narrow models …
    assert_eq!(
        effective_tool_output_cap(
            config::DEFAULT_MAX_TOOL_OUTPUT_CHARS,
            config::DEFAULT_MAX_TOOL_OUTPUT_CHARS
        ),
        config::DEFAULT_MAX_TOOL_OUTPUT_CHARS
    );
    assert_eq!(
        effective_tool_output_cap(config::DEFAULT_MAX_TOOL_OUTPUT_CHARS, 128_000),
        config::DEFAULT_MAX_TOOL_OUTPUT_CHARS
    );
    // … and the scaled ceiling at the wide-context line (threshold shared
    // with `Config::validate`'s advisory — `config::WIDE_CONTEXT_TOKENS`).
    assert_eq!(
        effective_tool_output_cap(
            config::DEFAULT_MAX_TOOL_OUTPUT_CHARS,
            config::WIDE_CONTEXT_TOKENS
        ),
        SCALED_TOOL_OUTPUT_CAP
    );
    assert_eq!(
        effective_tool_output_cap(config::DEFAULT_MAX_TOOL_OUTPUT_CHARS, 800_000),
        SCALED_TOOL_OUTPUT_CAP
    );
}

#[test]
fn empty_response_step_preserves_billed_reasoning_and_usage() {
    // Two reasoning-only turns (~1k billed completion
    // tokens each, zero visible content) die with the run and leave no step
    // rows — the paid thinking vanishes. The audit record keeps it.
    let turn = crate::turn_source::ModelTurn {
        content: String::new(),
        reasoning_content: Some("I should read the ledger diff next".to_string()),
        tool_calls: Vec::new(),
        finish_reason: Some("stop".to_string()),
        usage: llm_providers::TokenUsage {
            prompt_tokens: 132_775,
            completion_tokens: 1_070,
            total_tokens: 133_845,
            reasoning_tokens: Some(1_070),
            ..llm_providers::TokenUsage::default()
        },
        reasoning_ms: Some(6_000),
        stream_timing: crate::turn_source::TurnStreamTiming {
            open_ms: Some(80),
            first_token_ms: Some(420),
            decode_ms: Some(11_500),
            reasoning_decode_ms: Some(6_000),
            content_decode_ms: Some(5_400),
        },
        text_truncated: false,
        stream_cap_bytes: None,
    };
    let step = empty_response_step(38, &turn);
    assert_eq!(step.iteration, 38);
    assert!(step.llm_content.is_empty());
    assert_eq!(
        step.llm_reasoning.as_deref(),
        Some("I should read the ledger diff next")
    );
    assert_eq!(step.prompt_tokens, 132_775);
    assert_eq!(step.completion_tokens, 1_070);
    assert_eq!(step.reasoning_tokens, Some(1_070));
    assert!(step.finished_at.is_some());
    assert!(step.tool_calls.is_empty() && step.tool_results.is_empty());
}

#[tokio::test]
async fn delegation_roster_preamble_rides_only_when_armed() {
    // The armed-roster line names the roster so the model delegates to
    // someone, not to an abstract capability — and an unarmed session pays
    // zero tokens for it.
    let dir = tempfile::tempdir().unwrap();
    let agent = domain_gate_agent(&dir).await;
    let armed = agent.build_system_prompt(&SessionOverrides {
        delegation_roster: vec!["deepseek-flash".to_string(), "glm".to_string()],
        delegation_worker_slots: 4,
        ..SessionOverrides::from_config(&agent.config)
    });
    assert!(armed.contains("Grug on"));
    assert!(armed.contains("deepseek-flash, glm"));
    // The slot budget rides with the roster so the planner sizes its first
    // wave against the real per-wave cap.
    assert!(armed.contains("Worker slots: 4 —"), "{armed}");
    assert!(armed.contains("at most 4 task(s)/resume(s)"), "{armed}");
    // The choice rides with the roster: one task → grug_agent, independent
    // tasks → one wave, dependent tasks → sequence.
    assert!(armed.contains("`grug_agent`"));
    assert!(armed.contains("one `swarm_spawn` call"));

    let plain = agent.build_system_prompt(&SessionOverrides::from_config(&agent.config));
    assert!(!plain.contains("Grug on"));
}

#[test]
fn delegation_nudge_shape_counts_explores_and_suppresses_on_delegation() {
    // The nudge's trigger: explore-class calls accumulate across steps, any
    // delegation family call suppresses it forever, and other tools never
    // count — the steer fires on sweep shape, never on call-count alone.
    use super::phases::delegation_nudge_shape;
    let step_with = |tools: &[&str]| TrajectoryStep {
        iteration: 1,
        llm_content: String::new(),
        finish_reason: None,
        tool_calls: tools
            .iter()
            .map(|name| ToolCall {
                id: "c".to_string(),
                name: name.to_string(),
                arguments: serde_json::json!({}),
            })
            .collect(),
        tool_results: Vec::new(),
        started_at: chrono::Utc::now(),
        finished_at: None,
        llm_reasoning: None,
        prompt_tokens: 0,
        completion_tokens: 0,
        total_tokens: 0,
        reasoning_tokens: None,
        reasoning_tokens_estimate: None,
        usage_source: String::new(),
        tool_timings: Vec::new(),
        provider_attempts: None,
        raw_usage: None,
        stream_open_ms: None,
        first_token_ms: None,
        stream_decode_ms: None,
        content_decode_ms: None,
        reasoning_decode_ms: None,
    };
    let steps = vec![
        step_with(&["read", "grep"]),
        step_with(&["glob", "edit", "read"]),
    ];
    assert_eq!(delegation_nudge_shape(&steps), (4, false));

    // Any delegation call — even one amid a big sweep — suppresses forever.
    let delegated = vec![steps[0].clone(), step_with(&["grug_agent"])];
    assert_eq!(delegation_nudge_shape(&delegated), (2, true));
    let eight_reads = ["read"; 8];
    let waved = vec![step_with(&eight_reads), step_with(&["swarm_spawn"])];
    let (explores, delegated) = delegation_nudge_shape(&waved);
    assert_eq!((explores, delegated), (8, true));
}

#[test]
fn parallel_delegation_advice_fires_once_after_two_blocking_delegations() {
    // The advisory is a one-shot note, not a hold: it appears only after the
    // run has finished TWO successful BLOCKING delegations, only when a wave is
    // actually usable on that run, and never again once it has fired.
    use super::phases::{delegation_parallel_shape, parallel_delegation_advice};
    let step = |results: Vec<ToolResult>| TrajectoryStep {
        iteration: 1,
        llm_content: String::new(),
        finish_reason: None,
        tool_calls: Vec::new(),
        tool_results: results,
        started_at: chrono::Utc::now(),
        finished_at: None,
        llm_reasoning: None,
        prompt_tokens: 0,
        completion_tokens: 0,
        total_tokens: 0,
        reasoning_tokens: None,
        reasoning_tokens_estimate: None,
        usage_source: String::new(),
        tool_timings: Vec::new(),
        provider_attempts: None,
        raw_usage: None,
        stream_open_ms: None,
        first_token_ms: None,
        stream_decode_ms: None,
        content_decode_ms: None,
        reasoning_decode_ms: None,
    };
    let blocking_child = || ToolResult {
        tool_name: "grug_agent".to_string(),
        output: "child digest: found three call sites".to_string(),
        error: None,
        data: None,
    };
    let detached_child = || ToolResult {
        tool_name: "grug_agent".to_string(),
        output: "Grug agent 'grug' (child 1) launched in the background: its result \
                 arrives automatically as a system note when it finishes — keep working."
            .to_string(),
        error: None,
        data: None,
    };
    let rejected_child = || ToolResult {
        tool_name: "grug_agent".to_string(),
        output: String::new(),
        error: Some("approval denied".to_string()),
        data: None,
    };
    let wave = || ToolResult {
        tool_name: "swarm_spawn".to_string(),
        output: "Swarm wave 1 completed: 2 children".to_string(),
        error: None,
        data: None,
    };
    let advice = |steps: &[TrajectoryStep], wave_usable: bool, advised: bool| {
        parallel_delegation_advice(steps, wave_usable, true, true, advised)
    };

    // Two blocking delegations: the advice names the wave once.
    let two = [step(vec![blocking_child(), blocking_child()])];
    let note = advice(&two, true, false).expect("two blocking delegations advise a wave");
    assert!(note.contains("ONE `swarm_spawn` call"));
    assert!(
        note.contains("depend"),
        "dependency must stay legitimate — the note advises, it never infers independence"
    );
    // One child is not a pattern yet.
    assert!(advice(&[step(vec![blocking_child()])], true, false).is_none());
    // A rejected call is not a delegation.
    assert!(advice(
        &[step(vec![blocking_child(), rejected_child()])],
        true,
        false
    )
    .is_none());
    // Detached children are already concurrent — nothing to advise.
    assert!(advice(
        &[step(vec![blocking_child(), detached_child()])],
        true,
        false
    )
    .is_none());
    // A wave already ran: the advice has nothing left to offer.
    assert!(advice(
        &[step(vec![blocking_child(), blocking_child(), wave()])],
        true,
        false
    )
    .is_none());
    // The wave must be usable on THIS run (no schema on the wire, no advice).
    assert!(advice(&two, false, false).is_none());
    // One shot per run.
    assert!(advice(&two, true, true).is_none());
    // No bound roster means the family is not on the wire at all.
    assert!(parallel_delegation_advice(&two, true, false, true, false).is_none());
    // A posture whose tier does not arm the steer keeps it silent.
    assert!(parallel_delegation_advice(&two, true, true, false, false).is_none());

    // The probe itself: only successful blocking children count.
    assert_eq!(
        delegation_parallel_shape(&[step(vec![
            blocking_child(),
            detached_child(),
            rejected_child()
        ])]),
        super::phases::DelegationParallelShape {
            blocking_successes: 1,
            wave_used: false,
        }
    );
    assert!(delegation_parallel_shape(&[step(vec![wave()])]).wave_used);
}

#[test]
fn subagent_used_stamp_appears_only_on_delegating_runs() {
    // P3 eval hook: the receipt metadata carries `subagent_used: true` only
    // when the trajectory contains a successful grug_agent/swarm_spawn call;
    // a failed delegation call is not a delegation. Drives the real
    // predicate `persist_agent_run_audit` stamps the receipt with.
    let step_with = |tool: &str, error: Option<String>| TrajectoryStep {
        iteration: 1,
        llm_content: String::new(),
        finish_reason: None,
        tool_calls: vec![ToolCall {
            id: "c".to_string(),
            name: tool.to_string(),
            arguments: serde_json::json!({}),
        }],
        tool_results: vec![ToolResult {
            tool_name: tool.to_string(),
            output: String::new(),
            error,
            data: None,
        }],
        started_at: chrono::Utc::now(),
        finished_at: None,
        llm_reasoning: None,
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
        raw_usage: None,
        tool_timings: Vec::new(),
    };
    let delegated = vec![step_with("grug_agent", None)];
    let failed = vec![step_with("grug_agent", Some("boom".to_string()))];
    let ordinary = vec![step_with("read", None)];
    let swarm_spawned = vec![step_with("swarm_spawn", None)];
    assert!(super::subagent_used_in_steps(&delegated));
    assert!(!super::subagent_used_in_steps(&failed));
    assert!(!super::subagent_used_in_steps(&ordinary));
    assert!(super::subagent_used_in_steps(&swarm_spawned));
}

/// The latency-aware auto-summary budget: a provider whose observed call tail
/// exceeds the budget ceiling gets NO summarizer attempt — the digest is
/// served and the provider is never called. Spending a call that cannot
/// succeed only queues more work on the provider that is already the
/// bottleneck (seven guaranteed 20 s timeouts in one run, in the wild).
#[tokio::test]
async fn summarize_skips_the_llm_when_the_observed_provider_tail_exceeds_the_ceiling() {
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let stub = Arc::new(ThrottleStub {
        content: "recap".to_string(),
        delay: std::time::Duration::ZERO,
        calls: Arc::clone(&calls),
    });
    let agent = Arc::new(
        Agent::new(Arc::new(config), stub, dummy_memory(&dir).await)
            .await
            .unwrap(),
    );
    let session_id = "slow-provider-session".to_string();
    agent
        .memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    // The run's own model calls have been slow enough to saturate the ceiling.
    agent
        .summary_latency
        .observe(std::time::Duration::from_secs(300));
    let older = vec![
        Message::user("older turn one"),
        Message::user("older turn two"),
    ];
    let summary = agent
        .summarize_with_throttle(&session_id, &older, None)
        .await;
    assert!(
        summary.starts_with("Earlier conversation summary:"),
        "the digest must be served when the attempt is skipped, got: {summary}"
    );
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "no provider call may be spent on a budget the tail has already exceeded"
    );
}

/// The auto-compaction level resolves once, session override first. The
/// pressure trigger, the D1 clearance, and the meter all read this one field,
/// so a value that failed to cascade would price three different budgets —
/// and an out-of-range value must defer rather than compact every build.
#[tokio::test]
async fn compression_threshold_cascade_session_override_beats_config() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.loop_config.compression_threshold = 0.8;
    let memory = dummy_memory(&dir).await;
    let session_id: SessionId = "threshold-session".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    let agent = Agent::new(Arc::new(config), Arc::new(CachedUsageStub), memory)
        .await
        .unwrap();

    // No override: the config tier wins.
    let resolved = agent.session_overrides(&session_id).await;
    assert_eq!(resolved.compression_threshold, 0.8);

    // An explicit session override beats the config tier — the "let one long
    // thread run fuller than the machine default" path.
    agent
        .memory
        .update_session_metadata(&session_id, |meta| {
            shared::types::apply_compression_threshold(meta, Some(0.95));
        })
        .await
        .unwrap();
    let resolved = agent.session_overrides(&session_id).await;
    assert_eq!(resolved.compression_threshold, 0.95);

    // Out-of-range metadata defers to the config tier rather than compacting
    // on every build (0.0) or reading past the hard window (> 1.0).
    for invalid in [0.0_f32, 1.5_f32] {
        agent
            .memory
            .update_session_metadata(&session_id, |meta| {
                shared::types::apply_compression_threshold(meta, Some(invalid));
            })
            .await
            .unwrap();
        let resolved = agent.session_overrides(&session_id).await;
        assert_eq!(
            resolved.compression_threshold, 0.8,
            "an out-of-range {invalid} must defer to the config tier"
        );
    }
}

/// The loop-posture cascade (A1): session override → `[agent.loop]
/// posture` → built-in default, with an invalid metadata value deferring
/// to the config tier instead of silently picking one.
#[tokio::test]
async fn loop_posture_cascade_session_override_beats_config() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.loop_config.posture = config::Posture::Handholding;
    let memory = dummy_memory(&dir).await;
    let session_id: SessionId = "posture-session".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    let agent = Agent::new(Arc::new(config), Arc::new(CachedUsageStub), memory)
        .await
        .unwrap();

    // No override: the config tier wins.
    let resolved = agent.session_overrides(&session_id).await;
    assert_eq!(resolved.loop_posture, config::Posture::Handholding);

    // An explicit session override beats the config tier.
    agent
        .memory
        .update_session_metadata(&session_id, |meta| {
            shared::types::apply_loop_posture_override(meta, Some("trusted"));
        })
        .await
        .unwrap();
    let resolved = agent.session_overrides(&session_id).await;
    assert_eq!(resolved.loop_posture, config::Posture::Trusted);

    // A hand-edited invalid value defers to the config tier — never a
    // silent pick of some other posture.
    agent
        .memory
        .update_session_metadata(&session_id, |meta| {
            shared::types::apply_loop_posture_override(meta, Some("handholdong"));
        })
        .await
        .unwrap();
    let resolved = agent.session_overrides(&session_id).await;
    assert_eq!(resolved.loop_posture, config::Posture::Handholding);

    // Clearing the override returns to the config tier.
    agent
        .memory
        .update_session_metadata(&session_id, |meta| {
            shared::types::apply_loop_posture_override(meta, None);
        })
        .await
        .unwrap();
    let resolved = agent.session_overrides(&session_id).await;
    assert_eq!(resolved.loop_posture, config::Posture::Handholding);
}

/// D1 measure primitive: the pressure basis recomputed as if every tool
/// row rendered at `view_cap` — through the same `wire_view_chars` the
/// meter uses, so the measurement and the compile render can never
/// disagree about what "cleared" means.
#[test]
fn pruned_view_tokens_bounds_tool_rows_and_counts_pruned_rows() {
    let fat = tool_message("f".repeat(60_000), "call-1");
    let short = tool_message("tiny".to_string(), "call-2");
    let user = Message::user("hello");
    // view_cap 8k with keep_recent 2: the fat row is inside the keep-recent
    // window so it renders at the cap rather than as a stub, but the cap is
    // still a shed — it counts as pruned and its view counts 8,000 chars.
    let (tokens, rows) = pruned_view_tokens(&[fat.clone(), short.clone(), user.clone()], 8_000, 2);
    assert_eq!(rows, 1, "rows above the view cap count as pruned");
    let expected_chars = 8_000 + "tiny".len() + "hello".len();
    assert_eq!(tokens, expected_chars.div_ceil(4));
    // A cap above the content prunes nothing.
    let (_, rows) = pruned_view_tokens(std::slice::from_ref(&fat), 60_001, 1);
    assert_eq!(rows, 0);
    // Micro-compact tier: rows older than the keep-recent window render as
    // the stub, and the newest rows stay verbatim — the measure mirrors the
    // compile's render, so a clearance measured here is the render the model
    // sees.
    let (tokens, rows) = pruned_view_tokens(&[fat, short, user], 8_000, 1);
    assert_eq!(rows, 1, "only the row past the keep-recent window stubs");
    let expected_chars = super::MICROCOMPACT_STUB.chars().count() + "tiny".len() + "hello".len();
    assert_eq!(tokens, expected_chars.div_ceil(4));
}

/// D1 decision (the design note's metric, asserted as receipts): a
/// pressure-triggered compaction whose pruned wire view clears the budget
/// skips the paid summarizer, reverses the split, persists the marker,
/// and reports `oxloop.compaction.pruned` — the summarizer is never
/// called. The not-cleared twin runs today's path byte-for-byte.
#[tokio::test]
async fn prune_before_compact_skips_the_summarizer_only_when_the_view_clears() {
    // --- cleared: budget sits BETWEEN the pruned view and the raw view ---
    let workspace = tempfile::tempdir().unwrap();
    let mut config = test_config(workspace.path());
    // A wire-cap pin: stored fat rows exceed the 8k view cap, so the prune
    // has something to shed.
    config.agent.max_tool_output_chars = 60_000;
    // 32k window × 0.07 = 2,240 budget: the 60k-char tool row (15k tokens)
    // blows it; the 8k view (2k tokens) fits under it.
    config.agent.loop_config.compression_threshold = 0.07;

    let stub = CapturingStub::success("should never be asked");
    let memory = persistent_store(workspace.path()).await;
    let session_id: SessionId = "prune-clear".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    memory
        .append_message(&session_id, Message::user("what is the plan?"))
        .await;
    memory
        .append_message(&session_id, tool_message("f".repeat(60_000), "call-1"))
        .await;
    let agent = Agent::new(
        Arc::new(config),
        stub.clone() as Arc<dyn llm_providers::LLMProvider>,
        memory,
    )
    .await
    .unwrap();
    let observed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Arc::clone(&observed);
    agent
        .set_oxloop_event_sink(Some(Arc::new(move |_run, event, _seq| {
            sink.lock().unwrap().push((event.name, event.payload));
        })))
        .await;
    // push_oxloop_event only writes while a run is active — arm one like
    // the loop does (relief events belong to a live run anyway).
    let trajectory = TrajectoryRecord::new(
        session_id.clone(),
        "chat",
        None,
        "task",
        agent.llm.model(),
        None,
    );
    agent
        .start_oxloop_run(&trajectory, &ContextUsageReport::default())
        .await;

    let context = agent.build_context(&session_id, "task").await.unwrap();

    // The split reversed: nothing was cut, no summary was drafted.
    assert_eq!(
        context.history.len(),
        2,
        "the cleared path keeps the full transcript"
    );
    assert!(
        context.summary.is_empty() || !context.summary.contains("Earlier conversation summary"),
        "no summary (recap or digest) on the cleared path: {:?}",
        context.summary
    );
    // The metric receipts: relief reported, marker persisted, summarizer
    // never invoked (the scripted provider would have recorded the call).
    {
        let events = observed.lock().unwrap();
        let pruned = events
            .iter()
            .find(|(name, _)| name == "oxloop.compaction.pruned")
            .expect("the relief must be observable");
        let payload = pruned.1.as_ref().expect("payload");
        assert_eq!(
            payload.get("skipped_summarizer").and_then(|v| v.as_bool()),
            Some(true)
        );
        assert_eq!(payload.get("pruned_rows").and_then(|v| v.as_u64()), Some(1));
        assert_eq!(
            payload.get("view_cap").and_then(|v| v.as_u64()),
            Some(8_000)
        );
        assert!(
            payload
                .get("freed_chars")
                .and_then(|v| v.as_u64())
                .unwrap_or(0)
                > 0
        );
    }
    assert!(
        stub.captured().0.is_empty(),
        "the paid summarizer must not be called when the view clears"
    );
    let meta = agent
        .memory
        .get_session_metadata(&session_id)
        .await
        .unwrap();
    assert_eq!(
        shared::types::compaction_pruned_cap(&meta),
        Some(8_000),
        "the marker persists so later compiles render the view"
    );

    // --- not cleared: the budget is BELOW the pruned view too → today's path ---
    let workspace = tempfile::tempdir().unwrap();
    let mut config = test_config(workspace.path());
    config.agent.max_tool_output_chars = 60_000;
    config.agent.loop_config.compression_threshold = 0.005; // 32k × 0.005 = 160 budget
    let stub = CapturingStub::success("recap under pressure");
    let memory = persistent_store(workspace.path()).await;
    let session_id: SessionId = "prune-stays".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    // Over 20 messages so the protect-window split leaves an `older` prefix
    // for the summarizer to spend on.
    for i in 0..24 {
        memory
            .append_message(&session_id, Message::user(format!("turn {i}")))
            .await;
    }
    memory
        .append_message(&session_id, tool_message("f".repeat(60_000), "call-1"))
        .await;
    let agent = Agent::new(
        Arc::new(config),
        stub.clone() as Arc<dyn llm_providers::LLMProvider>,
        memory,
    )
    .await
    .unwrap();
    let observed = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = Arc::clone(&observed);
    agent
        .set_oxloop_event_sink(Some(Arc::new(move |_run, event, _seq| {
            sink.lock().unwrap().push(event.name);
        })))
        .await;
    let trajectory = TrajectoryRecord::new(
        session_id.clone(),
        "chat",
        None,
        "task",
        agent.llm.model(),
        None,
    );
    agent
        .start_oxloop_run(&trajectory, &ContextUsageReport::default())
        .await;

    let context = agent.build_context(&session_id, "task").await.unwrap();

    assert!(
        context.summary.contains("recap under pressure"),
        "still over budget after the view → the summarizer spends as today"
    );
    assert!(
        observed
            .lock()
            .unwrap()
            .iter()
            .all(|name| name != "oxloop.compaction.pruned"),
        "no relief is reported when the view does not clear"
    );
    assert!(
        !stub.captured().0.is_empty(),
        "the summarizer was called on the not-cleared path"
    );
    let meta = agent
        .memory
        .get_session_metadata(&session_id)
        .await
        .unwrap();
    assert_eq!(
        shared::types::compaction_pruned_cap(&meta),
        None,
        "no marker without a clearance"
    );
}

/// The forced mid-run compaction tier: once the projected total crosses
/// `budget × compaction_force_ratio` (default 90%), the iteration boundary
/// compacts deterministically — it does not wait for the model to react to
/// the wrap-up nudges, and it fires long before the effective-window wall.
/// The estimate is calibrated on a scratch session's actual wire so the
/// padded session lands strictly between the forced trigger and the
/// run-start budget: past the forced tier, under every other trigger.
#[tokio::test]
async fn forced_compaction_fires_at_the_force_ratio_midrun() {
    let workspace = tempfile::tempdir().unwrap();
    let mut config = test_config(workspace.path());
    config.agent.loop_config.compaction_strategy = config::CompactionStrategy::Preview;
    // 200k window × 0.1 = 20k budget → forced trigger 18k; the
    // effective-window wall sits at 167_232, far above everything here.
    config.agent.loop_config.context_window_tokens = 200_000;
    config.agent.loop_config.compression_threshold = 0.1;
    // Hard-pin the tool-output cap above the padding so the fat row rides
    // the wire whole (the default cap would truncate it and shrink the
    // estimate below every trigger).
    config.agent.max_tool_output_chars = 400_000;

    let stub = CapturingStub::success("The task is complete: every file verified.");
    let memory = persistent_store(workspace.path()).await;

    // Calibrate the fixed overhead (system prompt + tool surface + briefs)
    // off a scratch session's actual wire, then size the padding so the real
    // session's projected total lands between the forced trigger (18k) and
    // the run-start budget (20k).
    let calib_session: SessionId = "force-calib".to_string();
    memory
        .create_session(calib_session.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    let calib_agent = Agent::new(
        Arc::new(config.clone()),
        stub.clone() as Arc<dyn llm_providers::LLMProvider>,
        memory.clone(),
    )
    .await
    .unwrap();
    calib_agent
        .process_message(calib_session.clone(), "task", "cli", None, None)
        .await
        .unwrap();
    let (calib_messages, calib_tools) = stub.captured();
    let overhead = crate::context::estimate_message_surface(&calib_messages)
        + crate::context::usage_for_tools(&calib_tools).estimated_tokens;
    // One fat tool message lands the projected total at ~19k estimated
    // tokens (chars/4 heuristic — a fresh session has no provider anchor).
    let pad_chars = 19_000usize.saturating_sub(overhead) * 4;
    assert!(
        pad_chars > 4_000,
        "overhead {overhead} must sit well under the target"
    );

    let session_id: SessionId = "force-compact".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    memory
        .append_message(&session_id, Message::user("kickoff"))
        .await;
    // Position 2 of 31: inside the shed prefix (protect_last_n = 20 keeps
    // the newest 20), so the forced compaction actually sheds it. The
    // history alternates user/assistant — a tool-run-only fixture would walk
    // the pair-safe cut back to 0 and shed nothing.
    memory
        .append_message(&session_id, Message::assistant("x".repeat(pad_chars)))
        .await;
    for i in 0..28 {
        let role_message = if i % 2 == 0 {
            Message::user(format!("small {i}"))
        } else {
            Message::assistant(format!("small {i}"))
        };
        memory.append_message(&session_id, role_message).await;
    }

    let agent = Agent::new(
        Arc::new(config),
        stub.clone() as Arc<dyn llm_providers::LLMProvider>,
        memory,
    )
    .await
    .unwrap();
    agent
        .process_message(session_id.clone(), "task", "cli", None, None)
        .await
        .unwrap();

    let forced = agent
        .memory
        .latest_session_event_by_name(&session_id, "oxloop.compaction.forced", "")
        .await
        .unwrap()
        .expect("the forced tier must fire between the ratio and the wall");
    let projected = forced
        .payload
        .get("projected_tokens")
        .and_then(|v| v.as_u64())
        .expect("payload");
    assert!(
        (18_000..20_000).contains(&projected),
        "the crossing must sit between the forced trigger and the budget: {projected}"
    );
    assert_eq!(
        forced
            .payload
            .get("forced_trigger_tokens")
            .and_then(|v| v.as_u64()),
        Some(18_000)
    );
    // The cache accounting pair adds up to the pre-compaction surface: what
    // the compaction shed plus what it re-keys at the miss rate.
    let shed = forced
        .payload
        .get("shed_tokens")
        .and_then(|v| v.as_u64())
        .expect("shed_tokens");
    let rekey = forced
        .payload
        .get("rekey_tokens")
        .and_then(|v| v.as_u64())
        .expect("rekey_tokens");
    assert_eq!(
        shed + rekey,
        projected,
        "shed + re-key must account for the whole pre-compaction surface"
    );
    assert!(
        agent
            .memory
            .latest_session_event_by_name(&session_id, "oxloop.compaction.auto", "")
            .await
            .unwrap()
            .is_none(),
        "neither the run-start nor the wall tier may fire — the forced tier acted first"
    );
    // The model call went out on the compacted surface: the fat row is gone
    // (the wire's estimated tokens sit far below the fat row alone).
    let (messages, _) = stub.captured();
    let wire_tokens = crate::context::estimate_message_surface(&messages);
    assert!(
        wire_tokens < pad_chars / 4,
        "the call after the forced compaction must shed the fat row: {wire_tokens} vs {pad_chars}"
    );
    let context = agent.build_context(&session_id, "task").await.unwrap();
    assert!(
        context.summary.contains("Earlier conversation summary"),
        "a digest summary carried the shed prefix"
    );
}

/// The disabled twin: `compaction_force_ratio = 0` restores the nudge-only
/// budget band — no compaction at all below the effective-window wall, and
/// the model call still carries the fat row.
#[tokio::test]
async fn forced_compaction_ratio_zero_restores_the_nudge_only_band() {
    let workspace = tempfile::tempdir().unwrap();
    let mut config = test_config(workspace.path());
    config.agent.loop_config.compaction_strategy = config::CompactionStrategy::Preview;
    config.agent.loop_config.context_window_tokens = 200_000;
    config.agent.loop_config.compression_threshold = 0.1;
    config.agent.loop_config.compaction_force_ratio = 0.0;
    // Same hard pin as the enabled twin: the fat row must ride the wire
    // whole for the "nothing shed" assertion to mean anything.
    config.agent.max_tool_output_chars = 400_000;

    let stub = CapturingStub::success("The task is complete: every file verified.");
    let memory = persistent_store(workspace.path()).await;
    let session_id: SessionId = "force-off".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    memory
        .append_message(&session_id, Message::user("kickoff"))
        .await;
    // Same shape as the enabled twin: 31 alternating messages, the fat row
    // inside the shed prefix — but nothing may shed it below the wall.
    let pad_chars = 60_000;
    memory
        .append_message(&session_id, Message::assistant("x".repeat(pad_chars)))
        .await;
    for i in 0..28 {
        let role_message = if i % 2 == 0 {
            Message::user(format!("small {i}"))
        } else {
            Message::assistant(format!("small {i}"))
        };
        memory.append_message(&session_id, role_message).await;
    }

    let agent = Agent::new(
        Arc::new(config),
        stub.clone() as Arc<dyn llm_providers::LLMProvider>,
        memory,
    )
    .await
    .unwrap();
    agent
        .process_message(session_id.clone(), "task", "cli", None, None)
        .await
        .unwrap();

    assert!(
        agent
            .memory
            .latest_session_event_by_name(&session_id, "oxloop.compaction.forced", "")
            .await
            .unwrap()
            .is_none(),
        "ratio 0 disables the forced tier"
    );
    assert!(
        agent
            .memory
            .latest_session_event_by_name(&session_id, "oxloop.compaction.auto", "")
            .await
            .unwrap()
            .is_none(),
        "no wall or run-start compaction below the wall either"
    );
    let (messages, _) = stub.captured();
    let wire_tokens = crate::context::estimate_message_surface(&messages);
    assert!(
        wire_tokens > pad_chars / 4,
        "the nudge-only band ships the full surface: {wire_tokens} vs {pad_chars}"
    );
}

/// The note's pinned warm-prefix test: after a pruned apply, the compiled
/// history a warm prefix replays carries the truncation marker — not the
/// fat body the summarizer would have been paid to absorb. The
/// un-marked control proves the marker (not the base cap) did the work.
#[tokio::test]
async fn warm_prefix_carries_the_pruned_marker_not_the_fat_body() {
    let workspace = tempfile::tempdir().unwrap();
    let mut config = test_config(workspace.path());
    config.agent.max_tool_output_chars = 60_000;
    let llm = CapturingStub::success("unused");
    let memory = persistent_store(workspace.path()).await;
    let session_id: SessionId = "warm-prune".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    let agent = Agent::new(
        Arc::new(config.clone()),
        llm as Arc<dyn llm_providers::LLMProvider>,
        memory,
    )
    .await
    .unwrap();

    let fat_body = "f".repeat(60_000);
    let older = vec![tool_message(fat_body.clone(), "call-1")];
    async fn build(
        agent: &Agent,
        session_id: &SessionId,
        older: &[Message],
        overrides: &SessionOverrides,
    ) -> crate::compaction::WarmPrefix {
        agent
            .compose_warm_prefix(WarmPrefixInputs {
                session_id,
                inline_images_attached: false,
                older,
                overrides,
                session_brief: "session brief",
                workspace_brief: "",
            })
            .await
    }

    // Control: no marker → the 60k wire cap lets the fat row through whole.
    let mut plain = SessionOverrides::from_config(&config);
    plain.compaction_pruned_cap = None;
    let warm = build(&agent, &session_id, &older, &plain).await;
    assert!(
        warm.messages
            .iter()
            .any(|m| m.content.text_content().contains(&fat_body)),
        "without the marker the fat body rides the warm prefix (control)"
    );

    // Marker applied (as the clearance persists it): the same prefix now
    // carries the truncation marker instead of the fat body.
    let mut marked = SessionOverrides::from_config(&config);
    marked.compaction_pruned_cap = Some(8_000);
    let warm = build(&agent, &session_id, &older, &marked).await;
    assert!(
        warm.messages
            .iter()
            .any(|m| m.content.text_content().contains("output truncated:")),
        "the pruned view's marker rides the replayed history"
    );
    assert!(
        warm.messages
            .iter()
            .all(|m| !m.content.text_content().contains(&fat_body)),
        "the fat body never rides a pruned warm prefix"
    );
}

/// A spool read is the row the model explicitly asked for again, so the D1
/// prune marker must not stub it: stubbing the one row it re-requested is how
/// a clearance reads as data loss. The sibling row in the same history proves
/// the marker is live in this compile.
#[tokio::test]
async fn microcompaction_never_stubs_a_spool_read() {
    let workspace = tempfile::tempdir().unwrap();
    let mut config = test_config(workspace.path());
    config.agent.max_tool_output_chars = 60_000;
    config.agent.loop_config.microcompact_keep_recent = 1;
    let llm = CapturingStub::success("unused");
    let memory = persistent_store(workspace.path()).await;
    let session_id: SessionId = "spool-exempt".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    let agent = Agent::new(
        Arc::new(config.clone()),
        llm as Arc<dyn llm_providers::LLMProvider>,
        memory,
    )
    .await
    .unwrap();

    let spool_body = format!("SPOOL-BODY-MARKER{}", "s".repeat(500));
    let sibling_body = format!("SIBLING-BODY-MARKER{}", "x".repeat(500));
    let spool_path = format!(".oxagent/spool/{session_id}/call-spool.txt");
    let older = vec![
        assistant_message_with_tool_calls(vec![ToolCall {
            id: "call-spool".to_string(),
            name: "read".to_string(),
            arguments: serde_json::json!({ "path": spool_path }),
        }]),
        tool_message(spool_body.clone(), "call-spool"),
        assistant_message_with_tool_calls(vec![ToolCall {
            id: "call-sibling".to_string(),
            name: "process_exec".to_string(),
            arguments: serde_json::json!({ "command": "ls" }),
        }]),
        tool_message(sibling_body.clone(), "call-sibling"),
        assistant_message_with_tool_calls(vec![ToolCall {
            id: "call-newest".to_string(),
            name: "process_exec".to_string(),
            arguments: serde_json::json!({ "command": "pwd" }),
        }]),
        tool_message("NEWEST-BODY".to_string(), "call-newest"),
    ];

    let mut marked = SessionOverrides::from_config(&config);
    marked.compaction_pruned_cap = Some(8_000);
    let warm = agent
        .compose_warm_prefix(WarmPrefixInputs {
            session_id: &session_id,
            inline_images_attached: false,
            older: &older,
            overrides: &marked,
            session_brief: "session brief",
            workspace_brief: "",
        })
        .await;

    let rendered: Vec<String> = warm
        .messages
        .iter()
        .map(|message| message.content.text_content())
        .collect();
    assert!(
        rendered.iter().any(|text| text.contains(&spool_body)),
        "a spool read keeps its body under the prune marker"
    );
    assert!(
        rendered.iter().all(|text| !text.contains(&sibling_body)),
        "an ordinary old tool row still stubs: {rendered:?}"
    );
    assert!(
        rendered
            .iter()
            .any(|text| text.contains(super::MICROCOMPACT_STUB)),
        "the stub is live in this compile: {rendered:?}"
    );
}

/// Phase 0 pin (context accounting): the report must price THE PROMPT THE RUN
/// SENDS. Today it re-derives its own assembly, and the two paths resolve
/// `SessionOverrides` at different moments — the run holds the snapshot it
/// started with while the report reads the session's current metadata — so a
/// prune marker persisted mid-run (or any override flip) changes what the
/// report renders, and therefore what it prices.
///
/// Live shape (session `ff68ab55`): the run served a windowed context and
/// billed 317,513 prompt tokens while `GET /context` priced the whole
/// transcript at ~819k; the usage anchor (`reported + surface_now − sampled`)
/// then booked the whole difference as growth — 78% displayed against 38%
/// charged. The invariant below is the fix's contract: one assembly, one basis.
#[tokio::test]
async fn the_report_prices_the_prompt_the_run_sends() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = test_config(dir.path());
    // A window this tight makes the windowing/prune decision visible in a
    // short fixture: the run must shed a real prefix to fit.
    config.agent.max_history_window = 8;
    config.agent.loop_config.protect_last_n = 4;
    // Pin the threshold this fixture was calibrated against.
    config.agent.loop_config.compression_threshold = 0.5;
    let memory = dummy_memory(&dir).await;

    let session_id: SessionId = "report-basis".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    // Fatter than the tiny window, alternating roles so the pair-safe cut has
    // somewhere to land.
    for i in 0..20 {
        memory
            .append_message(&session_id, Message::user(format!("ask {i}")))
            .await;
        memory
            .append_message(&session_id, Message::assistant("x".repeat(4_000)))
            .await;
    }

    let stub = CapturingStub::success("done");
    let agent = Agent::new(
        Arc::new(config),
        stub.clone() as Arc<dyn llm_providers::LLMProvider>,
        memory,
    )
    .await
    .unwrap();
    // Same state, same turn: the report must price the prompt THIS run sends.
    // Measured before the run so the run's own appended turn cannot skew the
    // comparison; that skew is a second, structural gap (asserted below).
    let before = agent.inspect_context(&session_id, "task").await.unwrap();

    agent
        .process_message(session_id.clone(), "task", "cli", None, None)
        .await
        .unwrap();

    let (wire_messages, wire_tools) = stub.captured();
    assert!(
        !wire_messages.is_empty(),
        "the run must have called the provider"
    );

    assert_eq!(
        before.prompt_message_count,
        wire_messages.len(),
        "the report must price the prompt the run sends — a different message \
         set is a different prompt, and every number derived from it (the \
         meter, the usage anchor, the pressure nudges) is then about something \
         the provider never billed"
    );
    assert_eq!(
        before.tool_count,
        wire_tools.len(),
        "the report and the run must agree on the wire tool surface"
    );

    // Idle again: with no live run the report re-derives, so it prices the
    // session's persisted state — which now includes the turn the run
    // appended. That drift is what the live frame exists to remove, and why
    // the served frame is gated on a run actually being in flight.
    let after = agent.inspect_context(&session_id, "task").await.unwrap();
    assert!(
        after.prompt_message_count > before.prompt_message_count,
        "an idle report re-derives from the persisted history"
    );

    // While a run IS live, the report serves that run's own frame verbatim
    // rather than re-deriving: the meter prices the prompt on the wire. The
    // seeded frame is the PRE-run report, so a re-derivation (which would see
    // the appended turn) is distinguishable from the served frame.
    let trajectory = TrajectoryRecord::new(
        session_id.clone(),
        "chat",
        None,
        "task",
        agent.llm.model(),
        None,
    );
    agent.start_oxloop_run(&trajectory, &before).await;
    agent
        .live_prompts
        .write()
        .await
        .insert(session_id.clone(), before.clone());
    let served = agent.inspect_context(&session_id, "task").await.unwrap();
    assert_eq!(
        served.prompt_message_count, before.prompt_message_count,
        "the live report must serve the run's own frame, not a re-derivation"
    );
    assert_eq!(
        served.total_estimated_tokens, before.total_estimated_tokens,
        "and its totals must be the run's, not the persisted history's"
    );
}

/// Phase 4: the cross-run opening-prefix bar.
///
/// With nothing changed between runs — no compaction, no override flip, no
/// workspace edit — the second run must open on the SAME prefix id. A moved
/// opening re-bills every cached token below it, which is the one prefix cost
/// that is pure waste. The live evidence says this is not hypothetical:
/// session `ff68ab55` opened with `moved: ["system","opening"]` on 16 of 19
/// runs. This bar is what makes a regression here fail a test instead of
/// quietly costing money.
#[tokio::test]
async fn an_unchanged_session_opens_with_the_same_prefix_across_runs() {
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());
    let memory = persistent_store(dir.path()).await;
    let session_id: SessionId = "prefix-stable".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    memory
        .append_message(&session_id, Message::user("kickoff"))
        .await;
    memory
        .append_message(&session_id, Message::assistant("ack"))
        .await;

    let stub = CapturingStub::success("done");
    let agent = Agent::new(
        Arc::new(config),
        stub.clone() as Arc<dyn llm_providers::LLMProvider>,
        memory,
    )
    .await
    .unwrap();

    agent
        .process_message(session_id.clone(), "task", "cli", None, None)
        .await
        .unwrap();
    let first = agent
        .memory
        .latest_session_event_by_name(&session_id, "oxloop.prefix.start", "")
        .await
        .unwrap()
        .expect("run 1 reports its opening prefix");
    let first_id = first.payload.get("prefix_id").and_then(|v| v.as_u64());

    agent
        .process_message(session_id.clone(), "task", "cli", None, None)
        .await
        .unwrap();
    let second = agent
        .memory
        .latest_session_event_by_name(&session_id, "oxloop.prefix.start", "")
        .await
        .unwrap()
        .expect("run 2 reports its opening prefix");
    let second_id = second.payload.get("prefix_id").and_then(|v| v.as_u64());

    assert!(first_id.is_some(), "run 1's prefix id must be reported");
    assert_eq!(
        first_id, second_id,
        "an unchanged session must open on the same prefix id — a moved \
         opening re-bills every cached token below it"
    );
}

/// Phase 0 pin (context accounting, D2): a checkpoint whose append-only delta
/// has outgrown the reuse window owes a re-summary (`pinned_needs_resummary`),
/// and that debt must be paid. The prune-before-compact relief optimises the
/// *paid summarizer* on a PRESSURE trigger; it must not veto a pinned
/// re-summary — vetoed, the summarizer is skipped on every compile, the
/// checkpoint never advances, and the delta only grows.
///
/// Live shape (session `ff68ab55`): the newest checkpoint sat at
/// `source_message_count = 2089` while the session reached 2,654 messages, with
/// 1,288 `oxloop.compaction.pruned` events reporting `skipped_summarizer` in one
/// run and no `oxloop.compaction.forced` or wall event at all. Every compile
/// read "context cleared" and the owed compaction never ran.
#[tokio::test]
async fn a_pinned_re_summary_lands_even_when_the_pruned_view_clears() {
    let workspace = tempfile::tempdir().unwrap();
    let mut config = test_config(workspace.path());
    config.agent.max_tool_output_chars = 60_000;
    // 32k window × 0.15 = 4,800 budget: the 60k-char tool row (15k tokens)
    // blows it, the 8k pruned view (2k tokens) clears it.
    config.agent.loop_config.compression_threshold = 0.15;

    let stub = CapturingStub::success("the recap the compaction produces");
    let memory = persistent_store(workspace.path()).await;
    let session_id: SessionId = "pinned-resummary".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    memory
        .append_message(&session_id, Message::user("what is the plan?"))
        .await;
    memory
        .append_message(&session_id, tool_message("f".repeat(60_000), "call-1"))
        .await;
    for i in 0..13 {
        memory
            .append_message(&session_id, Message::user(format!("small {i}")))
            .await;
    }
    // A checkpoint 13 messages behind: the delta exceeds
    // `compaction_resummary_delta` (default 8), so its projection cannot be
    // served and the re-summary is owed.
    memory
        .record_context_checkpoint(shared::types::ContextCheckpoint {
            checkpoint_id: uuid::Uuid::new_v4().to_string(),
            session_id: session_id.clone(),
            source_message_count: 2,
            summary: "stale recap".to_string(),
            retained_tail: Vec::new(),
            details: shared::types::ContextCheckpointDetails::default(),
            tokens_before: 0,
            model_context_window: config.agent.loop_config.context_window_tokens,
            created_at: Utc::now(),
        })
        .await
        .unwrap();

    let agent = Agent::new(
        Arc::new(config),
        stub.clone() as Arc<dyn llm_providers::LLMProvider>,
        memory,
    )
    .await
    .unwrap();

    let context = agent.build_context(&session_id, "task").await.unwrap();
    assert!(
        context.compacted,
        "the checkpoint delta (13 messages) outgrew the reuse window (8), so a \
         re-summary is owed — the prune relief may skip the paid summarizer for \
         a pressure trigger, but it must not veto this one"
    );
    // The debt is discharged: the compaction landed, so the next compile owes
    // nothing. The inverse — every compile owing and never landing — is the
    // starvation this pins.
    let again = agent.build_context(&session_id, "task").await.unwrap();
    assert!(
        !again.compacted,
        "a paid re-summary is not owed again on the next compile"
    );
}

/// Phase 0 pin (context accounting, D3): every tier must measure the prompt on
/// ONE basis. The iteration-boundary tiers read the provider-anchored
/// projection; `build_context`'s own triggers (`pressure_compressed` and the
/// prune relief) still read the raw chars÷4 estimate over the full history.
/// Because chars÷4 over-reads a dense transcript, the raw basis fires tiers the
/// provider's own tokenizer says are nowhere near the budget.
///
/// Live shape (session `ff68ab55`): the raw estimate read ~1.0M tokens while
/// the provider billed 317,513, so the prune tier fired 1,288 times in one run
/// while `oxloop.compaction.forced` and the wall guard never fired at all.
#[tokio::test]
async fn the_tiers_share_one_basis_when_a_provider_anchor_exists() {
    let workspace = tempfile::tempdir().unwrap();
    let mut config = test_config(workspace.path());
    config.agent.max_tool_output_chars = 60_000;
    // 32k window × 0.07 = 2,240 budget: the 60k-char row (~15k raw tokens)
    // crosses the micro trigger, the 8k pruned view (~2k) clears the budget —
    // so on the RAW basis the relief fires. That is the point of the pin.
    config.agent.loop_config.compression_threshold = 0.07;

    let stub = CapturingStub::success("the recap the compaction produces");
    let memory = persistent_store(workspace.path()).await;
    let session_id: SessionId = "tier-basis".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    memory
        .append_message(&session_id, Message::user("what is the plan?"))
        .await;
    memory
        .append_message(&session_id, tool_message("f".repeat(60_000), "call-1"))
        .await;

    let agent = Agent::new(
        Arc::new(config),
        stub.clone() as Arc<dyn llm_providers::LLMProvider>,
        memory,
    )
    .await
    .unwrap();

    // The provider's own tokenizer priced this request at ~1,000 tokens while
    // the heuristic prices it at ~15,000 — the same divergence the live session
    // shows. The anchor is the truth; the heuristic is an estimate of it.
    agent.usage_projection.write().await.insert(
        session_id.clone(),
        crate::types::UsageAnchor {
            reported_prompt_tokens: 1_000,
            sampled_surface_tokens: 15_000,
        },
    );

    let context = agent.build_context(&session_id, "task").await.unwrap();

    let meta = agent
        .memory
        .get_session_metadata(&session_id)
        .await
        .unwrap();
    assert_eq!(
        shared::types::compaction_pruned_cap(&meta),
        None,
        "the provider says the prompt is ~1,000 tokens of a 2,240 budget — the \
         raw chars÷4 estimate (~15,000) must not prune the transcript on its own"
    );
    assert!(stub.captured().0.is_empty(), "no summarizer call is owed");
    assert!(
        !context.compacted,
        "nothing is owed on the provider's own numbers"
    );
}

#[tokio::test]
async fn triggered_skill_instructions_keep_their_line_structure() {
    // The injected instructions are the trigger's payload — numbered steps,
    // code blocks, prose. The 4,000-char bound must cut, never collapse: a
    // whitespace-flattening pass would erase every line break and mangle the
    // exact knowledge the trigger exists to deliver.
    let workspace = tempfile::tempdir().unwrap();
    skills::SkillCatalog::create(
        workspace.path(),
        &skills::SkillDraft {
            name: "release-checklist".to_string(),
            description: "Release checklist.".to_string(),
            short_description: None,
            when_to_use: None,
            license: None,
            compatibility: None,
            triggers: vec!["release".to_string()],
            advertise: true,
            disable_model_invocation: false,
            metadata: std::collections::BTreeMap::new(),
            instructions:
                "Run the gates in order:\n\n1. cargo fmt --all\n2. cargo test\n3. merge\n"
                    .to_string(),
        },
    )
    .unwrap();
    let mut config = config::Config::default();
    config.agent.workspace = workspace.path().to_path_buf();
    let dir = tempfile::tempdir().unwrap();
    let memory = dummy_memory(&dir).await;
    let session_id = "trigger-lines".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    memory
        .update_session_metadata(&session_id, |meta| {
            apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
        })
        .await
        .unwrap();
    let agent = Agent::new(Arc::new(config), mock_llm(), memory)
        .await
        .unwrap();

    let context = agent
        .build_context(&session_id, "prepare the release")
        .await
        .unwrap();
    assert!(context.workspace_state.contains("### release-checklist"));
    // Line structure survives: the steps render on their own lines, not as
    // one whitespace-collapsed blob.
    assert!(context.workspace_state.contains("\n1. cargo fmt --all\n"));
    assert!(context.workspace_state.contains("\n2. cargo test\n"));
}

/// A compaction receipt records a change TO the context, so it must never ride
/// the compiled prompt: replaying it injects harness meta-noise and re-keys the
/// provider's cached prefix. The transcript keeps the row; the wire does not.
#[tokio::test]
async fn a_compaction_receipt_never_rides_the_compiled_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());
    let memory = dummy_memory(&dir).await;
    let session_id = "receipt-skip-session".to_string();
    let agent = Agent::new(
        Arc::new(config),
        CapturingStub::success("unused"),
        memory.clone(),
    )
    .await
    .unwrap();
    let receipt = shared::compaction::compaction_receipt_text(9000, 1200, "llm", 12, 4000, 3, 1);
    let history = vec![
        Message::user("first ask"),
        Message::system(receipt),
        Message::user("second ask"),
    ];

    let workspace = agent.session_workspace(&session_id).await;
    let overrides = agent.session_overrides(&session_id).await;
    let compiled = agent.compile_history(&session_id, &workspace, &history, &overrides);

    assert!(
        compiled
            .llm_messages
            .iter()
            .all(|message| !message.content.text_content().contains("Compacted:")),
        "the receipt must not reach the wire"
    );
    // The skip drops the receipt, not the history around it.
    let user_turns: Vec<String> = compiled
        .llm_messages
        .iter()
        .filter(|message| message.role == "user")
        .map(|message| message.content.text_content())
        .collect();
    assert_eq!(
        user_turns,
        vec!["first ask".to_string(), "second ask".to_string()]
    );
}

/// A mid-run rebuild replays the run-start stable brief verbatim: the freeze
/// outranks the disk (the model may have edited project memory or instruction
/// files since run start) and the frozen text is never re-appended on top of
/// itself (which would duplicate every stable section and byte-shift the
/// cached prefix the rebuild exists to reproduce).
#[tokio::test]
async fn a_frozen_stable_brief_outranks_the_disk_and_is_never_re_appended() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path();
    std::fs::write(workspace.join("AGENTS.md"), "# Root guide\n\nROOTMARKER\n").unwrap();
    let state_dir = workspace.join(".oxagent");
    std::fs::create_dir_all(&state_dir).unwrap();
    let memory_path = state_dir.join("project-memory.md");
    std::fs::write(&memory_path, "# Project memory\n\nMEMORYMARKER_A\n").unwrap();

    let config = test_config(workspace);
    let memory = dummy_memory(&dir).await;
    let session_id = "frozen-brief-session".to_string();
    let agent = Agent::new(
        Arc::new(config),
        CapturingStub::success("unused"),
        memory.clone(),
    )
    .await
    .unwrap();
    let overrides = agent.session_overrides(&session_id).await;

    let run_start = agent
        .build_context_with_inputs(&session_id, "hello", &overrides, false, None)
        .await
        .unwrap();
    let frozen = run_start.workspace_brief.clone();
    assert!(
        frozen.contains("MEMORYMARKER_A"),
        "the stable brief carries project memory at run start"
    );

    // The operator edits project memory mid-run; the rebuild must not see it.
    std::fs::write(&memory_path, "# Project memory\n\nMEMORYMARKER_B\n").unwrap();
    let rebuild = agent
        .build_context_with_inputs(&session_id, "hello", &overrides, false, Some(&frozen))
        .await
        .unwrap();

    assert_eq!(
        rebuild.workspace_brief, frozen,
        "the rebuild reproduces the run-start stable brief byte for byte"
    );
    assert!(
        !rebuild.workspace_brief.contains("MEMORYMARKER_B"),
        "a frozen brief outranks the disk"
    );
    assert_eq!(
        rebuild.workspace_brief.matches("MEMORYMARKER_A").count(),
        1,
        "the frozen text is never re-appended on top of itself"
    );
    assert_eq!(
        rebuild.workspace_brief.matches("ROOTMARKER").count(),
        1,
        "instruction sections appear exactly once"
    );
}

/// The persisted tool row and the next prompt's view of it are the same bytes.
/// The two halves reach that text by different routes — persist truncates the
/// tool's captured output, compile re-bounds the stored row — so a second
/// truncation (stacked markers, a dropped spool pointer, a re-cut tail) would
/// show the model text it never produced, and a replay would disagree with the
/// transcript the operator reads.
#[tokio::test]
async fn the_persisted_tool_view_is_exactly_what_the_next_prompt_compiles() {
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());
    let agent = Agent::new(
        Arc::new(config),
        CapturingStub::success("unused"),
        dummy_memory(&dir).await,
    )
    .await
    .unwrap();
    let session_id = "persist-wire-parity".to_string();
    // The persist site and the compile site both read the run's own cap: the
    // parity claim only means anything at one cap.
    let overrides = agent.session_overrides(&session_id).await;
    let cap = overrides.max_tool_output_chars;

    let big = format!("HEAD{}\nmid\n{}TAIL", "a".repeat(8_000), "b".repeat(8_000));
    let stored = agent
        .persist_tool_result_view(&session_id, "call-big", "read", big, cap)
        .await;
    assert!(stored.contains("output truncated"), "{stored}");
    assert!(
        stored.contains("of 16013 chars"),
        "the marker names the output's real total: {stored}"
    );

    let target = dir.path().join("big.txt");
    let mut tool_row = Message::tool(stored.clone(), "read");
    tool_row.tool_call_id = Some("call-big".to_string());
    let history = vec![
        Message::user("look at it"),
        assistant_message_with_tool_calls(vec![ToolCall {
            id: "call-big".to_string(),
            name: "read".to_string(),
            arguments: serde_json::json!({ "path": target.to_string_lossy() }),
        }]),
        tool_row,
    ];

    let workspace = agent.session_workspace(&session_id).await;
    let compiled = agent.compile_history(&session_id, &workspace, &history, &overrides);

    let tool_texts: Vec<String> = compiled
        .llm_messages
        .iter()
        .filter(|message| message.role == "tool")
        .map(|message| message.content.text_content())
        .collect();
    assert_eq!(tool_texts.len(), 1, "one tool row reaches the wire");
    assert_eq!(
        tool_texts[0],
        stored,
        "compile re-bounds the stored row; it must not truncate it a second time \
         (stored {} chars, cap {cap}, compiled {} chars)",
        stored.chars().count(),
        tool_texts[0].chars().count()
    );
}

/// The cap is documented in characters (`max_tool_output_chars`, "never split
/// mid-code-point") and the persist site counts characters, so the compile site
/// must count the same unit. Counting UTF-8 bytes there truncates a row that is
/// already within its cap — a wide-script row of exactly `cap` characters
/// carries 3× the bytes, so the byte guard fires and renders the whole text
/// back with a `cap of cap chars shown, 0 omitted` marker plus a spool write:
/// prompt growth and a marker that says nothing.
#[tokio::test]
async fn a_wide_script_row_at_the_cap_is_never_truncated_by_its_byte_length() {
    let dir = tempfile::tempdir().unwrap();
    let config = test_config(dir.path());
    let agent = Agent::new(
        Arc::new(config),
        CapturingStub::success("unused"),
        dummy_memory(&dir).await,
    )
    .await
    .unwrap();
    let session_id = "cap-unit-session".to_string();
    let overrides = agent.session_overrides(&session_id).await;
    let cap = overrides.max_tool_output_chars;

    // Exactly `cap` characters, three bytes each: within the cap in the unit
    // the cap is defined in, well past it in bytes.
    let wide = "検".repeat(cap);
    assert_eq!(wide.chars().count(), cap);
    assert!(wide.len() > cap * 2, "the byte length overruns the cap");

    let mut tool_row = Message::tool(wide.clone(), "process_exec");
    tool_row.tool_call_id = Some("call-wide".to_string());
    let history = vec![
        Message::user("run it"),
        assistant_message_with_tool_calls(vec![ToolCall {
            id: "call-wide".to_string(),
            name: "process_exec".to_string(),
            arguments: serde_json::json!({ "command": "sh" }),
        }]),
        tool_row,
    ];

    let workspace = agent.session_workspace(&session_id).await;
    let compiled = agent.compile_history(&session_id, &workspace, &history, &overrides);
    let tool_texts: Vec<String> = compiled
        .llm_messages
        .iter()
        .filter(|message| message.role == "tool")
        .map(|message| message.content.text_content())
        .collect();
    assert_eq!(tool_texts.len(), 1);
    assert_eq!(
        tool_texts[0], wide,
        "a row within the cap in characters passes through whole"
    );
    assert!(
        !dir.path()
            .join(".oxagent/spool/cap-unit-session/call-wide.txt")
            .exists(),
        "no spool write for a row the cap never cut"
    );
}

/// A failed compaction attempt (cut or rebuild, either tier) feeds one
/// shared streak; the third consecutive failure closes the gate so the
/// boundary makes no fourth attempt, the bound event fires exactly once,
/// and the first landed compaction re-opens the gate (ZCode
/// `MAX_CONSECUTIVE_AUTOCOMPACT_FAILURES = 3` parity). The counter lives
/// on `HoldState` because the failure paths it bounds — checkpoint
/// persistence and post-compaction rebuilds — are IO-exception paths the
/// provider-scripted rigs cannot reach: the LLM summarizer degrades to the
/// preview digest on provider failure, so no scripted provider error ever
/// lands in the boundary's failure arms.
#[test]
fn compaction_streak_blocks_the_fourth_attempt_until_a_success() {
    let mut holds = HoldState::default();

    // The gate starts open.
    assert!(holds.compaction_attempt_allowed());

    // Two failures: still under the bound, no stall event yet.
    assert!(holds.compaction_attempt_allowed());
    assert!(!holds.note_compaction_failure());
    assert!(holds.compaction_attempt_allowed());
    assert!(!holds.note_compaction_failure());
    assert!(holds.compaction_attempt_allowed());

    // The third consecutive failure reaches the bound: the stall event
    // fires exactly here, and the fourth attempt is blocked.
    assert!(holds.note_compaction_failure());
    assert!(
        !holds.compaction_attempt_allowed(),
        "three consecutive failures must close the gate"
    );

    // The bound is sticky without a success: further failure records do
    // not re-fire the event (the streak sits at the bound, attempts are
    // not made, so the counter cannot grow past it through the gates).
    assert!(!holds.note_compaction_failure());
    assert!(!holds.compaction_attempt_allowed());

    // One landed compaction (cut + rebuild) clears the streak and
    // re-opens the gate.
    holds.note_compaction_success();
    assert!(holds.compaction_attempt_allowed());
    // A fresh failure after the reset starts a new streak: no immediate
    // stall event.
    assert!(!holds.note_compaction_failure());
    assert!(holds.compaction_attempt_allowed());
}

/// The host-environment classifier: a read-only call aimed at machine state
/// outside the workspace is a probe, and a workspace-relative path never is.
#[test]
fn host_probes_are_calls_aimed_outside_the_workspace_at_machine_state() {
    let home = std::path::Path::new("/Users/operator");
    let workspace = std::path::Path::new("/Users/operator/repo");
    let probe = |name: &str, arguments: serde_json::Value| {
        let call = ToolCall {
            id: "call-1".to_string(),
            name: name.to_string(),
            arguments,
        };
        host_environment_probe(Some(home), workspace, &call)
    };

    // Cargo home probes are outside the workspace.
    assert_eq!(
        probe("read", serde_json::json!({"path": "~/.cargo/registry"})),
        Some("~/.cargo/registry".to_string())
    );
    assert_eq!(
        probe(
            "glob",
            serde_json::json!({"pattern": "*", "path": "/Users/operator/Library/Caches"})
        ),
        Some("/Users/operator/Library/Caches".to_string())
    );
    assert!(probe("process_exec", serde_json::json!({"command": "printenv"})).is_some());
    assert!(probe(
        "process_exec",
        serde_json::json!({"command": "which", "args": ["cargo"]})
    )
    .is_some());
    assert!(probe(
        "process_exec",
        serde_json::json!({"command": "ls", "args": ["~/.cargo", "-la"]})
    )
    .is_some());
    // `env VAR=… cmd` is judged by the wrapped command, not the wrapper.
    assert!(probe(
        "process_exec",
        serde_json::json!({"command": "env", "args": ["CARGO_HOME=/x", "cargo", "check"]})
    )
    .is_none());
    assert_eq!(
        probe(
            "process_exec",
            serde_json::json!({"command": "env", "args": ["CARGO_HOME=/x", "ls", "~/.cargo"]})
        ),
        Some("~/.cargo".to_string())
    );

    // Workspace-relative paths and scratch are never probes.
    assert!(probe("read", serde_json::json!({"path": "src/lib.rs"})).is_none());
    assert!(probe(
        "read",
        serde_json::json!({"path": "/Users/operator/repo/src/lib.rs"})
    )
    .is_none());
    assert!(probe("read", serde_json::json!({"path": "/tmp/scratch/out.txt"})).is_none());
    assert!(probe(
        "process_exec",
        serde_json::json!({"command": "cargo", "args": ["check"]})
    )
    .is_none());
}

/// Three consecutive probes with no mutation arm one steer; the steer restarts
/// the streak so it cannot re-fire on the probes it just addressed, and the
/// per-run cap holds at two.
#[test]
fn three_probes_arm_one_bounded_steer_and_progress_resets_the_streak() {
    let mut guard = HostProbeGuard::default();
    assert!(!guard.should_nudge());
    guard.note_probes(&["printenv".to_string()]);
    guard.note_probes(&["which cargo".to_string()]);
    assert!(!guard.should_nudge(), "two probes is not yet a streak");
    guard.note_probes(&["~/.cargo".to_string()]);
    assert!(guard.should_nudge());
    assert_eq!(guard.sampled.len(), 3);

    guard.note_nudged();
    assert!(!guard.should_nudge(), "the steer restarts the streak");
    guard.note_probes(&["printenv".to_string()]);
    guard.note_probes(&["~/.cargo".to_string()]);
    guard.note_probes(&["which rustc".to_string()]);
    assert!(guard.should_nudge(), "a second streak earns the last steer");
    guard.note_nudged();
    guard.note_probes(&["printenv".to_string()]);
    guard.note_probes(&["~/.cargo".to_string()]);
    guard.note_probes(&["which rustc".to_string()]);
    assert!(!guard.should_nudge(), "the steer budget is bounded at two");

    let mut guard = HostProbeGuard::default();
    guard.note_probes(&["printenv".to_string()]);
    guard.note_probes(&["~/.cargo".to_string()]);
    guard.note_probes(&["which cargo".to_string()]);
    guard.note_progress();
    assert!(!guard.should_nudge(), "a mutation ends the streak");
    assert!(guard.sampled.is_empty());
}

/// One answer-less `ModelTurn` in the shape the ladder sees it.
fn answerless_turn(
    content: &str,
    reasoning_tokens: Option<u64>,
    completion_tokens: usize,
) -> crate::turn_source::ModelTurn {
    crate::turn_source::ModelTurn {
        content: content.to_string(),
        reasoning_content: Some("…thinking…".to_string()),
        tool_calls: Vec::new(),
        finish_reason: Some("length".to_string()),
        usage: llm_providers::TokenUsage {
            completion_tokens,
            reasoning_tokens,
            ..Default::default()
        },
        reasoning_ms: Some(297_836),
        stream_timing: crate::turn_source::TurnStreamTiming::default(),
        text_truncated: false,
        stream_cap_bytes: None,
    }
}

#[test]
fn a_turn_that_only_thought_is_a_reasoning_spiral() {
    // The live shape (2026-12-06): a scored cell at reasoning_effort = max
    // streamed 65,536 reasoning tokens twice, wrote nothing, and the operator
    // got a blank transcript and "did nothing".
    let spiral = answerless_turn("", Some(65_536), 65_536);
    assert_eq!(reasoning_runaway_tokens(&spiral), Some(65_536));

    // Provider detail counts round: a hair under 9/10 of the budget still
    // reads as a spiral, while a third going to the answer never does.
    assert_eq!(
        reasoning_runaway_tokens(&answerless_turn("", Some(59_000), 65_536)),
        Some(59_000)
    );
    assert_eq!(
        reasoning_runaway_tokens(&answerless_turn("", Some(58_000), 65_536)),
        None
    );
}

#[test]
fn every_other_answer_less_turn_keeps_the_plain_empty_response_ladder() {
    // An answer, however short, means the turn did its job.
    assert_eq!(
        reasoning_runaway_tokens(&answerless_turn("done", Some(65_536), 65_536)),
        None
    );
    // A dispatched tool call is work, not a spiral.
    let mut acted = answerless_turn("", Some(65_536), 65_536);
    acted.tool_calls.push(shared::types::ToolCall {
        id: "call".to_string(),
        name: "read".to_string(),
        arguments: serde_json::json!({"path": "README.md"}),
    });
    assert_eq!(reasoning_runaway_tokens(&acted), None);
    // A reasoning model's ordinary nap bills little and stays unremarkable.
    assert_eq!(
        reasoning_runaway_tokens(&answerless_turn("", Some(1_024), 1_200)),
        None
    );
    // A provider that reports no reasoning count can never be called a spiral.
    assert_eq!(
        reasoning_runaway_tokens(&answerless_turn("", None, 65_536)),
        None
    );
    // Most of the budget going to the answer is not a spiral either.
    assert_eq!(
        reasoning_runaway_tokens(&answerless_turn("", Some(20_000), 65_536)),
        None
    );
}

/// The two answer-less shapes end differently: a plain empty response still
/// exhausts its ladder, while a reasoning spiral never becomes a run verdict
/// (see `a_spiral_never_ends_the_run`).
#[test]
fn the_plain_empty_ladder_names_its_attempts() {
    assert_eq!(
        empty_final_failure_message(2),
        "Provider returned an empty response after 2 retries"
    );
}
