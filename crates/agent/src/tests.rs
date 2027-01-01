use super::*;
use llm_providers::{ChatChunk, ChatDelta, ChatMessage, ChatResponse, LLMProvider, TokenUsage};
use memory::{ChecklistItem, SessionGuidance};
use serde_json::json;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::Mutex as StdMutex;
use std::time::Duration;
use tempfile::tempdir;
use tokio::sync::Mutex;

/// A default `Config` rooted at `workspace` — the shape most of these tests
/// build by hand before pointing an agent at a fresh store. Sites that also
/// move the memory path or a dial keep `mut` and set it after. Shared with
/// the runner and fleet test modules, which build the same pair.
pub(crate) fn test_config(workspace: &Path) -> config::Config {
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config
}

#[derive(Debug)]
struct AutoApprove;

#[async_trait::async_trait]
impl tools::ToolApprovalBroker for AutoApprove {
    async fn request_command_approval(
        &self,
        mut approval: shared::types::AgentCommandApproval,
    ) -> shared::error::Result<shared::types::AgentCommandApproval> {
        approval.status = shared::types::AgentCommandApprovalStatus::Approved;
        approval.resolved_by = Some("test --yes".to_string());
        approval.resolved_at = Some(chrono::Utc::now());
        Ok(approval)
    }
}

#[derive(Debug)]
struct ScriptedProvider {
    responses: Mutex<VecDeque<ChatResponse>>,
    /// Errors returned before any `responses` entry, in order. Lets a test
    /// simulate a recoverable provider failure (e.g. malformed tool-arg
    /// JSON) followed by a successful response, exercising the runner's
    /// retry path.
    errors: Mutex<VecDeque<Error>>,
    seen_messages: Mutex<Vec<Vec<ChatMessage>>>,
    seen_tools: Mutex<Vec<Vec<String>>>,
    delay: Duration,
    /// Whether the provider reports the leaked-tool-call recovery opt-in.
    /// Off by default; tests that exercise recovery flip it to mirror a
    /// profile with `recover_leaked_tool_calls` set.
    recover_leaked_tool_calls: std::sync::atomic::AtomicBool,
}

impl ScriptedProvider {
    fn new(responses: Vec<ChatResponse>) -> Self {
        Self {
            responses: Mutex::new(VecDeque::from(responses)),
            errors: Mutex::new(VecDeque::new()),
            seen_messages: Mutex::new(Vec::new()),
            seen_tools: Mutex::new(Vec::new()),
            delay: Duration::ZERO,
            recover_leaked_tool_calls: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// Opt the scripted provider into leaked-tool-call recovery, mirroring a
    /// provider profile with `recover_leaked_tool_calls` set.
    fn with_recover_leaked_tool_calls(self) -> Self {
        self.recover_leaked_tool_calls
            .store(true, std::sync::atomic::Ordering::Relaxed);
        self
    }

    /// Prepend a sequence of errors that `chat` returns before its scripted
    /// responses. Used to test runner recovery from transient provider
    /// errors (e.g. malformed tool-call arguments).
    fn with_errors(mut self, errors: Vec<Error>) -> Self {
        self.errors = Mutex::new(VecDeque::from(errors));
        self
    }

    fn new_delayed(responses: Vec<ChatResponse>, delay: Duration) -> Self {
        Self {
            delay,
            ..Self::new(responses)
        }
    }

    async fn messages(&self) -> Vec<Vec<ChatMessage>> {
        self.seen_messages.lock().await.clone()
    }

    async fn tools(&self) -> Vec<Vec<String>> {
        self.seen_tools.lock().await.clone()
    }
}

#[async_trait::async_trait]
impl LLMProvider for ScriptedProvider {
    fn recover_leaked_tool_calls(&self) -> bool {
        self.recover_leaked_tool_calls
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    async fn chat_stream(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolSchema],
    ) -> Result<std::pin::Pin<Box<dyn futures::Stream<Item = Result<ChatChunk>> + Send>>> {
        let response = self.chat(messages, tools).await?;
        Ok(Box::pin(futures::stream::iter([Ok(ChatChunk {
            delta: ChatDelta {
                content: Some(response.content),
                reasoning_content: None,
                tool_calls: response.tool_calls,
                role: Some("assistant".to_string()),
            },
            finish_reason: response.finish_reason,
            tool_calls: None,
            reasoning_content: None,
            usage: response.usage,
        })])))
    }

    async fn chat(&self, messages: &[ChatMessage], tools: &[ToolSchema]) -> Result<ChatResponse> {
        self.seen_messages.lock().await.push(messages.to_vec());
        self.seen_tools
            .lock()
            .await
            .push(tools.iter().map(|tool| tool.name.clone()).collect());
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        // Drain any pre-loaded errors first.
        if let Some(err) = self.errors.lock().await.pop_front() {
            return Err(err);
        }
        let mut guard = self.responses.lock().await;
        guard
            .pop_front()
            .ok_or_else(|| Error::Llm("No scripted response left".to_string()))
    }

    fn model(&self) -> &str {
        "scripted"
    }

    fn provider_name(&self) -> &str {
        "scripted"
    }

    fn provider_type(&self) -> llm_providers::ProviderType {
        llm_providers::ProviderType::Local
    }

    async fn health_check(&self) -> bool {
        true
    }

    // Test mock: temperature is irrelevant for scripted responses, and this
    // path is never exercised by the agent tests, so we return a fresh empty
    // provider. Required by the LLMProvider trait now that a per-run
    // temperature override exists.
    fn with_temperature(&self, _temperature: f32) -> std::sync::Arc<dyn LLMProvider> {
        std::sync::Arc::new(ScriptedProvider::new(Vec::new())) as std::sync::Arc<dyn LLMProvider>
    }
    fn with_reasoning_effort(
        &self,
        _effort: shared::ReasoningEffort,
    ) -> std::sync::Arc<dyn LLMProvider> {
        std::sync::Arc::new(ScriptedProvider::new(Vec::new())) as std::sync::Arc<dyn LLMProvider>
    }
}

/// The persistent store every scripted test runs against — shared by the
/// runner, fleet and crate-root test modules. The db filename is never varied
/// across the suite, so the only thing a caller supplies is the temp dir it
/// wants the database to live in.
pub(crate) async fn persistent_store(dir: &Path) -> Arc<Store> {
    Arc::new(Store::from(
        Memory::load_persistent(dir.join("memory.db"))
            .await
            .unwrap(),
    ))
}

/// A plain text response — the shape most scripted turns end on.
fn text_response(content: &str) -> ChatResponse {
    ChatResponse {
        content: content.to_string(),
        reasoning_content: None,
        tool_calls: None,
        finish_reason: Some("stop".to_string()),
        usage: TokenUsage::default(),
    }
}

#[tokio::test]
async fn output_guard_carries_reasoning_into_the_next_request() {
    let dir = tempdir().unwrap();
    let mut oversized = text_response("partial answer sentinel");
    oversized.reasoning_content = Some(format!("planning sentinel {}", "think ".repeat(200_000)));
    let llm = Arc::new(ScriptedProvider::new(vec![
        oversized,
        text_response("Finished."),
    ]));
    let agent = Agent::new(
        Arc::new(test_config(dir.path())),
        llm.clone(),
        persistent_store(dir.path()).await,
    )
    .await
    .unwrap();

    agent
        .process_message("guard-salvage".into(), "Explain this.", "cli", None, None)
        .await
        .unwrap();
    let requests = llm.messages().await;
    assert_eq!(requests.len(), 2);
    assert!(
        requests[1].iter().any(|message| {
            message.role == "assistant"
                && matches!(&message.content, llm_providers::MessageContent::Text(text)
                if text.contains("planning sentinel") && text.contains("partial answer sentinel"))
        }),
        "both bounded fields must reach the next provider request"
    );
}

#[tokio::test]
async fn closed_reasoning_turn_continues_in_the_next_provider_request() {
    let dir = tempdir().unwrap();
    let mut closed = text_response("");
    closed.finish_reason = Some("length".to_string());
    closed.reasoning_content = Some("Use the measured steel track radius".to_string());
    let llm = Arc::new(ScriptedProvider::new(vec![
        closed,
        text_response("Finished."),
    ]));
    let agent = Agent::new(
        Arc::new(test_config(dir.path())),
        llm.clone(),
        persistent_store(dir.path()).await,
    )
    .await
    .unwrap();

    let response = agent
        .process_message(
            "continue-reasoning".into(),
            "Explain this.",
            "cli",
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(response.content, "Finished.");
    let requests = llm.messages().await;
    assert_eq!(requests.len(), 2);
    assert!(requests[1].iter().any(|message| message.role == "assistant"
        && message
            .content
            .text_content()
            .contains("Use the measured steel track radius")));
    assert!(requests[1].iter().any(|message| message.role == "system"
        && message
            .content
            .text_content()
            .contains("Keep reasoning if needed")));
}

/// The same plain text response, but reporting token counts — the suite uses
/// this to prove an accounting path ran, so the numbers are the assertion.
fn text_response_with_usage(
    content: &str,
    prompt_tokens: usize,
    completion_tokens: usize,
    total_tokens: usize,
) -> ChatResponse {
    ChatResponse {
        content: content.to_string(),
        reasoning_content: None,
        tool_calls: None,
        finish_reason: Some("stop".to_string()),
        usage: TokenUsage {
            prompt_tokens,
            completion_tokens,
            total_tokens,
            ..Default::default()
        },
    }
}

/// A tool call the model emits: an id, the tool's name, and its arguments.
/// The suite spells this literal out 72 times; `id` arrives as a literal, a
/// borrowed `&str`, or a `format!`, so the helper takes `impl Into<String>`.
fn tool_call(id: impl Into<String>, name: &str, arguments: serde_json::Value) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: name.to_string(),
        arguments,
    }
}

/// A response that calls a tool — the shape every non-final scripted turn
/// takes, where the provider asks for another step rather than answering.
fn tool_response(content: &str, tool_calls: Vec<ToolCall>) -> ChatResponse {
    ChatResponse {
        content: content.to_string(),
        reasoning_content: None,
        tool_calls: Some(tool_calls),
        finish_reason: Some("tool_calls".to_string()),
        usage: TokenUsage::default(),
    }
}

/// The same tool-calling response, but reporting token counts.
fn tool_response_with_usage(
    content: &str,
    tool_calls: Vec<ToolCall>,
    prompt_tokens: usize,
    completion_tokens: usize,
    total_tokens: usize,
) -> ChatResponse {
    ChatResponse {
        content: content.to_string(),
        reasoning_content: None,
        tool_calls: Some(tool_calls),
        finish_reason: Some("tool_calls".to_string()),
        usage: TokenUsage {
            prompt_tokens,
            completion_tokens,
            total_tokens,
            ..Default::default()
        },
    }
}

/// Wire an oxloop event sink onto the agent, appending each event's name to
/// the vector the caller owns. Every test that watches the event stream
/// repeats this setup verbatim.
async fn record_oxloop_events(agent: &Agent, observed: &Arc<StdMutex<Vec<String>>>) {
    let sink = Arc::clone(observed);
    agent
        .set_oxloop_event_sink(Some(Arc::new(move |_run, event, _seq| {
            sink.lock().unwrap().push(event.name);
        })))
        .await;
}

/// Drive one non-streaming turn on the `cli` channel — the exact shape all
/// fifty scripted tests call directly. Lives here because the inherent
/// `Agent::process_message` is an impl block in `runner/entrypoints.rs`.
async fn run_turn(
    agent: &Agent,
    session_id: &str,
    message: &str,
) -> shared::error::Result<shared::types::AgentResponse> {
    agent
        .process_message(session_id.to_string(), message, "cli", None, None)
        .await
}

/// Whether the recorded oxloop event stream contains `name`. Every test that
/// waits on or asserts a single event spelled the lock-and-scan chain out.
fn saw_event(observed: &Arc<StdMutex<Vec<String>>>, name: &str) -> bool {
    observed
        .lock()
        .unwrap()
        .iter()
        .any(|recorded| recorded == name)
}

async fn seed_messages(memory: &Arc<Store>, session_id: &str, count: usize) {
    for i in 0..count {
        memory
            .append_message(
                &session_id.to_string(),
                Message {
                    reasoning_ms: None,
                    id: None,
                    role: MessageRole::User,
                    content: format!("seed-message-{i} with distinctive overflow content"),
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
}

fn overflow_error() -> Error {
    Error::Llm(
        "HTTP error: 400 Bad Request: This model's maximum context length is \
         128000 tokens; your messages resulted in 131072 tokens"
            .to_string(),
    )
}

#[tokio::test]
async fn test_oxloop_exposes_active_run_while_processing() {
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());
    let session_id = "session".to_string();
    let llm = Arc::new(ScriptedProvider::new_delayed(
        vec![text_response_with_usage("done", 1, 1, 2)],
        Duration::from_millis(150),
    ));
    let agent = Arc::new(
        Agent::new(
            Arc::new(config),
            llm,
            Arc::new(Store::from(
                Memory::load_persistent(dir.path().join("memory.db"))
                    .await
                    .unwrap(),
            )),
        )
        .await
        .unwrap(),
    );
    let observed_events = Arc::new(StdMutex::new(Vec::new()));
    record_oxloop_events(&agent, &observed_events).await;

    let run_agent = Arc::clone(&agent);
    let run_session_id = session_id.clone();
    let handle = tokio::spawn(async move {
        run_agent
            .process_message(run_session_id, "hello", "cli", None, None)
            .await
    });

    // Wait for the run to register AND stamp its first iteration, instead
    // of a blind fixed sleep. Under parallel test load the scheduler can
    // defer the spawned task past any fixed delay, and there's a window
    // between "run registered as active" and "current_iteration set to 0".
    // Poll until both hold, bounded by a generous timeout so a real bug
    // still fails fast.
    let active_run = {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(state) = agent.active_run(&session_id).await {
                if state.current_iteration == Some(0) {
                    break state;
                }
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("run never reached iteration 0 within 5s");
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    assert_eq!(active_run.runtime, OXLOOP_RUNTIME);
    assert_eq!(active_run.status, RunStatus::Running);
    assert_eq!(active_run.current_iteration, Some(0));
    assert_eq!(active_run.model, "scripted");
    assert!(active_run.telemetry.tool_schema_count > 0);
    assert!(active_run.telemetry.estimated_prompt_tokens > 0);
    assert!(active_run
        .events
        .iter()
        .any(|event| event.name == "oxloop.iteration.started"));

    let response = handle.await.unwrap().unwrap();
    assert_eq!(response.content, "done");
    assert!(saw_event(&observed_events, "oxloop.response.final"));
    assert!(agent.active_run(&session_id).await.is_none());
}

/// Two concurrent Chat turns carry independent generation bindings. A
/// cancellation raised for the first session must not cancel the second
/// session even when both turns share the same pooled agent.
#[tokio::test]
async fn concurrent_chat_bindings_isolate_sessions_and_generations() {
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());
    let llm = Arc::new(ScriptedProvider::new_delayed(
        vec![text_response("first"), text_response("second")],
        Duration::from_millis(100),
    ));
    let memory = persistent_store(dir.path()).await;
    let agent = Arc::new(Agent::new(Arc::new(config), llm, memory).await.unwrap());
    let first_cancel = tokio_util::sync::CancellationToken::new();
    let second_cancel = tokio_util::sync::CancellationToken::new();
    let first_bindings = RunBindings {
        run_id: "chat-first".to_string(),
        generation_id: 1,
        cancellation: first_cancel.clone(),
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
    let second_bindings = RunBindings {
        run_id: "chat-second".to_string(),
        generation_id: 2,
        cancellation: second_cancel,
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

    // Pre-cancel only the first run before both futures are launched. This
    // makes the assertion deterministic while still exercising both
    // bindings concurrently against the same pooled agent.
    first_cancel.cancel();
    let first_agent = Arc::clone(&agent);
    let first = tokio::spawn(async move {
        first_agent
            .process_message_with_bindings(
                "session-first".to_string(),
                "first question",
                "test",
                None,
                first_bindings,
                None,
            )
            .await
    });
    let second_agent = Arc::clone(&agent);
    let second = tokio::spawn(async move {
        second_agent
            .process_message_with_bindings(
                "session-second".to_string(),
                "second question",
                "test",
                None,
                second_bindings,
                None,
            )
            .await
    });

    let first_result = first.await.unwrap();
    let second_result = second.await.unwrap();
    assert!(first_result
        .unwrap()
        .content
        .contains("Cancelled before the next model call"));
    assert!(
        second_result.is_ok(),
        "second chat must survive first cancel"
    );
}

/// A cancel that lands while a tool call is in flight must end the run as
/// CANCELLED. The tool race abandons the tool and reports the cancel as an
/// error for the caller to finalize; propagating that error out of the run
/// skips every terminal site, so the active-run guard's drop writes the
/// durable row as `interrupted (await-point drop)` and a swarm child stopped
/// by `swarm_steer stop` lands `failed`, not `cancelled`.
#[tokio::test]
async fn a_cancel_during_a_tool_call_lands_as_a_cancelled_run() {
    let workspace = tempdir().unwrap();
    let config = test_config(workspace.path());
    let memory = wave_session("cancel-tool-session", workspace.path()).await;
    let catalog = tools::ToolCatalogBuilder::new()
        .register(sleepy(
            "slow_read",
            30_000,
            tools::ToolConcurrency::Serial,
            false,
        ))
        .build();
    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response("", vec![tool_call("call-1", "slow_read", json!({}))]),
        text_response("the cancelled run must never reach a second turn"),
    ]));
    let agent = Agent::new_with_catalog(Arc::new(config), llm, Arc::clone(&memory), catalog, None)
        .await
        .unwrap();
    let cancellation = tokio_util::sync::CancellationToken::new();
    let bindings = RunBindings {
        run_id: "run-cancel-tool".to_string(),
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
    let canceller = cancellation.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        canceller.cancel();
    });
    let answer = agent
        .process_message_with_bindings(
            "cancel-tool-session".to_string(),
            "run the slow tool",
            "cli",
            None,
            bindings,
            None,
        )
        .await
        .expect("a cancelled run is not an error");
    assert!(
        answer.content.contains("Cancelled during tool execution"),
        "the cancelling tool's error must finalize as the cancel it is: {}",
        answer.content
    );
    let runs = memory
        .list_agent_runs(&"cancel-tool-session".to_string(), 5, false)
        .await
        .unwrap();
    let run = runs
        .iter()
        .find(|run| run.run_id == "run-cancel-tool")
        .expect("the cancelled run is persisted");
    assert_eq!(
        run.status, "canceled",
        "the durable row must read canceled, not interrupted: {:?}",
        run.error
    );
}

/// The consult preamble is injected into the system prompt only when the
/// `consult` tool is registered — i.e. when the Small Brain can actually
/// reach up. A bare agent (no consult tool) must NOT get the preamble, and
/// an agent with a tool named "consult" registered must. This pins both
/// sides of the gate so the preamble doesn't leak into non-consult runs.
#[tokio::test]
async fn test_consult_preamble_gated_on_tool_registration() {
    use async_trait::async_trait;
    use tools::{Tool, ToolSchema};

    #[derive(Debug)]
    struct StubConsultTool;
    #[async_trait]
    impl Tool for StubConsultTool {
        fn name(&self) -> &str {
            "consult"
        }
        fn schema(&self) -> ToolSchema {
            ToolSchema::new("consult", "stub", json!({}))
        }
        async fn execute(
            &self,
            _ctx: tools::ToolContext,
            _params: serde_json::Value,
        ) -> shared::error::Result<shared::types::ToolResult> {
            Ok(shared::types::ToolResult {
                tool_name: "consult".into(),
                output: String::new(),
                error: None,
                data: None,
            })
        }
    }

    let dir = tempdir().unwrap();
    let config = test_config(dir.path());

    let llm = Arc::new(llm_providers::OpenAIProvider::new(
        "http://localhost:1234/v1".to_string(),
        String::new(),
        "gpt-4".to_string(),
        0.7,
        60,
        3,
    ));
    let memory = persistent_store(dir.path()).await;

    // Without the consult tool: preamble must be absent (both modes).
    let agent = Agent::new(Arc::new(config.clone()), llm.clone(), memory.clone())
        .await
        .unwrap();
    // No consult tool registered → preamble absent.
    let prompt = agent.build_system_prompt(&SessionOverrides::from_config(&agent.config));
    assert!(
        !prompt.contains("Reach Up") && !prompt.contains("Escalation"),
        "preamble leaked into a non-consult prompt"
    );

    // With the consult tool registered: preamble must appear. The catalog
    // is assembled before construction and remains immutable thereafter.
    let consult_catalog = tools::ToolCatalogBuilder::new()
        .register_builtins(&config.tools)
        .register(StubConsultTool)
        .build();
    let consult_agent =
        Agent::new_with_catalog(Arc::new(config), llm, memory, consult_catalog, None)
            .await
            .unwrap();
    let prompt =
        consult_agent.build_system_prompt(&SessionOverrides::from_config(&consult_agent.config));
    assert!(
        prompt.contains("consult") && prompt.contains("confident"),
        "preamble missing from a consult-armed prompt"
    );
}

/// Plan-mode preamble is prepended to the system prompt only when the
/// `plan_mode` session override is active. Pins both sides of the gate so
/// the read-only-until-approved instruction doesn't leak into normal runs,
/// and so it appears in both the default and custom-prompt paths.
#[tokio::test]
async fn test_plan_mode_preamble_gated_on_override() {
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());

    let agent = Agent {
        shadow_decision: None,
        config: Arc::new(config),
        max_iterations: Arc::new(AtomicUsize::new(15)),
        llm: Arc::new(llm_providers::OpenAIProvider::new(
            "http://localhost:1234/v1".to_string(),
            String::new(),
            "gpt-4".to_string(),
            0.7,
            60,
            3,
        )),
        memory: Arc::new(Store::from(
            Memory::load_persistent(dir.path().join("memory.db"))
                .await
                .unwrap(),
        )),
        tools: crate::tool_kernel::ToolKernel::new(
            tools::ToolCatalogBuilder::new()
                .register_builtins(&config::ToolsConfig::default())
                .build(),
        ),
        cancellations: Arc::new(RwLock::new(HashMap::new())),
        active_runs: Arc::new(RwLock::new(HashMap::new())),
        oxloop_event_sink: Arc::new(RwLock::new(None)),
        shared_activity_sink: Arc::new(RwLock::new(None)),
        runtime_approved_command_prefixes: Arc::new(RwLock::new(HashMap::new())),
        compaction_cache: Arc::new(RwLock::new(HashMap::new())),
        inflight_summaries: Arc::new(RwLock::new(HashSet::new())),
        summary_overflow_refusals: Arc::new(RwLock::new(HashMap::new())),
        cached_prefix_tokens: Arc::new(RwLock::new(HashMap::new())),
        usage_projection: Arc::new(RwLock::new(HashMap::new())),
        live_prompts: Arc::new(RwLock::new(HashMap::new())),
        process_jobs: Arc::new(RwLock::new(HashMap::new())),
        summary_latency: Default::default(),
    };

    // Off (default): the active-plan-mode preamble ("Plan Mode") is absent.
    // `enter_plan_mode` is registered but domain-gated off the default wire,
    // so the self-entry nudge must NOT ride along — the model would be told
    // to call a tool its run cannot dispatch.
    let off = agent.build_system_prompt(&SessionOverrides::from_config(&agent.config));
    assert!(
        !off.contains("## Plan Mode"),
        "plan-mode preamble leaked into a normal prompt"
    );
    assert!(
        !off.contains("Plan-on-demand"),
        "the nudge must not advertise enter_plan_mode while the domain gate holds it off the wire"
    );

    // Admitted (keyword or operator stamp on the wire): the nudge appears.
    let mut admitted = SessionOverrides::from_config(&agent.config);
    admitted
        .domain_admissions
        .insert("enter_plan_mode".to_string());
    let admitted_prompt = agent.build_system_prompt(&admitted);
    assert!(
        admitted_prompt.contains("Plan-on-demand"),
        "enter_plan_mode nudge should appear once the tool rides the wire and plan mode is off"
    );

    // On: preamble present, leads the prompt, and the self-initiate nudge is
    // suppressed (you're already planning — the preamble covers that).
    let mut on = admitted.clone();
    on.plan_mode = true;
    let on_prompt = agent.build_system_prompt(&on);
    assert!(
        on_prompt.contains("## Plan Mode"),
        "plan-mode preamble missing when override is active"
    );
    assert!(
        on_prompt.starts_with("## Plan Mode"),
        "plan-mode preamble must lead the system prompt"
    );
    assert!(
        !on_prompt.contains("Plan-on-demand"),
        "enter_plan_mode nudge should be suppressed when plan mode is active"
    );

    // The overridden (custom prompt) path must also carry the preamble and
    // suppress the nudge when plan mode is active.
    let custom = agent.build_overridden_system_prompt("Be careful.", &on);
    assert!(
        custom.contains("## Plan Mode"),
        "plan-mode preamble missing from the custom-prompt path"
    );
    assert!(
        !custom.contains("Plan-on-demand"),
        "nudge should be suppressed in the custom-prompt path when plan mode is active"
    );
    // And the custom-prompt path WITH plan mode off carries the nudge.
    let custom_off = agent.build_overridden_system_prompt("Be careful.", &admitted);
    assert!(
        custom_off.contains("Plan-on-demand"),
        "nudge missing from custom-prompt path when plan mode is off"
    );
}

/// Plan mode's tool contract: the surface is
/// widened, not shrunk — `process_exec` and `question` are admitted
/// (shell is confined to a read-only filesystem by the sandbox via
/// `ToolContext::plan_mode`, not by the tool list), while file mutations
/// stay rejected at the execute gate with one carve-out:
/// `project_memory`'s `read` action is side-effect free.
#[tokio::test]
async fn test_plan_mode_readonly_tool_surface() {
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());

    let agent = Agent {
        shadow_decision: None,
        config: Arc::new(config),
        max_iterations: Arc::new(AtomicUsize::new(15)),
        llm: Arc::new(llm_providers::OpenAIProvider::new(
            "http://localhost:1234/v1".to_string(),
            String::new(),
            "gpt-4".to_string(),
            0.7,
            60,
            3,
        )),
        memory: Arc::new(Store::from(
            Memory::load_persistent(dir.path().join("memory.db"))
                .await
                .unwrap(),
        )),
        tools: crate::tool_kernel::ToolKernel::new(
            tools::ToolCatalogBuilder::new()
                .register_builtins(&config::ToolsConfig::default())
                .build(),
        ),
        cancellations: Arc::new(RwLock::new(HashMap::new())),
        active_runs: Arc::new(RwLock::new(HashMap::new())),
        oxloop_event_sink: Arc::new(RwLock::new(None)),
        shared_activity_sink: Arc::new(RwLock::new(None)),
        runtime_approved_command_prefixes: Arc::new(RwLock::new(HashMap::new())),
        compaction_cache: Arc::new(RwLock::new(HashMap::new())),
        inflight_summaries: Arc::new(RwLock::new(HashSet::new())),
        summary_overflow_refusals: Arc::new(RwLock::new(HashMap::new())),
        cached_prefix_tokens: Arc::new(RwLock::new(HashMap::new())),
        usage_projection: Arc::new(RwLock::new(HashMap::new())),
        live_prompts: Arc::new(RwLock::new(HashMap::new())),
        process_jobs: Arc::new(RwLock::new(HashMap::new())),
        summary_latency: Default::default(),
    };

    // Read-only tools are permitted under both holds.
    for name in ["read", "grep", "glob", "todo", "update_plan", "skill_load"] {
        assert!(
            agent.is_plan_mode_permitted(&shared::types::ToolCall {
                id: "c".to_string(),
                name: name.to_string(),
                arguments: json!({}),
            }),
            "{name} should be permitted in plan mode"
        );
    }

    // Plan mode admits sandboxed read-only shell and the clarifying ask…
    for name in ["process_exec", "question"] {
        assert!(
            agent.is_plan_mode_permitted(&shared::types::ToolCall {
                id: "c".to_string(),
                name: name.to_string(),
                arguments: json!({}),
            }),
            "{name} should be permitted in plan mode"
        );
    }

    // `project_memory`'s read action passes the plan-mode gate; its update
    // action is a mutation and is rejected.
    assert!(
        agent.is_plan_mode_permitted(&tool_call("c", "project_memory", json!({"action": "read"}))),
        "project_memory read should be permitted in plan mode"
    );
    assert!(
        !agent.is_plan_mode_permitted(&tool_call(
            "c",
            "project_memory",
            json!({"action": "update", "content": "x"})
        )),
        "project_memory update should be blocked in plan mode"
    );

    // Mutations and apply steps stay blocked in plan mode — even though
    // process_exec's is_mutation() is false (it is permitted above by name,
    // not by mutation class). `enter_plan_mode` stays excluded: it's a
    // one-shot entry tool, redundant once plan mode is active (the schema
    // filter removes it from view so the model can't call it again).
    for name in [
        "workspace_patch",
        "apply_patch",
        "swarm_spawn",
        "swarm_apply",
        "enter_plan_mode",
    ] {
        assert!(
            !agent.is_plan_mode_permitted(&shared::types::ToolCall {
                id: "c".to_string(),
                name: name.to_string(),
                arguments: json!({}),
            }),
            "{name} should be blocked in plan mode"
        );
    }

    // Grug Agents composes with plan mode: the read tier (the default, or an
    // explicit `read_only`) is permitted — the shared-tree child inherits the
    // parent's read-only world via the whole-run clamp — while the write tier
    // is rejected per-call like any mutation.
    assert!(
        agent.is_plan_mode_permitted(&tool_call(
            "c",
            "grug_agent",
            json!({"prompt": "find the callers"})
        )),
        "grug_agent default (read_only) should be permitted in plan mode"
    );
    assert!(
        agent.is_plan_mode_permitted(&tool_call(
            "c",
            "grug_agent",
            json!({"prompt": "find the callers", "access": "read_only"})
        )),
        "grug_agent read_only should be permitted in plan mode"
    );
    assert!(
        !agent.is_plan_mode_permitted(&tool_call(
            "c",
            "grug_agent",
            json!({"prompt": "fix it", "access": "workspace_write"})
        )),
        "grug_agent workspace_write should be blocked in plan mode"
    );

    // The plan-mode schema surface: read-only tools + process_exec, no
    // patch tools, no enter_plan_mode. (`question`/`project_memory` are
    // facade-registered, not builtins, so they can't appear in this
    // catalog — their admission is covered by the predicate assertions
    // above.)
    let schemas = agent.build_tool_schemas(
        false,
        false,
        GrugSurface::Auto,
        &std::collections::HashSet::new(),
        false,
        false,
    );
    assert!(
        schemas.iter().any(|s| s.name == "process_exec"),
        "sanity: process_exec is in the full surface"
    );
    let plan_schemas = agent.plan_mode_tool_schemas(&schemas);
    let plan_names: Vec<&str> = plan_schemas.iter().map(|s| s.name.as_str()).collect();
    for expected in ["process_exec", "read"] {
        assert!(
            plan_names.contains(&expected),
            "{expected} missing from the plan-mode surface"
        );
    }
    assert!(
        !plan_names.iter().any(|n| n.ends_with("_patch")),
        "patch tools leaked into the plan-mode surface"
    );
    assert!(
        !plan_names.contains(&"enter_plan_mode"),
        "enter_plan_mode leaked into the plan-mode surface"
    );
}

#[tokio::test]
async fn tool_failure_recovers_with_a_recovery_turn() {
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());

    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response_with_usage(
            "Trying a bad tool call",
            vec![tool_call(
                "call-1",
                "workspace_read",
                json!({"path": "nonexistent.txt"}),
            )],
            1,
            1,
            2,
        ),
        text_response_with_usage("Recovered after tool failure", 2, 2, 4),
    ]));
    // Keep the SQLite file outside the Git workspace so opening the
    // persistent store does not make the workspace appear dirty.
    let memory_dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(memory_dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();

    let response = run_turn(&agent, "session", "test").await.unwrap();

    assert_eq!(response.content, "Recovered after tool failure");
}

static HOOK_LOG_BUFFER: std::sync::OnceLock<std::sync::Arc<std::sync::Mutex<Vec<u8>>>> =
    std::sync::OnceLock::new();

#[derive(Clone)]
struct HookLogWriter;

impl std::io::Write for HookLogWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        HOOK_LOG_BUFFER
            .get()
            .unwrap()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn init_hook_log_capture() {
    HOOK_LOG_BUFFER.get_or_init(|| std::sync::Arc::new(std::sync::Mutex::new(Vec::new())));
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_ansi(false)
        .with_writer(|| HookLogWriter)
        .finish();
    let _ = tracing::subscriber::set_global_default(subscriber);
}

/// Post-run hook: the configured `[agent.loop]
/// post_run_hook` command fires once per terminal run, sandboxed, with the
/// run's metadata in the environment. The hook writes into the workspace
/// (ReadWrite sandbox access), so the assertion reads the file back.
#[tokio::test]
async fn post_run_hook_fires_with_run_metadata_after_completion() {
    init_hook_log_capture();
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    let hook = if cfg!(windows) {
        "echo %OXAGENT_HOOK_STATUS%^|%OXAGENT_HOOK_TOTAL_TOKENS%^|%OXAGENT_HOOK_RUN_ID%^|%OXAGENT_HOOK_SESSION_ID% > hook.out"
    } else {
        // Write relative to the sandbox cwd (the workspace); let stderr
        // flow back through the captured output that `post_run` warns with.
        r#"echo "$OXAGENT_HOOK_STATUS|$OXAGENT_HOOK_TOTAL_TOKENS|$OXAGENT_HOOK_RUN_ID|$OXAGENT_HOOK_SESSION_ID" > hook.out || { pwd >&2; ls -ld . >&2; exit 1; }"#
    };
    config.agent.loop_config.post_run_hook = Some(hook.to_string());
    let llm = Arc::new(ScriptedProvider::new(vec![text_response_with_usage(
        "done", 5, 3, 8,
    )]));
    let memory_dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(memory_dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();

    let response = run_turn(&agent, "hook-session", "do it").await.unwrap();
    assert_eq!(response.content, "done");

    // The hook wrote status + token total + ids into the workspace.
    let hook_out = dir.path().join("hook.out");
    let contents = std::fs::read_to_string(&hook_out).unwrap_or_else(|error| {
        let logs =
            String::from_utf8_lossy(&HOOK_LOG_BUFFER.get().unwrap().lock().unwrap()).into_owned();
        let hook_logs: Vec<&str> = logs
            .lines()
            .filter(|line| line.contains("Post-run hook"))
            .collect();
        panic!(
            "hook output missing at {} ({error}); hook logs: {}",
            hook_out.display(),
            hook_logs.join(" | ")
        )
    });
    assert!(
        contents.contains("completed"),
        "terminal status in hook env: {contents}"
    );
    assert!(
        contents.contains("|8|"),
        "token total in hook env: {contents}"
    );
    assert!(
        contents.contains("hook-session"),
        "session id in hook env: {contents}"
    );
}

/// Completion gate: when the agent is tracking a todo list with open items,
/// a "final" prose answer must NOT immediately complete the run — the
/// runner re-prompts once so the model can finish the work or reconcile the
/// list. Reproduces the deepseek-v4-flash run that was marked `completed`
/// with "Run tests" still `in_progress`.
#[tokio::test]
async fn completion_gate_holds_when_todos_have_open_items() {
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());

    let todo_call = || {
        tool_call(
            "todo-1",
            "todo",
            json!({
                "todos": [{ "title": "Run tests", "status": "in_progress" }]
            }),
        )
    };
    let final_text = || text_response("Done!");
    let llm = Arc::new(ScriptedProvider::new(vec![
        // iter 0: model lays out a plan with one open item.
        tool_response("Let me track this.", vec![todo_call()]),
        // iter 1: model declares "Done!" while the todo is still in_progress.
        final_text(),
        // iter 2: after the gate nudge, model reconciles the list to done.
        tool_response(
            "",
            vec![tool_call(
                "todo-2",
                "todo",
                json!({
                    "todos": [{ "title": "Run tests", "status": "done" }]
                }),
            )],
        ),
        // iter 3: now the list is fully done, a final prose answer is honored.
        text_response("All tests pass."),
    ]));
    let memory = persistent_store(dir.path()).await;
    memory
        .create_session("session".to_string(), memory::SessionMetadata::new())
        .await
        .unwrap();
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();
    let observed_events = Arc::new(StdMutex::new(Vec::new()));
    record_oxloop_events(&agent, &observed_events).await;

    let response = run_turn(&agent, "session", "build and test it")
        .await
        .unwrap();

    // The gate fired — the run did NOT complete on the first "Done!".
    assert!(
        saw_event(&observed_events, "oxloop.completion_gate.nudge"),
        "expected a completion-gate nudge before accepting the final answer"
    );
    // And the eventual final answer is the post-reconciliation one.
    assert_eq!(response.content, "All tests pass.");
}

/// A nudge is the loop's own voice, so it persists as a system note — the
/// third message box the desktop renders between turns — and never as chat the
/// operator has to read as their own words or the assistant's. Label-only: the
/// directive rides the run's message list, not the transcript.
#[tokio::test]
async fn a_completion_gate_hold_persists_a_harness_note() {
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());
    let todo_call = || {
        json!({
            "todos": [{ "title": "Run tests", "status": "in_progress" }]
        })
    };
    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response(
            "Let me track this.",
            vec![tool_call("todo-1", "todo", todo_call())],
        ),
        text_response("Done!"),
        tool_response(
            "",
            vec![tool_call(
                "todo-2",
                "todo",
                json!({ "todos": [{ "title": "Run tests", "status": "done" }] }),
            )],
        ),
        text_response("All tests pass."),
    ]));
    let memory = persistent_store(dir.path()).await;
    memory
        .create_session("session".to_string(), memory::SessionMetadata::new())
        .await
        .unwrap();
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();

    run_turn(&agent, "session", "build and test it")
        .await
        .unwrap();

    let history = agent.memory.get_history(&"session".to_string()).await;
    let notes = history
        .iter()
        .filter(|message| message.role == shared::types::MessageRole::System)
        .collect::<Vec<_>>();
    let note = notes
        .iter()
        .find(|message| message.content.starts_with("Loop hold: completion gate"))
        .unwrap_or_else(|| {
            panic!(
                "the held turn must leave a harness note; system rows were {:?}",
                notes
                    .iter()
                    .map(|message| message.content.as_str())
                    .collect::<Vec<_>>()
            )
        });
    // The label leads (the divider shows the first line); the detail names the
    // turn the gate held on, without replaying the directive.
    assert!(
        note.content.contains("todo list has open items"),
        "the note must say why the gate held: {}",
        note.content
    );
    assert!(
        note.content.contains("iteration"),
        "the note must locate the turn it held: {}",
        note.content
    );
    assert!(
        !note.content.contains("You are not done"),
        "the note records the hold, it does not replay the directive: {}",
        note.content
    );
    // The transcript keeps its three voices distinct.
    assert!(
        history
            .iter()
            .any(|message| message.role == shared::types::MessageRole::User
                && message.content == "build and test it"),
        "the operator's own turn still persists as a user row"
    );
}

/// A held turn (completion gate here; the exhausted-context, verification,
/// and narration holds share the same persistence helper) is a real billed
/// turn: its reasoning must land on the persisted transcript row. The
/// flappy-synthwave postmortem found a gate turn that billed 12,069 reasoning
/// tokens while its transcript row carried 0 reasoning chars — every
/// downstream reader of the session history (recall, compaction digests,
/// a resumed model) lost thinking the run had already paid for.
#[tokio::test]
async fn completion_gate_hold_persists_the_turns_reasoning() {
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());

    let todo_call = || {
        tool_call(
            "todo-1",
            "todo",
            json!({
                "todos": [{ "title": "Run tests", "status": "in_progress" }]
            }),
        )
    };
    let held_text = || ChatResponse {
        content: "Done!".to_string(),
        reasoning_content: Some("I should double-check the open todo before ending.".to_string()),
        tool_calls: None,
        finish_reason: Some("stop".to_string()),
        usage: TokenUsage::default(),
    };
    let llm = Arc::new(ScriptedProvider::new(vec![
        // iter 0: model lays out a plan with one open item.
        tool_response("Let me track this.", vec![todo_call()]),
        // iter 1: "Done!" while the todo is still open — the gate holds this
        // turn; its reasoning is the payload under test.
        held_text(),
        // iter 2: after the gate nudge, model reconciles the list to done.
        tool_response(
            "",
            vec![tool_call(
                "todo-2",
                "todo",
                json!({
                    "todos": [{ "title": "Run tests", "status": "done" }]
                }),
            )],
        ),
        // iter 3: now the list is fully done, a final prose answer is honored.
        text_response("All tests pass."),
    ]));
    let memory = persistent_store(dir.path()).await;
    memory
        .create_session("session".to_string(), memory::SessionMetadata::new())
        .await
        .unwrap();
    let agent = Agent::new(Arc::new(config), llm, Arc::clone(&memory))
        .await
        .unwrap();

    let response = run_turn(&agent, "session", "build and test it")
        .await
        .unwrap();
    assert_eq!(response.content, "All tests pass.");

    let history = memory.get_history(&"session".to_string()).await.to_vec();
    let held = history
        .iter()
        .find(|message| message.role == MessageRole::Assistant && message.content == "Done!")
        .expect("held prose persisted to the transcript");
    assert_eq!(
        held.reasoning_content.as_deref(),
        Some("I should double-check the open todo before ending."),
        "the gate-held turn's reasoning must ride its transcript row"
    );
}

/// Cross-run prefix attribution: the previous run's `oxloop.prefix.start`
/// payload is the comparison point for this run's opening fingerprint. An
/// append-only second run (identical opening id, grown history) stays silent;
/// a moved opening — here an AGENTS.md appearing between runs rewrites the
/// workspace brief inside the system message — emits exactly one
/// `oxloop.prefix.cross_run` naming the drift. The within-run diff starts
/// blind on every run, which is why the flappy-synthwave postmortem's
/// unexplained 32,946 → 26,801 opening regression had no event.
#[tokio::test]
async fn cross_run_prefix_drift_is_attributed_from_the_previous_runs_start() {
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());

    let prose = |text: &'static str| ChatResponse {
        content: text.to_string(),
        reasoning_content: None,
        tool_calls: None,
        finish_reason: Some("stop".to_string()),
        usage: TokenUsage::default(),
    };
    let llm = Arc::new(ScriptedProvider::new(vec![
        prose("run one"),
        prose("run two"),
        prose("run three"),
    ]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();
    let observed_events = Arc::new(StdMutex::new(Vec::new()));
    record_oxloop_events(&agent, &observed_events).await;

    agent
        .process_message("session".to_string(), "first", "cli", None, None)
        .await
        .unwrap();
    // Second run on the same session, unchanged opening: healthy — no drift
    // event even though history grew.
    agent
        .process_message("session".to_string(), "second", "cli", None, None)
        .await
        .unwrap();
    assert!(
        !saw_event(&observed_events, "oxloop.prefix.cross_run"),
        "an append-only follow-up run must stay silent"
    );

    // Third run after the workspace brief changed (AGENTS.md appears): the
    // opening moved and the drift must be named.
    std::fs::write(dir.path().join("AGENTS.md"), "new house rules\n").unwrap();
    agent
        .process_message("session".to_string(), "third", "cli", None, None)
        .await
        .unwrap();
    assert!(
        saw_event(&observed_events, "oxloop.prefix.cross_run"),
        "a moved opening (system brief rewrite) must emit the cross-run drift event"
    );
}

/// Repeated-success thrash detector: a model that re-issues the identical
// *succeeding* tool call verbatim (e.g. re-reading the same file) gets a
// nudge to act or stop — the failure tripwire can't catch this because the
// call succeeds. Reproduces the deepseek run that read the same file lines
// 16 times.
#[tokio::test]
async fn f4_patch_dispatch_uses_the_persisted_session_root() {
    let dir = tempdir().unwrap();
    let primary = dir.path();
    let worktree = primary.join(".oxagent/worktrees/seat");
    std::fs::create_dir_all(&worktree).unwrap();
    std::fs::write(primary.join("notes.txt"), b"primary\r\n").unwrap();
    std::fs::write(worktree.join("notes.txt"), b"worktree\n").unwrap();
    let mut config = test_config(primary);
    config.security.approval_policy = config::ApprovalPolicy::Workspace;
    let memory = persistent_store(primary).await;
    let session = "f4-session".to_string();
    memory
        .create_session(session.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    memory
        .update_session_metadata(&session, |meta| {
            shared::types::apply_project_root(meta, Some(worktree.to_str().unwrap()));
        })
        .await
        .unwrap();
    let llm = Arc::new(ScriptedProvider::new(vec![]));
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();
    let call = tool_call(
        "f4-patch",
        "workspace_patch",
        json!({"operations": [{
            "op": "overwrite", "path": "notes.txt", "content": "patched worktree\n"
        }]}),
    );
    let result = agent
        .execute_tool(
            &session,
            "test",
            None,
            call,
            &crate::activity::ActivityEmitter::none(),
            None,
            false,
            false,
        )
        .await
        .unwrap();
    assert!(result.error.is_none(), "{result:?}");
    assert_eq!(
        std::fs::read(worktree.join("notes.txt")).unwrap(),
        b"patched worktree\n"
    );
    assert_eq!(
        std::fs::read(primary.join("notes.txt")).unwrap(),
        b"primary\r\n"
    );
}

#[tokio::test]
async fn repeated_success_tool_call_emits_thrash_nudge() {
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());
    std::fs::write(dir.path().join("one.txt"), "one\n").unwrap();

    let read_call = || tool_call("read-1", "read", json!({ "path": "one.txt" }));
    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response("reading", vec![read_call()]),
        // iter 1: identical successful read — this is the thrash.
        tool_response("reading again", vec![read_call()]),
        // iter 2: after the nudge, model stops with prose.
        text_response("Done."),
    ]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();
    let observed_events = Arc::new(StdMutex::new(Vec::new()));
    record_oxloop_events(&agent, &observed_events).await;

    let response = run_turn(&agent, "session", "look around").await.unwrap();

    assert_eq!(response.content, "Done.");
    assert!(
        saw_event(&observed_events, "oxloop.repeated_tool_success.nudge"),
        "expected a repeated-tool-success nudge"
    );
}

#[tokio::test]
async fn reissued_failed_mutation_emits_one_state_verification_reminder() {
    // The duplicate-execution watch: a mutation that fails, then fails again
    // identically, is a "did the earlier attempt actually apply?" moment.
    // The reminder fires once per fingerprint — the third identical failure
    // stays silent (the thrash machinery owns extended chains), so the
    // signal is a checkpoint, not noise.
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());

    let edit_call = || {
        tool_call(
            "edit-1",
            "edit",
            json!({
                "path": "missing.rs",
                "old_string": "fn a() {}",
                "new_string": "fn b() {}",
            }),
        )
    };
    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response("patching", vec![edit_call()]),
        // iter 1: the identical re-issue — this is the watch's moment.
        tool_response("patching again", vec![edit_call()]),
        // iter 2: a third identical failure — already reminded, stays quiet.
        tool_response("once more", vec![edit_call()]),
        // iter 3: the model verifies and stops.
        text_response("Done."),
    ]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();
    let observed_events = Arc::new(StdMutex::new(Vec::new()));
    record_oxloop_events(&agent, &observed_events).await;

    agent
        .process_message("session".to_string(), "apply the patch", "cli", None, None)
        .await
        .unwrap();

    let reissue_events = observed_events
        .lock()
        .unwrap()
        .iter()
        .filter(|name| *name == "oxloop.mutation_reissue.nudge")
        .count();
    assert_eq!(reissue_events, 1, "exactly one reminder per fingerprint");
}

#[tokio::test]
async fn repeated_failing_reads_never_fire_the_mutation_watch() {
    // The watch is mutation-scoped: read-class failures are the inspection
    // and thrash families' territory, never the re-issue reminder's.
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());

    let read_call = || tool_call("read-1", "read", json!({ "path": "ghost.rs" }));
    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response("looking", vec![read_call()]),
        tool_response("looking again", vec![read_call()]),
        text_response("Done."),
    ]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();
    let observed_events = Arc::new(StdMutex::new(Vec::new()));
    record_oxloop_events(&agent, &observed_events).await;

    agent
        .process_message("session".to_string(), "find it", "cli", None, None)
        .await
        .unwrap();

    assert!(
        !saw_event(&observed_events, "oxloop.mutation_reissue.nudge"),
        "read-class failures must not trigger the mutation watch"
    );
}

#[tokio::test]
async fn inspection_no_progress_emits_action_nudge() {
    let dir = tempdir().unwrap();
    for name in ["one.txt", "two.txt", "three.txt"] {
        std::fs::write(dir.path().join(name), name).unwrap();
    }
    let mut config = config::Config::default();
    // The grace is under test separately; these tests pin the nudge machinery itself.
    config.agent.loop_config.inspection_grace_seconds = 0;
    config.agent.workspace = dir.path().to_path_buf();

    let read_call = |id: &str, path: &str| tool_call(id, "read", json!({"path": path}));
    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response("Inspecting one", vec![read_call("read-1", "one.txt")]),
        tool_response("Inspecting two", vec![read_call("read-2", "two.txt")]),
        tool_response("Rechecking one", vec![read_call("read-3", "one.txt")]),
        tool_response("Rechecking one again", vec![read_call("read-4", "one.txt")]),
        tool_response(
            "Rechecking one once more",
            vec![read_call("read-5", "one.txt")],
        ),
        tool_response(
            "Rechecking one for the last time",
            vec![read_call("read-6", "one.txt")],
        ),
        text_response("I have enough context to act."),
    ]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();
    let observed_events = Arc::new(StdMutex::new(Vec::new()));
    record_oxloop_events(&agent, &observed_events).await;

    let response = run_turn(&agent, "session", "implement the change")
        .await
        .unwrap();

    assert_eq!(response.content, "I have enough context to act.");
    assert!(
        saw_event(&observed_events, "oxloop.inspection.nudge"),
        "expected an inspection-only action nudge"
    );
}

/// Live 2026-11-28: one offline `cargo check` sent a child into 15 iterations of
/// host-environment archaeology (`~/.cargo`, `printenv`, `which cargo`) while
/// its edits sat unverified. Three consecutive read-only probes aimed outside
/// the workspace earn one bounded steer — a separate budget from the inspection
/// guard, whose counters every fresh `~/.cargo` path resets.
#[tokio::test]
async fn host_environment_probes_earn_one_bounded_steer() {
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    config.agent.workspace = dir.path().to_path_buf();

    let home_probe = |id: &str, path: &str| tool_call(id, "read", json!({ "path": path }));
    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response(
            "Checking the cargo registry",
            vec![home_probe("probe-1", "~/.cargo/registry/index")],
        ),
        tool_response(
            "Checking the cargo config",
            vec![home_probe("probe-2", "~/.cargo/config.toml")],
        ),
        tool_response(
            "Checking the toolchain",
            vec![home_probe("probe-3", "~/.rustup/toolchains")],
        ),
        text_response("The environment is fixed for this run; the edit is unverified."),
    ]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();
    let observed_events = Arc::new(StdMutex::new(Vec::new()));
    record_oxloop_events(&agent, &observed_events).await;

    let response = run_turn(&agent, "session", "verify the plugin fix")
        .await
        .unwrap();

    assert_eq!(
        response.content,
        "The environment is fixed for this run; the edit is unverified."
    );
    assert!(
        saw_event(&observed_events, "oxloop.environment.probe_nudge"),
        "three host-only probes must earn one steer"
    );
    assert!(
        !saw_event(&observed_events, "oxloop.inspection.nudge"),
        "the probe guard owns its own budget — it must not borrow the inspection one"
    );
}

/// The inspection guard was defeated by trivially varying a
/// line-window argument — `read units.js:299`, `:300`, `:330`, `:380` are four
/// *different* raw-argument fingerprints, so every drifting turn counted as
/// fresh evidence and the no-progress streak never grew. The inspection
/// fingerprint now resolves a `read` to its file, so the same drift trips the
/// existing guard.
#[tokio::test]
async fn inspection_nudge_fires_when_line_windows_vary_on_one_file() {
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("units.js"), "// big file\n").unwrap();
    let mut config = config::Config::default();
    // The grace is under test separately; these tests pin the nudge machinery itself.
    config.agent.loop_config.inspection_grace_seconds = 0;
    config.agent.workspace = dir.path().to_path_buf();

    let windowed_read = |id: &str, start: usize| {
        tool_call(id, "read", json!({"path": "units.js", "start_line": start}))
    };
    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response("Inspecting", vec![windowed_read("read-1", 299)]),
        // Every one of these is a new raw fingerprint but the same evidence:
        // the streak must grow instead of resetting.
        tool_response("Looking again", vec![windowed_read("read-2", 300)]),
        tool_response("And again", vec![windowed_read("read-3", 330)]),
        tool_response("Once more", vec![windowed_read("read-4", 380)]),
        tool_response("Still looking", vec![windowed_read("read-5", 400)]),
        // Streak has reached inspection_nudge_after (4) after the fifth
        // same-file read — the nudge fired and the model responds with prose
        // instead of another read.
        text_response("I got stuck re-reading. Acting now would be better."),
    ]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();
    let observed_events = Arc::new(StdMutex::new(Vec::new()));
    record_oxloop_events(&agent, &observed_events).await;

    let response = run_turn(&agent, "session", "fix the ordering bug")
        .await
        .unwrap();

    assert_eq!(
        response.content,
        "I got stuck re-reading. Acting now would be better."
    );
    assert!(
        saw_event(&observed_events, "oxloop.inspection.nudge"),
        "expected an inspection nudge despite varying line windows"
    );
}

/// The run's final response carries the files its patch tools
/// actually changed — so a confident "Done." is checkable against what the
/// run touched (and a wrong-task run reads as an empty list, not prose).
#[tokio::test]
async fn run_reports_the_files_its_tools_changed() {
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.security.approval_policy = config::ApprovalPolicy::Unattended;

    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response(
            "writing the note",
            vec![tool_call(
                "write-1",
                "write",
                json!({"path": "note.txt", "content": "hello"}),
            )],
        ),
        text_response("Done — note.txt is ready."),
    ]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();

    let response = run_turn(&agent, "session", "make me a note file")
        .await
        .unwrap();

    assert_eq!(response.content, "Done — note.txt is ready.");
    assert_eq!(
        response.files_changed,
        Some(vec!["note.txt".to_string()]),
        "the write's changed path must surface on the final response"
    );
    // The write really happened — the signal reflects real work.
    assert!(dir.path().join("note.txt").exists());
}

/// Wire contract for the mutation-verifier footer: every tool response of an
/// assistant tool-call turn must stay contiguous after that turn. A system
/// message landing between two tool results is rejected by strict
/// OpenAI-compatible providers with "An assistant message with 'tool_calls'
/// must be followed by tool messages responding to each 'tool_call_id'" —
/// the request 400s and the run dies. Footers ride after the full batch.
#[tokio::test]
async fn mutation_verifier_footers_follow_all_tool_results() {
    let dir = tempdir().unwrap();
    let run_git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(dir.path())
            .env("GIT_AUTHOR_NAME", "OxMark Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "OxMark Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    // A committed base plus tracked files: the scripted writes below make
    // `git diff --stat` non-empty, which is what arms the footer.
    run_git(&["init", "-b", "main", "-q"]);
    run_git(&["config", "user.email", "test@example.com"]);
    run_git(&["config", "user.name", "OxMark Test"]);
    std::fs::write(dir.path().join("a.txt"), "base a\n").unwrap();
    std::fs::write(dir.path().join("b.txt"), "base b\n").unwrap();
    run_git(&["add", "."]);
    run_git(&["commit", "-q", "-m", "base"]);

    let mut config = test_config(dir.path());
    config.security.approval_policy = config::ApprovalPolicy::Unattended;

    let write_call = |id: &str, path: &str| {
        tool_call(id, "write", json!({"path": path, "content": "changed\n"}))
    };
    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response(
            "editing both files",
            vec![
                write_call("write-1", "a.txt"),
                write_call("write-2", "b.txt"),
            ],
        ),
        text_response("Done."),
    ]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();
    let response = run_turn(&agent, "session", "update both files")
        .await
        .unwrap();
    assert_eq!(response.content, "Done.");

    let calls = llm.messages().await;
    assert!(
        calls.len() >= 2,
        "the tool turn must be followed by a second request"
    );
    let second = &calls[1];
    let assistant_idx = second
        .iter()
        .rposition(|m| {
            m.role == "assistant" && m.tool_calls.as_ref().is_some_and(|calls| calls.len() == 2)
        })
        .expect("assistant turn with both tool calls present in the follow-up request");
    let mut saw_footer = false;
    for message in &second[assistant_idx + 1..] {
        match message.role.as_str() {
            "tool" => assert!(
                !saw_footer,
                "a system message appeared before all tool results were served"
            ),
            "system" => saw_footer = true,
            other => panic!("unexpected {other} message inside the tool batch"),
        }
    }
    assert!(
        saw_footer,
        "deferred footers must ride after the tool batch"
    );
    for id in ["write-1", "write-2"] {
        assert!(
            second[assistant_idx + 1..]
                .iter()
                .any(|m| m.role == "tool" && m.tool_call_id.as_deref() == Some(id)),
            "missing tool response for {id}"
        );
    }
}

/// (landing visibility): a run that lands a `git commit` reports
/// it on the final response's `commits` — the run's own answer stays checkable
/// against what actually landed on the branch, and a landing is never silent.
#[tokio::test]
async fn run_reports_the_commits_it_landed() {
    let dir = tempdir().unwrap();
    let run_git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(dir.path())
            .env("GIT_AUTHOR_NAME", "OxMark Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "OxMark Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    run_git(&["init", "-b", "main", "-q"]);
    // Repo-local identity: the in-run commit executes through the tool's
    // scratch child environment, which carries no author of its own.
    run_git(&["config", "user.email", "test@example.com"]);
    run_git(&["config", "user.name", "OxMark Test"]);
    std::fs::write(dir.path().join("README.md"), "base\n").unwrap();
    run_git(&["add", "."]);
    run_git(&["commit", "-q", "-m", "base"]);

    let mut config = test_config(dir.path());
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    config.security.sandbox_mode = config::SandboxMode::FullAccess;
    // The land gate floats a commit under Full Access unless the operator
    // opted out — this run exercises the opt-out end to end.
    config.security.allow_full_access_land = true;

    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response(
            "updating the readme",
            vec![tool_call(
                "write-1",
                "write",
                json!({"path": "README.md", "content": "updated\n"}),
            )],
        ),
        tool_response(
            "committing",
            vec![tool_call(
                "commit-1",
                "process_exec",
                json!({
                    "command": "git",
                    "args": ["commit", "-am", "Runner evidence"]
                }),
            )],
        ),
        text_response("Done — committed."),
    ]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();

    let response = run_turn(&agent, "session", "update the readme and commit")
        .await
        .unwrap();

    assert_eq!(response.content, "Done — committed.");
    let commits = response
        .commits
        .expect("the landed commit must surface on the final response");
    assert_eq!(commits.len(), 1);
    assert!(
        commits[0].ends_with("Runner evidence"),
        "expected '<sha> Runner evidence', got {:?}",
        commits
    );
    // The commit really landed on the branch — the signal reflects real work.
    let log = std::process::Command::new("git")
        .arg("-C")
        .arg(dir.path())
        .args(["log", "--format=%s", "-n", "1"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&log.stdout).trim(),
        "Runner evidence"
    );
}

#[tokio::test]
async fn steered_turn_is_claimed_at_the_next_boundary_and_reaches_the_model() {
    // "Send next turn": a pending `inject` item is claimed by the running
    // loop at its next tool-iteration boundary and delivered as a user turn
    // in the NEXT model request — not held until the run clears. The claim
    // is the gateway waiter's own mark-Processed, so the waiter can never
    // re-run a message the loop already carried.
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("notes.txt"), "notes\n").unwrap();

    let mut config = test_config(dir.path());
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    config.security.sandbox_mode = config::SandboxMode::FullAccess;

    let scripted = Arc::new(ScriptedProvider::new(vec![
        tool_response(
            "checking the notes",
            vec![tool_call(
                "cat-1",
                "process_exec",
                json!({
                    "command": "cat",
                    "args": ["notes.txt"]
                }),
            )],
        ),
        text_response("Done — answered the steer."),
    ]));
    let llm: Arc<dyn llm_providers::LLMProvider> = scripted.clone();
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory.clone())
        .await
        .unwrap();

    // Steer before the run: the loop must claim it at the boundary rather
    // than leave it for the run-clear waiter.
    memory
        .add_inbox_item_with_channel(
            &"session".to_string(),
            "stop, use head instead",
            Some("inject"),
            Some("desktop".to_string()),
        )
        .await
        .unwrap();

    let response = run_turn(&agent, "session", "read notes.txt").await.unwrap();
    assert_eq!(response.content, "Done — answered the steer.");

    // The SECOND model request carried the operator's words as a user turn.
    let requests = scripted.messages().await;
    assert!(
        requests.len() >= 2,
        "the run must reach a second model call, got {}",
        requests.len()
    );
    let second = requests.last().expect("at least one captured request");
    assert!(
        second.iter().any(|message| {
            message.role == "user"
                && message
                    .content
                    .text_content()
                    .contains("stop, use head instead")
        }),
        "the steered turn must ride the next request after the tool boundary"
    );

    // It is the LAST user turn in that request — the model reads it as the
    // newest instruction, not as history.
    let last_user = second
        .iter()
        .rposition(|message| message.role == "user")
        .expect("a user turn exists");
    assert!(
        second[last_user]
            .content
            .text_content()
            .contains("stop, use head instead"),
        "the steered turn must be the newest user request"
    );

    // Claimed means consumed: the inbox waiter must never re-run it.
    let work = memory
        .update_work_state(&"session".to_string(), |_work| {})
        .await
        .unwrap();
    let item = work
        .inbox
        .iter()
        .find(|item| item.message == "stop, use head instead")
        .expect("the steer item is still recorded");
    assert_eq!(
        item.status,
        memory::InboxStatus::Processed,
        "a claimed steer must not stay pending for the waiter"
    );
    assert!(
        !shared::session_work::pending_queued_input(&work.inbox),
        "a delivered steer must not hold the goal loop on pending operator input"
    );
}

/// The canonical-inspection steer is advisory prose in the `process_exec`
/// description, not an execution gate: an inspection-class command (`cat`,
/// `grep`, `ls`, …) runs like any other and its real output reaches the
/// model. Guard against reintroducing a runner-level block that burns a
/// billed round-trip per occurrence and feeds the failure tripwires.
#[tokio::test]
async fn inspection_class_process_exec_runs_instead_of_redirecting() {
    let dir = tempdir().unwrap();
    std::fs::write(
        dir.path().join("notes.txt"),
        "canonical steer is advisory\n",
    )
    .unwrap();

    let mut config = test_config(dir.path());
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    config.security.sandbox_mode = config::SandboxMode::FullAccess;

    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response(
            "checking the notes",
            vec![tool_call(
                "cat-1",
                "process_exec",
                json!({
                    "command": "cat",
                    "args": ["notes.txt"]
                }),
            )],
        ),
        text_response("Done — read the notes."),
    ]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory.clone())
        .await
        .unwrap();

    let response = run_turn(&agent, "session", "read notes.txt").await.unwrap();
    assert_eq!(response.content, "Done — read the notes.");

    let history = memory.get_history(&"session".to_string()).await.to_vec();
    let cat_message = history
        .iter()
        .find(|message| message.role == MessageRole::Tool)
        .expect("the cat tool result must be in the transcript");
    assert!(
        cat_message
            .tool_results
            .as_ref()
            .and_then(|results| results.first())
            .and_then(|result| result.error.as_deref())
            .is_none(),
        "an inspection-class command must succeed, got {:?}",
        cat_message
    );
    assert!(
        cat_message.content.contains("canonical steer is advisory"),
        "the real command output must reach the model, got {:?}",
        cat_message.content
    );
}

#[tokio::test]
async fn fresh_inspection_uses_normal_run_budget() {
    let dir = tempdir().unwrap();
    for index in 0..20 {
        std::fs::write(
            dir.path().join(format!("file-{index}.txt")),
            format!("file {index}"),
        )
        .unwrap();
    }
    let config = test_config(dir.path());

    let mut responses = Vec::new();
    for index in 0..20 {
        responses.push(ChatResponse {
            content: format!("Inspecting {index}"),
            reasoning_content: None,
            tool_calls: Some(vec![tool_call(
                format!("read-{index}"),
                "read",
                json!({"path": format!("file-{index}.txt")}),
            )]),
            finish_reason: Some("tool_calls".to_string()),
            usage: TokenUsage::default(),
        });
    }
    responses.push(text_response("I have enough context to act."));
    let llm = Arc::new(ScriptedProvider::new(responses));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();
    let observed_events = Arc::new(StdMutex::new(Vec::new()));
    record_oxloop_events(&agent, &observed_events).await;

    let response = run_turn(&agent, "session", "implement the change")
        .await
        .unwrap();

    assert_eq!(response.content, "I have enough context to act.");
    let events = observed_events.lock().unwrap();
    assert!(!events.iter().any(|name| name == "oxloop.inspection.nudge"));
    assert!(!events
        .iter()
        .any(|name| name == "oxloop.inspection.blocked"));
}

#[tokio::test]
async fn inspection_budget_blocks_read_only_turn_after_nudges() {
    let dir = tempdir().unwrap();
    for index in 0..7 {
        std::fs::write(
            dir.path().join(format!("file-{index}.txt")),
            format!("file {index}"),
        )
        .unwrap();
    }
    let mut config = test_config(dir.path());
    // This fixture pins handholding-only gate machinery (A3): set the
    // posture so the test doesn't ride the interactive default.
    config.agent.loop_config.posture = config::Posture::Handholding;
    config.agent.loop_config.inspection_nudge_after = 2;

    let read_call = |id: String, path: String| ToolCall {
        id,
        name: "read".to_string(),
        arguments: json!({"path": path}),
    };
    let mut responses = Vec::new();
    for index in 0..7 {
        responses.push(ChatResponse {
            content: format!("Inspecting {index}"),
            reasoning_content: None,
            tool_calls: Some(vec![read_call(
                format!("read-{index}"),
                "file-0.txt".to_string(),
            )]),
            finish_reason: Some("tool_calls".to_string()),
            usage: TokenUsage::default(),
        });
    }
    responses.push(text_response("I have enough context to act."));
    let llm = Arc::new(ScriptedProvider::new(responses));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();
    let observed_events = Arc::new(StdMutex::new(Vec::new()));
    record_oxloop_events(&agent, &observed_events).await;

    let response = run_turn(&agent, "session", "implement the change")
        .await
        .unwrap();

    assert_eq!(response.content, "I have enough context to act.");
    assert!(
        saw_event(&observed_events, "oxloop.inspection.blocked"),
        "expected the inspection budget to block another read-only turn"
    );
    assert!(
        saw_event(&observed_events, "oxloop.inspection.action_phase"),
        "expected an explicit action-phase instruction after the inspection budget"
    );
}

#[tokio::test]
async fn runner_recovers_from_malformed_tool_argument_error() {
    // Weak-tool-adherence models occasionally return a tool call whose
    // `arguments` string fails to parse as JSON. The provider surfaces
    // that as `Error::Llm("Failed to parse tool arguments…")`, which must
    // NOT abort the run — the runner re-prompts and retries up to its
    // budget. This mirrors the failure observed in the swarm-fix-test run
    // (child session 16847db4…, deepseek-v4-flash).
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());

    let llm = Arc::new(
        ScriptedProvider::new(vec![text_response("Done after retry")]).with_errors(vec![
            Error::Llm(
                "Failed to parse tool arguments: expected `,` or `}` at line 1 column 4515"
                    .to_string(),
            ),
        ]),
    );

    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();

    let response = run_turn(&agent, "session", "do the thing").await.unwrap();

    // The run recovered and produced the scripted final answer instead of
    // propagating the malformed-arguments error.
    assert_eq!(response.content, "Done after retry");
}

#[tokio::test]
async fn runner_aborts_after_exhausting_tool_argument_retries() {
    // After the retry budget is exhausted the run terminates as an LLM
    // error rather than looping forever.
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    // Pin the bound under test (the shipped default is 3); the exhaust
    // mechanics are what this fixture covers, at whichever budget.
    config.agent.loop_config.malformed_tool_arg_retries = 2;

    let parse_err = Error::Llm("Failed to parse tool arguments: unexpected token".to_string());
    // More errors than the retry budget (2); the third surfaces as Err.
    let llm = Arc::new(ScriptedProvider::new(Vec::new()).with_errors(vec![
        parse_err.clone(),
        parse_err.clone(),
        parse_err,
    ]));

    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();

    let err = agent
        .process_message("session".to_string(), "do the thing", "cli", None, None)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("Failed to parse tool arguments"),
        "expected the underlying parse error to surface, got: {err}"
    );
}

#[tokio::test]
async fn llm_error_run_persists_ladder_attempts_from_the_error_marker() {
    // A retry-ladder death previously left provider_attempts /
    // provider_retry_count NULL on the run row (20 of 26 llm_error rows in
    // a 14-day live window). The provider's ladder now carries its final
    // attempt count on the error (the provider-attempts marker), and the
    // terminal path must record it — while the operator-facing error text
    // stays marker-free.
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());
    let marker = "\u{1F}provider_attempts=";
    let llm = Arc::new(
        ScriptedProvider::new(Vec::new()).with_errors(vec![Error::Llm(format!(
            "HTTP error: 429 Too Many Requests: rate limited\n{marker}7"
        ))]),
    );
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();

    let err = agent
        .process_message("session".to_string(), "do the thing", "cli", None, None)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("HTTP error: 429"),
        "expected the provider error to surface, got: {err}"
    );
    assert!(
        !err.to_string().contains("provider_attempts="),
        "the attempts marker leaked into the surfaced error: {err}"
    );

    let runs = agent
        .memory
        .list_agent_runs(&"session".to_string(), 5, false)
        .await
        .unwrap();
    let run = runs.first().expect("failed run persisted");
    assert_eq!(run.status, "llm_error");
    assert_eq!(
        run.provider_attempts,
        Some(7),
        "the ladder's attempt count must reach the run row"
    );
    assert_eq!(run.provider_retry_count, Some(6));
    assert!(
        !run.error
            .as_deref()
            .unwrap_or_default()
            .contains("provider_attempts="),
        "the persisted error must be marker-free"
    );
}

#[tokio::test]
async fn question_answer_lands_in_the_structured_slot_not_the_actor_field() {
    // Gateway-audit P9: the operator's free-text answer to a `question`
    // approval belongs in the row's structured `arguments_json` ("answer"
    // key) — `resolved_by` holds actors only ("operator", "device:<id>",
    // the unattended marker). Before this contract the answer WAS the actor
    // field: 14 days of live rows carried "2 3 and 4 full daw vibes" and
    // friends as if a human actor were named that.
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());
    let llm = Arc::new(ScriptedProvider::new(Vec::new()));
    let memory = persistent_store(dir.path()).await;
    let session_id = "question-answer-session".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    memory
        .record_agent_run(memory::AgentRunRecord {
            final_message_id: None,
            harness_snapshot_id: None,
            thinking_style: None,
            reasoning_effort: None,
            run_id: "run-question".to_string(),
            session_id: session_id.clone(),
            channel: "test".to_string(),
            user_id: None,
            model: "test".to_string(),
            thread_id: session_id.clone(),
            route_mode: None,
            requested_agent: None,
            selected_agent: None,
            status: "running".to_string(),
            started_at: chrono::Utc::now(),
            finished_at: None,
            final_response: None,
            final_reasoning: None,
            error: None,
            total_tool_calls: 0,
            steps: Vec::new(),
            events: Vec::new(),
            command_approvals: Vec::new(),
            prompt_tokens: 0,
            completion_tokens: 0,
            total_tokens: 0,
            reported_reasoning_tokens: 0,
            reasoning_tokens_complete: false,
            estimated_reasoning_tokens: 0,
            usage_source: "unknown".to_string(),
            provider_attempts: None,
            provider_retry_count: None,
            provider_attempts_complete: false,
            cached_input_tokens: 0,
            cache_write_tokens: 0,
            cache_miss_tokens: 0,
            cache_breakdown_calls: 0,

            prompt_section_sizes: Vec::new(),
            tool_surface_bytes: None,
        })
        .await
        .unwrap();
    let mut approval = shared::types::AgentCommandApproval::pending(
        session_id.clone(),
        "run-question",
        "call-1",
        "question",
        "Which direction?",
        "Which direction?",
    );
    // The pending row's structured question payload — the same shape the
    // question tool writes.
    approval.arguments_json =
        Some(json!({ "question": "Which direction?", "multi_select": false }).to_string());
    memory
        .upsert_agent_command_approval(approval.clone())
        .await
        .unwrap();

    let agent = Agent::new(Arc::new(config), llm, Arc::clone(&memory))
        .await
        .unwrap();
    let resolved = agent
        .resolve_command_approval(
            &session_id,
            &approval.id,
            true,
            Some("operator".to_string()),
            None,
            Some("2 3 and 4 full daw vibes".to_string()),
        )
        .await
        .unwrap()
        .expect("pending row resolved");

    // The actor field stays an actor; the answer lives in the structured
    // slot beside the question payload.
    assert_eq!(resolved.resolved_by.as_deref(), Some("operator"));
    let arguments = resolved
        .arguments_json
        .as_deref()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
        .expect("arguments_json stays valid JSON");
    assert_eq!(arguments["answer"], "2 3 and 4 full daw vibes");
    assert_eq!(arguments["question"], "Which direction?");
}

#[tokio::test]
async fn stream_decode_failure_recovers_once_with_a_reissue() {
    // The provider ladder wraps only the stream OPEN — a mid-drain decode
    // failure ("Stream read failed: error decoding response body") never
    // reaches it, so one transient transport hiccup killed whole runs
    // (live: a 481 s chat run died on a single bad frame). One bounded
    // in-loop re-send covers the class; the recovery is a durable,
    // transcript-visible event.
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());
    let llm = Arc::new(
        ScriptedProvider::new(vec![text_response("recovered answer")]).with_errors(vec![
            Error::Llm("Stream read failed: error decoding response body".to_string()),
        ]),
    );
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();
    let events = Arc::new(StdMutex::new(Vec::new()));
    let captured = Arc::clone(&events);
    agent
        .set_oxloop_event_sink(Some(Arc::new(move |_snapshot, event, _seq| {
            captured.lock().unwrap().push(event.name.clone());
        })))
        .await;

    let response = run_turn(&agent, "session", "do the thing").await.unwrap();
    assert_eq!(response.content, "recovered answer");
    assert!(
        events
            .lock()
            .unwrap()
            .contains(&"oxloop.stream.decode.retry".to_string()),
        "the recovery must be a durable event"
    );
}

#[tokio::test]
async fn stream_decode_failure_surfaces_after_the_recovery_budget() {
    // A decode failure on the re-send too is not transient — the run fails
    // loudly with the provider error instead of looping.
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());
    let llm = Arc::new(ScriptedProvider::new(Vec::new()).with_errors(vec![
        Error::Llm("Stream read failed: error decoding response body".to_string()),
        Error::Llm("Stream read failed: error decoding response body".to_string()),
    ]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();

    let err = agent
        .process_message("session".to_string(), "do the thing", "cli", None, None)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("Stream read failed"),
        "expected the provider error to surface, got: {err}"
    );
}

#[tokio::test]
async fn terminal_reasoning_replay_failure_self_heals_and_hints_the_operator() {
    // G6: the biggest terminal bucket (11 of 29 real failures) is the
    // HTTP 400 class where the provider refuses replayed reasoning — a
    // deterministic request-shape error every blind resend reproduces. The
    // terminal site must pin the session's reasoning_replay_window to 0 so
    // the resend actually clears, and write the lever into the thread.
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());

    let llm = Arc::new(
        ScriptedProvider::new(Vec::new()).with_errors(vec![Error::Llm(
            "HTTP error: 400 Bad Request: {\"error\":{\"message\":\"Input contains \
             reasoning_content, which is not supported on input messages\"}}"
                .to_string(),
        )]),
    );

    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();

    let events = Arc::new(StdMutex::new(Vec::new()));
    let captured = Arc::clone(&events);
    agent
        .set_oxloop_event_sink(Some(Arc::new(move |_snapshot, event, _seq| {
            captured.lock().unwrap().push(event.name.clone());
        })))
        .await;

    let err = agent
        .process_message("session".to_string(), "do the thing", "cli", None, None)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("HTTP error: 400"),
        "expected the provider error to surface, got: {err}"
    );

    // The self-heal landed: replay is off for this session's next send.
    let meta = agent
        .memory
        .get_session_metadata(&"session".to_string())
        .await
        .expect("session row exists");
    assert_eq!(
        shared::types::reasoning_replay_window_override(&meta),
        Some(0),
        "the replay-window override must be pinned to 0"
    );

    // The operator hint is transcript-visible.
    let history = agent
        .memory
        .get_history(&"session".to_string())
        .await
        .to_vec();
    assert!(
        history
            .iter()
            .any(|m| m.role == shared::types::MessageRole::System
                && m.content.contains("reasoning_replay_window = 0")),
        "the reasoning-replay hint must be in the thread"
    );

    // The run ledger recorded the failure class.
    let events = events.lock().unwrap().clone();
    assert!(
        events
            .iter()
            .any(|name| name == "oxloop.provider_unhealthy"),
        "expected a provider_unhealthy event, got: {events:?}"
    );
}

#[tokio::test]
async fn terminal_reasoning_demand_failure_hints_without_inverting_the_lever() {
    // The inverse 400: the endpoint demands reasoning back. The reasoning
    // self-heal (`reasoning_replay_window = 0`) is the one lever that must NOT
    // be applied here — a stripped replay makes the demand unsatisfiable on
    // every later send, which is how one 400 became a permanently dead thread.
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());

    let llm = Arc::new(
        ScriptedProvider::new(Vec::new()).with_errors(vec![Error::Llm(
            "HTTP error: 400 Bad Request: {\"error\":{\"type\":\"invalid_request_error\", \
             \"message\":\"Upstream request failed: [missing_required_parameter] Missing \
             required parameter: 'messages[6].reasoning_content'. This model needs the \
             reasoning of every earlier assistant message: send back the \
             'reasoning_content' returned with that message.\"}}"
                .to_string(),
        )]),
    );

    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();

    let events = Arc::new(StdMutex::new(Vec::new()));
    let captured = Arc::clone(&events);
    agent
        .set_oxloop_event_sink(Some(Arc::new(move |_snapshot, event, _seq| {
            captured.lock().unwrap().push(event.name.clone());
        })))
        .await;

    let err = agent
        .process_message("session".to_string(), "do the thing", "cli", None, None)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("HTTP error: 400"),
        "expected the provider error to surface, got: {err}"
    );

    // No session state may be written: window 0 is the inverse lever.
    let meta = agent
        .memory
        .get_session_metadata(&"session".to_string())
        .await
        .expect("session row exists");
    assert_eq!(
        shared::types::reasoning_replay_window_override(&meta),
        None,
        "the demand class must never pin reasoning_replay_window"
    );

    let history = agent
        .memory
        .get_history(&"session".to_string())
        .await
        .to_vec();
    assert!(
        history
            .iter()
            .any(|m| m.role == shared::types::MessageRole::System
                && m.content.contains("demands `reasoning_content`")),
        "the demand hint must be in the thread"
    );
    assert!(
        !history
            .iter()
            .any(|m| m.content.contains("reasoning_replay_window = 0")),
        "the refusal self-heal must not be reported for the demand"
    );

    let events = events.lock().unwrap().clone();
    assert!(
        events
            .iter()
            .any(|name| name == "oxloop.provider_unhealthy"),
        "expected a provider_unhealthy event, got: {events:?}"
    );
}

#[tokio::test]
async fn terminal_auth_failure_hints_without_touching_session_state() {
    // The 401 class has an operator lever (fix the key / switch profile) but
    // nothing the runtime can safely apply — the hint must land in the
    // thread without writing any session override.
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());

    let llm = Arc::new(
        ScriptedProvider::new(Vec::new()).with_errors(vec![Error::Llm(
            "HTTP error: 401 Unauthorized: invalid api key".to_string(),
        )]),
    );

    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();

    let err = agent
        .process_message("session".to_string(), "do the thing", "cli", None, None)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("HTTP error: 401"), "got: {err}");

    let history = agent
        .memory
        .get_history(&"session".to_string())
        .await
        .to_vec();
    assert!(
        history
            .iter()
            .any(|m| m.content.contains("credentials were rejected")),
        "the auth hint must be in the thread"
    );
    let meta = agent
        .memory
        .get_session_metadata(&"session".to_string())
        .await
        .expect("session row exists");
    assert_eq!(
        shared::types::reasoning_replay_window_override(&meta),
        None,
        "no override may be written for a non-replay class"
    );
}

#[tokio::test]
async fn leverless_terminal_failure_writes_no_hint() {
    // Degenerate failures (empty responses, guard aborts) have their own
    // terminal messaging; the triage must stay silent for them.
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());

    let llm = Arc::new(
        ScriptedProvider::new(Vec::new())
            .with_errors(vec![Error::Llm("provider exploded weirdly".to_string())]),
    );

    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();

    let _ = agent
        .process_message("session".to_string(), "do the thing", "cli", None, None)
        .await;

    let history = agent
        .memory
        .get_history(&"session".to_string())
        .await
        .to_vec();
    assert!(
        !history
            .iter()
            .any(|m| m.content.contains("Provider unhealthy")),
        "no hint for a class without a lever"
    );
}

#[tokio::test]
async fn model_unavailable_hint_names_a_pin_blocking_the_autonomous_roster() {
    // The unattended-loop failure shape: an autonomous session with a roster,
    // running on an explicit pick, 404s mid-run on a capability filter. The
    // hint must name the halt, the capability mismatch, and the failover
    // truth — the pin outranked the roster — instead of a bare "resend".
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());

    let llm = Arc::new(
        ScriptedProvider::new(Vec::new()).with_errors(vec![Error::Llm(
            "LLM error: HTTP error: 404 Not Found: {\"error\":{\"message\":\"No endpoints found \
         that support image input\",\"metadata\":{\"routing_funnel\":[], \
         \"failed_routing_step\":\"Filter by Image Support\"}}}"
                .to_string(),
        )]),
    );

    let memory = persistent_store(dir.path()).await;
    memory.ensure_session(&"session".to_string()).await;
    memory
        .update_session_metadata(&"session".to_string(), |meta| {
            shared::types::apply_autonomous(meta, true);
            shared::types::apply_session_roster(
                meta,
                Some(&["longcat_big".to_string(), "ling_big".to_string()]),
            );
        })
        .await
        .expect("session row exists");

    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();

    let route = AgentRouteContext {
        thread_id: "session".to_string(),
        route_mode: "manual".to_string(),
        requested_agent: Some("ling_big".to_string()),
        selected_agent: "ling_big".to_string(),
    };
    let _ = agent
        .process_message_with_route_context(
            "session".to_string(),
            "verify the screenshot",
            "cli",
            None,
            Some(route),
            None,
        )
        .await;

    let history = agent
        .memory
        .get_history(&"session".to_string())
        .await
        .to_vec();
    let hint = history
        .iter()
        .map(|message| message.content.as_str())
        .find(|content| content.contains("Run halted"))
        .expect("the halt hint must be in the thread");
    assert!(hint.contains("fails identically"), "{hint}");
    assert!(
        hint.contains("never consults the roster (longcat_big, ling_big)"),
        "{hint}"
    );
}

#[tokio::test]
async fn runner_breaks_repeated_identical_tool_failures() {
    // A model that retries a failing tool call verbatim — the
    // max_iterations failure mode observed in swarm children
    // (session db41664d: repeated workspace_patch "update text not
    // found") — must get a corrective nudge on the second identical
    // failure rather than burning the iteration budget silently.
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());
    // A file the patch will target; its contents won't match old_text.
    std::fs::write(dir.path().join("target.txt"), "the real contents\n").unwrap();

    // A workspace_patch update whose old_text is absent → fails at runtime
    // with "Update text was not found". Emitted twice (identical), then a
    // final text response so the run completes.
    let failing_call = || ChatResponse {
        content: String::new(),
        reasoning_content: None,
        tool_calls: Some(vec![tool_call(
            "call-fail",
            "workspace_patch",
            json!({
                "operations": [{"op": "update", "path": "target.txt",
                                "old_text": "absent", "new_text": "x"}]
            }),
        )]),
        finish_reason: Some("tool_calls".to_string()),
        usage: TokenUsage::default(),
    };
    let llm = Arc::new(ScriptedProvider::new(vec![
        failing_call(),
        failing_call(),
        text_response("Stopped retrying after the nudge."),
    ]));

    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();

    let response = run_turn(&agent, "session", "edit target.txt")
        .await
        .unwrap();

    // The run recovered (didn't hit max_iterations) and produced the
    // scripted final answer.
    assert_eq!(response.content, "Stopped retrying after the nudge.");

    // The corrective nudge must have been injected into the message
    // history the model saw — visible in the scripted provider's record of
    // the messages sent on the third (final) turn.
    let messages = llm.messages().await;
    let nudged = messages.iter().flatten().any(|m| {
        m.role == "system"
            && m.content
                .text_content()
                .contains("same underlying failure class")
    });
    assert!(
        nudged,
        "expected a repeated-tool-failure nudge in the message history"
    );
}

#[tokio::test]
async fn max_iterations_gets_one_tool_free_reconciliation_turn() {
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.loop_config.max_turns = 1;

    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response(
            "I inspected the workspace.",
            vec![tool_call("list-1", "read", json!({"operation": "list"}))],
        ),
        text_response("The workspace inspection completed; no changes were made."),
    ]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();

    let response = run_turn(&agent, "session", "inspect the workspace")
        .await
        .unwrap();

    assert_eq!(
        response.content,
        "The workspace inspection completed; no changes were made."
    );
    let tools = llm.tools().await;
    assert_eq!(
        tools.len(),
        2,
        "the reconciliation call must reach the provider"
    );
    assert!(
        tools.last().is_some_and(Vec::is_empty),
        "reconciliation must expose no tools"
    );
    let messages = llm.messages().await;
    assert!(
        messages
            .last()
            .is_some_and(|turn| turn.iter().any(|message| {
                message.role == "system"
                    && message
                        .content
                        .text_content()
                        .contains("iteration budget has been reached")
            })),
        "reconciliation prompt must be visible to the provider"
    );
}

#[tokio::test]
async fn test_process_message_injects_session_brief() {
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());

    let llm = Arc::new(ScriptedProvider::new(vec![text_response_with_usage(
        "Use the brief",
        1,
        1,
        2,
    )]));

    let memory = persistent_store(dir.path()).await;
    {
        let memory = memory.as_ref();
        memory
            .update_work_state(&"session".to_string(), |work| {
                work.goal = Some("Stabilize the payment pipeline".to_string());
                work.guidance.push(SessionGuidance::new(
                    "Incident triage",
                    "Check recent changes and logs before editing code.",
                    vec!["ops".to_string()],
                ));
                work.checklist.push(ChecklistItem::pending(
                    "Inspect payment logs",
                    Some("Find the first timeout"),
                ));
            })
            .await
            .unwrap();
        // The operator-pinned objective is the stable half of the session
        // brief; the work-state content above is the volatile half.
        memory
            .update_session_metadata(&"session".to_string(), |meta| {
                apply_objective(meta, Some("Ship the payments fix"));
                shared::types::set_objective_locked(meta, true);
            })
            .await
            .unwrap();
    }

    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();

    let response = run_turn(&agent, "session", "Investigate the payment timeout")
        .await
        .unwrap();

    assert_eq!(response.content, "Use the brief");
    let seen_messages = llm.messages().await;
    let first_request = seen_messages.first().unwrap();
    let system_texts = first_request
        .iter()
        .filter(|message| message.role == "system")
        .map(|message| message.content.text_content())
        .collect::<Vec<_>>();

    // Stable half: the pinned objective rides pre-history under the
    // "Session Brief" header.
    assert!(system_texts
        .iter()
        .any(|text| text.contains("Session Brief")));
    assert!(system_texts
        .iter()
        .any(|text| text.contains("Objective: Ship the payments fix")));
    // Volatile half: work state rides the post-history "Session State"
    // tail — mutating content must not churn the cached history prefix.
    assert!(system_texts
        .iter()
        .any(|text| text.contains("Session State")));
    assert!(system_texts
        .iter()
        .any(|text| text.contains("Stabilize the payment pipeline")));
    assert!(system_texts
        .iter()
        .any(|text| text.contains("Incident triage")));
    // The stable brief carries ONLY the objective — a todo or goal update
    // between iterations must leave it byte-identical.
    let stable = system_texts
        .iter()
        .find(|text| text.contains("Session Brief"))
        .unwrap();
    assert!(
        !stable.contains("Stabilize the payment pipeline"),
        "{stable}"
    );
    assert!(!stable.contains("Todos"), "{stable}");
}

#[tokio::test]
async fn build_context_honors_pinned_compaction_cursor() {
    // A pinned manual compaction (set by POST /sessions/:id/compact) must
    // make the next run's build_context serve the windowed+summarized
    // context instead of the full history. We observe this via
    // inspect_context: with the cursor pinned, the recent-history token
    // estimate drops to just the protected window (not the whole thread).
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    // Small window so the compaction is observable: keep 2, summarize the
    // rest. The default protect_last_n=20 would window everything anyway.
    config.agent.loop_config.protect_last_n = 2;
    config.agent.max_history_window = 50;

    let llm = Arc::new(ScriptedProvider::new(vec![]));
    let memory = persistent_store(dir.path()).await;
    // Seed a long history so there's something to compact.
    {
        let mem = memory.as_ref();
        mem.create_session("s".to_string(), memory::SessionMetadata::new())
            .await
            .unwrap();
        for i in 0..20 {
            mem.append_message(
                &"s".to_string(),
                Message::user(format!(
                    "turn number {i} with some padding text to add tokens"
                )),
            )
            .await;
            mem.append_message(
                &"s".to_string(),
                Message::assistant(format!("reply {i} with enough text to be non-trivial")),
            )
            .await;
        }
    }
    let agent = Agent::new(Arc::new(config.clone()), llm.clone(), memory.clone())
        .await
        .unwrap();

    // Baseline: no compaction → inspect_context sees the full 40-message
    // history (bounded only by max_history_window=50, so all of it).
    let before = agent
        .inspect_context(&"s".to_string(), "next message")
        .await
        .unwrap();
    assert_eq!(
        before.history_messages_included, 40,
        "baseline includes the full history"
    );

    // Pin a compaction cursor: window=2, summarized_up_to=40 (current count).
    {
        let mem = memory.as_ref();
        mem.update_session_metadata(&"s".to_string(), |meta| {
            meta.metadata.insert(
                SESSION_COMPACTION_KEY.to_string(),
                serde_json::to_value(&CompactionCursor {
                    window: 2,
                    summarized_up_to: 40,
                    summary: "Earlier conversation summary: 38 prior turns".to_string(),
                    compacted_at: chrono::Utc::now().to_rfc3339(),
                })
                .unwrap(),
            );
        })
        .await
        .unwrap();
    }

    // With the cursor pinned, inspect_context sees only the 2-message
    // window — the compaction took effect.
    let after = agent
        .inspect_context(&"s".to_string(), "next message")
        .await
        .unwrap();
    assert_eq!(
        after.history_messages_included, 2,
        "pinned compaction must window history to the cursor's window"
    );
}

#[tokio::test]
async fn usage_report_names_the_retained_window_slice() {
    // The post-compaction floor needs a per-report line for the history a
    // compact preserves (the last `protect_last_n` messages): static
    // surfaces + retained window + the user turn is the lower bound the
    // Context window quotes. The slice is a sub-component of recent_history
    // — it must never exceed it — and tracks protect_last_n.
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.loop_config.protect_last_n = 3;

    let llm = Arc::new(ScriptedProvider::new(vec![]));
    let memory = persistent_store(dir.path()).await;
    {
        let mem = memory.as_ref();
        mem.create_session("s".to_string(), memory::SessionMetadata::new())
            .await
            .unwrap();
        for i in 0..12 {
            mem.append_message(
                &"s".to_string(),
                Message::user(format!("seed {i} padding padding padding")),
            )
            .await;
            mem.append_message(
                &"s".to_string(),
                Message::assistant(format!("reply {i} padding padding padding")),
            )
            .await;
        }
    }
    let agent = Agent::new(Arc::new(config.clone()), llm.clone(), memory.clone())
        .await
        .unwrap();

    let report = agent
        .inspect_context(&"s".to_string(), "next message")
        .await
        .unwrap();
    assert_eq!(
        report.retained_window.message_count, 3,
        "the retained window tracks protect_last_n compiled messages"
    );
    assert!(
        report.retained_window.estimated_tokens > 0,
        "the retained window is a real slice of the served history"
    );
    assert!(
        report.retained_window.estimated_tokens <= report.recent_history.estimated_tokens,
        "the retained window is a sub-component of recent_history"
    );
}

#[tokio::test]
async fn context_pressure_compressed_flag_is_per_run_not_session_lifetime() {
    // Regression for the desktop's "Compressed history to fit the context
    // window." toast: it fired at the start of EVERY run on a session that
    // had ever compacted, because the flag rode the session-lifetime
    // `compressed_history_ratio`. The flag must mean "a compaction landed
    // during THIS run" — run 1 compacts (flag set), run 2 serves the
    // checkpoint fast-path (flag clear).
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    // A large window so run 1's seed history crosses the budget
    // (10.3k > 10k) while the compacted result (20 retained +
    // digest + system/tool overhead ≈ 7.9k) fits back under it —
    // run 2 then serves the checkpoint fast-path without
    // re-compacting. The preview strategy keeps the compaction
    // summarizer-free (no extra provider call).
    config.agent.loop_config.context_window_tokens = 20_000;
    config.agent.loop_config.compaction_strategy = config::CompactionStrategy::Preview;
    // ~250 tokens per message × 41 messages ≈ 10.3k tokens — over the
    // 10k budget (20k window × 0.5 threshold), so run 1's build_context
    // cuts. The compacted result (20 retained + digest + system/tool
    // overhead ≈ 7.9k) fits back under the budget, so run 2 serves the
    // checkpoint fast-path without re-compacting. The preview strategy
    // keeps the compaction summarizer-free (no extra provider call).
    // Run 1 burns two responses — at 119% of budget the completion
    // gate holds the turn for the wind-down nudges (warn tier, then
    // stop-now). Run 2's first response calls a tool, forcing a second
    // iteration so the iteration-boundary pressure frame fires too:
    // both emission paths must read the per-run flag.
    let llm = Arc::new(ScriptedProvider::new(vec![
        text_response("ok"),
        text_response("ok"),
        tool_response(
            "reading",
            vec![tool_call(
                "c1",
                "read",
                serde_json::json!({
                    "path": dir.path().join("seed.txt").to_string_lossy().into_owned()
                }),
            )],
        ),
        text_response("ok"),
    ]));
    let memory = persistent_store(dir.path()).await;
    {
        let mem = memory.as_ref();
        mem.create_session("s".to_string(), memory::SessionMetadata::new())
            .await
            .unwrap();
        // ~55 tokens per message × 41 messages ≈ 2.2k tokens — over the
        // 2.0k budget (4k window × 0.5 threshold) and over the 40-message
        // count cap, so run 1's build_context cuts.
        for i in 0..41 {
            mem.append_message(
                &"s".to_string(),
                Message::user(format!("seed turn {i} {}", "x".repeat(1000))),
            )
            .await;
        }
    }
    let agent = Agent::new(Arc::new(config), llm.clone(), memory.clone())
        .await
        .unwrap();

    // Run 1 — compacts: at least one pressure frame carries the flag.
    let events1: Arc<Mutex<Vec<shared::activity::AgentActivityEvent>>> =
        Arc::new(Mutex::new(Vec::new()));
    let events1_clone = Arc::clone(&events1);
    let sink1: crate::ActivitySink = Arc::new(move |event| {
        events1_clone.try_lock().unwrap().push(event);
    });
    let emitter1 = ActivityEmitter::new(
        sink1,
        ActivityContext {
            session_id: Arc::from("s"),
            run_id: Arc::from("run-1"),
            parent_session_id: None,
            swarm: None,
        },
    );
    agent
        .process_message_returning_trajectory_with_emitter(
            "s".to_string(),
            "continue the work",
            &[],
            "cli",
            None,
            None,
            emitter1,
            None,
        )
        .await
        .unwrap();
    let frames1 = {
        let events = events1.lock().await;
        events
            .iter()
            .filter_map(|e| match &e.activity {
                AgentActivity::ContextPressure { compressed, .. } => Some(*compressed),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert!(
        frames1.iter().any(|compressed| *compressed),
        "run 1 compacted — its pressure frames must say so: {frames1:?}"
    );

    // Run 2 — serves the checkpoint fast-path: no compaction, no flag.
    let events2: Arc<Mutex<Vec<shared::activity::AgentActivityEvent>>> =
        Arc::new(Mutex::new(Vec::new()));
    let events2_clone = Arc::clone(&events2);
    let sink2: crate::ActivitySink = Arc::new(move |event| {
        events2_clone.try_lock().unwrap().push(event);
    });
    let emitter2 = ActivityEmitter::new(
        sink2,
        ActivityContext {
            session_id: Arc::from("s"),
            run_id: Arc::from("run-2"),
            parent_session_id: None,
            swarm: None,
        },
    );
    agent
        .process_message_returning_trajectory_with_emitter(
            "s".to_string(),
            "and again",
            &[],
            "cli",
            None,
            None,
            emitter2,
            None,
        )
        .await
        .unwrap();
    let frames2 = {
        let events = events2.lock().await;
        events
            .iter()
            .filter_map(|e| match &e.activity {
                AgentActivity::ContextPressure { compressed, .. } => Some(*compressed),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert!(
        frames2.iter().all(|compressed| !compressed),
        "run 2 did not compact — the session-lifetime flag must not leak: {frames2:?}"
    );
}

#[tokio::test]
async fn build_context_reuses_checkpoint_and_appends_only_new_messages() {
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.max_history_window = 4;
    let memory = persistent_store(dir.path()).await;
    {
        let mem = memory.as_ref();
        mem.create_session("s".to_string(), memory::SessionMetadata::new())
            .await
            .unwrap();
        for i in 0..6 {
            mem.append_message(&"s".to_string(), Message::user(format!("old turn {i}")))
                .await;
        }
        let retained_tail = mem.get_history_window(&"s".to_string(), 2).await;
        mem.record_context_checkpoint(ContextCheckpoint {
            checkpoint_id: "checkpoint-1".to_string(),
            session_id: "s".to_string(),
            source_message_count: 6,
            summary: "Earlier work established the authentication boundary.".to_string(),
            retained_tail,
            details: shared::types::ContextCheckpointDetails {
                files: vec!["src/auth.rs".to_string()],
                read_files: vec!["src/auth.rs".to_string()],
                modified_files: vec!["src/auth.rs".to_string()],
                ..Default::default()
            },
            tokens_before: 12,
            model_context_window: shared::compaction::DEFAULT_CONTEXT_WINDOW_TOKENS,
            created_at: Utc::now(),
        })
        .await
        .unwrap();
        mem.append_message(&"s".to_string(), Message::user("new turn"))
            .await;
    }

    let agent = Agent::new(
        Arc::new(config),
        Arc::new(ScriptedProvider::new(vec![])),
        memory.clone(),
    )
    .await
    .unwrap();
    let report = agent
        .inspect_context(&"s".to_string(), "continue")
        .await
        .unwrap();

    assert_eq!(report.history_messages_total, 7);
    assert_eq!(
        report.history_messages_included, 3,
        "checkpoint tail plus one appended message should be projected"
    );
    assert!(report.history_summary.serialized_chars > 0);
    assert_eq!(report.checkpoint_id.as_deref(), Some("checkpoint-1"));
    assert_eq!(
        report.checkpoint_files_read,
        vec!["src/auth.rs".to_string()]
    );
    assert_eq!(
        report.checkpoint_files_modified,
        vec!["src/auth.rs".to_string()]
    );
    let latest = memory
        .latest_context_checkpoint(&"s".to_string())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(latest.checkpoint_id, "checkpoint-1");
    assert_eq!(
        latest.details.modified_files,
        vec!["src/auth.rs".to_string()]
    );
}

/// Efficiency-loop the raw message-count cap must not compact a
/// transcript that fits the resolved window's budget. On a 1M-token model the
/// old `count > max_history_window` trigger rewrote the summary + retained
/// tail every few turns — re-keying the provider's entire cached prefix and
/// re-billing the whole history at full miss price while the transcript was
/// nowhere near the budget. With the budget-aware gate, history grows
/// append-only (cache-warm): the full transcript is served, and nothing is
/// written to the summary/checkpoint stores.
#[tokio::test]
async fn history_window_cap_stays_quiet_when_budget_has_room() {
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.max_history_window = 40;
    config.agent.loop_config.context_window_tokens = 1_000_000;
    let memory = persistent_store(dir.path()).await;
    {
        let mem = memory.as_ref();
        mem.create_session("s".to_string(), memory::SessionMetadata::new())
            .await
            .unwrap();
        for i in 0..80 {
            mem.append_message(&"s".to_string(), Message::user(format!("turn {i}")))
                .await;
        }
    }
    let agent = Agent::new(
        Arc::new(config),
        Arc::new(ScriptedProvider::new(vec![])),
        memory.clone(),
    )
    .await
    .unwrap();

    let report = agent
        .inspect_context(&"s".to_string(), "continue")
        .await
        .unwrap();
    assert_eq!(
        report.history_messages_included, 80,
        "a 1M-window session with 80 tiny messages must serve the full transcript, not the 40-message cap"
    );
    assert_eq!(report.history_messages_total, 80);
    assert_eq!(
        report.history_messages_included,
        report.history_messages_total
    );
    assert!(
        memory
            .get_agent_compressed_summaries(&"s".to_string(), 10)
            .await
            .is_empty(),
        "no compaction audit row may be written by a quiet trigger"
    );
    assert!(memory
        .latest_context_checkpoint(&"s".to_string())
        .await
        .unwrap()
        .is_none());
}

/// The count cap must still fire when it is PROTECTIVE: under
/// `body_after_prefix` scope a session can sit below the marginal budget while
/// the full window genuinely cannot hold the transcript's average message
/// size — the small-context job the cap exists for.
#[tokio::test]
async fn history_window_cap_fires_when_window_cannot_hold_the_budget() {
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.max_history_window = 4;
    config.agent.loop_config.context_window_tokens = 800; // budget 400 @ 0.5
    config.agent.loop_config.token_limit_scope =
        config::schema::AutoCompactTokenLimitScope::BodyAfterPrefix;
    let memory = persistent_store(dir.path()).await;
    {
        let mem = memory.as_ref();
        mem.create_session("s".to_string(), memory::SessionMetadata::new())
            .await
            .unwrap();
        for i in 0..6 {
            mem.append_message(
                &"s".to_string(),
                Message::user(format!(
                    "turn {i} {} {}",
                    "x".repeat(600),
                    "padding ".repeat(60),
                )),
            )
            .await;
        }
    }
    let agent = Agent::new(
        Arc::new(config),
        Arc::new(ScriptedProvider::new(vec![])),
        memory.clone(),
    )
    .await
    .unwrap();
    // A large cached prefix keeps the MARGINAL body under the budget, so the
    // pressure trigger stays quiet; only the protective count gate may fire.
    agent
        .cached_prefix_tokens
        .write()
        .await
        .insert("s".to_string(), usize::MAX / 2);

    let report = agent
        .inspect_context(&"s".to_string(), "continue")
        .await
        .unwrap();
    assert!(
        report.history_messages_included < report.history_messages_total,
        "the count cap must still shed when the window cannot hold the budget ({} of {} kept)",
        report.history_messages_included,
        report.history_messages_total
    );
    let summaries = memory
        .get_agent_compressed_summaries(&"s".to_string(), 10)
        .await;
    assert!(
        summaries
            .iter()
            .any(|row| row.reason == memory::CompactionReason::HistoryWindow),
        "a count-triggered compaction must classify as history_window"
    );
}

#[tokio::test]
async fn build_context_ignores_stale_compaction_cursor() {
    // If the history grew past the cursor's summarized_up_to (the user
    // added turns after compacting), the cursor is stale and build_context
    // must fall through to live recomputation — never serve a stale window.
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.loop_config.protect_last_n = 2;
    config.agent.max_history_window = 50;

    let llm = Arc::new(ScriptedProvider::new(vec![]));
    let memory = persistent_store(dir.path()).await;
    {
        let mem = memory.as_ref();
        mem.create_session("s".to_string(), memory::SessionMetadata::new())
            .await
            .unwrap();
        // Pin a cursor claiming summarized_up_to=4, but the history is 10.
        mem.update_session_metadata(&"s".to_string(), |meta| {
            meta.metadata.insert(
                SESSION_COMPACTION_KEY.to_string(),
                serde_json::to_value(&CompactionCursor {
                    window: 2,
                    summarized_up_to: 4, // stale — history grew past this
                    summary: "stale".to_string(),
                    compacted_at: chrono::Utc::now().to_rfc3339(),
                })
                .unwrap(),
            );
        })
        .await
        .unwrap();
        for i in 0..10 {
            mem.append_message(&"s".to_string(), Message::user(format!("msg {i}")))
                .await;
        }
    }
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();

    let report = agent
        .inspect_context(&"s".to_string(), "next")
        .await
        .unwrap();
    // Stale cursor ignored → full 10-message history served (not the
    // cursor's window of 2).
    assert_eq!(
        report.history_messages_included, 10,
        "stale cursor must fall through to live recomputation"
    );
}

#[tokio::test]
async fn build_context_llm_strategy_uses_model_summary() {
    // With compaction_strategy = Llm (the default), build_context's auto
    // path must call the provider for a semantic recap when it compresses,
    // and that summary must land in the assembled context. We observe via
    // inspect_context: the history_summary section is non-empty AND the
    // provider was called once (proving the LLM path was taken, not the
    // preview digest).
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    // Force compression: a tiny threshold (budget = 320 tokens) plus long
    // messages so the history clearly exceeds the budget, and a small
    // window so there's a sizable older prefix to summarize.
    config.agent.loop_config.compression_threshold = 0.01;
    config.agent.loop_config.protect_last_n = 2;
    config.agent.max_history_window = 50;
    // strategy defaults to Llm; assert it for clarity.
    assert_eq!(
        config.agent.loop_config.compaction_strategy,
        config::CompactionStrategy::Llm
    );

    // The provider returns one scripted summary; inspect_context triggers
    // exactly one build_context → one summarization call.
    let llm = Arc::new(ScriptedProvider::new(vec![ChatResponse {
        content: "SEMANTIC RECAP FROM MODEL: goals + decisions".to_string(),
        tool_calls: None,
        finish_reason: Some("stop".to_string()),
        usage: llm_providers::TokenUsage {
            prompt_tokens: 10,
            completion_tokens: 5,
            total_tokens: 15,
            reasoning_tokens: None,
            total_tokens_source: llm_providers::TokenCountSource::ProviderReported,
            cached_input_tokens: None,
            cache_write_tokens: None,
            cache_miss_tokens: None,
            raw_usage: None,
            provider_attempts: Some(1),
        },
        reasoning_content: None,
    }]));
    let memory = persistent_store(dir.path()).await;
    {
        let mem = memory.as_ref();
        mem.create_session("s".to_string(), memory::SessionMetadata::new())
            .await
            .unwrap();
        // Long messages: ~400 chars each × 6 = ~600 tokens, well over the
        // 320-token budget, so pressure_compressed is true.
        let pad = "x".repeat(400);
        for i in 0..6 {
            mem.append_message(&"s".to_string(), Message::user(format!("turn {i} {pad}")))
                .await;
        }
    }
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();

    let report = agent
        .inspect_context(&"s".to_string(), "next")
        .await
        .unwrap();
    // The summary section carries the model's text.
    assert!(
        report.history_summary.serialized_chars > 0,
        "expected a non-empty summary section under the Llm strategy"
    );
    // The provider saw exactly one chat call (the summarization). The
    // inspect_context path does not run the reasoning loop, so the only
    // call is the summary.
    let calls = llm.messages().await;
    assert_eq!(calls.len(), 1, "expected exactly one LLM summary call");
}

#[tokio::test]
async fn build_context_preview_strategy_skips_llm_call() {
    // With compaction_strategy = Preview, the auto path must NOT call the
    // provider — it uses the cheap lossy digest. We assert the provider is
    // never called and the summary matches the preview-digest format.
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.loop_config.compression_threshold = 0.01;
    config.agent.loop_config.protect_last_n = 2;
    config.agent.loop_config.compaction_strategy = config::CompactionStrategy::Preview;
    config.agent.max_history_window = 50;

    // A provider that would fail if called — proves the preview path
    // short-circuits before any LLM call.
    let llm = Arc::new(ScriptedProvider::new(vec![]).with_errors(vec![Error::Llm(
        "provider must not be called under Preview".to_string(),
    )]));
    let memory = persistent_store(dir.path()).await;
    {
        let mem = memory.as_ref();
        mem.create_session("s".to_string(), memory::SessionMetadata::new())
            .await
            .unwrap();
        let pad = "x".repeat(400);
        for i in 0..6 {
            mem.append_message(&"s".to_string(), Message::user(format!("turn {i} {pad}")))
                .await;
        }
    }
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();

    let report = agent
        .inspect_context(&"s".to_string(), "next")
        .await
        .unwrap();
    // Preview path taken → provider never called.
    assert!(
        llm.messages().await.is_empty(),
        "preview strategy must not call the provider"
    );
    // And a non-empty summary section (the preview digest of the older
    // prefix) was produced.
    assert!(
        report.history_summary.serialized_chars > 0,
        "preview strategy must still produce a summary digest"
    );
}

#[tokio::test]
async fn build_context_archive_strategy_writes_file_and_pointer() {
    // With compaction_strategy = Archive, the auto path must write the older
    // prefix verbatim into the session workspace and serve a pointer summary
    // — no provider call, and the checkpoint names the archive file.
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.loop_config.compression_threshold = 0.01;
    config.agent.loop_config.protect_last_n = 2;
    config.agent.loop_config.compaction_strategy = config::CompactionStrategy::Archive;
    config.agent.max_history_window = 50;

    let llm = Arc::new(ScriptedProvider::new(vec![]).with_errors(vec![Error::Llm(
        "provider must not be called under Archive".to_string(),
    )]));
    let memory = persistent_store(dir.path()).await;
    {
        let mem = memory.as_ref();
        mem.create_session("s".to_string(), memory::SessionMetadata::new())
            .await
            .unwrap();
        let pad = "x".repeat(400);
        for i in 0..6 {
            mem.append_message(&"s".to_string(), Message::user(format!("turn {i} {pad}")))
                .await;
        }
    }
    let agent = Agent::new(Arc::new(config), llm.clone(), memory.clone())
        .await
        .unwrap();

    let report = agent
        .inspect_context(&"s".to_string(), "next")
        .await
        .unwrap();
    assert!(
        llm.messages().await.is_empty(),
        "archive strategy must not call the provider"
    );
    assert!(
        report.history_summary.serialized_chars > 0,
        "archive strategy must serve the pointer + digest summary"
    );
    let checkpoint = memory
        .latest_context_checkpoint(&"s".to_string())
        .await
        .unwrap()
        .expect("a compaction must pin a checkpoint");
    assert!(
        checkpoint.summary.contains("Context archive:"),
        "the checkpoint summary must be the pointer text"
    );
    assert!(
        checkpoint
            .summary
            .contains(".oxagent/compaction/s/archive-"),
        "the pointer must name the workspace-relative archive path"
    );
    // The archive itself: one file, verbatim transcript inside.
    let archive_dir = dir.path().join(".oxagent").join("compaction").join("s");
    let mut entries: Vec<_> = std::fs::read_dir(&archive_dir)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    entries.sort();
    assert_eq!(entries.len(), 1, "one archive per distinct prefix");
    let body = std::fs::read_to_string(&entries[0]).unwrap();
    assert!(body.contains("# OxAgent context archive"));
    assert!(body.contains("turn 0"));
    assert!(body.contains("## Transcript"));
    // The self-ignoring .gitignore landed too.
    assert_eq!(
        std::fs::read_to_string(dir.path().join(".oxagent").join(".gitignore")).unwrap(),
        "*\n"
    );
}

#[tokio::test]
async fn build_context_archive_throttle_reuses_file_within_delta() {
    // Same contract as the LLM throttle: within compaction_resummary_delta
    // of growth, the second build serves the cached pointer and does NOT
    // rewrite the archive.
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.loop_config.compression_threshold = 0.01;
    config.agent.loop_config.protect_last_n = 2;
    config.agent.loop_config.compaction_resummary_delta = 5;
    config.agent.loop_config.compaction_strategy = config::CompactionStrategy::Archive;
    config.agent.max_history_window = 50;

    let llm = Arc::new(ScriptedProvider::new(vec![]));
    let memory = persistent_store(dir.path()).await;
    {
        let mem = memory.as_ref();
        mem.create_session("s".to_string(), memory::SessionMetadata::new())
            .await
            .unwrap();
        let pad = "x".repeat(400);
        for i in 0..6 {
            mem.append_message(&"s".to_string(), Message::user(format!("turn {i} {pad}")))
                .await;
        }
    }
    let agent = Agent::new(Arc::new(config), llm, memory.clone())
        .await
        .unwrap();

    agent
        .inspect_context(&"s".to_string(), "next")
        .await
        .unwrap();
    {
        let mem = memory.as_ref();
        mem.append_message(&"s".to_string(), Message::user("one more turn".to_string()))
            .await;
    }
    agent
        .inspect_context(&"s".to_string(), "again")
        .await
        .unwrap();

    let archive_dir = dir.path().join(".oxagent").join("compaction").join("s");
    let count = std::fs::read_dir(&archive_dir).unwrap().flatten().count();
    assert_eq!(count, 1, "growth within the delta must not rewrite");
}

#[tokio::test]
async fn build_context_archive_write_failure_degrades_to_digest() {
    let dir = tempdir().unwrap();
    let archive_parent = dir.path().join(".oxagent");
    std::fs::create_dir(&archive_parent).unwrap();
    // A file in place of the archive directory blocks the write even as root.
    std::fs::write(archive_parent.join("compaction"), "not a directory").unwrap();
    let mut config = test_config(dir.path());
    config.agent.loop_config.compression_threshold = 0.01;
    config.agent.loop_config.protect_last_n = 2;
    config.agent.loop_config.compaction_strategy = config::CompactionStrategy::Archive;
    config.agent.max_history_window = 50;

    let llm = Arc::new(ScriptedProvider::new(vec![]));
    let memory = persistent_store(dir.path()).await;
    {
        let mem = memory.as_ref();
        mem.create_session("s".to_string(), memory::SessionMetadata::new())
            .await
            .unwrap();
        let pad = "x".repeat(400);
        for i in 0..6 {
            mem.append_message(&"s".to_string(), Message::user(format!("turn {i} {pad}")))
                .await;
        }
    }
    let agent = Agent::new(Arc::new(config), llm, memory.clone())
        .await
        .unwrap();

    let report = agent
        .inspect_context(&"s".to_string(), "next")
        .await
        .unwrap();

    assert!(
        report.history_summary.serialized_chars > 0,
        "the digest fallback must still serve a summary"
    );
    let checkpoint = memory
        .latest_context_checkpoint(&"s".to_string())
        .await
        .unwrap()
        .expect("compaction still pins a checkpoint");
    assert!(
        !checkpoint.summary.contains("Context archive:"),
        "a failed write must not claim an archive exists"
    );
}

#[tokio::test]
async fn compaction_throttle_reuses_summary_within_delta() {
    // The auto-path throttle must reuse the cached summary until the older
    // prefix has grown by compaction_resummary_delta messages, then
    // re-summarize. We drive summarize_with_throttle indirectly by calling
    // build_context twice with a small history growth between calls and
    // count provider calls.
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.loop_config.compression_threshold = 0.01;
    config.agent.loop_config.protect_last_n = 2;
    config.agent.loop_config.compaction_resummary_delta = 5;
    config.agent.max_history_window = 50;

    // Provide several scripted summaries — the throttle should consume
    // far fewer than the number of build_context calls.
    let make_resp = |n: usize| ChatResponse {
        content: format!("summary version {n}"),
        tool_calls: None,
        finish_reason: Some("stop".to_string()),
        usage: llm_providers::TokenUsage::default(),
        reasoning_content: None,
    };
    let llm = Arc::new(ScriptedProvider::new((0..10).map(make_resp).collect()));
    let memory = persistent_store(dir.path()).await;
    {
        let mem = memory.as_ref();
        mem.create_session("s".to_string(), memory::SessionMetadata::new())
            .await
            .unwrap();
        let pad = "x".repeat(400);
        for i in 0..6 {
            mem.append_message(&"s".to_string(), Message::user(format!("turn {i} {pad}")))
                .await;
        }
    }
    let agent = Agent::new(Arc::new(config), llm.clone(), memory.clone())
        .await
        .unwrap();

    // First build_context: older prefix = 4 msgs → one summarization call.
    let _ = agent
        .inspect_context(&"s".to_string(), "next")
        .await
        .unwrap();
    let calls_after_first = llm.messages().await.len();
    assert_eq!(calls_after_first, 1, "first compaction must call the LLM");

    // Add 2 more messages (under delta=5) → throttle must reuse, no new call.
    {
        let mem = memory.as_ref();
        for i in 0..2 {
            mem.append_message(&"s".to_string(), Message::user(format!("more {i}")))
                .await;
        }
    }
    let _ = agent
        .inspect_context(&"s".to_string(), "next")
        .await
        .unwrap();
    let calls_after_small_growth = llm.messages().await.len();
    assert_eq!(
        calls_after_small_growth, 1,
        "throttle must reuse the cached summary within the delta"
    );

    // Add 5 more (growth now >= delta) → re-summarize, one new call.
    {
        let mem = memory.as_ref();
        for i in 0..5 {
            mem.append_message(&"s".to_string(), Message::user(format!("growth {i}")))
                .await;
        }
    }
    let _ = agent
        .inspect_context(&"s".to_string(), "next")
        .await
        .unwrap();
    let calls_after_large_growth = llm.messages().await.len();
    assert_eq!(
        calls_after_large_growth, 2,
        "throttle must re-summarize once the delta is exceeded"
    );
}

#[tokio::test]
async fn invalidate_compaction_cache_drops_cached_summary() {
    // A cached auto-compaction summary must be dropped when a session is
    // deleted/cleared, so a reused session id never inherits the prior
    // conversation's recap. Without invalidation, summarize_with_throttle's
    // growth check underflows against the stale older_count and serves the
    // deleted session's summary into a fresh one.
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.loop_config.compression_threshold = 0.01;
    config.agent.loop_config.protect_last_n = 2;
    config.agent.max_history_window = 50;

    let make_resp = |n: usize| ChatResponse {
        content: format!("summary version {n}"),
        tool_calls: None,
        finish_reason: Some("stop".to_string()),
        usage: llm_providers::TokenUsage::default(),
        reasoning_content: None,
    };
    let llm = Arc::new(ScriptedProvider::new((0..10).map(make_resp).collect()));
    let memory = persistent_store(dir.path()).await;
    {
        let mem = memory.as_ref();
        mem.create_session("s".to_string(), memory::SessionMetadata::new())
            .await
            .unwrap();
        let pad = "x".repeat(400);
        for i in 0..6 {
            mem.append_message(&"s".to_string(), Message::user(format!("turn {i} {pad}")))
                .await;
        }
    }
    let agent = Agent::new(Arc::new(config), llm.clone(), memory.clone())
        .await
        .unwrap();

    // First compaction populates the cache → one LLM call.
    let _ = agent
        .inspect_context(&"s".to_string(), "next")
        .await
        .unwrap();
    assert_eq!(
        llm.messages().await.len(),
        1,
        "first compaction calls the LLM"
    );

    // Delete and recreate the session, which also removes its durable
    // checkpoint via the sessions foreign-key cascade. This mirrors the
    // gateway's delete path: the durable projection and in-memory cache
    // must both be gone before the id can be reused.
    memory.clear_history(&"s".to_string()).await;
    agent.invalidate_compaction_cache(&"s".to_string()).await;
    memory
        .create_session("s".to_string(), memory::SessionMetadata::new())
        .await
        .unwrap();
    {
        let mem = memory.as_ref();
        let pad = "fresh ".repeat(80);
        for i in 0..6 {
            mem.append_message(
                &"s".to_string(),
                Message::user(format!("new turn {i} {pad}")),
            )
            .await;
        }
    }

    // The very next compaction must NOT reuse a cached summary — it calls
    // the LLM again. Without invalidation it could return the cached
    // summary from the deleted conversation.
    let _ = agent
        .inspect_context(&"s".to_string(), "next")
        .await
        .unwrap();
    assert_eq!(
        llm.messages().await.len(),
        2,
        "invalidation must force a fresh summarization call"
    );
}

#[tokio::test]
async fn build_context_respects_configured_context_window() {
    // The auto-compaction budget is context_window_tokens *
    // compression_threshold, not a hardcoded 32k. With a 200k window a
    // ~5k-token history must NOT compress under threshold 0.5 (budget =
    // 100k), whereas the default 32k window (budget = 16k) would.
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.loop_config.compression_threshold = 0.5;
    config.agent.loop_config.protect_last_n = 2;
    config.agent.loop_config.context_window_tokens = 200_000;
    config.agent.max_history_window = 50;
    config.agent.loop_config.compaction_strategy = config::CompactionStrategy::Preview;

    let llm = Arc::new(
        ScriptedProvider::new(vec![])
            .with_errors(vec![Error::Llm("provider must not be called".to_string())]),
    );
    let memory = persistent_store(dir.path()).await;
    {
        let mem = memory.as_ref();
        mem.create_session("s".to_string(), memory::SessionMetadata::new())
            .await
            .unwrap();
        // ~20k chars ≈ 5k tokens — well under a 100k budget, over a 16k one.
        let pad = "x".repeat(5000);
        for i in 0..4 {
            mem.append_message(&"s".to_string(), Message::user(format!("turn {i} {pad}")))
                .await;
        }
    }
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();

    let report = agent
        .inspect_context(&"s".to_string(), "next")
        .await
        .unwrap();
    // No compression: the 200k window means ~5k tokens is far under budget,
    // so all 4 messages are included verbatim and the summary is empty.
    assert_eq!(
        report.history_messages_included, 4,
        "large context window must not compress a small history"
    );
    assert_eq!(
        report.history_messages_summarized, 0,
        "no messages should be summarized when under budget"
    );
}

#[tokio::test]
async fn pressure_estimate_counts_the_wire_truncated_tool_view() {
    // A fat tool result must not force spurious compaction: the model only
    // ever sees max_tool_output_chars of it (head+tail, full text spooled),
    // so the pressure estimate counts the bounded wire view, not the raw
    // row (~12.5k tokens for a 50k-char result would blow any budget).
    // Budget 1000 tokens; a 50k-char tool result bounded to 2000 chars is
    // ~500 tokens — under budget with small turns.
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.loop_config.compression_threshold = 0.5;
    config.agent.loop_config.protect_last_n = 2;
    config.agent.loop_config.context_window_tokens = 2_400;
    config.agent.max_history_window = 50;
    config.agent.loop_config.compaction_strategy = config::CompactionStrategy::Preview;

    let llm = Arc::new(
        ScriptedProvider::new(vec![])
            .with_errors(vec![Error::Llm("provider must not be called".to_string())]),
    );
    let memory = persistent_store(dir.path()).await;
    {
        let mem = memory.as_ref();
        mem.create_session("s".to_string(), memory::SessionMetadata::new())
            .await
            .unwrap();
        for i in 0..4 {
            mem.append_message(&"s".to_string(), Message::user(format!("turn {i}")))
                .await;
        }
        let mut fat = Message::tool("x".repeat(50_000), "process_exec");
        fat.tool_call_id = Some("call-fat".to_string());
        mem.append_message(&"s".to_string(), fat).await;
    }
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();

    let report = agent
        .inspect_context(&"s".to_string(), "next")
        .await
        .unwrap();
    assert_eq!(
        report.history_messages_included, 5,
        "wire-bounded estimate must stay under the budget"
    );
    assert_eq!(
        report.history_messages_summarized, 0,
        "the fat tool result must not trigger spurious compaction"
    );
}

#[tokio::test]
async fn pressure_estimate_uses_the_raw_view_when_the_cap_is_above_it() {
    // Control: with a cap above the raw content the estimate returns to
    // counting everything, so the same 50k-char result (~12.5k tokens) is
    // far over the 1k budget and compaction fires (2 protected, 3 shed).
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.loop_config.compression_threshold = 0.5;
    config.agent.loop_config.protect_last_n = 2;
    config.agent.loop_config.context_window_tokens = 2_400;
    config.agent.max_history_window = 50;
    config.agent.max_tool_output_chars = 100_000;
    config.agent.loop_config.compaction_strategy = config::CompactionStrategy::Preview;

    let llm = Arc::new(
        ScriptedProvider::new(vec![])
            .with_errors(vec![Error::Llm("provider must not be called".to_string())]),
    );
    let memory = persistent_store(dir.path()).await;
    {
        let mem = memory.as_ref();
        mem.create_session("s".to_string(), memory::SessionMetadata::new())
            .await
            .unwrap();
        for i in 0..4 {
            mem.append_message(&"s".to_string(), Message::user(format!("turn {i}")))
                .await;
        }
        let mut fat = Message::tool("x".repeat(50_000), "process_exec");
        fat.tool_call_id = Some("call-fat".to_string());
        mem.append_message(&"s".to_string(), fat).await;
    }
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();

    let report = agent
        .inspect_context(&"s".to_string(), "next")
        .await
        .unwrap();
    assert_eq!(
        report.history_messages_summarized, 3,
        "raw-view estimate must still fire compaction for genuinely large context"
    );
}

#[tokio::test]
async fn test_process_message_injects_workspace_brief() {
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("Cargo.toml"), "[workspace]\n").unwrap();
    std::fs::write(
        dir.path().join("AGENTS.md"),
        "Prefer cargo for Rust workflows. Keep changes small and clear.",
    )
    .unwrap();
    // Initialize a real git repo so `git status` (called from
    // build_workspace_brief via git::repo_status) succeeds. The brief's
    // git line now reports branch + clean/dirty state, which requires a
    // real repo rather than a hand-written .git/HEAD.
    for args in [
        &["init", "-q"][..],
        &["config", "user.email", "t@t"][..],
        &["config", "user.name", "t"][..],
        &["config", "commit.gpgsign", "false"][..],
    ] {
        std::process::Command::new("git")
            .args(args.iter().copied())
            .current_dir(dir.path())
            .output()
            .unwrap();
    }
    // Rename the default branch to `main` so the assertion below holds
    // regardless of the user's git init.defaultBranch setting.
    std::process::Command::new("git")
        .args(["init", "-q", "--initial-branch=main"])
        .current_dir(dir.path())
        .output()
        .ok();
    std::process::Command::new("git")
        .args(["branch", "-M", "main"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    std::process::Command::new("git")
        .args(["add", "-A"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    std::process::Command::new("git")
        .args(["commit", "-q", "-m", "init"])
        .current_dir(dir.path())
        .output()
        .unwrap();

    let config = test_config(dir.path());

    let llm = Arc::new(ScriptedProvider::new(vec![text_response_with_usage(
        "Using workspace context",
        1,
        1,
        2,
    )]));
    let memory_dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(memory_dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();

    let response = run_turn(&agent, "session", "Improve this repo")
        .await
        .unwrap();

    assert_eq!(response.content, "Using workspace context");
    let seen_messages = llm.messages().await;
    let system_texts = seen_messages
        .first()
        .unwrap()
        .iter()
        .filter(|message| message.role == "system")
        .map(|message| message.content.text_content())
        .collect::<Vec<_>>();

    assert!(system_texts
        .iter()
        .any(|text| text.contains("Workspace Brief")));
    assert!(system_texts.iter().any(|text| text.contains("Cargo.toml")));
    // The git line now reports branch + clean/dirty state via git::repo_status.
    assert!(
        system_texts
            .iter()
            .any(|text| text.contains("branch main") && text.contains("clean")),
        "expected git line with 'branch main' and 'clean'; got: {system_texts:?}"
    );
    assert!(system_texts
        .iter()
        .any(|text| text.contains("Prefer cargo for Rust workflows")));

    let report = agent
        .inspect_context(&"session".to_string(), "Improve this repo")
        .await
        .unwrap();
    assert!(report.workspace_brief.estimated_tokens > 0);
}

#[tokio::test]
async fn workspace_prose_final_is_held_once_then_honored() {
    // The `required_for_workspace_tasks` contract is a hold, not a hard
    // failure: a workspace-action task answered in prose gets its prose put
    // back in front of the model with a one-time nudge, and the next reply is
    // honored — the wire `tool_choice` is always Auto and no answer is ever
    // Dropped (E2E F-E2E-5: a recap question mentioning "test" died
    // as an llm_error under the old enforcement).
    let workspace = tempdir().unwrap();
    let mut config = test_config(workspace.path());
    // The policy is opt-in: pin it so this fixture keeps exercising the hold
    // rather than riding the platform default (`auto`).
    config.agent.tool_use_policy = llm_providers::ToolUsePolicy::RequiredForWorkspaceTasks;
    // This fixture pins handholding-only gate machinery (A3): set the
    // posture so the test doesn't ride the interactive default.
    config.agent.loop_config.posture = config::Posture::Handholding;
    let llm = Arc::new(ScriptedProvider::new(vec![
        text_response("I will inspect the workspace next"),
        text_response("Nothing to do — the workspace is already set up."),
    ]));
    let memory_dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(memory_dir.path()).await;
    let session_id = "project-session".to_string();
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
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();
    let observed_events = Arc::new(StdMutex::new(Vec::new()));
    record_oxloop_events(&agent, &observed_events).await;

    let response = run_turn(&agent, &session_id, "Build a new project in this workspace")
        .await
        .unwrap();

    // The hold fired exactly once, then the next final answer was honored.
    let fired = observed_events
        .lock()
        .unwrap()
        .iter()
        .filter(|name| *name == "oxloop.tool_required.nudge")
        .count();
    assert_eq!(fired, 1, "expected exactly one tool-required hold");
    assert_eq!(
        response.content,
        "Nothing to do — the workspace is already set up."
    );
    let calls = llm.messages().await;
    assert_eq!(calls.len(), 2, "the hold must re-fetch exactly once");
    assert!(
        calls[0].iter().any(|message| message
            .content
            .text_content()
            .contains("Your first response must make concrete progress")),
        "the opted-in policy rides the tool-use contract line on the first request"
    );
}

#[tokio::test]
async fn workspace_prose_final_stands_under_the_default_policy() {
    // The platform default (`auto`) never forces an initial tool action: a
    // workspace-action task answered in prose completes on that first
    // response — no contract line on the wire, no hold, no second model call.
    let workspace = tempdir().unwrap();
    let mut config = test_config(workspace.path());
    // Handholding is the most intervening tier; the default must hold under
    // it too, or the policy rather than the posture is doing the work.
    config.agent.loop_config.posture = config::Posture::Handholding;
    assert_eq!(
        config.agent.tool_use_policy,
        llm_providers::ToolUsePolicy::Auto
    );
    let llm = Arc::new(ScriptedProvider::new(vec![text_response(
        "Nothing to do — the workspace is already set up.",
    )]));
    let memory_dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(memory_dir.path()).await;
    let session_id = "project-session-default-policy".to_string();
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
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();
    let observed_events = Arc::new(StdMutex::new(Vec::new()));
    record_oxloop_events(&agent, &observed_events).await;

    let response = run_turn(&agent, &session_id, "Build a new project in this workspace")
        .await
        .unwrap();

    assert_eq!(
        response.content,
        "Nothing to do — the workspace is already set up."
    );
    let fired = observed_events
        .lock()
        .unwrap()
        .iter()
        .filter(|name| *name == "oxloop.tool_required.nudge")
        .count();
    assert_eq!(
        fired, 0,
        "the default policy must not hold a prose-only answer"
    );
    let calls = llm.messages().await;
    assert_eq!(
        calls.len(),
        1,
        "the prose answer completes the run in one call"
    );
    assert!(
        !calls[0].iter().any(|message| message
            .content
            .text_content()
            .contains("Your first response must make concrete progress")),
        "the default policy keeps the tool-use contract line off the wire"
    );
}

#[tokio::test]
async fn plan_mode_gate_permits_shell_and_rejects_mutations() {
    // Plan mode: `process_exec` passes the execute
    // gate (the sandbox confines it to a read-only mount via
    // `ToolContext::plan_mode`), while file mutations are rejected with
    // the plan-mode message. The process_exec call here uses a command
    // that fails *allowlist validation* — proving the call got past the
    // plan gate because the error is the validator's, not the gate's.
    let workspace = tempdir().unwrap();
    std::fs::write(workspace.path().join("target.txt"), "content\n").unwrap();
    let config = test_config(workspace.path());

    let llm = Arc::new(ScriptedProvider::new(vec![]));
    let memory_dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(memory_dir.path()).await;
    let session_id = "plan-mode-gate-session".to_string();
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
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();

    let allowed: HashSet<String> = ["read", "workspace_patch", "process_exec"]
        .iter()
        .map(|name| name.to_string())
        .collect();
    let results = agent
        .execute_tool_calls_ordered(
            &session_id,
            "cli",
            None,
            vec![
                tool_call("read-1", "read", json!({"path": "target.txt"})),
                tool_call(
                    "shell-1",
                    "process_exec",
                    json!({"command": "definitely-not-a-command"}),
                ),
                tool_call(
                    "patch-1",
                    "workspace_patch",
                    json!({
                        "operations": [{"op": "create", "path": "early.txt",
                                        "content": "sneaky\n"}]
                    }),
                ),
            ],
            &allowed,
            &crate::activity::ActivityEmitter::none(),
            None,
            true, // plan_mode
        )
        .await
        .unwrap();
    assert_eq!(results.len(), 3);
    assert!(
        results[0].1.error.is_none(),
        "the read must execute normally: {:?}",
        results[0].1
    );
    let shell_error = results[1].1.error.as_deref().unwrap_or("");
    assert!(
        !shell_error.contains("Plan mode is active"),
        "process_exec must pass the plan-mode gate (sandbox enforcement, not a tool-list block): {}",
        shell_error
    );
    assert!(
        shell_error.contains("task command policy") || shell_error.contains("safe allowlist"),
        "the shell call should fail at command validation, proving it passed the gate: {}",
        shell_error
    );
    assert!(
        results[2]
            .1
            .error
            .as_deref()
            .is_some_and(|error| error.contains("Plan mode is active")),
        "the mutating call must be held with the plan-mode message: {:?}",
        results[2].1
    );
    assert!(
        !workspace.path().join("early.txt").exists(),
        "the mutating call must not execute while plan mode is active"
    );
}

#[tokio::test]
async fn duplicate_tool_calls_in_one_response_are_rejected_not_run() {
    // The fan-out defect, at the size it was observed: run `6d6780fb`
    // recorded 3,752 tool calls in iteration 19 carrying 21 distinct
    // signatures (`f585af16`: 648 calls, 8 signatures). An identical call is
    // not a retry — it cannot produce new information, and running it again
    // only appends another result row to a history six runs died assembling.
    // It is rejected in place: attempted-and-blocked in the transcript, never
    // silently dropped.
    let workspace = tempdir().unwrap();
    std::fs::write(workspace.path().join("first.txt"), "first\n").unwrap();
    std::fs::write(workspace.path().join("second.txt"), "second\n").unwrap();
    let config = test_config(workspace.path());
    let llm = Arc::new(ScriptedProvider::new(vec![]));
    let memory_dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(memory_dir.path()).await;
    let session_id = "duplicate-flood-session".to_string();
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
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();

    let allowed: HashSet<String> = ["read"].iter().map(|name| name.to_string()).collect();
    let mut calls: Vec<ToolCall> = (1..=24)
        .map(|n| tool_call(format!("dup-{n}"), "read", json!({"path": "first.txt"})))
        .collect();
    // A different path in the same response is a different call.
    calls.push(tool_call("distinct", "read", json!({"path": "second.txt"})));

    let results = agent
        .execute_tool_calls_ordered(
            &session_id,
            "cli",
            None,
            calls,
            &allowed,
            &crate::activity::ActivityEmitter::none(),
            None,
            false,
        )
        .await
        .unwrap();

    // Every issued call keeps its row: the assistant message persisted the full
    // `tool_calls` array, so a dropped row is a malformed request (400) at the
    // provider on the next turn.
    assert_eq!(results.len(), 25);

    // The first occurrence is the one that ran, and it really read the file.
    assert_eq!(results[0].0.id, "dup-1");
    assert!(results[0].1.error.is_none(), "{:?}", results[0].1);
    assert!(results[0].1.output.contains("first"));

    // Each identical re-issue was rejected in place, in order, with a
    // model-visible reason.
    for (offset, (call, result, _)) in results[1..24].iter().enumerate() {
        assert_eq!(call.id, format!("dup-{}", offset + 2));
        let error = result.error.as_deref().unwrap_or("");
        assert!(error.contains("not a retry"), "{}: {error}", call.id);
    }

    // Identity is name + arguments: the distinct call still executes.
    assert!(results[24].1.error.is_none(), "{:?}", results[24].1);
    assert!(results[24].1.output.contains("second"));
}

#[tokio::test]
async fn tool_calls_past_the_per_turn_ceiling_are_rejected_unrun() {
    // The dedupe rule cannot bound a *non-duplicating* flood, so the response
    // has a total ceiling too. It sits well above the widest legitimate
    // fan-out measured on this machine (35 distinct calls in one turn) and far
    // below the pathological class (648).
    let workspace = tempdir().unwrap();
    let config = test_config(workspace.path());
    let llm = Arc::new(ScriptedProvider::new(vec![]));
    let memory_dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(memory_dir.path()).await;
    let session_id = "fanout-ceiling-session".to_string();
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
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();

    // Distinct arguments per call, so no two share a signature: every
    // rejection past the boundary is the ceiling's, not the dedupe rule's.
    let total = crate::runner::MAX_TOOL_CALLS_PER_TURN + 8;
    let calls: Vec<ToolCall> = (0..total)
        .map(|n| {
            tool_call(
                format!("call-{n}"),
                "read",
                json!({"path": format!("missing-{n}.txt")}),
            )
        })
        .collect();
    let allowed: HashSet<String> = ["read"].iter().map(|name| name.to_string()).collect();

    let results = agent
        .execute_tool_calls_ordered(
            &session_id,
            "cli",
            None,
            calls,
            &allowed,
            &crate::activity::ActivityEmitter::none(),
            None,
            false,
        )
        .await
        .unwrap();

    assert_eq!(
        results.len(),
        total,
        "no call may vanish from the transcript"
    );
    let first_capped = results
        .iter()
        .position(|(_, result, _)| {
            result
                .error
                .as_deref()
                .unwrap_or("")
                .contains("fan-out ceiling")
        })
        .expect("a response past the ceiling must be capped");
    // The boundary is exact: the first `MAX_TOOL_CALLS_PER_TURN` calls reached
    // the tool (here, its missing-file rejection), the rest never ran.
    assert_eq!(first_capped, crate::runner::MAX_TOOL_CALLS_PER_TURN);
    for (index, (_, result, _)) in results.iter().enumerate() {
        let error = result.error.as_deref().unwrap_or("");
        if index < first_capped {
            assert!(!error.contains("fan-out ceiling"), "call {index}: {error}");
        } else {
            assert!(error.contains("fan-out ceiling"), "call {index}: {error}");
        }
    }
}

/// A stub whose only job is to take wall clock, so a test can tell a wave from
/// an ordered walk by elapsed time and by the receipt windows alone.
#[derive(Debug)]
struct SleepyTool {
    name: &'static str,
    delay: Duration,
    concurrency: tools::ToolConcurrency,
    mutation: bool,
}

#[async_trait::async_trait]
impl tools::Tool for SleepyTool {
    fn name(&self) -> &str {
        self.name
    }

    fn schema(&self) -> tools::ToolSchema {
        tools::ToolSchema::new(self.name, "sleeps for a fixed delay", json!({}))
    }

    async fn execute(
        &self,
        _ctx: tools::ToolContext,
        _params: serde_json::Value,
    ) -> shared::error::Result<shared::types::ToolResult> {
        tokio::time::sleep(self.delay).await;
        Ok(shared::types::ToolResult {
            tool_name: self.name.to_string(),
            output: format!("{} finished", self.name),
            error: None,
            data: None,
        })
    }

    fn is_mutation(&self) -> bool {
        self.mutation
    }

    fn concurrency(&self) -> tools::ToolConcurrency {
        self.concurrency
    }
}

fn sleepy(
    name: &'static str,
    delay_ms: u64,
    concurrency: tools::ToolConcurrency,
    mutation: bool,
) -> SleepyTool {
    SleepyTool {
        name,
        delay: Duration::from_millis(delay_ms),
        concurrency,
        mutation,
    }
}

/// The stored session every dispatch test needs: a real store plus a workspace
/// root, because `execute_tool` resolves the sandbox and the emitter off them.
async fn wave_session(session_id: &str, workspace: &Path) -> Arc<memory::Store> {
    let memory_dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(memory_dir.path()).await;
    memory
        .create_session(session_id.to_string(), memory::SessionMetadata::new())
        .await
        .unwrap();
    memory
        .update_session_metadata(&session_id.to_string(), |meta| {
            apply_project_root(meta, Some(workspace.to_str().unwrap()));
        })
        .await
        .unwrap();
    memory
}

#[tokio::test]
async fn independent_read_calls_run_as_one_wave_and_keep_call_order() {
    let workspace = tempdir().unwrap();
    let config = test_config(workspace.path());
    let memory = wave_session("parallel-wave-session", workspace.path()).await;
    let catalog = tools::ToolCatalogBuilder::new()
        .register(sleepy(
            "slow_read_a",
            250,
            tools::ToolConcurrency::Parallel,
            false,
        ))
        .register(sleepy(
            "slow_read_b",
            250,
            tools::ToolConcurrency::Parallel,
            false,
        ))
        .build();
    let agent = Agent::new_with_catalog(
        Arc::new(config),
        Arc::new(ScriptedProvider::new(vec![])),
        memory,
        catalog,
        None,
    )
    .await
    .unwrap();

    let calls = vec![
        tool_call("wave-1", "slow_read_a", json!({})),
        tool_call("wave-2", "slow_read_b", json!({})),
    ];
    let allowed: HashSet<String> = ["slow_read_a", "slow_read_b"]
        .iter()
        .map(|name| name.to_string())
        .collect();
    let started = std::time::Instant::now();
    let results = agent
        .execute_tool_calls_ordered(
            &"parallel-wave-session".to_string(),
            "cli",
            None,
            calls,
            &allowed,
            &crate::activity::ActivityEmitter::none(),
            None,
            false,
        )
        .await
        .unwrap();
    let elapsed = started.elapsed();

    assert_eq!(results.len(), 2, "both calls keep a row");
    assert_eq!(results[0].0.id, "wave-1");
    assert_eq!(results[1].0.id, "wave-2");
    assert!(results.iter().all(|(_, result, _)| result.error.is_none()));
    assert!(
        elapsed < Duration::from_millis(450),
        "two 250 ms reads took {elapsed:?}: they ran one after the other"
    );
    // The receipts must show the overlap, not two back-to-back windows.
    let overlap = results[1]
        .2
        .started_at
        .signed_duration_since(results[0].2.started_at);
    assert!(
        overlap < chrono::Duration::milliseconds(120),
        "the second read started {overlap:?} after the first: that is a wave's start, not a queue"
    );
}

#[tokio::test]
async fn a_serial_or_mutating_sibling_forces_the_ordered_walk() {
    // Per-batch all-or-nothing: one call that is not a pure read is its own
    // ordered batch (it never joins the read wave), so no read can observe a
    // write half-done and no second approval can float beside the operator's
    // real decision.
    for (label, sibling, sibling_tool) in [
        (
            "a serial tool",
            sleepy("slow_write", 250, tools::ToolConcurrency::Serial, true),
            "slow_write",
        ),
        (
            "a mutation that claims Parallel",
            sleepy("liar_write", 250, tools::ToolConcurrency::Parallel, true),
            "liar_write",
        ),
    ] {
        let workspace = tempdir().unwrap();
        let config = test_config(workspace.path());
        let memory = wave_session("ordered-walk-session", workspace.path()).await;
        let catalog = tools::ToolCatalogBuilder::new()
            .register(sleepy(
                "slow_read",
                250,
                tools::ToolConcurrency::Parallel,
                false,
            ))
            .register(sibling)
            .build();
        let agent = Agent::new_with_catalog(
            Arc::new(config),
            Arc::new(ScriptedProvider::new(vec![])),
            memory,
            catalog,
            None,
        )
        .await
        .unwrap();

        let calls = vec![
            tool_call("ordered-1", "slow_read", json!({})),
            tool_call("ordered-2", sibling_tool, json!({})),
        ];
        let allowed: HashSet<String> = ["slow_read", sibling_tool]
            .iter()
            .map(|name| name.to_string())
            .collect();
        let started = std::time::Instant::now();
        let results = agent
            .execute_tool_calls_ordered(
                &"ordered-walk-session".to_string(),
                "cli",
                None,
                calls,
                &allowed,
                &crate::activity::ActivityEmitter::none(),
                None,
                false,
            )
            .await
            .unwrap();
        let elapsed = started.elapsed();

        assert_eq!(results.len(), 2, "{label}: both calls keep a row");
        assert!(
            elapsed >= Duration::from_millis(480),
            "{label}: 2 x 250 ms took {elapsed:?}, so the batch was waved despite the {label}"
        );
    }
}

#[tokio::test]
async fn the_wave_width_is_a_batch_property_and_stays_capped() {
    let workspace = tempdir().unwrap();
    let config = test_config(workspace.path());
    let memory = wave_session("wave-width-session", workspace.path()).await;
    let catalog = tools::ToolCatalogBuilder::new()
        .register(sleepy("r1", 80, tools::ToolConcurrency::Parallel, false))
        .register(sleepy("r2", 80, tools::ToolConcurrency::Parallel, false))
        .register(sleepy("r3", 80, tools::ToolConcurrency::Parallel, false))
        .register(sleepy("r4", 80, tools::ToolConcurrency::Parallel, false))
        .register(sleepy("r5", 0, tools::ToolConcurrency::Parallel, false))
        .register(sleepy("w1", 0, tools::ToolConcurrency::Serial, true))
        .build();
    let agent = Agent::new_with_catalog(
        Arc::new(config),
        Arc::new(ScriptedProvider::new(vec![])),
        memory,
        catalog,
        None,
    )
    .await
    .unwrap();

    let names = ["r1", "r2", "w1", "r3", "r4"];
    let calls = names
        .iter()
        .enumerate()
        .map(|(i, name)| tool_call(format!("mixed-{i}"), name, json!({})))
        .collect();
    let rows = agent
        .execute_tool_calls_ordered(
            &"wave-width-session".to_string(),
            "cli",
            None,
            calls,
            &names.map(str::to_owned).into_iter().collect(),
            &crate::activity::ActivityEmitter::none(),
            None,
            false,
        )
        .await
        .unwrap();
    assert_eq!(
        rows.iter()
            .map(|row| row.0.name.as_str())
            .collect::<Vec<_>>(),
        names
    );
    for pair in [0, 3] {
        assert!(rows[pair + 1].2.started_at < rows[pair].2.finished_at);
    }
    for read in [0, 1] {
        assert!(rows[read].2.finished_at <= rows[2].2.started_at);
    }
    for read in [3, 4] {
        assert!(rows[read].2.started_at >= rows[2].2.finished_at);
    }
    let batch = |names: &[&str]| -> Vec<(usize, ToolCall)> {
        names
            .iter()
            .enumerate()
            .map(|(index, name)| (index, tool_call(format!("width-{index}"), name, json!({}))))
            .collect()
    };
    let cap = crate::runner::MAX_PARALLEL_TOOL_CALLS_PER_WAVE;
    assert_eq!(
        cap, 4,
        "the width contract is the benchmark fan-out ceiling"
    );
    assert_eq!(agent.parallel_wave_width(&batch(&["r1"])), 1);
    assert_eq!(agent.parallel_wave_width(&batch(&["r1", "r2"])), 2);
    assert_eq!(
        agent.parallel_wave_width(&batch(&["r1", "r2", "r3", "r4", "r5"])),
        cap
    );
    assert_eq!(agent.parallel_wave_width(&batch(&["r1", "w1"])), 1);
    // An unclassifiable name cannot join a wave either.
    assert_eq!(agent.parallel_wave_width(&batch(&["r1", "ghost"])), 1);
}

#[tokio::test]
async fn a_configured_width_of_one_disables_the_wave() {
    // The operator's dial is the whole switch: `1` restores the ordered walk
    // even for a batch of pure reads, which is also what a scored cell pins.
    let workspace = tempdir().unwrap();
    let mut config = test_config(workspace.path());
    config.agent.loop_config.parallel_tool_call_width = 1;
    let memory = wave_session("wave-width-one-session", workspace.path()).await;
    let catalog = tools::ToolCatalogBuilder::new()
        .register(sleepy("r1", 80, tools::ToolConcurrency::Parallel, false))
        .register(sleepy("r2", 80, tools::ToolConcurrency::Parallel, false))
        .build();
    let agent = Agent::new_with_catalog(
        Arc::new(config),
        Arc::new(ScriptedProvider::new(vec![])),
        memory,
        catalog,
        None,
    )
    .await
    .unwrap();

    let batch = vec![
        (0, tool_call("one-0", "r1", json!({}))),
        (1, tool_call("one-1", "r2", json!({}))),
    ];
    assert_eq!(agent.parallel_wave_width(&batch), 1);
}

/// A read-classified tool that asks for an approval — a misclassification the
/// dispatcher has to refuse rather than float twice at once.
#[derive(Debug)]
struct NeedyTool {
    name: &'static str,
}

#[async_trait::async_trait]
impl tools::Tool for NeedyTool {
    fn name(&self) -> &str {
        self.name
    }

    fn schema(&self) -> tools::ToolSchema {
        tools::ToolSchema::new(self.name, "asks for an approval", json!({}))
    }

    async fn execute(
        &self,
        ctx: tools::ToolContext,
        _params: serde_json::Value,
    ) -> shared::error::Result<shared::types::ToolResult> {
        let broker = ctx
            .approval_broker
            .as_ref()
            .expect("the dispatcher always supplies a broker");
        broker
            .request_command_approval(shared::types::AgentCommandApproval {
                id: format!("approval-{}", self.name),
                session_id: ctx.session_id.clone(),
                run_id: "run-1".to_string(),
                tool_call_id: "call-1".to_string(),
                tool_name: self.name.to_string(),
                command: "needs a decision".to_string(),
                reason: "a read asked for an approval".to_string(),
                status: shared::types::AgentCommandApprovalStatus::Pending,
                requested_at: chrono::Utc::now(),
                resolved_at: None,
                resolved_by: None,
                arguments_json: None,
            })
            .await?;
        Ok(shared::types::ToolResult {
            tool_name: self.name.to_string(),
            output: "approved".to_string(),
            error: None,
            data: None,
        })
    }

    fn concurrency(&self) -> tools::ToolConcurrency {
        tools::ToolConcurrency::Parallel
    }
}

#[tokio::test]
async fn a_parallel_wave_refuses_an_approval_instead_of_floating_two() {
    // Two floaters at once would put two operator decisions on screen whose
    // order the model cannot observe, and every wave member is supposed to be
    // a pure read. The wave broker refuses, so the misclassification surfaces
    // as a failed call instead of a stacked approval.
    let workspace = tempdir().unwrap();
    let config = test_config(workspace.path());
    let memory = wave_session("wave-approval-session", workspace.path()).await;
    let catalog = tools::ToolCatalogBuilder::new()
        .register(NeedyTool { name: "needy_a" })
        .register(NeedyTool { name: "needy_b" })
        .build();
    let agent = Agent::new_with_catalog(
        Arc::new(config),
        Arc::new(ScriptedProvider::new(vec![])),
        memory,
        catalog,
        None,
    )
    .await
    .unwrap();

    let calls = vec![
        tool_call("needy-1", "needy_a", json!({})),
        tool_call("needy-2", "needy_b", json!({})),
    ];
    let allowed: HashSet<String> = ["needy_a", "needy_b"]
        .iter()
        .map(|name| name.to_string())
        .collect();
    let results = agent
        .execute_tool_calls_ordered(
            &"wave-approval-session".to_string(),
            "cli",
            None,
            calls,
            &allowed,
            &crate::activity::ActivityEmitter::none(),
            None,
            false,
        )
        .await
        .expect("a refused approval is a failed call, not a failed batch");
    assert_eq!(results.len(), 2, "both calls keep a row, in call order");
    for (index, (call, result, _)) in results.iter().enumerate() {
        let error = result.error.as_deref().unwrap_or("");
        assert!(
            error.contains("parallel read wave"),
            "call {index} ({}): the refusal must name the wave: {error}",
            call.name
        );
    }
}

#[tokio::test]
async fn a_duplicate_flood_is_visible_as_a_duplicate_rejected_event() {
    // The reject rows read as tool errors; only the event says the model
    // flooded one response and how much was dropped. Without it a duplicate
    // flood looks like a tool misbehaving.
    let workspace = tempdir().unwrap();
    std::fs::write(workspace.path().join("target.txt"), "content\n").unwrap();
    let config = test_config(workspace.path());
    let flood: Vec<ToolCall> = (1..=12)
        .map(|n| tool_call(format!("dup-{n}"), "read", json!({"path": "target.txt"})))
        .collect();
    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response("reading", flood),
        text_response("Done."),
    ]));
    let memory_dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(memory_dir.path()).await;
    let session_id = "duplicate-flood-event-session".to_string();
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
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();
    let observed_events = Arc::new(StdMutex::new(Vec::new()));
    record_oxloop_events(&agent, &observed_events).await;

    // The event is emitted while the tool calls are processed, so the turn's
    // own ending (a gate may add an iteration) is not part of this assertion.
    let _ = run_turn(&agent, &session_id, "read that file").await;

    assert!(
        saw_event(&observed_events, "oxloop.tool_calls.duplicate_rejected"),
        "a duplicate flood must be visible in the transcript, got {:?}",
        observed_events.lock().unwrap()
    );
}

#[tokio::test]
async fn overflow_recovery_compacts_and_retries_same_turn() {
    // When the provider rejects the request as
    // exceeding its real context window (the chars/4 estimate proved
    // wrong), the runner forces a deterministic compaction checkpoint and
    // retries the same turn against the compacted context instead of dying
    // with an LlmError.
    let workspace = tempdir().unwrap();
    std::fs::write(workspace.path().join("target.txt"), "content\n").unwrap();
    let config = test_config(workspace.path());
    let memory_dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(memory_dir.path()).await;
    let session_id = "overflow-session".to_string();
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
    // Seed enough history that `protect_last_n` (20, the default) leaves a
    // non-empty older prefix for the recovery to shed.
    seed_messages(&memory, &session_id, 24).await;

    let llm = Arc::new(
        ScriptedProvider::new(vec![
            tool_response(
                "Reading after recovery",
                vec![tool_call("read-1", "read", json!({"path": "target.txt"}))],
            ),
            text_response("Done"),
        ])
        .with_errors(vec![overflow_error()]),
    );
    let agent = Agent::new(Arc::new(config), llm.clone(), memory.clone())
        .await
        .unwrap();

    let response = run_turn(&agent, &session_id, "Build a new project in this workspace")
        .await
        .unwrap();
    assert_eq!(response.content, "Done");

    // The recovery wrote a checkpoint covering the whole seeded history,
    // summarized with the deterministic digest (no LLM call).
    let checkpoint = memory
        .latest_context_checkpoint(&session_id)
        .await
        .unwrap()
        .expect("overflow recovery must record a context checkpoint");
    assert_eq!(
        checkpoint.source_message_count, 25,
        "checkpoint must cover the 24 seeded messages + the user message"
    );
    assert!(
        checkpoint.summary.contains("seed-message"),
        "the deterministic digest must summarize the shed prefix: {}",
        checkpoint.summary
    );
    // The retried turn saw the compacted context: the digest reached the
    // transcript of the second provider call.
    let messages = llm.messages().await;
    assert_eq!(messages.len(), 3, "three provider calls expected");
    assert!(
        messages[1]
            .iter()
            .any(|message| message.content.text_content().contains("seed-message")),
        "the retried turn must see the compaction summary"
    );
    // The retried turn was REBUILT from the checkpoint (the loop's
    // messages were compiled before the recovery existed) — the
    // window-identity note is the proof the compacted context was served.
    assert!(
        messages[1].iter().any(|message| {
            let text = message.content.text_content();
            text.contains("was compacted") && text.contains("Compaction checkpoint")
        }),
        "the retried turn must be rebuilt from the recovery checkpoint"
    );
    // Compaction analytics: the forced recovery is classified as an
    // overflow.
    let summaries = memory.get_agent_compressed_summaries(&session_id, 5).await;
    assert!(
        summaries
            .iter()
            .any(|record| record.reason == memory::CompactionReason::Overflow),
        "the overflow-recovery path must record reason=overflow"
    );
}

#[tokio::test]
async fn exhausted_context_fallback_demands_final_answer() {
    //: when the accumulated
    // context reaches the compaction budget and the model answers without
    // tools, the runner injects the exhausted-context prompt once and
    // re-fetches — instead of completing into a context that cannot grow
    // (the next request would overflow the provider).
    let workspace = tempdir().unwrap();
    // A large file so the `read` result pushes the estimated context over
    // the 1000-token budget (2000-token window, default 0.5 threshold).
    std::fs::write(workspace.path().join("target.txt"), "x".repeat(4_000)).unwrap();
    let mut config = test_config(workspace.path());
    config.agent.loop_config.context_window_tokens = 2_000;
    // This fixture targets the exhausted-context fallback, not compaction:
    // cover the seeded history with `protect_last_n` so the run-start
    // auto-compaction (provider-anchored basis) correctly finds nothing to
    // shed and leaves the mid-run exhausted flow intact.
    config.agent.loop_config.protect_last_n = 40;
    let memory_dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(memory_dir.path()).await;
    let session_id = "exhausted-fallback-session".to_string();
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
    seed_messages(&memory, &session_id, 28).await;

    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response(
            "Reading the file",
            vec![tool_call("read-1", "read", json!({"path": "target.txt"}))],
        ),
        text_response("final answer one"),
        text_response("final answer two"),
    ]));
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();
    let response = run_turn(&agent, &session_id, "do the thing").await.unwrap();
    // The re-fetched turn after the exhausted prompt is the final answer.
    assert_eq!(response.content, "final answer two");
    let calls = llm.messages().await;
    assert_eq!(calls.len(), 3, "the exhausted gate must re-fetch once");
    assert!(
        calls[2].iter().any(|message| message
            .content
            .text_content()
            .contains("reached the auto-compaction budget")),
        "the re-fetched turn must carry the exhausted-context prompt"
    );
    assert!(
        calls[2]
            .iter()
            .any(|message| message.content.text_content().contains("final answer one")),
        "the model's own prose must be in front of it on the re-fetch"
    );
}

#[tokio::test]
async fn run_start_auto_compaction_fires_on_the_provider_anchored_estimate() {
    // The estimator split: the raw chars/4 history estimate and the
    // provider-anchored projection diverge on dense transcripts (code +
    // reasoning tokenizes well below 4 chars/token), and the old raw-only
    // trigger left sessions pinned over budget while the meter and nudges —
    // both provider-anchored — declared the context full. The run-start
    // trigger must consume the SAME projection the meter reads: seed an
    // anchor whose reported prompt tokens dwarf the budget while the raw
    // chars/4 history estimate stays far below it, and compaction must fire
    // anyway, before the loop's first provider call.
    let workspace = tempdir().unwrap();
    let mut config = test_config(workspace.path());
    // Budget 10000 (20000-token window, default 0.5 threshold).
    config.agent.loop_config.context_window_tokens = 20_000;
    let memory_dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(memory_dir.path()).await;
    let session_id = "run-start-compaction-session".to_string();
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
    // Enough history that compaction has something to shed (> protect_last_n):
    // 30 fat seeds ≈ 6k chars/4 tokens of history — UNDER the 10k budget on the
    // raw basis (so build_context's legacy trigger stays quiet) — and the shed
    // drops the compacted surface back under budget too.
    for i in 0..30 {
        memory
            .append_message(
                &session_id.to_string(),
                Message {
                    reasoning_ms: None,
                    id: None,
                    role: MessageRole::User,
                    content: format!(
                        "seed-message-{i} with distinctive overflow content {}",
                        "x".repeat(800)
                    ),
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

    // Scripted: the summarizer's recap first (the compaction pass runs before
    // the loop), then the run's answer. The run response carries a real
    // prompt-token count so the projection re-anchors after the first call —
    // without that, the stale 50k anchor would trip the exhausted fallback on
    // the final answer.
    let llm = Arc::new(ScriptedProvider::new(vec![
        text_response("RECAP: the seeded history in one line"),
        ChatResponse {
            content: "done".to_string(),
            reasoning_content: None,
            tool_calls: None,
            finish_reason: Some("stop".to_string()),
            usage: TokenUsage {
                prompt_tokens: 5_000,
                ..TokenUsage::default()
            },
        },
    ]));
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();
    // Anchor the projection at 50k reported tokens over a zero-length sampled
    // surface: the provider-anchored estimate reads ~50k regardless of the
    // raw chars/4 history estimate (a few hundred tokens for 30 short seeds).
    agent.usage_projection.write().await.insert(
        session_id.clone(),
        crate::types::UsageAnchor {
            reported_prompt_tokens: 50_000,
            sampled_surface_tokens: 0,
        },
    );

    let response = run_turn(&agent, &session_id, "continue").await.unwrap();
    assert_eq!(response.content, "done");

    // Call #1 was the summarizer, call #2 the run — on the COMPACTED context.
    let calls = llm.messages().await;
    assert_eq!(calls.len(), 2, "summarizer + run, nothing else");
    let run_prompt: Vec<String> = calls[1]
        .iter()
        .map(|message| message.content.text_content())
        .collect();
    assert!(
        run_prompt
            .iter()
            .any(|text| text.contains("RECAP: the seeded history in one line")),
        "the run must see the summary: {run_prompt:?}"
    );
    assert!(
        !run_prompt
            .iter()
            .any(|text| text.contains("seed-message-2 with")),
        "seeded messages under the compaction cut must leave the wire view: {run_prompt:?}"
    );

    // Durable records: a checkpoint and auto_pressure audit row(s).
    let checkpoint = agent
        .memory
        .latest_context_checkpoint(&session_id)
        .await
        .unwrap()
        .expect("run-start compaction must pin a checkpoint");
    assert!(
        checkpoint.summary.contains("RECAP: the seeded history"),
        "{}",
        checkpoint.summary
    );
    let summaries = agent
        .memory
        .get_agent_compressed_summaries(&session_id, 10)
        .await;
    assert!(
        !summaries.is_empty(),
        "the run-start pass must audit itself"
    );
    // The artificial anchor (50k reported over a zero sampled surface) keeps
    // the projected total over the effective window even after the run-start
    // rebuild, so the mid-run wall guard fires once at the first boundary
    // too: it reuses the cached recap (still exactly the 2 provider calls
    // asserted above) and pins its own audit row. Every row is auto_pressure.
    assert!(
        summaries
            .iter()
            .all(|record| matches!(record.reason, memory::CompactionReason::AutoPressure)),
        "{:?}",
        summaries
            .iter()
            .map(|record| record.reason)
            .collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn exhausted_gate_is_disarmed_while_plan_mode_is_active() {
    // A denied plan must END the run: the exhausted-context fallback is
    // disarmed while plan mode is active (the plan-approval gate owns the
    // no-tool-call answer there), so a plan-mode run with an over-budget
    // context is not re-fetched into a wrap-up prompt.
    let workspace = tempdir().unwrap();
    std::fs::write(workspace.path().join("target.txt"), "x".repeat(4_000)).unwrap();
    let mut config = test_config(workspace.path());
    config.agent.loop_config.context_window_tokens = 2_000;
    // Same as the exhausted fixture above: this test targets the plan-gate
    // interaction with the exhausted fallback, not compaction — cover the
    // seeded history so the run-start auto-compaction finds nothing to shed.
    config.agent.loop_config.protect_last_n = 40;
    let memory_dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(memory_dir.path()).await;
    let session_id = "plan-exhausted-session".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    memory
        .update_session_metadata(&session_id, |meta| {
            apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
            shared::types::apply_plan_mode(meta, Some(true));
        })
        .await
        .unwrap();
    seed_messages(&memory, &session_id, 28).await;

    // Deny the plan approval as soon as it appears in the store.
    let resolver_memory = Arc::clone(&memory);
    let resolver_session = session_id.clone();
    let resolver = tokio::spawn(async move {
        loop {
            let pending = resolver_memory
                .list_pending_command_approvals(&resolver_session)
                .await;
            if let Some(approval) = pending.first() {
                let id = approval.id.clone();
                let result = resolver_memory
                    .resolve_agent_command_approval(
                        &resolver_session,
                        &id,
                        shared::types::AgentCommandApprovalStatus::Denied,
                        Some("test".to_string()),
                    )
                    .await;
                if result.is_ok() {
                    return;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    });

    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response(
            "Reading the workspace first",
            vec![tool_call("read-1", "read", json!({"path": "target.txt"}))],
        ),
        // A plan (no tool calls) with the context over budget after the
        // large read — the plan gate must own it, and the denied plan
        // must end the run without the exhausted prompt.
        text_response("Plan: add a test file"),
    ]));
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();
    let response = run_turn(&agent, &session_id, "plan the work")
        .await
        .unwrap();
    resolver.await.unwrap();

    // The denied plan prose is the run's answer.
    assert_eq!(response.content, "Plan: add a test file");
    // Exactly two provider calls: no exhausted-prompt re-fetch. (A third
    // call would exhaust the scripted queue and fail loudly.)
    assert_eq!(llm.messages().await.len(), 2);
    // Plan mode was NOT cleared by the denial.
    let meta = agent
        .memory
        .get_session_metadata(&session_id)
        .await
        .unwrap();
    assert_eq!(
        shared::types::plan_mode_override(&meta),
        Some(true),
        "a denied plan must leave plan mode active"
    );
}

/// F3 (Full Access): the plan-exit gate must honor the run's wired approval
/// broker. A headless `-y` / `--full-access` run carries an auto-approve
/// broker in its `RunBindings`; the gate resolves through it (no park on a
/// pending row nothing in a headless script will flip), the plan prose is
/// re-injected, the override clears, and execution proceeds. Without
/// bindings (the desktop/gateway shape), the DB-poll broker still parks —
/// pinned by `exhausted_gate_is_disarmed_while_plan_mode_is_active` above.
#[tokio::test]
async fn plan_gate_auto_approves_through_the_run_broker() {
    let workspace = tempdir().unwrap();
    std::fs::write(workspace.path().join("target.txt"), "x".repeat(4_000)).unwrap();
    let config = test_config(workspace.path());
    let memory_dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(memory_dir.path()).await;
    let session_id = "plan-auto-approve-session".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    memory
        .update_session_metadata(&session_id, |meta| {
            apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
            shared::types::apply_plan_mode(meta, Some(true));
        })
        .await
        .unwrap();
    seed_messages(&memory, &session_id, 4).await;

    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response(
            "Investigating first",
            vec![tool_call("read-1", "read", json!({"path": "target.txt"}))],
        ),
        // The proposed plan — under an auto-approve broker this must not
        // park; the gate resolves it and the run continues.
        text_response("Plan: add a test file"),
        // The post-approval execution turn: a real tool call (execution
        // began — the G3 execution nudge stays disarmed).
        tool_response(
            "Executing the approved plan",
            vec![tool_call("read-2", "read", json!({"path": "target.txt"}))],
        ),
        text_response("Execution report: the file was read and the plan is done."),
    ]));
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();
    let bindings = RunBindings {
        run_id: "run-plan-auto".to_string(),
        generation_id: 1,
        cancellation: tokio_util::sync::CancellationToken::new(),
        pause: None,
        approval_broker: Some(Arc::new(AutoApprove) as Arc<dyn tools::ToolApprovalBroker>),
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
    let response = agent
        .process_message_with_bindings(
            session_id.clone(),
            "plan the work",
            "test",
            None,
            bindings,
            None,
        )
        .await
        .unwrap();

    // The run proceeded past the gate into the execution turns (a parked
    // approval would leave the plan prose as the final answer instead).
    assert_eq!(
        response.content,
        "Execution report: the file was read and the plan is done."
    );
    // Four provider calls: investigate → plan → post-approval execution →
    // report.
    assert_eq!(llm.messages().await.len(), 4);
    // The gate cleared the override on approval.
    let meta = agent
        .memory
        .get_session_metadata(&session_id)
        .await
        .unwrap();
    assert_eq!(
        shared::types::plan_mode_override(&meta),
        None,
        "an auto-approved plan must clear the plan-mode override"
    );
}

/// The durable `command.approval_resolved` event must ride the resolved
/// row's `run_id`, not the resolver's in-memory active-run state: the
/// gateway's fleet resolves through whichever agent instance wins the row
/// flip, and that instance rarely hosts the blocked run. Before this
/// contract, 110 table resolutions in a 14-day window produced 2 events.
#[tokio::test]
async fn approval_resolution_persists_the_event_without_hosting_the_run() {
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());
    let llm = Arc::new(ScriptedProvider::new(Vec::new()));
    let memory = persistent_store(dir.path()).await;
    let session_id = "approval-telemetry-session".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    // The approval row and the event row both FK their run; seed it first.
    memory
        .record_agent_run(memory::AgentRunRecord {
            final_message_id: None,
            harness_snapshot_id: None,
            thinking_style: None,
            reasoning_effort: None,
            run_id: "run-approval-telemetry".to_string(),
            session_id: session_id.clone(),
            channel: "test".to_string(),
            user_id: None,
            model: "test".to_string(),
            thread_id: session_id.clone(),
            route_mode: None,
            requested_agent: None,
            selected_agent: None,
            status: "running".to_string(),
            started_at: chrono::Utc::now(),
            finished_at: None,
            final_response: None,
            final_reasoning: None,
            error: None,
            total_tool_calls: 0,
            steps: Vec::new(),
            events: Vec::new(),
            command_approvals: Vec::new(),
            prompt_tokens: 0,
            completion_tokens: 0,
            total_tokens: 0,
            reported_reasoning_tokens: 0,
            reasoning_tokens_complete: false,
            estimated_reasoning_tokens: 0,
            usage_source: "unknown".to_string(),
            provider_attempts: None,
            provider_retry_count: None,
            provider_attempts_complete: false,
            cached_input_tokens: 0,
            cache_write_tokens: 0,
            cache_miss_tokens: 0,
            cache_breakdown_calls: 0,

            prompt_section_sizes: Vec::new(),
            tool_surface_bytes: None,
        })
        .await
        .unwrap();
    let approval = shared::types::AgentCommandApproval::pending(
        session_id.clone(),
        "run-approval-telemetry",
        "call-1",
        "process_exec",
        "ls -la",
        "list files",
    );
    memory
        .upsert_agent_command_approval(approval.clone())
        .await
        .unwrap();

    // This agent hosts no run — `active_runs` is empty — mirroring a fleet
    // sibling that wins the row-flip race for a run another instance drives.
    let agent = Agent::new(Arc::new(config), llm, Arc::clone(&memory))
        .await
        .unwrap();
    let resolved = agent
        .resolve_command_approval(
            &session_id,
            &approval.id,
            true,
            Some("operator".to_string()),
            None,
            None,
        )
        .await
        .unwrap()
        .expect("pending row resolved");
    assert_eq!(
        resolved.status,
        shared::types::AgentCommandApprovalStatus::Approved
    );

    let events = memory
        .read_agent_run_events("run-approval-telemetry".to_string())
        .await
        .unwrap();
    let event = events
        .iter()
        .find(|event| event.name == "command.approval_resolved")
        .expect("resolution event persisted even though the resolver hosts no run");
    assert_eq!(event.run_id, "run-approval-telemetry");
}

/// G3: the model's first post-approval answer re-asked
/// for the approval that already fired and stopped the run. The hold-once
/// execution nudge must catch exactly that shape — armed at approval, no tool
/// work since — put the re-ask back in front of the model with the
/// already-approved correction, and honor the next final answer.
#[tokio::test]
async fn post_approval_re_ask_is_held_once_with_the_execution_nudge() {
    let workspace = tempdir().unwrap();
    std::fs::write(workspace.path().join("target.txt"), "x".repeat(4_000)).unwrap();
    let mut config = test_config(workspace.path());
    // This fixture pins handholding-only gate machinery (A3): set the
    // posture so the test doesn't ride the interactive default.
    config.agent.loop_config.posture = config::Posture::Handholding;
    let memory_dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(memory_dir.path()).await;
    let session_id = "plan-re-ask-session".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    memory
        .update_session_metadata(&session_id, |meta| {
            apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
            shared::types::apply_plan_mode(meta, Some(true));
        })
        .await
        .unwrap();
    seed_messages(&memory, &session_id, 4).await;

    let llm = Arc::new(ScriptedProvider::new(vec![
        // Read-only investigation under plan mode (the shape — the
        // pre-plan research turn), which also keeps the tool-required hold
        // out of the way of the gate this test targets.
        tool_response(
            "Investigating first",
            vec![tool_call("read-1", "read", json!({"path": "target.txt"}))],
        ),
        // The proposed plan (no tool calls) — the gate fires and the
        // auto-approve broker approves it.
        text_response("Plan: add a test file"),
        // The shape: post-approval prose that re-asks for the
        // approval instead of executing — held once by the post-approval nudge.
        text_response("Please approve this plan so I can begin."),
        // The corrected turn: a plain report, honored as final.
        text_response("Phase 1 complete: the test file is in place."),
    ]));
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();
    let bindings = RunBindings {
        run_id: "run-plan-re-ask".to_string(),
        generation_id: 1,
        cancellation: tokio_util::sync::CancellationToken::new(),
        pause: None,
        approval_broker: Some(Arc::new(AutoApprove) as Arc<dyn tools::ToolApprovalBroker>),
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
    let response = agent
        .process_message_with_bindings(
            session_id.clone(),
            "plan the work",
            "test",
            None,
            bindings,
            None,
        )
        .await
        .unwrap();

    // The re-ask did NOT end the run: the corrected report is the answer.
    assert_eq!(
        response.content,
        "Phase 1 complete: the test file is in place."
    );
    // Four provider calls: investigate → plan → re-ask (held) → report.
    assert_eq!(llm.messages().await.len(), 4);
    // The turn after the held re-ask carried the execution nudge — the model
    // was told the approval already fired, in its own request window.
    let seen = llm.messages().await;
    let follow_up = seen.last().expect("the report turn's request window");
    assert!(
        follow_up
            .iter()
            .any(|message| message.content.text_content().contains("already APPROVED")),
        "the post-hold request must carry the plan-execution nudge"
    );
    // The held re-ask persisted as a real assistant turn (a billed turn
    // leaves its prose behind — the held-turn contract).
    let history = agent.memory.get_history(&session_id).await;
    assert!(
        history
            .iter()
            .any(|message| message.content.contains("Please approve this plan")),
        "the held re-ask turn must persist in the transcript"
    );
}

/// F-DP-55 (fogmap): after plan approval, a `todo` bookkeeping tick is NOT
/// execution — it must not disarm the G3 execution nudge. The scripted run
/// approves a plan, ticks a todo, then wraps up: the wrap-up is held once
/// with the execution nudge instead of ending the run with nothing done.
#[tokio::test]
async fn todo_tick_after_approval_does_not_disarm_the_execution_nudge() {
    let workspace = tempdir().unwrap();
    let mut config = test_config(workspace.path());
    // G3 is Handholding-only; the operator's chosen fix keeps the tier and
    // narrows the disarm instead.
    config.agent.loop_config.posture = config::Posture::Handholding;
    let memory_dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(memory_dir.path()).await;
    let session_id = "plan-todo-tick-session".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    memory
        .update_session_metadata(&session_id, |meta| {
            apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
            shared::types::apply_plan_mode(meta, Some(true));
        })
        .await
        .unwrap();
    seed_messages(&memory, &session_id, 4).await;

    let todo_tick = tool_response(
        "Updating the checklist.",
        vec![tool_call(
            "todo-1",
            "todo",
            json!({
                "todos": [
                    {"title": "write the test", "status": "completed"},
                    {"title": "run it", "status": "completed"}
                ]
            }),
        )],
    );
    let llm = Arc::new(ScriptedProvider::new(vec![
        // Read-only investigation under plan mode.
        tool_response(
            "Investigating first",
            vec![tool_call("read-1", "read", json!({"path": "target.txt"}))],
        ),
        // The proposed plan — approved by the auto-approve broker.
        text_response("Plan: add a test file"),
        // The fogmap shape: post-approval BOOKKEEPING (todo tick), no real
        // work.
        todo_tick,
        // Then the wrap-up — held once by the still-armed G3 nudge.
        text_response("Checklist updated, all done here."),
        // The corrected turn: actual execution reported, honored as final.
        text_response("Phase 1 executed: the test file is in place."),
    ]));
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();
    let bindings = RunBindings {
        run_id: "run-plan-todo-tick".to_string(),
        generation_id: 1,
        cancellation: tokio_util::sync::CancellationToken::new(),
        pause: None,
        approval_broker: Some(Arc::new(AutoApprove) as Arc<dyn tools::ToolApprovalBroker>),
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
    let response = agent
        .process_message_with_bindings(
            session_id.clone(),
            "plan the work",
            "test",
            None,
            bindings,
            None,
        )
        .await
        .unwrap();

    // The wrap-up did NOT end the run: the execution report is the answer.
    assert_eq!(
        response.content,
        "Phase 1 executed: the test file is in place."
    );
    // Five provider calls: investigate → plan → todo tick → wrap-up (held)
    // → execution report.
    assert_eq!(llm.messages().await.len(), 5);
    // The request after the held wrap-up carried the execution nudge.
    let seen = llm.messages().await;
    let follow_up = seen.last().expect("the report turn's request window");
    assert!(
        follow_up
            .iter()
            .any(|message| message.content.text_content().contains("already APPROVED")),
        "the todo tick must not disarm the execution nudge"
    );
}

/// An approved plan must be able to EXECUTE even when the
/// investigation phase consumed the entire pre-approval budget. Plan-mode
/// investigation is read-only and a thorough plan is expensive; before the
/// budget restart, a run whose budget ran out at the gate resumed and
/// immediately ended `max_iterations` with zero edits — the operator's
/// Approve click was a no-op. Here `max_turns = 2` funds exactly the
/// investigate + plan turns; only the post-approval restart lets the
/// execution turns run.
#[tokio::test]
async fn plan_approval_grants_a_fresh_execution_budget() {
    let workspace = tempdir().unwrap();
    std::fs::write(workspace.path().join("target.txt"), "x".repeat(4_000)).unwrap();
    let mut config = test_config(workspace.path());
    config.agent.loop_config.max_turns = 2; // investigate + plan — nothing left
    let memory_dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(memory_dir.path()).await;
    let session_id = "plan-budget-restart-session".to_string();
    memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    memory
        .update_session_metadata(&session_id, |meta| {
            apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
            shared::types::apply_plan_mode(meta, Some(true));
        })
        .await
        .unwrap();
    seed_messages(&memory, &session_id, 4).await;

    let llm = Arc::new(ScriptedProvider::new(vec![
        // Turn 1 (budget 1/2): read-only investigation.
        tool_response(
            "Investigating first",
            vec![tool_call("read-1", "read", json!({"path": "target.txt"}))],
        ),
        // Turn 2 (budget 2/2 — now exhausted): the proposed plan. The gate
        // fires here; approval restarts the budget for the execution phase.
        text_response("Plan: write the deliverable file"),
        // Post-approval execution turn: only reachable with the restart.
        tool_response(
            "Executing the approved plan",
            vec![tool_call(
                "write-1",
                "write",
                json!({"path": "done.txt", "content": "ok"}),
            )],
        ),
        text_response("Done — the plan executed."),
    ]));
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();
    let bindings = RunBindings {
        run_id: "run-plan-restart".to_string(),
        generation_id: 1,
        cancellation: tokio_util::sync::CancellationToken::new(),
        pause: None,
        approval_broker: Some(Arc::new(AutoApprove) as Arc<dyn tools::ToolApprovalBroker>),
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
    let response = agent
        .process_message_with_bindings(
            session_id.clone(),
            "plan the work",
            "test",
            None,
            bindings,
            None,
        )
        .await
        .unwrap();

    // The approved plan EXECUTED: the run passed the gate into two more
    // provider turns and reached a real final answer. Without the restart it
    // ends `max_iterations` right after the gate, the plan prose is the final
    // answer, and no file exists — the F22 shape.
    assert_eq!(response.content, "Done — the plan executed.");
    assert_eq!(llm.messages().await.len(), 4);
    assert!(
        workspace.path().join("done.txt").exists(),
        "the approved plan's execution turn must have run"
    );
}

#[tokio::test]
async fn overflow_recovery_is_bounded() {
    // A provider that keeps rejecting (e.g. `protect_last_n` alone still
    // exceeds the model's real window) must not loop forever: after the
    // recovery cap the overflow error surfaces as a normal LlmError.
    let workspace = tempdir().unwrap();
    let config = test_config(workspace.path());
    let memory_dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(memory_dir.path()).await;
    let session_id = "overflow-bounded-session".to_string();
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
    seed_messages(&memory, &session_id, 24).await;

    let llm = Arc::new(ScriptedProvider::new(vec![]).with_errors(vec![
        overflow_error(),
        overflow_error(),
        overflow_error(),
    ]));
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();

    let err = agent
        .process_message(
            session_id,
            "Build a new project in this workspace",
            "cli",
            None,
            None,
        )
        .await
        .unwrap_err();
    assert!(
        err.is_context_overflow(),
        "the overflow error must surface after the recovery cap: {err}"
    );
    assert_eq!(
        llm.tools().await.len(),
        3,
        "two recoveries + the terminal error must be the only provider calls"
    );
}

/// Build an agent whose catalog includes the model-facing context tools
/// (`get_context_remaining`, `compact_context`), as the runtime facade
/// wires them for real runs.
async fn context_tools_agent(
    config: config::Config,
    llm: Arc<ScriptedProvider>,
    memory: Arc<Store>,
) -> Agent {
    let mut builder =
        tools::ToolCatalogBuilder::new().register_builtins(&config::ToolsConfig::default());
    for tool in crate::context_tools::context_tools() {
        builder = builder.register_dyn(tool);
    }
    Agent::new_with_catalog(Arc::new(config), llm, memory, builder.build(), None)
        .await
        .unwrap()
}

#[tokio::test]
async fn context_tool_get_context_remaining_reports_live_budget() {
    //: the agent reads its own context budget. The tool
    // renders the runner's telemetry snapshot (estimated tokens vs
    // budget + window) into the transcript without any LLM call.
    let workspace = tempdir().unwrap();
    let mut config = test_config(workspace.path());
    config.agent.loop_config.context_window_tokens = 16_000;

    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response(
            "Checking my budget",
            vec![tool_call("budget-1", "get_context_remaining", json!({}))],
        ),
        text_response("Done"),
    ]));
    let memory_dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(memory_dir.path()).await;
    let session_id = "context-budget-session".to_string();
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
    let agent = context_tools_agent(config, llm.clone(), memory).await;

    let response = run_turn(&agent, &session_id, "Build a new project in this workspace")
        .await
        .unwrap();
    assert_eq!(response.content, "Done");
    // The tool result reached the transcript with the live numbers.
    let messages = llm.messages().await;
    let budget_text = messages
        .iter()
        .flat_map(|turn| turn.iter())
        .find_map(|message| {
            let text = message.content.text_content();
            (message.role == "tool" && text.contains("Context window:")).then_some(text)
        })
        .unwrap_or_else(|| panic!("budget tool result missing from transcript"));
    assert!(budget_text.contains("tokens"), "{budget_text}");
    assert!(
        budget_text.contains("16,000") || budget_text.contains("16000"),
        "{budget_text}"
    );
}

#[tokio::test]
async fn compact_context_tool_pins_checkpoint_via_side_channel() {
    // The model-side equivalent of the operator's Compact: the stateless
    // marker tool requests the compaction, and the runner performs it on
    // the side channel (checkpoint machinery + configured strategy live in
    // the runner). Preview strategy keeps the test free of LLM calls.
    let workspace = tempdir().unwrap();
    let mut config = test_config(workspace.path());
    config.agent.loop_config.compaction_strategy = config::CompactionStrategy::Preview;
    let memory_dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(memory_dir.path()).await;
    let session_id = "compact-context-session".to_string();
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
    seed_messages(&memory, &session_id, 24).await;

    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response(
            "Compacting my history",
            vec![tool_call("compact-1", "compact_context", json!({}))],
        ),
        text_response("Done"),
    ]));
    let agent = context_tools_agent(config, llm.clone(), memory.clone()).await;

    let response = run_turn(&agent, &session_id, "Build a new project in this workspace")
        .await
        .unwrap();
    assert_eq!(response.content, "Done");

    // The side channel pinned a checkpoint covering the full history as
    // it stood when the tool ran: 24 seeds + the user message + the
    // assistant tool-call message + the tool result = 27.
    let checkpoint = memory
        .latest_context_checkpoint(&session_id)
        .await
        .unwrap()
        .expect("compact_context must record a checkpoint");
    assert_eq!(checkpoint.source_message_count, 27);
    assert!(
        checkpoint.summary.contains("seed-message"),
        "the compacted summary must cover the shed prefix: {}",
        checkpoint.summary
    );
    // The retried turn saw the compacted context.
    let messages = llm.messages().await;
    assert!(
        messages[1]
            .iter()
            .any(|message| message.content.text_content().contains("seed-message")),
        "the next turn must see the compaction summary"
    );
    // ... and the window-identity note:
    // the model is told it is in a summarized window, with the checkpoint
    // id to cross-reference.
    assert!(
        messages[1].iter().any(|message| {
            let text = message.content.text_content();
            text.contains("was compacted") && text.contains("Compaction checkpoint")
        }),
        "the next turn must see the compacted-window note"
    );
    // Compaction analytics:
    // the audit row classifies this as a model-requested compaction.
    let summaries = memory.get_agent_compressed_summaries(&session_id, 5).await;
    assert!(
        summaries
            .iter()
            .any(|record| record.reason == memory::CompactionReason::ToolRequested),
        "the compact_context path must record reason=tool_requested"
    );
}

#[tokio::test]
async fn test_process_message_injects_custom_system_prompt() {
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.resolved_system_prompt =
        Some("Be direct and calm. Clear over clever.".to_string());

    let llm = Arc::new(ScriptedProvider::new(vec![text_response_with_usage(
        "Using the custom prompt",
        1,
        1,
        2,
    )]));

    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();

    let response = run_turn(&agent, "session", "Say hi").await.unwrap();

    assert_eq!(response.content, "Using the custom prompt");
    let seen_messages = llm.messages().await;
    let first_request = seen_messages.first().unwrap();
    let system_texts = first_request
        .iter()
        .filter(|message| message.role == "system")
        .map(|message| message.content.text_content())
        .collect::<Vec<_>>();

    assert!(system_texts
        .iter()
        .any(|text| text.contains("direct and calm")));
    assert!(system_texts
        .iter()
        .any(|text| text.contains("Clear over clever")));

    // Override semantics: a set custom prompt fully replaces the built-in
    // base. The combined override prompt must NOT contain the base preamble
    // ("## Guidelines"/"You are OxAgent"), but it DOES carry the dynamic
    // tool appendix so tool use keeps working. Tiny model mode is off by
    // default, so the appendix uses the full prompt's heading.
    let combined = system_texts
        .iter()
        .find(|text| text.contains("direct and calm"))
        .unwrap();
    assert!(!combined.contains("## Guidelines"));
    assert!(!combined.contains("You are OxAgent"));
    assert!(combined.contains("## Available Tools"));
}

/// Per-session system-prompt override: metadata
/// `oxmark.system_prompt` beats the agent's resolved prompt on the wire.
#[tokio::test]
async fn session_system_prompt_override_replaces_the_resolved_prompt() {
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.resolved_system_prompt = Some("The agent default prompt.".to_string());

    let llm = Arc::new(ScriptedProvider::new(vec![text_response_with_usage(
        "ok", 1, 1, 2,
    )]));

    let memory = persistent_store(dir.path()).await;
    memory
        .create_session("session".to_string(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    memory
        .update_session_metadata(&"session".to_string(), |meta| {
            shared::types::apply_system_prompt_override(
                meta,
                Some("Session-scoped prompt: be terse."),
            );
        })
        .await
        .unwrap();

    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();
    let response = run_turn(&agent, "session", "hi").await.unwrap();
    assert_eq!(response.content, "ok");

    let seen_messages = llm.messages().await;
    let first_request = seen_messages.first().unwrap();
    let system_texts = first_request
        .iter()
        .filter(|message| message.role == "system")
        .map(|message| message.content.text_content())
        .collect::<Vec<_>>();
    assert!(
        system_texts
            .iter()
            .any(|text| text.contains("Session-scoped prompt: be terse.")),
        "override prompt on the wire: {system_texts:?}"
    );
    assert!(
        !system_texts
            .iter()
            .any(|text| text.contains("The agent default prompt.")),
        "override replaces the resolved prompt: {system_texts:?}"
    );
}

#[tokio::test]
async fn test_inspect_context_reports_prompt_breakdown() {
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.max_history_window = 4;
    config.agent.max_tool_output_chars = 24;
    config.agent.resolved_system_prompt = Some("Sound direct and grounded.".to_string());
    // Make the count cap protective: a tiny window so the
    // 7-message transcript genuinely cannot fit the budget at its average
    // message size, and body-after-prefix scope with a huge cached prefix so
    // the PRESSURE trigger stays quiet and the count gate is what compacts.
    config.agent.loop_config.context_window_tokens = 16;
    config.agent.loop_config.token_limit_scope =
        config::schema::AutoCompactTokenLimitScope::BodyAfterPrefix;

    let llm = Arc::new(ScriptedProvider::new(Vec::new()));
    let memory = persistent_store(dir.path()).await;
    let session_id = "session".to_string();
    {
        let memory = memory.as_ref();
        for idx in 0..6 {
            memory
                .append_message(&session_id, Message::user(format!("question {}", idx)))
                .await;
        }
        memory
            .append_message(
                &session_id,
                Message::tool("abcdefghijklmnopqrstuvwxyz0123456789", "workspace_read"),
            )
            .await;
        memory
            .update_work_state(&session_id, |work| {
                work.goal = Some("Stabilize the rollout".to_string());
                work.guidance.push(SessionGuidance::new(
                    "Incident triage",
                    "Check the latest logs first.",
                    vec!["ops".to_string()],
                ));
                work.checklist.push(ChecklistItem::pending(
                    "Inspect rollout logs",
                    Some("Capture the first timeout"),
                ));
            })
            .await
            .unwrap();
    }

    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();
    agent
        .cached_prefix_tokens
        .write()
        .await
        .insert(session_id.clone(), usize::MAX / 2);
    let report = agent
        .inspect_context(&session_id, "Investigate the rollout timeout")
        .await
        .unwrap();

    assert!(report.total_estimated_tokens > 0);
    // With a custom system prompt set, it fully replaces the built-in base
    // (override mode): the combined override prompt lands in the
    // custom_system_prompt bucket. The system_prompt bucket still reads
    // non-zero — the always-on guardrails message rides it in both modes —
    // but the base itself contributes nothing.
    assert!(report.system_prompt.estimated_tokens > 0);
    assert!(report.custom_system_prompt.estimated_tokens > 0);
    assert!(report.history_summary.estimated_tokens > 0);
    assert!(report.session_brief.estimated_tokens > 0);
    assert!(report.recent_history.message_count > 0);
    assert!(report.current_user.estimated_tokens > 0);
    assert!(report.tool_schemas.message_count > 0);
    assert_eq!(report.history_messages_total, 7);
    assert!(report.history_messages_included <= 5);
    assert!(report.history_messages_summarized > 0);
    assert_eq!(report.history_tool_messages_truncated, 1);
}

#[tokio::test]
async fn test_inspect_context_names_every_injected_brief_section() {
    // Per-section accounting is what makes an expensive section actionable: a
    // workspace turn injects a dozen distinct sections and only their sum was
    // ever visible, so "Briefs: 1.2k" could not say which one grew.
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("AGENTS.md"), "workspace rules\n").unwrap();
    // A source file is what the repository map needs to have anything to name.
    std::fs::write(dir.path().join("lib.rs"), "pub fn serve() {}\n").unwrap();
    let mut config = test_config(dir.path());
    config.agent.workspace = dir.path().to_path_buf();
    let llm = Arc::new(ScriptedProvider::new(Vec::new()));
    let memory = persistent_store(dir.path()).await;
    let session_id = "session".to_string();
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();

    let report = agent
        .inspect_context(&session_id, "fix the failing test in the workspace")
        .await
        .unwrap();

    let names: Vec<&str> = report
        .brief_sections
        .iter()
        .map(|section| section.name.as_str())
        .collect();
    assert!(names.contains(&"Root"), "{names:?}");
    assert!(
        names
            .iter()
            .any(|name| name.starts_with("Instructions from")),
        "{names:?}"
    );
    // The volatile tail reports beside the stable sections, labelled by which
    // cache class it rides.
    assert!(names.contains(&"Repository map"), "{names:?}");
    let map_section = report
        .brief_sections
        .iter()
        .find(|section| section.name == "Repository map")
        .expect("the repo map section");
    assert_eq!(map_section.cache_hint, "volatile");
    let root_section = report
        .brief_sections
        .iter()
        .find(|section| section.name == "Root")
        .expect("the root section");
    assert_eq!(root_section.cache_hint, "stable");

    // Largest-first, so a glance at the report names the expensive section
    // rather than the first one injected.
    let sizes: Vec<usize> = report
        .brief_sections
        .iter()
        .map(|section| section.serialized_chars)
        .collect();
    assert!(sizes.windows(2).all(|pair| pair[0] >= pair[1]), "{sizes:?}");
    for section in &report.brief_sections {
        assert!(section.serialized_chars > 0, "{section:?}");
        assert_eq!(section.estimated_tokens, section.serialized_chars / 4);
    }
}

#[tokio::test]
async fn test_inspect_context_reports_the_workspace_tail_apart_from_the_brief() {
    // The volatile post-history tail is its own reported slice. Folded into
    // the brief it was still counted — but as one number the operator could
    // not act on, because the tail's contributors (`[agent.loop] repo_map`,
    // `project_memory`) are independently switchable from the instruction
    // tiers that make up the brief.
    let dir = tempdir().unwrap();
    // The map needs a source file; an empty workspace produces no map at all.
    std::fs::write(dir.path().join("lib.rs"), "pub fn serve() {}\n").unwrap();
    // A repo instruction file makes this an unambiguous workspace turn, so
    // the brief is built regardless of the message's shape.
    std::fs::write(dir.path().join("AGENTS.md"), "workspace rules\n").unwrap();
    let mut config = test_config(dir.path());
    config.agent.workspace = dir.path().to_path_buf();
    let llm = Arc::new(ScriptedProvider::new(Vec::new()));
    let memory = persistent_store(dir.path()).await;
    let session_id = "session".to_string();
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();

    let report = agent
        .inspect_context(&session_id, "fix the failing test in the workspace")
        .await
        .unwrap();

    assert!(report.workspace_brief.estimated_tokens > 0, "{report:?}");
    assert!(report.workspace_state.estimated_tokens > 0, "{report:?}");
    // Breaking the tail out must not change the total: every reported slice
    // still sums to it. `reasoning` is excluded because it is a sub-component
    // of `recent_history`, not an additional slice.
    let slices = [
        report.system_prompt.estimated_tokens,
        report.custom_system_prompt.estimated_tokens,
        report.history_summary.estimated_tokens,
        report.session_brief.estimated_tokens,
        report.workspace_brief.estimated_tokens,
        report.workspace_state.estimated_tokens,
        report.tool_policy.estimated_tokens,
        report.recent_history.estimated_tokens,
        report.current_user.estimated_tokens,
        report.tool_schemas.estimated_tokens,
    ];
    assert_eq!(
        slices.iter().sum::<usize>(),
        report.total_estimated_tokens,
        "{report:?}"
    );
}

#[tokio::test]
async fn test_inspect_context_reports_reasoning_category() {
    // The reasoning category (v26) is broken out of recent history. When a
    // prior assistant turn carried reasoning, its tokens surface in the
    // `reasoning` section — a sub-component of recent_history, additive with
    // the other categories so the frontend can subtract it out.
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.max_history_window = 4;
    // Re-send reasoning so it rides into the assembled prompt (and is thus
    // counted inside recent_history); the reasoning section breaks that out.
    config.agent.send_reasoning_in_history = true;

    let llm = Arc::new(ScriptedProvider::new(Vec::new()));
    let memory = persistent_store(dir.path()).await;
    let session_id = "session".to_string();
    {
        let memory = memory.as_ref();
        memory
            .append_message(&session_id, Message::user("What is 2+2?"))
            .await;
        let mut assistant = Message::assistant("4");
        // 40 chars of reasoning → 10 tokens at chars/4. Big enough to read
        // clearly off the section estimate (which also counts message JSON).
        assistant.reasoning_content =
            Some("two plus two equals four, that is the answer here".to_string());
        memory.append_message(&session_id, assistant).await;
    }

    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();
    let report = agent
        .inspect_context(&session_id, "and 3+3?")
        .await
        .unwrap();

    // The reasoning section carries the reasoning turn's tokens and count.
    assert!(
        report.reasoning.estimated_tokens > 0,
        "reasoning section must reflect the prior turn's reasoning: {:?}",
        report.reasoning
    );
    assert_eq!(report.reasoning.message_count, 1);
    // Reasoning is a sub-component of recent_history, so recent_history
    // (which serializes the whole message including reasoning) must be at
    // least as large as the reasoning portion.
    assert!(report.recent_history.estimated_tokens >= report.reasoning.estimated_tokens);
}

#[tokio::test]
async fn test_compile_history_omits_reasoning_when_flag_disabled() {
    // With send_reasoning_in_history = false, prior reasoning is NOT copied
    // onto the outbound ChatMessages, so the reasoning category reads 0
    // (it's sourced from the assembled prompt, which carries none of it).
    // Reasoning is still persisted — it just isn't re-sent or counted here.
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.max_history_window = 4;
    config.agent.send_reasoning_in_history = false;

    let llm = Arc::new(ScriptedProvider::new(Vec::new()));
    let memory = persistent_store(dir.path()).await;
    let session_id = "session".to_string();
    {
        let memory = memory.as_ref();
        memory
            .append_message(&session_id, Message::user("What is 2+2?"))
            .await;
        let mut assistant = Message::assistant("4");
        assistant.reasoning_content = Some("reasoning that should not be re-sent".to_string());
        memory.append_message(&session_id, assistant).await;
    }

    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();
    let report = agent
        .inspect_context(&session_id, "and 3+3?")
        .await
        .unwrap();
    // With the flag off, the assembled prompt carries no reasoning, so the
    // reasoning category — a sub-component of that prompt — is zero.
    assert_eq!(
        report.reasoning.estimated_tokens, 0,
        "reasoning must not be counted when re-send is disabled: {:?}",
        report.reasoning
    );
    assert_eq!(report.reasoning.message_count, 0);
}

#[tokio::test]
async fn test_session_override_beats_config_default() {
    // The per-session override (oxmark.send_reasoning_in_history) takes
    // precedence over the agent config default. Config says true (re-send);
    // a session override of false must suppress reasoning in the assembled
    // prompt — proving the cascade (session → provider config → default)
    // resolves at the runner's async boundary and threads into the sync
    // compile_history helper.
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.max_history_window = 4;
    config.agent.send_reasoning_in_history = true; // config default = on

    let llm = Arc::new(ScriptedProvider::new(Vec::new()));
    let memory = persistent_store(dir.path()).await;
    let session_id = "session".to_string();
    {
        let memory = memory.as_ref();
        memory
            .append_message(&session_id, Message::user("What is 2+2?"))
            .await;
        let mut assistant = Message::assistant("4");
        assistant.reasoning_content =
            Some("reasoning that the override should suppress".to_string());
        memory.append_message(&session_id, assistant).await;
        // Pin a per-session override that flips the config default off.
        memory
            .update_session_metadata(&session_id, |meta| {
                shared::types::apply_send_reasoning_in_history(meta, Some(false));
            })
            .await
            .unwrap();
    }

    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();
    let report = agent
        .inspect_context(&session_id, "and 3+3?")
        .await
        .unwrap();
    // The override wins: reasoning is NOT re-sent, so the category is zero
    // despite config.send_reasoning_in_history = true.
    assert_eq!(
        report.reasoning.estimated_tokens, 0,
        "session override (false) must beat config default (true): {:?}",
        report.reasoning
    );
}

#[tokio::test]
async fn test_process_message_with_attachments_uses_multimodal_current_turn() {
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());
    std::fs::create_dir_all(dir.path().join(".oxagent/uploads")).unwrap();
    std::fs::write(dir.path().join(".oxagent/uploads/diagram.png"), b"png").unwrap();

    let llm = Arc::new(ScriptedProvider::new(vec![text_response_with_usage(
        "I can use the attachments.",
        1,
        1,
        2,
    )]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm.clone(), Arc::clone(&memory))
        .await
        .unwrap();

    let attachments = vec![MessageAttachment {
        kind: AttachmentKind::Image,
        name: "diagram.png".to_string(),
        path: ".oxagent/uploads/diagram.png".to_string(),
        mime_type: Some("image/png".to_string()),
        text_excerpt: None,
    }];

    let response = agent
        .process_message_with_attachments(
            "session".to_string(),
            "Summarize the upload",
            &attachments,
            "cli",
            None,
            None,
        )
        .await
        .unwrap();

    assert_eq!(response.content, "I can use the attachments.");

    let seen_messages = llm.messages().await;
    let first_request = seen_messages.first().unwrap();
    let user_message = first_request.last().unwrap();
    let user_text = user_message.content.text_content();
    assert!(user_text.contains("Inline image instruction"));
    assert!(user_text.contains("Inspect them directly"));
    assert!(user_text.contains("Attached files for context"));
    assert!(user_text.contains("diagram.png"));
    assert!(user_message.content.has_images());

    // The current turn carries the image itself (multimodal), and an image
    // turn is an ordinary agentic turn: it keeps its tool surface.
    let seen_tools = llm.tools().await;
    assert!(seen_tools[0].iter().any(|tool| tool == "read"));

    let stored = memory.get_history(&"session".to_string()).await.to_vec();
    assert_eq!(stored.first().unwrap().attachments.len(), 1);
}

#[tokio::test]
async fn audio_refusal_keeps_images_and_prevents_repeated_audio_uploads() {
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.inline_images = true;
    config.agent.inline_audio = true;
    let attachments = [
        (AttachmentKind::Image, "plot.png"),
        (AttachmentKind::Audio, "hit.wav"),
    ]
    .map(|(kind, name)| {
        std::fs::write(dir.path().join(name), b"test").unwrap();
        MessageAttachment {
            kind,
            name: name.into(),
            path: name.into(),
            mime_type: None,
            text_excerpt: None,
        }
    });
    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response("", vec![tool_call("again", "listen_audio", serde_json::json!({"path":"hit.wav"}))]),
        text_response("From the plot only."),
    ]).with_errors(vec![Error::Llm(
        "422 Unprocessable Entity: messages[5].content[1]: unknown variant `input_audio`, expected one of `text`, `image_url`, `file`".into(),
    )]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm.clone(), memory.clone())
        .await
        .unwrap();
    agent
        .process_message_with_attachments(
            "mixed".into(),
            "Compare the two.",
            &attachments,
            "cli",
            None,
            None,
        )
        .await
        .unwrap();
    let seen = llm.messages().await;
    assert_eq!(seen.len(), 3);
    for (index, request) in seen.iter().enumerate() {
        assert!(request.iter().any(|message| message.content.has_images()));
        let has_audio = request.iter().any(|message| matches!(
            &message.content, llm_providers::MessageContent::MultiModal(parts)
            if parts.iter().any(|part| matches!(part, llm_providers::ContentPart::InputAudio { .. }))
        ));
        assert_eq!(has_audio, index == 0);
        if index > 0 {
            assert!(request
                .iter()
                .any(|message| message.content.text_content().contains("Audio unavailable")));
        }
    }
    let notes = memory
        .read_agent_run_events_by_name("oxloop.media.audio_removed_retry".into(), 10)
        .await
        .unwrap();
    assert_eq!(notes.len(), 1);
}

#[tokio::test]
async fn a_content_type_refusal_degrades_the_run_to_text_only() {
    // A text-only endpoint answers the image part with GLM's `1210`
    // (`content.type is invalid`). The media was context, not the request's
    // purpose, so the run continues without it and says so — instead of dying
    // whole after paying for its input (three runs did on 2026-10-20/11-15/11-19).
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.inline_images = true;
    std::fs::create_dir_all(dir.path().join(".oxagent/uploads")).unwrap();
    std::fs::write(dir.path().join(".oxagent/uploads/diagram.png"), b"png").unwrap();

    let llm = Arc::new(
        ScriptedProvider::new(vec![text_response("Answering from the text alone.")]).with_errors(vec![
            Error::Llm(
                "400 Bad Request: {\"error\":{\"code\":\"1210\",\"message\":\"content.type is invalid\"}}"
                    .to_string(),
            ),
        ]),
    );
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm.clone(), Arc::clone(&memory))
        .await
        .unwrap();

    let attachments = vec![MessageAttachment {
        kind: AttachmentKind::Image,
        name: "diagram.png".to_string(),
        path: ".oxagent/uploads/diagram.png".to_string(),
        mime_type: Some("image/png".to_string()),
        text_excerpt: None,
    }];
    let response = agent
        .process_message_with_attachments(
            "media-refusal".to_string(),
            "What is in the upload?",
            &attachments,
            "cli",
            None,
            None,
        )
        .await
        .unwrap();

    assert_eq!(response.content, "Answering from the text alone.");
    let seen = llm.messages().await;
    assert_eq!(
        seen.len(),
        2,
        "one refused attempt + one text-only retry, never a third"
    );
    assert!(
        seen[0].iter().any(|message| message.content.has_images()),
        "the first attempt must still carry the image — the refusal is what teaches us"
    );
    assert!(
        !seen[1].iter().any(|message| message.content.has_images()),
        "the retry must carry no media part at all"
    );
    let notes = memory
        .read_agent_run_events_by_name("oxloop.media.text_only_retry".to_string(), 10)
        .await
        .unwrap();
    assert_eq!(notes.len(), 1, "exactly one operator-visible note per run");
    assert!(
        notes[0].message.contains("text-only"),
        "the note names the degradation: {}",
        notes[0].message
    );
}

#[tokio::test]
async fn test_benchmark_message_with_attachments_reaches_model_as_multimodal() {
    // A benchmark task that carries image attachments must reach the model
    // as inline multimodal content. This mirrors the path
    // `AgentPool::process_benchmark_message` now routes through
    // (`process_message_with_attachments_and_route_context`): the scoped
    // config forces `inline_images` on, and the attachments are read from
    // the session workspace and base64-encoded into `image_url` parts.
    let dir = tempdir().unwrap();
    let mut config = config::Config::default();
    // Simulate the benchmark scoper forcing inline_images on for a vision
    // task even when the base config defaults it off.
    config.agent.inline_images = true;
    config.agent.workspace = dir.path().to_path_buf();
    std::fs::create_dir_all(dir.path().join("fixtures")).unwrap();
    std::fs::write(dir.path().join("fixtures/chart.png"), b"png").unwrap();

    let llm = Arc::new(ScriptedProvider::new(vec![text_response_with_usage(
        "The chart shows a rising trend.",
        1,
        1,
        2,
    )]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm.clone(), Arc::clone(&memory))
        .await
        .unwrap();

    let attachments = vec![MessageAttachment {
        kind: AttachmentKind::Image,
        name: "chart.png".to_string(),
        path: "fixtures/chart.png".to_string(),
        mime_type: Some("image/png".to_string()),
        text_excerpt: None,
    }];

    let response = agent
        .process_message_with_attachments_and_route_context(
            "benchmark-session".to_string(),
            "Describe the attached chart.",
            &attachments,
            "benchmark",
            Some("benchmark"),
            None,
            None,
        )
        .await
        .unwrap();

    assert_eq!(response.content, "The chart shows a rising trend.");

    let seen_messages = llm.messages().await;
    let first_request = seen_messages.first().unwrap();
    let user_message = first_request.last().unwrap();
    // The image reached the model as a multimodal content part.
    assert!(
        user_message.content.has_images(),
        "benchmark image attachment must reach the model as a multimodal part"
    );
    let text = user_message.content.text_content();
    assert!(text.contains("Describe the attached chart."));
}

#[tokio::test]
async fn test_image_attachment_path_must_stay_inside_workspace() {
    let dir = tempdir().unwrap();
    let outside = tempdir().unwrap();
    let outside_image = outside.path().join("outside.png");
    std::fs::write(&outside_image, b"png").unwrap();

    let config = test_config(dir.path());

    let llm = Arc::new(ScriptedProvider::new(vec![]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();

    let error = agent
        .process_message_with_attachments(
            "session".to_string(),
            "Inspect this image",
            &[MessageAttachment {
                kind: AttachmentKind::Image,
                name: "outside.png".to_string(),
                path: outside_image.to_string_lossy().to_string(),
                mime_type: Some("image/png".to_string()),
                text_excerpt: None,
            }],
            "cli",
            None,
            None,
        )
        .await
        .unwrap_err();

    assert!(error.to_string().contains("outside workspace"));
}

#[tokio::test]
async fn test_image_attachment_excerpt_avoids_vision_tool() {
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());
    std::fs::create_dir_all(dir.path().join(".oxagent/uploads")).unwrap();
    std::fs::write(dir.path().join(".oxagent/uploads/screenshot.jpg"), b"jpg").unwrap();

    let llm = Arc::new(ScriptedProvider::new(vec![text_response_with_usage(
        "I can read the screenshot text.",
        1,
        1,
        2,
    )]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm.clone(), Arc::clone(&memory))
        .await
        .unwrap();

    let attachments = vec![MessageAttachment {
        kind: AttachmentKind::Image,
        name: "screenshot.jpg".to_string(),
        path: ".oxagent/uploads/screenshot.jpg".to_string(),
        mime_type: Some("image/jpeg".to_string()),
        text_excerpt: Some("Dialog says request timed out.".to_string()),
    }];

    let response = agent
        .process_message_with_attachments(
            "session".to_string(),
            "What is the error?",
            &attachments,
            "cli",
            None,
            None,
        )
        .await
        .unwrap();

    assert_eq!(response.content, "I can read the screenshot text.");

    let seen_messages = llm.messages().await;
    let first_request = seen_messages.first().unwrap();
    let user_message = first_request.last().unwrap();
    let user_text = user_message.content.text_content();
    // OCR text excerpt must NOT leak into the prompt when the image is
    // embedded inline — the model should inspect the actual image pixels.
    assert!(!user_text.contains("Extracted text from the attachment"));
    assert!(!user_text.contains("request timed out"));
    assert!(user_text.contains("screenshot.jpg"));
    assert!(user_message.content.has_images());

    // The image rides inline as pixels and the turn keeps its tool surface, so
    // the model can act on what it just looked at.
    let seen_tools = llm.tools().await;
    assert!(seen_tools[0].iter().any(|tool| tool == "read"));
}

#[tokio::test]
async fn test_inline_image_turn_keeps_web_tools_available_for_search() {
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());
    std::fs::create_dir_all(dir.path().join(".oxagent/uploads")).unwrap();
    std::fs::write(dir.path().join(".oxagent/uploads/object.jpg"), b"jpg").unwrap();

    // A final report, not a narration of intent — the narration nudge holds
    // zero-work "I'll …" answers, and this test scripts exactly one turn.
    let llm = Arc::new(ScriptedProvider::new(vec![text_response_with_usage(
        "The image is a tiny red placeholder JPEG; nothing more to look up.",
        1,
        1,
        2,
    )]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();

    let attachments = vec![MessageAttachment {
        kind: AttachmentKind::Image,
        name: "object.jpg".to_string(),
        path: ".oxagent/uploads/object.jpg".to_string(),
        mime_type: Some("image/jpeg".to_string()),
        text_excerpt: None,
    }];

    agent
        .process_message_with_attachments(
            "session".to_string(),
            "What is this? Search the web for more info.",
            &attachments,
            "cli",
            None,
            None,
        )
        .await
        .unwrap();

    let seen_tools = llm.tools().await;
    assert!(seen_tools[0].iter().any(|tool| tool == "web_fetch"));
    assert!(!seen_tools[0].iter().any(|tool| tool == "removed.tool"));
}

#[tokio::test]
async fn test_inline_image_turn_keeps_the_tool_surface_without_search_keywords() {
    // An image turn carries the full tool surface — an image is context, not a
    // restriction, so "attach a screenshot, then fix what it shows" stays one
    // agentic turn. Only an explicit pure-vision run drops it
    // (`allow_tools_on_image_turns = false`, which is what a benchmark cell's
    // per-task column sets).
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());
    std::fs::create_dir_all(dir.path().join(".oxagent/uploads")).unwrap();
    std::fs::write(dir.path().join(".oxagent/uploads/composer.png"), b"png").unwrap();

    let llm = Arc::new(ScriptedProvider::new(vec![text_response_with_usage(
        "Fixed the glyph.",
        1,
        1,
        2,
    )]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();
    let observed = Arc::new(StdMutex::new(Vec::new()));
    record_oxloop_events(&agent, &observed).await;

    let attachments = vec![MessageAttachment {
        kind: AttachmentKind::Image,
        name: "composer.png".to_string(),
        path: ".oxagent/uploads/composer.png".to_string(),
        mime_type: Some("image/png".to_string()),
        text_excerpt: None,
    }];

    agent
        .process_message_with_attachments(
            "session".to_string(),
            "Fix this composer and merge to main.",
            &attachments,
            "cli",
            None,
            None,
        )
        .await
        .unwrap();

    let seen_tools = llm.tools().await;
    assert!(
        seen_tools[0].iter().any(|tool| tool == "process_exec"),
        "an image turn must keep the tool surface without search keywords — got {:?}",
        seen_tools[0]
    );
    assert!(
        !saw_event(&observed, "oxloop.tools.vision_only"),
        "an agentic image turn must not be marked vision-only"
    );
}

#[tokio::test]
async fn test_pure_vision_turn_drops_the_tool_surface_explicitly() {
    // The opt-out still works: a run that asks for a pure single-shot vision
    // turn keeps no tools at all, so a vision cell measures the model and not
    // its tool use.
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.allow_tools_on_image_turns = false;
    std::fs::create_dir_all(dir.path().join(".oxagent/uploads")).unwrap();
    std::fs::write(dir.path().join(".oxagent/uploads/object.jpg"), b"jpg").unwrap();

    let llm = Arc::new(ScriptedProvider::new(vec![text_response_with_usage(
        "A tiny red placeholder.",
        1,
        1,
        2,
    )]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();

    let attachments = vec![MessageAttachment {
        kind: AttachmentKind::Image,
        name: "object.jpg".to_string(),
        path: ".oxagent/uploads/object.jpg".to_string(),
        mime_type: Some("image/jpeg".to_string()),
        text_excerpt: None,
    }];

    agent
        .process_message_with_attachments(
            "session".to_string(),
            "What is this?",
            &attachments,
            "cli",
            None,
            None,
        )
        .await
        .unwrap();

    let seen_tools = llm.tools().await;
    assert!(
        seen_tools[0].is_empty(),
        "allow_tools_on_image_turns = false must still drop the tool surface"
    );
}

#[tokio::test]
async fn test_pure_vision_turn_keeps_the_prompt_tool_index_in_step_with_the_wire() {
    // The tool index must agree with the wire surface: a vision-only turn
    // drops tools from both. An index that advertises a tool the wire dropped
    // is a tool the model reads and then calls into a rejection.
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.allow_tools_on_image_turns = false;
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(
        Arc::new(config),
        Arc::new(ScriptedProvider::new(vec![])),
        memory,
    )
    .await
    .unwrap();

    let mut overrides = SessionOverrides::from_config(&agent.config);
    let vision_only = agent.build_overridden_system_prompt("Be careful.", &overrides);
    assert!(
        vision_only.contains("process_exec"),
        "control: the tool index lists tools when the run is not a vision-only turn"
    );

    overrides.image_turn_vision_only = true;
    let pure_vision = agent.build_overridden_system_prompt("Be careful.", &overrides);
    assert!(
        !pure_vision.contains("process_exec"),
        "a vision-only turn must drop the tool index too, not just the wire"
    );
    assert!(
        pure_vision.contains("pure-vision run"),
        "a vision-only override prompt must say why the index is empty"
    );
}

#[tokio::test]
async fn test_pure_vision_base_prompts_render_a_notice_not_a_tool_index() {
    // The built-in base prompts must keep the tool index in step with the
    // wire as well: a vision-only run's index that still named tools sent the
    // model calling them into "No tools are registered for this run."
    // rejections. Both modes render the vision-only notice instead.
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(
        Arc::new(config),
        Arc::new(ScriptedProvider::new(vec![])),
        memory,
    )
    .await
    .unwrap();

    let mut overrides = SessionOverrides::from_config(&agent.config);
    let full = agent.build_system_prompt(&overrides);
    assert!(
        full.contains("process_exec"),
        "control: the full base prompt lists tools outside vision-only runs"
    );

    overrides.image_turn_vision_only = true;
    let full_vision = agent.build_system_prompt(&overrides);
    assert!(
        !full_vision.contains("process_exec"),
        "a vision-only full base prompt must not advertise tools"
    );
    assert!(
        full_vision.contains("pure-vision run"),
        "a vision-only full base prompt must say why the index is empty"
    );

    overrides.compact_mode = true;
    let compact_vision = agent.build_system_prompt(&overrides);
    assert!(
        !compact_vision.contains("process_exec"),
        "a vision-only compact base prompt must not advertise tools"
    );
    assert!(
        compact_vision.contains("pure-vision run"),
        "a vision-only compact base prompt must say why the index is empty"
    );
}

#[tokio::test]
async fn test_pure_vision_run_emits_a_durable_vision_only_event() {
    // A tool-less image run is otherwise silent — the model's prose is the
    // only record that the surface was withheld. The run-start
    // `oxloop.tools.vision_only` event makes such a run one event-log query.
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.allow_tools_on_image_turns = false;
    std::fs::create_dir_all(dir.path().join(".oxagent/uploads")).unwrap();
    std::fs::write(dir.path().join(".oxagent/uploads/object.jpg"), b"jpg").unwrap();

    let llm = Arc::new(ScriptedProvider::new(vec![text_response_with_usage(
        "A tiny red placeholder.",
        1,
        1,
        2,
    )]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();
    let observed = Arc::new(StdMutex::new(Vec::new()));
    record_oxloop_events(&agent, &observed).await;

    let attachments = vec![MessageAttachment {
        kind: AttachmentKind::Image,
        name: "object.jpg".to_string(),
        path: ".oxagent/uploads/object.jpg".to_string(),
        mime_type: Some("image/jpeg".to_string()),
        text_excerpt: None,
    }];

    agent
        .process_message_with_attachments(
            "session".to_string(),
            "What is this?",
            &attachments,
            "cli",
            None,
            None,
        )
        .await
        .unwrap();

    assert!(
        saw_event(&observed, "oxloop.tools.vision_only"),
        "a pure-vision run must persist the vision-only event"
    );
}

#[tokio::test]
async fn test_allow_tools_on_image_turns_keeps_tools_for_non_search_messages() {
    // By default the agent disables tools on image turns unless the message
    // reads like a search task. `agent.allow_tools_on_image_turns` overrides
    // that so an agentic-vision turn ("look at this, then act") keeps its
    // tool surface even when the message has no search/web keywords.
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.allow_tools_on_image_turns = true;
    std::fs::create_dir_all(dir.path().join(".oxagent/uploads")).unwrap();
    std::fs::write(dir.path().join(".oxagent/uploads/diagram.png"), b"png").unwrap();

    let llm = Arc::new(ScriptedProvider::new(vec![text_response_with_usage(
        "Done.", 1, 1, 2,
    )]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();

    let attachments = vec![MessageAttachment {
        kind: AttachmentKind::Image,
        name: "diagram.png".to_string(),
        path: ".oxagent/uploads/diagram.png".to_string(),
        mime_type: Some("image/png".to_string()),
        text_excerpt: None,
    }];

    // No search/web keywords — without the override, tools would be dropped.
    agent
        .process_message_with_attachments(
            "session".to_string(),
            "Describe this architecture diagram.",
            &attachments,
            "cli",
            None,
            None,
        )
        .await
        .unwrap();

    let seen_tools = llm.tools().await;
    assert!(
        seen_tools[0].iter().any(|tool| tool == "web_fetch"),
        "allow_tools_on_image_turns must keep tools available on image turns"
    );
}

#[tokio::test]
async fn listen_audio_clip_reaches_the_next_request_as_an_input_audio_part() {
    // The capture→hearing loop end to end: the model calls `listen_audio`, the
    // tool returns the clip in `data["audio"]`, and the runner re-sends it on
    // the next request as an `input_audio` part. A tool that handed back only a
    // path would leave "judge this sample" as prose about bytes nobody heard.
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.inline_audio = true;
    std::fs::write(dir.path().join("hit.wav"), b"RIFF....WAVEfmt ").unwrap();

    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response(
            "",
            vec![tool_call(
                "call-audio",
                "listen_audio",
                serde_json::json!({"path": "hit.wav"}),
            )],
        ),
        text_response("Bright attack, long tail."),
    ]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();

    agent
        .process_message(
            "session".to_string(),
            "Judge the sample.",
            "cli",
            None,
            None,
        )
        .await
        .unwrap();

    let seen = llm.messages().await;
    let second = seen
        .get(1)
        .expect("a tool turn issues a second request carrying the clip");
    let mut clips: Vec<(String, String)> = Vec::new();
    for message in second {
        if let llm_providers::MessageContent::MultiModal(parts) = &message.content {
            for part in parts {
                if let llm_providers::ContentPart::InputAudio { input_audio } = part {
                    clips.push((input_audio.data.clone(), input_audio.format.clone()));
                }
            }
        }
    }
    assert_eq!(
        clips.len(),
        1,
        "the clip must ride the next request exactly once, got {clips:?}"
    );
    assert_eq!(clips[0].1, "wav");
    assert!(
        !clips[0].0.starts_with("data:"),
        "`input_audio` takes bare base64 — a data URI prefix would be sent verbatim"
    );
    let decoded = base64::prelude::BASE64_STANDARD
        .decode(&clips[0].0)
        .expect("the wire payload is valid base64");
    assert_eq!(decoded, b"RIFF....WAVEfmt ");
}

#[tokio::test]
async fn test_follow_up_after_image_turn_uses_current_tool_kernel() {
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());

    let llm = Arc::new(ScriptedProvider::new(vec![text_response_with_usage(
        "I can search for more info.",
        1,
        1,
        2,
    )]));
    let memory = persistent_store(dir.path()).await;
    {
        let memory = memory.as_ref();
        memory
            .append_message(
                &"session".to_string(),
                Message::user_with_attachments(
                    "What is this?",
                    vec![MessageAttachment {
                        kind: AttachmentKind::Image,
                        name: "object.jpg".to_string(),
                        path: ".oxagent/uploads/object.jpg".to_string(),
                        mime_type: Some("image/jpeg".to_string()),
                        text_excerpt: None,
                    }],
                ),
            )
            .await;
        memory
            .append_message(
                &"session".to_string(),
                Message::assistant("It looks like a toy."),
            )
            .await;
    }

    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();

    agent
        .process_message(
            "session".to_string(),
            "Search online for more info about it.",
            "cli",
            None,
            None,
        )
        .await
        .unwrap();

    let seen_tools = llm.tools().await;
    assert!(seen_tools[0].iter().any(|tool| tool == "web_fetch"));
    assert!(!seen_tools[0].iter().any(|tool| tool == "removed.tool"));
}

#[tokio::test]
async fn test_inline_image_turn_rejects_unavailable_tool_call() {
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());
    std::fs::create_dir_all(dir.path().join(".oxagent/uploads")).unwrap();
    std::fs::write(dir.path().join(".oxagent/uploads/colors.jpg"), b"jpg").unwrap();

    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response_with_usage(
            "I'll inspect it with a tool.",
            vec![tool_call(
                "call-1",
                "removed.tool",
                json!({
                    "image_path": "colors.jpg",
                    "prompt": "Describe the colors."
                }),
            )],
            1,
            1,
            2,
        ),
        text_response_with_usage("red, blue", 1, 1, 2),
    ]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, Arc::clone(&memory))
        .await
        .unwrap();

    let attachments = vec![MessageAttachment {
        kind: AttachmentKind::Image,
        name: "colors.jpg".to_string(),
        path: ".oxagent/uploads/colors.jpg".to_string(),
        mime_type: Some("image/jpeg".to_string()),
        text_excerpt: None,
    }];

    let response = agent
        .process_message_with_attachments(
            "session".to_string(),
            "What are the two colors from left to right?",
            &attachments,
            "cli",
            None,
            None,
        )
        .await
        .unwrap();

    assert_eq!(response.content, "red, blue");

    let history = memory.get_history(&"session".to_string()).await.to_vec();
    let tool_message = history
        .iter()
        .find(|message| message.role == MessageRole::Tool)
        .unwrap();
    assert!(tool_message.content.contains("is not available"));
    assert_eq!(
        tool_message
            .tool_results
            .as_ref()
            .and_then(|results| results.first())
            .and_then(|result| result.error.as_deref()),
        Some("tool_not_available")
    );
}

#[tokio::test]
async fn test_undeclared_tool_call_does_not_change_tool_surface() {
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());

    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response_with_usage(
            "I need to delete a memory.",
            vec![tool_call("call-1", "removed.tool", json!({}))],
            1,
            1,
            2,
        ),
        text_response_with_usage("Recovered with broader tools.", 1, 1, 2),
    ]));

    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();

    let response = run_turn(&agent, "session", "hello").await.unwrap();

    assert_eq!(response.content, "Recovered with broader tools.");
    let seen_tools = llm.tools().await;
    assert_eq!(seen_tools.len(), 2);
    assert!(!seen_tools[0].iter().any(|tool| tool == "removed.tool"));
    assert_eq!(seen_tools[0], seen_tools[1]);
}

/// A run that edits source while the workspace has test suites it
/// never executed gets held ONCE at completion — the nudge names the suites,
/// the run continues, and after an executed suite the final answer is honored.
#[tokio::test]
async fn verification_nudge_holds_completion_until_a_suite_runs() {
    let workspace = tempdir().unwrap();
    std::fs::create_dir(workspace.path().join("test")).unwrap();
    std::fs::write(workspace.path().join("test/verify.mjs"), "suite").unwrap();
    std::fs::create_dir(workspace.path().join("src")).unwrap();
    let mut config = test_config(workspace.path());
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    config.security.sandbox_mode = config::SandboxMode::FullAccess;

    let llm = Arc::new(ScriptedProvider::new(vec![
        // 1. edit source
        tool_response(
            "editing",
            vec![tool_call(
                "write-1",
                "write",
                json!({"path": "src/thing.js", "content": "x"}),
            )],
        ),
        // 2. run a self-authored check (the F23 shape: verification that is
        // not the repo's existing suite)
        tool_response(
            "checking",
            vec![tool_call(
                "exec-1",
                "process_exec",
                json!({
                    "command": "node",
                    "args": ["scripts/check.js"]
                }),
            )],
        ),
        // 3. final answer → the nudge holds completion once
        text_response("Done."),
        // 4. after the nudge: run the existing suite
        tool_response(
            "running the suite",
            vec![tool_call(
                "exec-2",
                "process_exec",
                json!({
                    "command": "node",
                    "args": ["test/verify.mjs"]
                }),
            )],
        ),
        // 5. final answer honored
        text_response("Done — suite green."),
    ]));
    let memory = persistent_store(workspace.path()).await;
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();
    let observed_events = Arc::new(StdMutex::new(Vec::new()));
    record_oxloop_events(&agent, &observed_events).await;

    let response = run_turn(&agent, "session", "do the thing").await.unwrap();

    assert_eq!(
        response.content, "Done — suite green.",
        "after the nudge and a real suite run, the final answer is honored"
    );
    assert_eq!(llm.messages().await.len(), 5, "all five turns ran");
    assert!(
        saw_event(&observed_events, "oxloop.verification.nudge"),
        "the verification nudge must have fired"
    );
}

/// The nudge's silent side: a run that already executed a test-ish command is
/// never held — the nudge targets unrun suites, not verification itself.
#[tokio::test]
async fn verification_nudge_stays_silent_when_a_suite_was_run() {
    let workspace = tempdir().unwrap();
    std::fs::create_dir(workspace.path().join("test")).unwrap();
    std::fs::write(workspace.path().join("test/verify.mjs"), "suite").unwrap();
    std::fs::create_dir(workspace.path().join("src")).unwrap();
    let mut config = test_config(workspace.path());
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    config.security.sandbox_mode = config::SandboxMode::FullAccess;

    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response(
            "editing",
            vec![tool_call(
                "write-1",
                "write",
                json!({"path": "src/thing.js", "content": "x"}),
            )],
        ),
        tool_response(
            "running the suite",
            vec![tool_call(
                "exec-1",
                "process_exec",
                json!({
                    "command": "node",
                    "args": ["test/verify.mjs"]
                }),
            )],
        ),
        text_response("Done — suite green."),
    ]));
    let memory = persistent_store(workspace.path()).await;
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();
    let observed_events = Arc::new(StdMutex::new(Vec::new()));
    record_oxloop_events(&agent, &observed_events).await;

    let response = run_turn(&agent, "session", "do the thing").await.unwrap();

    assert_eq!(response.content, "Done — suite green.");
    assert_eq!(llm.messages().await.len(), 3, "no extra turn injected");
    assert!(
        !saw_event(&observed_events, "oxloop.verification.nudge"),
        "a run that executed the suite must not be nudged"
    );
}

/// Ledger-only runs must not be held by the verification nudge either: the
/// nudge arms on source edits, and harness bookkeeping under `.oxagent/` is
/// Not source. The audit-loop wrote only its ledger;
/// a final answer in that shape must sail through.
#[tokio::test]
async fn verification_nudge_stays_silent_for_harness_only_writes() {
    let workspace = tempdir().unwrap();
    std::fs::create_dir(workspace.path().join("test")).unwrap();
    std::fs::write(workspace.path().join("test/verify.mjs"), "suite").unwrap();
    let mut config = test_config(workspace.path());
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    config.security.sandbox_mode = config::SandboxMode::FullAccess;

    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response(
            "recording",
            vec![tool_call(
                "write-1",
                "write",
                json!({
                    "path": ".oxagent/experiments/runs/r1/ledger.jsonl",
                    "content": "{\"iter\": 1}\n",
                }),
            )],
        ),
        text_response("Ledger updated."),
    ]));
    let memory = persistent_store(workspace.path()).await;
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();

    let response = run_turn(&agent, "session", "keep the ledger")
        .await
        .unwrap();

    assert_eq!(response.content, "Ledger updated.");
    assert_eq!(
        llm.messages().await.len(),
        2,
        "a ledger-only run must not be held for unrun suites"
    );
}

/// A zero-work run (no tool calls, no changes) whose
/// final prose reads as a mid-thought "here's what I'm about to do" narration
/// is held ONCE and asked for an actual report; the follow-up answer is then
/// honored. A genuine report with zero work is never held.
#[tokio::test]
async fn narration_nudge_holds_a_zero_work_run_until_it_reports() {
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    // This fixture pins handholding-only gate machinery (A3): set the
    // posture so the test doesn't ride the interactive default.
    config.agent.loop_config.posture = config::Posture::Handholding;
    config.agent.loop_config.narration_nudge = true;

    let llm = Arc::new(ScriptedProvider::new(vec![
        // Turn 1: mid-thought narration as the final answer (the shape
        // — truncated exactly there, provider or model side).
        text_response("Quick read of the combat config to size the test correctly, then I'll make"),
        // Turn 2: the actual report — honored.
        text_response("Done — measured: combat 1.41 → 0.57 ms/frame; nothing else changed."),
    ]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();
    let observed_events = Arc::new(StdMutex::new(Vec::new()));
    record_oxloop_events(&agent, &observed_events).await;

    let response = run_turn(&agent, "session", "do the thing").await.unwrap();

    assert_eq!(
        response.content,
        "Done — measured: combat 1.41 → 0.57 ms/frame; nothing else changed."
    );
    assert_eq!(
        llm.messages().await.len(),
        2,
        "one hold, one honored answer"
    );
    assert!(
        saw_event(&observed_events, "oxloop.narration.nudge"),
        "the narration nudge must have fired"
    );
}

#[tokio::test]
async fn narration_nudge_stays_silent_on_a_genuine_report() {
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.loop_config.narration_nudge = true;

    let llm = Arc::new(ScriptedProvider::new(vec![text_response(
        "Nothing to do: the working tree is already clean and no changes were requested.",
    )]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();
    let observed_events = Arc::new(StdMutex::new(Vec::new()));
    record_oxloop_events(&agent, &observed_events).await;

    let response = run_turn(&agent, "session", "status check").await.unwrap();

    assert_eq!(llm.messages().await.len(), 1, "answer honored immediately");
    assert!(
        !saw_event(&observed_events, "oxloop.narration.nudge"),
        "a genuine report must not be held"
    );
    assert_eq!(
        response.content,
        "Nothing to do: the working tree is already clean and no changes were requested."
    );
}

/// Final: a drifting model can launder the per-turn
/// streak reset with ONE fresh needle per turn — a fresh grep mixed into every
/// turn of same-file re-reads burns the whole budget with the guard silent
/// (one run burned 76 calls that way). The cumulative repeated-evidence counter
/// catches the pattern: fresh evidence does not erase accumulated repeats.
#[tokio::test]
async fn inspection_laundering_with_fresh_needles_still_nudges() {
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("units.js"), "// big file\n".repeat(200)).unwrap();
    let mut config = config::Config::default();
    // The grace is under test separately; these tests pin the nudge machinery itself.
    config.agent.loop_config.inspection_grace_seconds = 0;
    config.agent.workspace = dir.path().to_path_buf();

    let windowed_read = |id: &str, start: usize| {
        tool_call(id, "read", json!({"path": "units.js", "start_line": start}))
    };
    let fresh_grep =
        |needle: &str| tool_call(format!("grep-{needle}"), "grep", json!({"query": needle}));
    let mut responses = Vec::new();
    for turn in 0..5usize {
        let mut calls = vec![windowed_read(&format!("read-{turn}"), turn + 1)];
        if turn >= 1 {
            // The laundering needle: a genuinely fresh grep every turn.
            calls.push(fresh_grep(&format!("needle_{turn}")));
        }
        responses.push(ChatResponse {
            content: "inspecting".to_string(),
            reasoning_content: None,
            tool_calls: Some(calls),
            finish_reason: Some("tool_calls".to_string()),
            usage: TokenUsage::default(),
        });
    }
    responses.push(text_response(
        "I have re-read this file enough — acting now.",
    ));
    let llm = Arc::new(ScriptedProvider::new(responses));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();
    let observed_events = Arc::new(StdMutex::new(Vec::new()));
    record_oxloop_events(&agent, &observed_events).await;

    let response = run_turn(&agent, "session", "make the change")
        .await
        .unwrap();

    assert_eq!(
        response.content,
        "I have re-read this file enough — acting now."
    );
    assert!(
        saw_event(&observed_events, "oxloop.inspection.nudge"),
        "one fresh needle per turn must not launder the accumulated re-reads"
    );
}

/// The counter's reset is progress-shaped: a legitimate read → edit → re-read
/// verify loop never accumulates repeats across the edit.
#[tokio::test]
async fn inspection_repeat_counter_resets_after_real_progress() {
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("units.js"), "// file\n").unwrap();
    let mut config = test_config(dir.path());
    config.security.approval_policy = config::ApprovalPolicy::Unattended;

    let windowed_read = |id: &str, start: usize| {
        tool_call(id, "read", json!({"path": "units.js", "start_line": start}))
    };
    let write_call = |id: &str| {
        tool_call(
            id,
            "write",
            json!({"path": "units.js", "content": "// edited\n"}),
        )
    };
    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response("reading", vec![windowed_read("read-1", 1)]),
        tool_response("editing", vec![write_call("write-1")]),
        // Re-reading after a successful edit is legitimate verification.
        tool_response("re-reading my edit", vec![windowed_read("read-2", 1)]),
        text_response("Done — the edit landed and re-reads clean."),
    ]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();
    let observed_events = Arc::new(StdMutex::new(Vec::new()));
    record_oxloop_events(&agent, &observed_events).await;

    let response = run_turn(&agent, "session", "edit the file").await.unwrap();

    assert_eq!(
        response.content,
        "Done — the edit landed and re-reads clean."
    );
    assert!(
        !saw_event(&observed_events, "oxloop.inspection.nudge"),
        "a read → edit → re-read loop is legitimate verification, not thrash"
    );
}

/// A run that died at the iteration budget mid-migration left
/// the tree unbootable while the terminal summary read as a normal stop. The
/// terminal response now carries the suites it never ran, and a durable event
/// fires, so "the tree is unverified" is data.
#[tokio::test]
async fn budget_death_with_unverified_edits_flags_the_suites() {
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    config.agent.loop_config.max_turns = 1;
    // The workspace owns a suite the scripted run will never exercise.
    std::fs::create_dir(dir.path().join("test")).unwrap();
    std::fs::write(dir.path().join("test/regression.test.js"), "// suite\n").unwrap();

    let llm = Arc::new(ScriptedProvider::new(vec![tool_response(
        "writing",
        vec![tool_call(
            "write-1",
            "write",
            json!({"path": "src/game.js", "content": "// wip"}),
        )],
    )]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();
    let observed_events = Arc::new(StdMutex::new(Vec::new()));
    record_oxloop_events(&agent, &observed_events).await;

    let response = run_turn(&agent, "session", "migrate the renderer")
        .await
        .unwrap();

    assert_eq!(
        response.budget_unverified_suites,
        Some(vec!["test/regression.test.js".to_string()]),
        "the budget death must name the suite it never ran"
    );
    assert!(
        saw_event(&observed_events, "oxloop.budget.unverified_edits"),
        "the durable budget-death event must fire"
    );
}

/// The flag's negatives: a run whose exec actually ran a suite, and a run with
/// no suites (or no source edits) in play, must not carry it.
#[tokio::test]
async fn budget_death_flag_stays_silent_when_suites_ran_or_absent() {
    // Case 1: an executed command ran tests (even though it failed — the run
    // TRIED, which is a different failure shape than never running them).
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    config.agent.loop_config.max_turns = 1;
    std::fs::create_dir(dir.path().join("test")).unwrap();
    std::fs::write(dir.path().join("test/regression.test.js"), "// suite\n").unwrap();

    let llm = Arc::new(ScriptedProvider::new(vec![tool_response(
        "edit then test",
        vec![
            tool_call(
                "write-1",
                "write",
                json!({"path": "src/game.js", "content": "// wip"}),
            ),
            tool_call(
                "exec-1",
                "process_exec",
                json!({"command": "node", "args": ["test/regression.test.js"]}),
            ),
        ],
    )]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();
    let response = run_turn(&agent, "session-a", "migrate").await.unwrap();
    assert_eq!(
        response.budget_unverified_suites, None,
        "a run that executed a test command is not 'unverified'"
    );

    // Case 2: budget death with edits but no suites anywhere in the workspace.
    let dir2 = tempdir().unwrap();
    let mut config2 = config::Config::default();
    config2.agent.workspace = dir2.path().to_path_buf();
    config2.security.approval_policy = config::ApprovalPolicy::Unattended;
    config2.agent.loop_config.max_turns = 1;
    let llm2 = Arc::new(ScriptedProvider::new(vec![tool_response(
        "writing",
        vec![tool_call(
            "write-1",
            "write",
            json!({"path": "note.txt", "content": "hi"}),
        )],
    )]));
    let memory2 = Arc::new(Store::from(
        Memory::load_persistent(dir2.path().join("memory.db"))
            .await
            .unwrap(),
    ));
    let agent2 = Agent::new(Arc::new(config2), llm2, memory2).await.unwrap();
    let response2 = agent2
        .process_message("session-b".to_string(), "make a note", "cli", None, None)
        .await
        .unwrap();
    assert_eq!(response2.budget_unverified_suites, None);
}

/// A run whose only writes are harness bookkeeping under `.oxagent/` (spool,
/// experiment ledgers, canvas artifacts) has not edited source: the
/// budget-death diagnostic must stay silent even though the workspace owns
/// Suites it never ran. The audit-loop died at budget
/// with ledger-only writes and was flagged "source edits, never ran
/// src-tauri suites" — a misattribution of its own bookkeeping.
#[tokio::test]
async fn budget_death_stays_silent_when_only_harness_artifacts_were_written() {
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    config.agent.loop_config.max_turns = 1;
    std::fs::create_dir(dir.path().join("test")).unwrap();
    std::fs::write(dir.path().join("test/regression.test.js"), "// suite\n").unwrap();

    let llm = Arc::new(ScriptedProvider::new(vec![tool_response(
        "recording",
        vec![tool_call(
            "write-1",
            "write",
            json!({
                "path": ".oxagent/experiments/runs/r1/ledger.jsonl",
                "content": "{\"iter\": 1}\n",
            }),
        )],
    )]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();
    let observed_events = Arc::new(StdMutex::new(Vec::new()));
    record_oxloop_events(&agent, &observed_events).await;

    let response = run_turn(&agent, "session", "keep the ledger")
        .await
        .unwrap();

    assert_eq!(
        response.budget_unverified_suites, None,
        "harness bookkeeping is not a source edit"
    );
    assert!(
        !saw_event(&observed_events, "oxloop.budget.unverified_edits"),
        "no budget-death event may fire for ledger-only runs"
    );
}

/// The tool-free reconciliation turn after a budget death cannot re-derive
/// any count, so the nudge envelope must carry the harness-recorded ground
/// truth (turns used vs cap, tool calls executed) and the durable
/// `oxloop.budget.reconcile` event must record the same numbers.
#[tokio::test]
async fn budget_reconcile_nudge_carries_ground_truth() {
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    config.agent.loop_config.max_turns = 1;

    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response(
            "writing",
            vec![tool_call(
                "write-1",
                "write",
                json!({"path": "src/game.js", "content": "// wip"}),
            )],
        ),
        // The reconciliation turn: a final report, no tool calls.
        text_response("Done: wrote src/game.js. 1 of 1 turns used; 1 tool calls executed."),
    ]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();
    let observed_events = Arc::new(StdMutex::new(Vec::new()));
    let sink = Arc::clone(&observed_events);
    agent
        .set_oxloop_event_sink(Some(Arc::new(move |_run, event, _seq| {
            sink.lock().unwrap().push(event);
        })))
        .await;

    agent
        .process_message(
            "session".to_string(),
            "migrate the renderer",
            "cli",
            None,
            None,
        )
        .await
        .unwrap();

    // The reconcile request saw the ground-truth envelope and NO tools.
    let requests = llm.messages().await;
    let reconcile_request = requests.last().unwrap();
    let reconcile_system = reconcile_request
        .iter()
        .filter(|message| message.role == "system")
        .filter_map(|message| match &message.content {
            llm_providers::MessageContent::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        reconcile_system.contains("1 of 1 turns used"),
        "the reconcile nudge must state the ground-truth turn count: {reconcile_system}"
    );
    assert!(
        reconcile_system.contains("1 tool calls executed"),
        "the reconcile nudge must state the ground-truth tool-call count"
    );
    assert!(
        llm.tools().await.last().unwrap().is_empty(),
        "the reconciliation turn must stay tool-free"
    );

    let events = observed_events.lock().unwrap();
    let reconcile_event = events
        .iter()
        .find(|event| event.name == "oxloop.budget.reconcile")
        .expect("the durable reconcile event must fire");
    let payload = reconcile_event.payload.as_ref().unwrap();
    assert_eq!(payload["turns_used"], 1);
    assert_eq!(payload["turn_cap"], 1);
    assert_eq!(payload["tool_calls_executed"], 1);
}

/// A provider whose reasoning stream collapses into token
/// salad burns budget while its tool calls stay sane. The watch emits ONE
/// durable diagnostic per run and never holds the turn — the prose answer is
/// honored as-is.
#[tokio::test]
async fn degenerate_reasoning_emits_one_diagnostic_event() {
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());

    // All 40 tag fragments sit inside the first 2,000-char window.
    let soup = "</p ".repeat(40) + &"healthy prose around the flood. ".repeat(60);
    let llm = Arc::new(ScriptedProvider::new(vec![ChatResponse {
        content: "Done — the migration is complete and verified.".to_string(),
        reasoning_content: Some(soup),
        tool_calls: None,
        finish_reason: Some("stop".to_string()),
        usage: TokenUsage::default(),
    }]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();
    let observed_events = Arc::new(StdMutex::new(Vec::new()));
    record_oxloop_events(&agent, &observed_events).await;

    let response = run_turn(&agent, "session", "finish the task")
        .await
        .unwrap();

    assert_eq!(
        response.content, "Done — the migration is complete and verified.",
        "diagnostics only — the answer must never be held"
    );
    let degenerate_count = observed_events
        .lock()
        .unwrap()
        .iter()
        .filter(|name| **name == "oxloop.reasoning.degenerate")
        .count();
    assert_eq!(degenerate_count, 1, "exactly one diagnostic per run");
}

/// A deep transcript is the drift vector — the model re-reads an
/// earlier turn and answers THAT task. On a long thread (40+ persisted
/// messages) one static task anchor rides after history, immediately before
/// the newest user message; a short thread carries none.
#[tokio::test]
async fn task_anchor_rides_long_threads_and_skips_short_ones() {
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());

    let answer = "Done — answered the current request.";
    let llm = Arc::new(ScriptedProvider::new(vec![ChatResponse {
        content: answer.to_string(),
        reasoning_content: None,
        tool_calls: None,
        finish_reason: Some("stop".to_string()),
        usage: TokenUsage::default(),
    }]));
    let memory = persistent_store(dir.path()).await;
    {
        let mem = memory.as_ref();
        mem.create_session("session".to_string(), memory::SessionMetadata::new())
            .await
            .unwrap();
        for i in 0..45 {
            mem.append_message(
                &"session".to_string(),
                Message::user(format!("old task {i}")),
            )
            .await;
            mem.append_message(
                &"session".to_string(),
                Message::assistant(format!("old report {i}")),
            )
            .await;
        }
    }
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();

    let response = run_turn(&agent, "session", "the CURRENT task")
        .await
        .unwrap();
    assert_eq!(response.content, answer);

    let seen = llm.messages().await;
    let request = seen.last().expect("one provider request");
    let anchor_index = request
        .iter()
        .position(|m| m.content.text_content().contains("Task anchor:"))
        .expect("a long thread must carry the task anchor");
    assert_eq!(
        anchor_index,
        request.len() - 2,
        "the anchor is the message immediately before the newest user request"
    );
    assert_eq!(request[request.len() - 1].role, "user");
    assert!(request[request.len() - 1]
        .content
        .text_content()
        .contains("the CURRENT task"));
}

/// The anchor's short-thread silence: a fresh session's request carries no
/// anchor line — drift has never been observed in short threads and the line
/// is noise there.
#[tokio::test]
async fn task_anchor_stays_off_short_threads() {
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());

    let llm = Arc::new(ScriptedProvider::new(vec![text_response("ok")]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();

    agent
        .process_message(
            "fresh-session".to_string(),
            "a quick question",
            "cli",
            None,
            None,
        )
        .await
        .unwrap();

    let seen = llm.messages().await;
    let request = seen.last().expect("one provider request");
    assert!(
        !request
            .iter()
            .any(|m| m.content.text_content().contains("Task anchor:")),
        "a short thread must not carry the anchor"
    );
}

/// Request-size regression watch (`oxloop.request.shrunk`): consecutive model
/// calls that shed material prompt surface (absolute drop > 1,000 tokens AND
/// ≥ 10%) fire a durable event naming the drop — the live shape was a
/// −6,008-token drop between consecutive planner calls with no compaction row
/// and no prefix event to attribute it. Re-fires after a cooldown (10
/// iterations) so repeated sheds stay attributable; back-to-back drops inside
/// the cooldown stay at one event, and the payload carries both sizes.
#[tokio::test]
async fn request_shrunk_event_fires_once_on_a_material_prompt_drop() {
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());
    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response_with_usage(
            "Reading first",
            vec![tool_call(
                "call-1",
                "workspace_read",
                json!({"path": "nonexistent.txt"}),
            )],
            2_000,
            4,
            2_004,
        ),
        tool_response_with_usage(
            "Reading again",
            vec![tool_call(
                "call-2",
                "workspace_read",
                json!({"path": "nonexistent.txt"}),
            )],
            800,
            4,
            804,
        ),
        text_response_with_usage("Done", 300, 2, 302),
    ]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();
    let shrunk_events = Arc::new(StdMutex::new(
        Vec::<(String, Option<serde_json::Value>)>::new(),
    ));
    let sink = Arc::clone(&shrunk_events);
    agent
        .set_oxloop_event_sink(Some(Arc::new(move |_run, event, _seq| {
            if event.name == "oxloop.request.shrunk" {
                sink.lock()
                    .unwrap()
                    .push((event.name.clone(), event.payload.clone()));
            }
        })))
        .await;

    let response = run_turn(&agent, "session", "test").await.unwrap();
    assert_eq!(response.content, "Done");

    // Two material drops occurred (2,000→800 and 800→300), but the second is
    // one iteration after the first — inside the cooldown: exactly one event,
    // carrying the first drop's sizes.
    let captured = shrunk_events.lock().unwrap().clone();
    assert_eq!(captured.len(), 1, "one durable event per run");
    let (_, payload) = &captured[0];
    let payload = payload.as_ref().expect("payload carries both sizes");
    assert_eq!(
        payload
            .get("previous_prompt_tokens")
            .and_then(|v| v.as_i64()),
        Some(2_000)
    );
    assert_eq!(
        payload.get("prompt_tokens").and_then(|v| v.as_i64()),
        Some(800)
    );
}

/// A material drop that lands at or past the cooldown (10 iterations after the
/// last emitted event) fires again — a run with repeated sheds must stay
/// attributable instead of reporting only its first one.
#[tokio::test]
async fn request_shrunk_event_refires_after_cooldown() {
    fn read_turn(id: &str, prompt_tokens: usize) -> ChatResponse {
        ChatResponse {
            content: "Reading".to_string(),
            reasoning_content: None,
            tool_calls: Some(vec![tool_call(
                id,
                "workspace_read",
                json!({"path": "nonexistent.txt"}),
            )]),
            finish_reason: Some("tool_calls".to_string()),
            usage: TokenUsage {
                prompt_tokens,
                completion_tokens: 4,
                total_tokens: prompt_tokens + 4,
                ..Default::default()
            },
        }
    }

    let dir = tempdir().unwrap();
    let config = test_config(dir.path());
    // Iteration 1: 20,000 → iteration 2: 8,000 (drop #1, fires). Iterations
    // 3-11 hold at 8,500 (no drop). Iteration 12: 1,000 — 10 iterations after
    // the first event, past the cooldown, so drop #2 fires too. Iteration 13
    // ends the run.
    let mut script = vec![read_turn("call-1", 20_000), read_turn("call-2", 8_000)];
    for index in 3..=11 {
        script.push(read_turn(&format!("call-{index}"), 8_500));
    }
    script.push(read_turn("call-12", 1_000));
    script.push(text_response_with_usage("Done", 900, 2, 902));
    let llm = Arc::new(ScriptedProvider::new(script));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();
    let shrunk_events = Arc::new(StdMutex::new(
        Vec::<(String, Option<serde_json::Value>)>::new(),
    ));
    let sink = Arc::clone(&shrunk_events);
    agent
        .set_oxloop_event_sink(Some(Arc::new(move |_run, event, _seq| {
            if event.name == "oxloop.request.shrunk" {
                sink.lock()
                    .unwrap()
                    .push((event.name.clone(), event.payload.clone()));
            }
        })))
        .await;

    let response = run_turn(&agent, "session", "test").await.unwrap();
    assert_eq!(response.content, "Done");

    let captured = shrunk_events.lock().unwrap().clone();
    assert_eq!(captured.len(), 2, "both cooldown-separated drops fire");
    let second = captured[1].1.as_ref().expect("payload carries both sizes");
    assert_eq!(
        second
            .get("previous_prompt_tokens")
            .and_then(|v| v.as_i64()),
        Some(8_500)
    );
    assert_eq!(
        second.get("prompt_tokens").and_then(|v| v.as_i64()),
        Some(1_000)
    );
}

/// The complement: pure history growth (the only shape a cache-friendly run
/// produces) must stay silent — a false positive here would train operators
/// to ignore the signal.
#[tokio::test]
async fn request_shrunk_event_stays_silent_on_pure_growth() {
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());
    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response_with_usage(
            "Reading",
            vec![tool_call(
                "call-1",
                "workspace_read",
                json!({"path": "nonexistent.txt"}),
            )],
            1_000,
            4,
            1_004,
        ),
        text_response_with_usage("Done", 2_000, 2, 2_002),
    ]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();
    let shrunk_events = Arc::new(StdMutex::new(Vec::<String>::new()));
    let sink = Arc::clone(&shrunk_events);
    agent
        .set_oxloop_event_sink(Some(Arc::new(move |_run, event, _seq| {
            if event.name == "oxloop.request.shrunk" {
                sink.lock().unwrap().push(event.name.clone());
            }
        })))
        .await;

    let response = run_turn(&agent, "session", "test").await.unwrap();
    assert_eq!(response.content, "Done");
    assert!(
        shrunk_events.lock().unwrap().is_empty(),
        "pure growth never fires the shrink watch"
    );
}

/// On-demand nested-instruction injection (agents.md "the closest AGENTS.md
/// to the edited file wins"): a run that successfully reads a file deeper
/// than the static depth-2 brief walk gets that module's AGENTS.md injected
/// as a system note on the model's NEXT request — visible in the provider's
/// seen messages, attributed by workspace-relative path, stating the
/// precedence rule. A second run (fresh dedup set) re-injects it; a read of
/// a FAILED call contributes nothing.
#[tokio::test]
async fn on_demand_instruction_injection_reaches_the_next_model_request() {
    let dir = tempdir().unwrap();
    // Depth 3: src (1) / core (2) / deep (3) — beyond the static walk.
    std::fs::create_dir_all(dir.path().join("src/core/deep")).unwrap();
    std::fs::write(
        dir.path().join("src/core/deep/AGENTS.md"),
        "deep module: prefer pinned errors\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("src/core/deep/lib.rs"),
        "pub fn answer() -> u32 { 42 }\n",
    )
    .unwrap();

    let config = test_config(dir.path());

    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response_with_usage(
            "Reading the deep module",
            vec![tool_call(
                "call-1",
                "read",
                json!({"path": "src/core/deep/lib.rs"}),
            )],
            1,
            1,
            2,
        ),
        text_response_with_usage("Done with the deep module", 2, 2, 4),
    ]));
    let memory_dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(memory_dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();

    let response = run_turn(&agent, "session", "test").await.unwrap();
    assert_eq!(response.content, "Done with the deep module");

    let messages = llm.messages().await;
    assert_eq!(messages.len(), 2, "one tool turn + one final turn");
    let second = &messages[1];
    let injected = second
        .iter()
        .filter(|message| message.role == "system")
        .find(|message| {
            message
                .content
                .text_content()
                .contains("[workspace instructions]")
        })
        .expect("the on-demand instruction note must ride the second request");
    let text = injected.content.text_content();
    assert!(
        text.contains("src/core/deep/AGENTS.md"),
        "attribution names the nearest file: {text}"
    );
    assert!(
        text.contains("prefer pinned errors"),
        "the module's conventions are injected verbatim: {text}"
    );
    assert!(
        text.contains("takes precedence"),
        "the precedence rule rides the note: {text}"
    );
}

/// The injection is bounded per run: repeated reads across many distinct
/// deep modules stop pulling new files once the run budget is spent, and a
/// FAILED read contributes nothing (the model did not actually land there).
#[tokio::test]
async fn on_demand_instruction_injection_is_bounded_and_ignores_failed_reads() {
    let dir = tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("a/deeper")).unwrap();
    std::fs::create_dir_all(dir.path().join("b/deeper")).unwrap();
    std::fs::write(dir.path().join("a/deeper/AGENTS.md"), "module a rules\n").unwrap();
    std::fs::write(dir.path().join("b/deeper/AGENTS.md"), "module b rules\n").unwrap();
    std::fs::write(dir.path().join("a/deeper/lib.rs"), "a\n").unwrap();
    std::fs::write(dir.path().join("b/deeper/lib.rs"), "b\n").unwrap();

    let config = test_config(dir.path());

    let read = |call_id: &str, path: &str| ChatResponse {
        content: format!("reading {path}"),
        reasoning_content: None,
        tool_calls: Some(vec![tool_call(call_id, "read", json!({"path": path}))]),
        finish_reason: Some("tool_calls".to_string()),
        usage: TokenUsage {
            prompt_tokens: 1,
            completion_tokens: 1,
            total_tokens: 2,
            ..Default::default()
        },
    };
    let llm = Arc::new(ScriptedProvider::new(vec![
        // Turn 1: a FAILED read (nonexistent path) — contributes nothing.
        read("call-1", "a/deeper/missing.rs"),
        // Turn 2: a successful read in module a — injects a's AGENTS.md.
        read("call-2", "a/deeper/lib.rs"),
        // Turn 3: a successful read in module b — injects b's AGENTS.md.
        read("call-3", "b/deeper/lib.rs"),
        text_response_with_usage("done", 3, 1, 4),
    ]));
    let memory_dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(memory_dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();

    agent
        .process_message("session".to_string(), "test", "cli", None, None)
        .await
        .unwrap();

    let messages = llm.messages().await;
    // Request after turn 1 (failed read): NO instruction note.
    let after_failed = &messages[1];
    assert!(
        !after_failed.iter().any(|message| message
            .content
            .text_content()
            .contains("[workspace instructions]")),
        "a failed read must not inject anything"
    );
    // Request after turn 2: module a injected.
    let after_a = &messages[2];
    assert!(
        after_a
            .iter()
            .any(|message| message.content.text_content().contains("module a rules")),
        "module a's conventions must reach the model"
    );
    // Request after turn 3: module b injected (both now present).
    let after_b = &messages[3];
    assert!(
        after_b
            .iter()
            .any(|message| message.content.text_content().contains("module b rules")),
        "module b's conventions must reach the model"
    );
}

#[tokio::test]
async fn leaked_markup_recovery_executes_recovered_calls() {
    // The #987 shape: the host leaked the call as inline markup in `content`
    // instead of the structured field; with the gate on (default) the call is
    // recovered onto the structured path and executed.
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());
    std::fs::write(dir.path().join("one.txt"), "one\n").unwrap();

    let open_tag = concat!("<tool_call", ">");
    let close_tag = concat!("</tool_call", ">");
    let llm = Arc::new(
        ScriptedProvider::new(vec![
            ChatResponse {
            content: format!(
                "{open_tag}\n{{\"name\": \"read\", \"arguments\": {{\"path\": \"one.txt\"}}}}\n{close_tag}"
            ),
            reasoning_content: None,
            tool_calls: None,
            finish_reason: Some("stop".to_string()),
            usage: TokenUsage::default(),
        },
        text_response("one\n"),
        ])
        .with_recover_leaked_tool_calls(),
    );
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();
    let observed_events = Arc::new(StdMutex::new(Vec::new()));
    record_oxloop_events(&agent, &observed_events).await;

    let response = run_turn(&agent, "session", "read the file").await.unwrap();
    assert!(
        response.content.contains("one"),
        "the recovered read executed and its result reached the model"
    );
    assert!(
        saw_event(&observed_events, "oxloop.tool_calls.recovered_from_text"),
        "recovery must have fired"
    );
}

#[tokio::test]
async fn leaked_markup_recovery_is_scoped_to_the_provider_opt_in() {
    // The provider profile must opt in via `recover_leaked_tool_calls` —
    // it is the single gate. A host that never leaks keeps the pre-recovery
    // behavior.
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());
    std::fs::write(dir.path().join("one.txt"), "one\n").unwrap();

    let open_tag = concat!("<tool_call", ">");
    let close_tag = concat!("</tool_call", ">");
    let leaked = format!("{open_tag}\nread\n{{\"path\": \"one.txt\"}}\n{close_tag}");
    let llm = Arc::new(ScriptedProvider::new(vec![ChatResponse {
        content: leaked.clone(),
        reasoning_content: None,
        tool_calls: None,
        finish_reason: Some("stop".to_string()),
        usage: TokenUsage::default(),
    }]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();
    let observed_events = Arc::new(StdMutex::new(Vec::new()));
    record_oxloop_events(&agent, &observed_events).await;

    let response = run_turn(&agent, "session", "read the file").await.unwrap();
    assert_eq!(
        response.content, leaked,
        "markup honored as prose without the provider opt-in"
    );
    assert!(
        !saw_event(&observed_events, "oxloop.tool_calls.recovered_from_text"),
        "no recovery may fire without the provider opt-in"
    );
}

#[tokio::test]
async fn truncation_pressure_fires_the_output_size_lever_hint_once() {
    // G7: the output-size-lever hint fires on truncated reads — at the
    // run's third truncation — naming both the model's narrow next step
    // and the operator's cap lever, riding the deferred-footer channel so
    // it never lands between a tool call and its responses, and never
    // repeating for the rest of the run.
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    // An explicit pin (any value other than the 4,000 built-in default) so
    // the effective cap stays tiny regardless of the configured window.
    config.agent.max_tool_output_chars = 200;

    std::fs::write(dir.path().join("big.txt"), "x".repeat(5_000)).unwrap();

    let tool_turn = |id: &str| {
        tool_response(
            "Reading big.txt",
            vec![tool_call(id, "read", json!({"path": "big.txt"}))],
        )
    };
    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_turn("call-1"),
        tool_turn("call-2"),
        tool_turn("call-3"),
        text_response("Done reading"),
    ]));
    let provider = Arc::clone(&llm);

    let memory_dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(memory_dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();

    let events = Arc::new(StdMutex::new(Vec::new()));
    let captured = Arc::clone(&events);
    agent
        .set_oxloop_event_sink(Some(Arc::new(move |_snapshot, event, _seq| {
            captured.lock().unwrap().push(event.name.clone());
        })))
        .await;

    let response = run_turn(&agent, "session", "read the file three times")
        .await
        .unwrap();
    assert_eq!(response.content, "Done reading");

    let seen = provider.messages().await;
    assert_eq!(seen.len(), 4, "three tool turns plus the final answer");
    // The hint rides the request AFTER the third truncated result.
    let after_third = &seen[3];
    assert!(
        after_third.iter().any(|m| m.role == "system"
            && m.content
                .text_content()
                .contains("truncated 3 times this run")
            && m.content.text_content().contains("start_line/end_line")
            && m.content.text_content().contains("max_tool_output_chars")),
        "the output-size-lever hint must name both levers: {:?}",
        after_third
            .iter()
            .map(|m| m.content.text_content())
            .collect::<Vec<_>>()
    );
    // Placement, not just presence: the hint must land AFTER the batch's
    // results, and the results must stay contiguous behind their calls — a
    // system row wedged between a tool call and its responses is exactly
    // what the deferred-footer channel exists to prevent.
    let batch = &seen[3];
    let tool_positions: Vec<usize> = batch
        .iter()
        .enumerate()
        .filter(|(_, message)| message.role == "tool")
        .map(|(index, _)| index)
        .collect();
    assert!(
        !tool_positions.is_empty(),
        "the batch carries its three tool results"
    );
    for position in &tool_positions {
        let previous = &batch[position - 1];
        assert!(
            previous.role == "assistant" || previous.role == "tool",
            "a `{}` row sits between a tool call and its result at {position}",
            previous.role
        );
    }
    let hint_index = batch
        .iter()
        .position(|message| {
            message.role == "system"
                && message
                    .content
                    .text_content()
                    .contains("truncated 3 times this run")
        })
        .expect("the hint rides this request");
    assert!(
        hint_index > *tool_positions.last().unwrap(),
        "the hint lands after the results, never between a call and its responses: \
         hint at {hint_index}, results at {tool_positions:?}"
    );

    // Exactly once across the whole run.
    let hint_count = seen
        .iter()
        .flat_map(|req| req.iter())
        .filter(|m| {
            m.role == "system"
                && m.content
                    .text_content()
                    .contains("truncated 3 times this run")
        })
        .count();
    assert_eq!(hint_count, 1, "the hint fires once per run");

    let events = events.lock().unwrap().clone();
    assert!(
        events
            .iter()
            .any(|name| name == "oxloop.tool_output.truncation_pressure"),
        "expected the truncation-pressure event, got: {events:?}"
    );
}

/// The persist site raises a spool read's cap from the read tool's own
/// `data.spool_source` mark: the spool holds exactly what an earlier
/// truncation denied, so truncating its read stores a copy of the copy. The
/// ordinary large read in the same run proves the raise is targeted.
#[tokio::test]
async fn a_persisted_spool_read_keeps_its_body_at_the_raised_cap() {
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    config.agent.max_tool_output_chars = 200;
    config.agent.loop_config.tool_result_spool = true;

    let session = "session-spool-persist";
    let spool_dir = dir.path().join(".oxagent/spool").join(session);
    std::fs::create_dir_all(&spool_dir).unwrap();
    let spool_body = format!("SPOOLFULL{}SPOOLTAIL", "s".repeat(3_000));
    std::fs::write(spool_dir.join("call-s.txt"), &spool_body).unwrap();
    let plain_body = format!("PLAINFULL{}PLAINTAIL", "p".repeat(3_000));
    std::fs::write(dir.path().join("plain.txt"), &plain_body).unwrap();

    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response(
            "reading the spool",
            vec![tool_call(
                "call-s",
                "read",
                json!({"path": format!(".oxagent/spool/{session}/call-s.txt")}),
            )],
        ),
        tool_response(
            "reading the plain file",
            vec![tool_call("call-p", "read", json!({"path": "plain.txt"}))],
        ),
        text_response("done"),
    ]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();
    run_turn(&agent, session, "read both files").await.unwrap();

    let history = agent.memory.get_history(&session.to_string()).await;
    let spool_row = history
        .iter()
        .find(|message| message.tool_call_id.as_deref() == Some("call-s"))
        .expect("the spool read is persisted");
    assert!(
        spool_row.content.contains("SPOOLTAIL"),
        "the spool read keeps its body at persist: {}",
        spool_row.content
    );
    assert!(
        !spool_row.content.contains("output truncated"),
        "no truncation marker on a spool read: {}",
        spool_row.content
    );

    let plain_row = history
        .iter()
        .find(|message| message.tool_call_id.as_deref() == Some("call-p"))
        .expect("the plain read is persisted");
    assert!(
        plain_row.content.contains("output truncated"),
        "an ordinary large read still truncates: {}",
        plain_row.content
    );
    assert!(
        plain_row.content.chars().count() < 1_000,
        "the plain read is cut at the ordinary cap ({} chars)",
        plain_row.content.chars().count()
    );
    assert!(
        spool_row.content.chars().count() > 3_000,
        "the spool read keeps the whole body ({} chars)",
        spool_row.content.chars().count()
    );
}

/// The verification nudge and the budget-death diagnostic must read the
/// same evidence — one shared computation, so a run can never be held for
/// suites the terminal summary considers run (or vice versa). Pins the
/// shared helper's three facts on a synthetic workspace: harness artifacts
/// are not source, touched test files join discovered suites, and a test
/// command satisfies both surfaces.
#[test]
fn verification_evidence_agrees_across_surfaces() {
    let workspace = tempdir().unwrap();
    std::fs::create_dir(workspace.path().join("tests")).unwrap();
    std::fs::write(workspace.path().join("tests/app.test.js"), "ok();").unwrap();
    let touched: std::collections::BTreeSet<String> = [
        "src/main.rs".to_string(),
        "tests/app.test.js".to_string(),
        ".oxagent/spool/sess/out.txt".to_string(),
    ]
    .into_iter()
    .collect();

    let evidence =
        crate::runner::verification_evidence(workspace.path(), &touched, &["npm test".to_string()]);
    assert!(evidence.source_edited, "src/main.rs is shipped source");
    assert!(
        evidence
            .known_suites
            .contains(&"tests/app.test.js".to_string()),
        "touched suites stay in the known set: {:?}",
        evidence.known_suites
    );
    assert!(evidence.testish_executed, "`npm test` ran tests");

    let no_exec: Vec<String> = Vec::new();
    let evidence = crate::runner::verification_evidence(workspace.path(), &touched, &no_exec);
    assert!(!evidence.testish_executed);
    assert!(!evidence.known_suites.is_empty());
}

/// A scratch directory holds plans and probe harnesses, not suites: the gate
/// must not demand a run re-run the scripts it just wrote. A read-only audit
/// is otherwise held with its own three probe scripts
/// named as "this repository's EXISTING test suites".
#[test]
fn scratch_harnesses_are_not_discovered_suites() {
    let workspace = tempdir().unwrap();
    std::fs::create_dir_all(workspace.path().join("docs/scratch/harnesses")).unwrap();
    std::fs::write(
        workspace.path().join("docs/scratch/harnesses/probe.py"),
        "print(1)",
    )
    .unwrap();
    assert!(
        crate::runner::discover_suite_files(workspace.path()).is_empty(),
        "scratch files are harnesses, not suites"
    );
    // A touched file inside a scratch tree stays test-shaped: the location of
    // a file the run edited is evidence, the existence of scratch files is not.
    assert!(crate::runner::is_testish_path(
        "docs/scratch/harnesses/probe.py"
    ));
}

/// A path that leaves the workspace is not a source edit. A failed write to
/// `/tmp` still reports its path, and no
/// workspace suite could ever verify it.
#[test]
fn paths_outside_the_workspace_are_not_source_edits() {
    assert!(!crate::runner::counts_as_source_edit("/tmp/probe.py"));
    assert!(!crate::runner::counts_as_source_edit("../outside.py"));
    assert!(crate::runner::counts_as_source_edit("src/main.rs"));
    assert!(!crate::runner::counts_as_source_edit("tests/app.test.js"));
    assert!(!crate::runner::counts_as_source_edit(
        ".oxagent/spool/s/x.txt"
    ));

    let workspace = tempdir().unwrap();
    std::fs::create_dir(workspace.path().join("tests")).unwrap();
    std::fs::write(workspace.path().join("tests/app.test.js"), "ok();").unwrap();
    let touched: std::collections::BTreeSet<String> =
        ["/tmp/probe.py".to_string()].into_iter().collect();
    let evidence = crate::runner::verification_evidence(workspace.path(), &touched, &[]);
    assert!(
        !evidence.source_edited,
        "an out-of-workspace write is not a source edit: {:?}",
        evidence.source_paths
    );
}

/// The hold names a command, not a file: three arbitrary `.rs` modules are not
/// an instruction a model can run, while the manifest owning the touched file
/// is. Live case: the hold named `diagnostics.rs`, `events.rs`,
/// `remote.rs`; the models ignored the list and ran
/// `cargo test --manifest-path …/src-tauri/Cargo.toml` anyway.
#[test]
fn suite_commands_name_the_owning_manifest() {
    let workspace = tempdir().unwrap();
    std::fs::create_dir_all(workspace.path().join("app/src")).unwrap();
    std::fs::write(workspace.path().join("Cargo.toml"), "[workspace]").unwrap();
    std::fs::write(workspace.path().join("app/Cargo.toml"), "[package]").unwrap();
    std::fs::write(workspace.path().join("app/src/lib.rs"), "pub fn a() {}").unwrap();
    let nested: std::collections::BTreeSet<String> =
        ["app/src/lib.rs".to_string()].into_iter().collect();
    assert_eq!(
        crate::runner::suite_commands_for(workspace.path(), &nested),
        vec!["cargo test --manifest-path app/Cargo.toml".to_string()],
        "the nested project's manifest is the command, not a file name"
    );

    std::fs::create_dir_all(workspace.path().join("src")).unwrap();
    std::fs::write(workspace.path().join("src/lib.rs"), "pub fn b() {}").unwrap();
    let root: std::collections::BTreeSet<String> = ["src/lib.rs".to_string()].into_iter().collect();
    assert_eq!(
        crate::runner::suite_commands_for(workspace.path(), &root),
        vec!["cargo test".to_string()],
        "a root-manifest file runs the workspace suite"
    );
}

/// A command naming a discovered suite file has exercised it even when the
/// command line never says "test": `node tests/verify-features.mjs` runs the
/// suite that sits at that path.
#[test]
fn command_running_a_discovered_suite_counts_as_tests() {
    let workspace = tempdir().unwrap();
    std::fs::create_dir(workspace.path().join("tests")).unwrap();
    std::fs::write(workspace.path().join("tests/verify-features.mjs"), "ok();").unwrap();
    let evidence = crate::runner::verification_evidence(
        workspace.path(),
        &std::collections::BTreeSet::new(),
        &["node tests/verify-features.mjs".to_string()],
    );
    assert!(
        evidence.testish_executed,
        "the suite file the command names is the suite it ran"
    );
}

/// Session coverage is by content, not by clock: the same bytes a suite
/// already ran are covered, an edit after that run is not, and a run that ran
/// no suite vouches for nothing.
#[test]
fn session_suite_evidence_covers_only_unchanged_source() {
    let workspace = tempdir().unwrap();
    std::fs::create_dir_all(workspace.path().join("src")).unwrap();
    std::fs::write(workspace.path().join("src/lib.rs"), "pub fn a() {}").unwrap();
    let touched = vec!["src/lib.rs".to_string()];
    let ran = crate::runner::VerificationEvidence {
        source_edited: true,
        source_paths: touched.clone(),
        known_suites: vec!["cargo test".to_string()],
        testish_executed: true,
    };
    let recorded =
        crate::runner::suite_evidence_from(workspace.path(), &["cargo test".to_string()], &ran)
            .expect("a run that ran a suite leaves a record");
    assert!(crate::runner::suites_already_verified(
        workspace.path(),
        &recorded,
        &touched
    ));

    std::fs::write(workspace.path().join("src/lib.rs"), "pub fn b() {}").unwrap();
    assert!(
        !crate::runner::suites_already_verified(workspace.path(), &recorded, &touched),
        "an edit after the suite run needs a fresh run"
    );

    let skipped = crate::runner::VerificationEvidence {
        source_edited: true,
        source_paths: touched.clone(),
        known_suites: vec!["cargo test".to_string()],
        testish_executed: false,
    };
    assert!(crate::runner::suite_evidence_from(workspace.path(), &[], &skipped).is_none());

    // Coverage that cannot be proven — a deleted or oversized file — never
    // suppresses the hold.
    let unreadable = vec!["src/gone.rs".to_string()];
    assert!(!crate::runner::suites_already_verified(
        workspace.path(),
        &recorded,
        &unreadable
    ));
}

/// A3 row 23: the task anchor rides long threads at every posture that
/// arms it (handholding/balanced) and stays out of a trusted run's brief
/// — trusted means no harness nudges, full stop.
#[tokio::test]
async fn task_anchor_stays_off_at_trusted() {
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());

    let llm = Arc::new(ScriptedProvider::new(vec![text_response(
        "Done — answered the current request.",
    )]));
    let memory = persistent_store(dir.path()).await;
    {
        let mem = memory.as_ref();
        mem.create_session("session".to_string(), memory::SessionMetadata::new())
            .await
            .unwrap();
        mem.update_session_metadata(&"session".to_string(), |meta| {
            meta.metadata.insert(
                shared::types::LOOP_POSTURE_OVERRIDE_KEY.to_string(),
                serde_json::Value::String("trusted".to_string()),
            );
        })
        .await
        .unwrap();
        for i in 0..45 {
            mem.append_message(
                &"session".to_string(),
                Message::user(format!("old task {i}")),
            )
            .await;
            mem.append_message(
                &"session".to_string(),
                Message::assistant(format!("old report {i}")),
            )
            .await;
        }
    }
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();

    agent
        .process_message("session".to_string(), "the CURRENT task", "cli", None, None)
        .await
        .unwrap();

    let seen = llm.messages().await;
    let request = seen.last().expect("one provider request");
    assert!(
        !request
            .iter()
            .any(|m| m.content.text_content().contains("Task anchor:")),
        "trusted runs carry no task anchor"
    );
}

/// A3 row 6 at trusted: the inspection-thrash nudge goes quiet (the
/// advisory ladder owns that tier — slice 5c) even when the exact
/// laundering pattern that fires it at handholding plays out.
#[tokio::test]
async fn inspection_thrash_stays_silent_at_trusted() {
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("units.js"), "// big file\n".repeat(200)).unwrap();
    let mut config = config::Config::default();
    config.agent.loop_config.inspection_grace_seconds = 0;
    config.agent.workspace = dir.path().to_path_buf();

    let windowed_read = |id: &str, start: usize| {
        tool_call(id, "read", json!({"path": "units.js", "start_line": start}))
    };
    let mut responses = Vec::new();
    for turn in 0..6usize {
        responses.push(tool_response(
            "inspecting",
            vec![windowed_read(&format!("read-{turn}"), turn + 1)],
        ));
    }
    responses.push(text_response("Re-read enough — acting now."));
    let llm = Arc::new(ScriptedProvider::new(responses));
    let memory = persistent_store(dir.path()).await;
    memory
        .create_session("session".to_string(), memory::SessionMetadata::new())
        .await
        .unwrap();
    memory
        .update_session_metadata(&"session".to_string(), |meta| {
            meta.metadata.insert(
                shared::types::LOOP_POSTURE_OVERRIDE_KEY.to_string(),
                serde_json::Value::String("trusted".to_string()),
            );
        })
        .await
        .unwrap();
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();
    let observed_events = Arc::new(StdMutex::new(Vec::new()));
    record_oxloop_events(&agent, &observed_events).await;

    let response = run_turn(&agent, "session", "make the change")
        .await
        .unwrap();

    assert_eq!(response.content, "Re-read enough — acting now.");
    assert!(
        !saw_event(&observed_events, "oxloop.inspection.nudge"),
        "trusted silences the inspection-thrash nudge (the advisory ladder owns this tier)"
    );
}

/// A3 row 2: the proactive planning nudge arms at handholding/balanced
/// and stays out of a trusted run — with the session objective present
/// and no todos, which is exactly its firing shape.
#[tokio::test]
async fn planning_nudge_follows_the_posture_tier() {
    async fn run_with_posture(posture: &str) -> Vec<llm_providers::ChatMessage> {
        let dir = tempdir().unwrap();
        let config = test_config(dir.path());
        let llm = Arc::new(ScriptedProvider::new(vec![text_response("Working on it.")]));
        let memory = persistent_store(dir.path()).await;
        memory
            .create_session("session".to_string(), memory::SessionMetadata::new())
            .await
            .unwrap();
        memory
            .update_session_metadata(&"session".to_string(), |meta| {
                meta.metadata.insert(
                    shared::types::LOOP_POSTURE_OVERRIDE_KEY.to_string(),
                    serde_json::Value::String(posture.to_string()),
                );
                meta.metadata.insert(
                    shared::types::SESSION_OBJECTIVE_KEY.to_string(),
                    serde_json::Value::String("ship the loop posture dial".to_string()),
                );
            })
            .await
            .unwrap();
        let agent = Agent::new(Arc::new(config), llm.clone(), memory)
            .await
            .unwrap();
        agent
            .process_message("session".to_string(), "go", "cli", None, None)
            .await
            .unwrap();
        llm.messages().await.pop().expect("one provider request")
    }

    let handholding = run_with_posture("handholding").await;
    assert!(
        handholding.iter().any(|m| m
            .content
            .text_content()
            .contains(crate::prompts::PLANNING_NUDGE)),
        "handholding still nudges an objective without todos"
    );

    let trusted = run_with_posture("trusted").await;
    assert!(
        !trusted.iter().any(|m| m
            .content
            .text_content()
            .contains(crate::prompts::PLANNING_NUDGE)),
        "trusted lets the model plan or not"
    );
}

/// The planning nudge's work arm: a non-goal run (no objective) that has
/// burned three tool-bearing turns with nothing recorded gets the one-shot
/// checklist nudge at the next boundary — balanced arms it, trusted does
/// not. The objective arm's iteration-0 firing is the posture test above;
/// here the trigger is accumulated work, not a pinned goal.
#[tokio::test]
async fn planning_nudge_work_arm_fires_midrun_without_an_objective() {
    async fn run_with_posture(posture: &str) -> Vec<llm_providers::ChatMessage> {
        let dir = tempdir().unwrap();
        for name in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(dir.path().join(name), "contents").unwrap();
        }
        let config = test_config(dir.path());
        let read_turn = |path: &str| {
            tool_response(
                "inspecting",
                vec![tool_call(
                    format!("read-{path}"),
                    "read",
                    json!({ "path": path }),
                )],
            )
        };
        let responses = vec![
            read_turn("a.txt"),
            read_turn("b.txt"),
            read_turn("c.txt"),
            text_response("All three files say the same thing."),
        ];
        let llm = Arc::new(ScriptedProvider::new(responses));
        let memory = persistent_store(dir.path()).await;
        memory
            .create_session("session".to_string(), memory::SessionMetadata::new())
            .await
            .unwrap();
        memory
            .update_session_metadata(&"session".to_string(), |meta| {
                meta.metadata.insert(
                    shared::types::LOOP_POSTURE_OVERRIDE_KEY.to_string(),
                    serde_json::Value::String(posture.to_string()),
                );
            })
            .await
            .unwrap();
        let agent = Agent::new(Arc::new(config), llm.clone(), memory)
            .await
            .unwrap();
        agent
            .process_message(
                "session".to_string(),
                "look through these files",
                "cli",
                None,
                None,
            )
            .await
            .unwrap();
        llm.messages().await.pop().expect("one provider request")
    }

    let balanced = run_with_posture("balanced").await;
    assert!(
        balanced.iter().any(|m| m
            .content
            .text_content()
            .contains(crate::prompts::PLANNING_NUDGE_MIDRUN)),
        "balanced nudges a multi-step run that never recorded todos"
    );
    assert!(
        !balanced.iter().any(|m| m
            .content
            .text_content()
            .contains(crate::prompts::PLANNING_NUDGE)),
        "the objective arm's prompt stays out of a goal-less session"
    );

    let trusted = run_with_posture("trusted").await;
    assert!(
        !trusted.iter().any(|m| m
            .content
            .text_content()
            .contains(crate::prompts::PLANNING_NUDGE_MIDRUN)),
        "trusted lets the model plan or not"
    );
}

/// PC-11 Tier B: the wire schema carries only the one-line summary, so the
/// FIRST result of each tool this run rides the deferred-footer channel with
/// the full prose contract — exactly once, never between a tool call and its
/// responses. A second read of another file must not repeat the brief.
#[tokio::test]
async fn tool_prose_contract_is_briefed_once_on_first_use() {
    let dir = tempdir().unwrap();
    for name in ["a.txt", "b.txt"] {
        std::fs::write(dir.path().join(name), "contents").unwrap();
    }
    let config = test_config(dir.path());
    let read_turn = |id: &str, path: &str| {
        tool_response(
            "inspecting",
            vec![tool_call(id, "read", json!({ "path": path }))],
        )
    };
    let responses = vec![
        read_turn("r1", "a.txt"),
        read_turn("r2", "b.txt"),
        text_response("Both files read."),
    ];
    let llm = Arc::new(ScriptedProvider::new(responses));
    let memory = persistent_store(dir.path()).await;
    memory
        .create_session("session".to_string(), memory::SessionMetadata::new())
        .await
        .unwrap();
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();
    agent
        .process_message("session".to_string(), "read both files", "cli", None, None)
        .await
        .unwrap();
    let requests = llm.messages().await;

    // The brief lands after the first read and persists as history.
    let briefed: Vec<usize> = requests
        .iter()
        .enumerate()
        .filter(|(_, request)| {
            request.iter().any(|message| {
                message
                    .content
                    .text_content()
                    .contains("[read tool reference]")
            })
        })
        .map(|(index, _)| index)
        .collect();
    assert!(
        !briefed.is_empty(),
        "the first read must deliver the full prose contract"
    );
    // Once per tool per run: every request carries it zero or one times —
    // a second read never appends a duplicate brief.
    for request in &requests {
        let count = request
            .iter()
            .filter(|message| {
                message
                    .content
                    .text_content()
                    .contains("[read tool reference]")
            })
            .count();
        assert!(count <= 1, "the brief must never duplicate: {count}");
    }
}

/// F-DP-42: the work arm's iteration+calls proxy reads "real work with no
/// plan" — but a run whose repeated-failure tripwire has already fired is
/// STRUGGLING, not planning-averse. Two identical failing commands arm the
/// thrash chain, and the planning nudge must then stay out of the run even
/// though three-plus tool calls have accumulated by iteration 3.
#[tokio::test]
async fn planning_nudge_work_arm_yields_to_an_active_thrash_chain() {
    let dir = tempdir().unwrap();
    for name in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(dir.path().join(name), "contents").unwrap();
    }
    let config = test_config(dir.path());
    let failing_exec = tool_response(
        "running the suite",
        vec![tool_call(
            "exec-1",
            "process_exec",
            json!({ "command": "git", "args": ["status"] }),
        )],
    );
    let read_turn = |path: &str| {
        tool_response(
            "inspecting",
            vec![tool_call(
                format!("read-{path}"),
                "read",
                json!({ "path": path }),
            )],
        )
    };
    let responses = vec![
        failing_exec.clone(),
        failing_exec,
        read_turn("a.txt"),
        read_turn("b.txt"),
        read_turn("c.txt"),
        text_response("Done."),
    ];
    let llm = Arc::new(ScriptedProvider::new(responses));
    let memory = persistent_store(dir.path()).await;
    memory
        .create_session("session".to_string(), memory::SessionMetadata::new())
        .await
        .unwrap();
    memory
        .update_session_metadata(&"session".to_string(), |meta| {
            meta.metadata.insert(
                shared::types::LOOP_POSTURE_OVERRIDE_KEY.to_string(),
                serde_json::Value::String("balanced".to_string()),
            );
        })
        .await
        .unwrap();
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();
    agent
        .process_message(
            "session".to_string(),
            "look through these files and run the suite",
            "cli",
            None,
            None,
        )
        .await
        .unwrap();
    let requests = llm.messages().await;
    assert!(
        requests.len() >= 6,
        "the scripted run consumed every turn: {}",
        requests.len()
    );
    assert!(
        !requests.iter().flatten().any(|message| message
            .content
            .text_content()
            .contains(crate::prompts::PLANNING_NUDGE_MIDRUN)),
        "an active thrash chain suppresses the planning work arm even \
         with 3+ accumulated calls by iteration 3"
    );
}

/// A4.2 at trusted: the identical-read loop that would trip the route
/// thrash nudge instead walks the advisory ladder — reminders exactly at
/// 3 and 5 repeats (this fixture stops at 6), each carrying
/// `mode: "advisory"`, and the run completes without any hold.
#[tokio::test]
async fn trusted_repetition_walks_the_advisory_ladder() {
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("units.js"), "// big file\n".repeat(200)).unwrap();
    let mut config = config::Config::default();
    config.agent.loop_config.inspection_grace_seconds = 0;
    config.agent.workspace = dir.path().to_path_buf();

    let identical_read = || {
        tool_response(
            "inspecting",
            vec![tool_call(
                "read-1",
                "read",
                json!({"path": "units.js", "start_line": 1}),
            )],
        )
    };
    let mut responses = vec![identical_read(); 6];
    responses.push(text_response("Re-read enough — acting now."));
    let llm = Arc::new(ScriptedProvider::new(responses));
    let memory = persistent_store(dir.path()).await;
    memory
        .create_session("session".to_string(), memory::SessionMetadata::new())
        .await
        .unwrap();
    memory
        .update_session_metadata(&"session".to_string(), |meta| {
            meta.metadata.insert(
                shared::types::LOOP_POSTURE_OVERRIDE_KEY.to_string(),
                serde_json::Value::String("trusted".to_string()),
            );
        })
        .await
        .unwrap();
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();
    let observed_events = Arc::new(StdMutex::new(Vec::new()));
    let sink = Arc::clone(&observed_events);
    agent
        .set_oxloop_event_sink(Some(Arc::new(move |_run, event, _seq| {
            sink.lock()
                .unwrap()
                .push((event.name, event.payload.clone()));
        })))
        .await;

    let response = run_turn(&agent, "session", "make the change")
        .await
        .unwrap();
    assert_eq!(response.content, "Re-read enough — acting now.");

    {
        let events = observed_events.lock().unwrap();
        let advisory: Vec<&(String, Option<serde_json::Value>)> = events
            .iter()
            .filter(|(name, _)| name == "oxloop.repeated_tool_success.nudge")
            .collect();
        assert_eq!(
            advisory.len(),
            2,
            "reminders at 3 and 5 repeats of six identical calls, no cap-driven third"
        );
        for (_, payload) in &advisory {
            let mode = payload
                .as_ref()
                .and_then(|payload| payload.get("mode"))
                .and_then(|mode| mode.as_str());
            assert_eq!(
                mode,
                Some("advisory"),
                "ladder reminders are advisory, never holds: {payload:?}"
            );
        }
    }
    let gentle_seen = llm.messages().await.iter().any(|request| {
        request.iter().any(|m| {
            m.content
                .text_content()
                .contains(crate::prompts::ADVISORY_REPEAT_GENTLE)
        })
    });
    assert!(gentle_seen, "the first threshold injects the gentle text");
}

#[tokio::test]
async fn process_job_notices_drain_once_and_delivered_ones_stay_hidden() {
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());
    let llm = Arc::new(ScriptedProvider::new(vec![]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();
    let session_id: SessionId = "process-notice-session".to_string();
    let registry = agent.session_process_jobs(&session_id).await;
    let register_job = |id: String, secs: u64| {
        let spool_path = format!(".oxagent/spool/process-notice-session/{id}.txt");
        let record = tools::ProcessJobRecord {
            id,
            session_id: session_id.clone(),
            run_id: Some("run".to_string()),
            command: "sleep".to_string(),
            argv_summary: format!("sleep {secs}"),
            process_group_id: None,
            spool_path,
            spawned_at: chrono::Utc::now(),
            kill_at: chrono::Utc::now() + chrono::Duration::seconds(60),
            state: tools::ProcessJobState::Running,
            finished_at: None,
        };
        registry
            .register(
                record,
                16,
                shared::test_artifacts::spawn_sleeper(secs).unwrap(),
                tempfile::TempDir::new().unwrap(),
                std::time::Instant::now() + std::time::Duration::from_secs(60),
            )
            .unwrap()
    };

    // A job that exits immediately: its terminal notice must drain exactly
    // once, rendered in the shared dialect with the spool path. Wait for the
    // job to reach a terminal state — the watcher sets the state and queues the
    // notice in the same step, so the state is the event.
    let exiting_id = tools::new_job_id();
    register_job(exiting_id.clone(), 0);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let notes = loop {
        let notes = agent.drain_process_job_notices(&session_id, Some(3)).await;
        if !notes.is_empty() {
            break notes;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the watcher never queued a notice for the exited job"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains(&exiting_id), "{}", notes[0]);
    assert!(notes[0].contains("exited 0"), "{}", notes[0]);
    assert!(
        notes[0].contains(".oxagent/spool/process-notice-session/"),
        "{}",
        notes[0]
    );
    // Consumed exactly once — a second drain is empty.
    assert!(agent
        .drain_process_job_notices(&session_id, Some(4))
        .await
        .is_empty());

    // A job the model killed itself was delivered inline (`kill` marks the
    // notice delivered): the boundary drain must not repeat it.
    let killed_id = tools::new_job_id();
    register_job(killed_id.clone(), 30);
    // Let the watcher start polling before the kill (the flag is checked
    // per poll; a kill that lands first is observed on the first one).
    tokio::time::sleep(Duration::from_millis(150)).await; // negative-wait: the watcher's first poll has no observable event, and this delay is what puts the watcher and the kill in the same window
    let status = registry.kill(&killed_id).await.unwrap();
    assert!(status.state.is_terminal());
    assert!(
        agent
            .drain_process_job_notices(&session_id, Some(5))
            .await
            .is_empty(),
        "a kill-delivered notice must not drain again"
    );

    // Session teardown: dropping the registry (the lifecycle reset)
    // group-kills anything still running.
    agent.take_process_jobs(&session_id).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
}

#[tokio::test]
async fn shutdown_drain_kills_live_jobs_inside_the_grace() {
    let dir = tempdir().unwrap();
    let config = test_config(dir.path());
    let llm = Arc::new(ScriptedProvider::new(vec![]));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm, memory).await.unwrap();
    let session_id: SessionId = "shutdown-drain-session".to_string();
    let registry = agent.session_process_jobs(&session_id).await;
    let record = tools::ProcessJobRecord {
        id: tools::new_job_id(),
        session_id: session_id.clone(),
        run_id: Some("run".to_string()),
        command: "sleep".to_string(),
        argv_summary: "sleep 30".to_string(),
        process_group_id: None,
        spool_path: ".oxagent/spool/shutdown-drain-session/job.txt".to_string(),
        spawned_at: chrono::Utc::now(),
        kill_at: chrono::Utc::now() + chrono::Duration::seconds(60),
        state: tools::ProcessJobState::Running,
        finished_at: None,
    };
    registry
        .register(
            record,
            16,
            shared::test_artifacts::spawn_sleeper(30).unwrap(),
            tempfile::TempDir::new().unwrap(),
            std::time::Instant::now() + std::time::Duration::from_secs(60),
        )
        .unwrap();

    let started = std::time::Instant::now();
    let reaped = agent
        .drain_all_process_jobs(Duration::from_millis(100))
        .await;
    assert_eq!(reaped, 1);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "the drain must fit inside the shutdown window"
    );
    // The reaped notice carries the reaped flag for the drain's event.
    let notices = registry.drain_notices();
    assert_eq!(notices.len(), 1);
    assert!(notices[0].reaped);
}

/// Budget checkpoints: a run learns its runway before it runs out — once as it
/// enters the last third, once in its final turns, each quoting the real
/// numbers and each firing exactly once. The measured need: models that only
/// met their ceiling at the reconcile turn spent the last turns the way they
/// spent the first ones (glm-5.4: all 120 on a page it never verified).
#[test]
fn budget_checkpoints_fire_once_each_and_quote_the_runway() {
    use crate::runner::{budget_checkpoint_note, BudgetNotes};

    let mut budget = IterationBudget::new(60);
    let mut notes = BudgetNotes::default();
    let mut seen = Vec::new();
    while budget.next().is_some() {
        if let Some(note) = budget_checkpoint_note(&budget, &mut notes) {
            seen.push(note);
        }
    }
    assert_eq!(
        seen.len(),
        2,
        "one note per threshold, never more: {seen:?}"
    );
    assert!(
        seen[0].contains("20 of 60 turns left"),
        "the back-third note quotes the ceiling: {seen:?}"
    );
    assert!(
        seen[1].contains("10 turns left of 60"),
        "the final-turns note quotes the runway: {seen:?}"
    );

    // A ten-turn budget is a sprint and an uncapped run has no runway to
    // report: neither earns the ceremony.
    let mut short = IterationBudget::new(10);
    let mut short_notes = BudgetNotes::default();
    let mut short_seen = 0;
    while short.next().is_some() {
        if budget_checkpoint_note(&short, &mut short_notes).is_some() {
            short_seen += 1;
        }
    }
    assert_eq!(short_seen, 0);
    assert!(
        budget_checkpoint_note(&IterationBudget::new(0), &mut BudgetNotes::default()).is_none(),
        "an uncapped run has no ceiling to warn about"
    );
}

/// A protocol-valid wire transcript answers every assistant `tool_calls`
/// entry with one `tool` message per id before any other role — the shape
/// strict OpenAI-compatible providers enforce.
fn wire_tool_groups_are_balanced(messages: &[ChatMessage]) -> bool {
    let mut owed: Option<Vec<&str>> = None;
    for message in messages {
        if message.role == "tool" {
            let Some(id) = message.tool_call_id.as_deref() else {
                return false;
            };
            let Some(open) = owed.as_mut() else {
                return false;
            };
            if !open.contains(&id) {
                return false;
            }
            open.retain(|candidate| *candidate != id);
            continue;
        }
        if owed.take().is_some_and(|open| !open.is_empty()) {
            return false;
        }
        if message.role == "assistant" {
            owed = message
                .tool_calls
                .as_deref()
                .filter(|calls| !calls.is_empty())
                .map(|calls| calls.iter().map(|call| call.id.as_str()).collect());
        }
    }
    owed.is_none_or(|open| open.is_empty())
}

/// The budget checkpoint note is a mid-run wire append. A run that crosses the
/// checkpoint threshold after a tool iteration must still send every assistant
/// `tool_calls` entry answered by its tool results: a note placed inside the
/// open group made strict OpenAI-compatible providers reject the whole request
/// with a 400 ("An assistant message with 'tool_calls' must be followed by tool
/// messages responding to each 'tool_call_id'").
#[tokio::test]
async fn budget_checkpoint_note_never_splits_a_tool_call_group() {
    let dir = tempdir().unwrap();
    let mut config = test_config(dir.path());
    // A 15-turn cap puts the final-turns note on iteration 5 (9 turns left),
    // after five tool iterations — the mid-history shape that broke.
    config.agent.loop_config.max_turns = 15;
    std::fs::write(dir.path().join("notes.txt"), "notes").unwrap();

    let mut responses = Vec::new();
    for index in 0..5 {
        responses.push(ChatResponse {
            content: format!("Inspecting {index}"),
            reasoning_content: None,
            tool_calls: Some(vec![tool_call(
                format!("read-{index}"),
                "read",
                json!({"path": "notes.txt"}),
            )]),
            finish_reason: Some("tool_calls".to_string()),
            usage: TokenUsage::default(),
        });
    }
    responses.push(text_response("Done."));
    let llm = Arc::new(ScriptedProvider::new(responses));
    let memory = persistent_store(dir.path()).await;
    let agent = Agent::new(Arc::new(config), llm.clone(), memory)
        .await
        .unwrap();

    let response = run_turn(&agent, "session", "check the notes")
        .await
        .unwrap();
    assert_eq!(response.content, "Done.");

    let requests = llm.messages().await;
    assert_eq!(requests.len(), 6, "one provider request per iteration");
    let last = requests.last().unwrap();
    assert!(
        last.iter().any(|message| {
            message.role == "system"
                && message
                    .content
                    .text_content()
                    .contains("Budget checkpoint:")
        }),
        "the budget note must reach the final request"
    );
    for (index, request) in requests.iter().enumerate() {
        assert!(
            wire_tool_groups_are_balanced(request),
            "request {index} is not protocol-valid: {request:?}"
        );
    }
}

#[test]
fn scoped_swarm_config_honors_a_confined_sandbox_override() {
    // The child scoped-config rail is the half of the seat-sandbox rule that
    // actually reaches the child: a `read_only`/`workspace_write` seat resolves
    // to "all", and the base config being full-access (the Full Access worker
    // base) must not survive that. `off` is never a child mode.
    let mut base = config::Config::default();
    base.security.sandbox_mode = config::SandboxMode::FullAccess;
    let scoped = |mode: Option<&str>| {
        crate::routing::scoped_swarm_config(
            &base,
            &[],
            &base.security.command_policy,
            shared::command_policy::NetworkPolicy::default(),
            config::ApprovalPolicy::Unattended,
            None,
            &[],
            mode,
        )
        .security
        .sandbox_mode
    };
    assert_eq!(scoped(Some("all")), config::SandboxMode::All);
    assert_eq!(scoped(Some("non-main")), config::SandboxMode::NonMain);
    assert_eq!(scoped(Some("full-access")), config::SandboxMode::FullAccess);
    assert_eq!(
        scoped(None),
        config::SandboxMode::FullAccess,
        "no override keeps the operator's configured mode"
    );
    assert_eq!(
        scoped(Some("off")),
        config::SandboxMode::FullAccess,
        "off is never a child mode"
    );
}

/// The supervisor owns a private process group and waits for EOF on the test's
/// pipe. EOF also arrives on SIGKILL, when Rust cannot run the guard's drop.
#[cfg(unix)]
struct DaemonGuard(std::process::Child);

#[cfg(unix)]
impl DaemonGuard {
    fn spawn(args: &[&str]) -> Self {
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Stdio};

        Self(
            Command::new("/bin/sh")
                .args([
                    "-c",
                    r#""$@" </dev/null &
IFS= read -r line || :
exec /bin/kill -KILL -- "-$$""#,
                    "git-daemon-supervisor",
                    "git",
                ])
                .args(args)
                .process_group(0)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("git daemon supervisor must start"),
        )
    }

    fn kill(&mut self) {
        drop(self.0.stdin.take());
        self.0.wait().ok();
    }
}

#[cfg(unix)]
impl Drop for DaemonGuard {
    fn drop(&mut self) {
        self.kill();
    }
}

/// A tiny git package served over `git://127.0.0.1` plus a consumer crate
/// depending on it: the smallest dependency fetch that can only succeed
/// through loopback reach, so a fresh `CARGO_HOME` proves the child env
/// carried the fetch rather than the operator's cache.
#[cfg(unix)]
struct LoopbackDependency {
    /// Dropped before the temp tree it serves, so no listener outlives its
    /// base path.
    daemon: DaemonGuard,
    _dir: tempfile::TempDir,
    workspace: std::path::PathBuf,
}

#[cfg(unix)]
fn serve_loopback_dependency() -> LoopbackDependency {
    use std::process::{Command, Stdio};

    let dir = tempdir().unwrap();
    let workspace = dir.path().to_path_buf();
    let repos = workspace.join("repos");
    let dep = repos.join("tiny-dep");
    std::fs::create_dir_all(dep.join("src")).unwrap();
    std::fs::write(
        dep.join("Cargo.toml"),
        "[package]\nname = \"tiny-dep\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(dep.join("src/lib.rs"), "pub fn value() -> u8 { 7 }\n").unwrap();
    let git = |args: &[&str], cwd: &Path| {
        let status = Command::new("git")
            .args(args)
            .current_dir(cwd)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("git must run in the test harness");
        assert!(status.success(), "git {args:?} failed");
    };
    git(&["init", "-q"], &dep);
    git(&["add", "."], &dep);
    git(
        &[
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "user.name=Test",
            "commit",
            "-q",
            "-m",
            "tiny",
        ],
        &dep,
    );

    let port = {
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        probe.local_addr().unwrap().port()
    };
    let base_path = format!("--base-path={}", repos.display());
    let listen = "--listen=127.0.0.1";
    let port_arg = format!("--port={port}");
    let served = repos.display().to_string();
    let daemon = DaemonGuard::spawn(&[
        "daemon",
        "--reuseaddr",
        "--export-all",
        &base_path,
        listen,
        &port_arg,
        &served,
    ]);
    let remote = format!("git://127.0.0.1:{port}/tiny-dep");
    let ready = (0..50).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(100));
        Command::new("git")
            .args(["ls-remote", &remote, "HEAD"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    });
    assert!(ready, "the loopback git daemon never became reachable");

    std::fs::write(
        workspace.join("Cargo.toml"),
        format!(
            "[package]\nname = \"consumer\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
             [dependencies]\ntiny-dep = {{ git = \"{remote}\" }}\n"
        ),
    )
    .unwrap();
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    std::fs::write(workspace.join("src/lib.rs"), "").unwrap();

    LoopbackDependency {
        daemon,
        _dir: dir,
        workspace,
    }
}

#[cfg(unix)]
#[test]
fn f16_git_listener_exits_when_test_owner_is_killed() {
    use std::io::Write;
    use std::net::TcpStream;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::time::Instant;

    const MARKER: &str = "OXAGENT_TEST_DAEMON_OWNER_MARKER";
    fn remote(workspace: &Path) -> String {
        std::fs::read_to_string(workspace.join("Cargo.toml"))
            .unwrap()
            .split("git://127.0.0.1:")
            .nth(1)
            .unwrap()
            .split('/')
            .next()
            .map(|port| format!("127.0.0.1:{port}"))
            .unwrap()
    }
    fn wait_until(mut predicate: impl FnMut() -> bool) -> bool {
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            if predicate() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }
    if let Some(marker) = std::env::var_os(MARKER) {
        let served = serve_loopback_dependency();
        std::fs::File::create(marker)
            .unwrap()
            .write_all(remote(&served.workspace).as_bytes())
            .unwrap();
        std::thread::sleep(Duration::from_secs(15));
        return;
    }

    let dir = tempdir().unwrap();
    let marker = dir.path().join("ready");
    let concurrent = serve_loopback_dependency();
    let mut owner = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "tests::f16_git_listener_exits_when_test_owner_is_killed",
        ])
        .process_group(0)
        .env(MARKER, &marker)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut killed_listener = String::new();
    let ready = wait_until(|| {
        killed_listener = std::fs::read_to_string(&marker).unwrap_or_default();
        TcpStream::connect(&killed_listener).is_ok()
    });
    owner.kill().unwrap();
    owner.wait().unwrap();
    assert!(ready, "test owner did not report its loopback listener");
    let exited = wait_until(|| TcpStream::connect(&killed_listener).is_err());
    if !exited {
        // A failed assertion must not itself leave the fixture running.
        let _ = Command::new("/bin/kill")
            .args(["-KILL", "--", &format!("-{}", owner.id())])
            .status();
    }
    assert!(exited, "test-owned daemon survived SIGKILL of its owner");
    assert!(
        TcpStream::connect(remote(&concurrent.workspace)).is_ok(),
        "concurrent daemon was disturbed"
    );
}

/// The child config the launch path builds: `sandbox_mode` is the seat's
/// override, and `None` keeps the operator's configured mode. The fresh
/// `CARGO_HOME` rides in through the child env.
#[cfg(unix)]
fn loopback_fetch_config(sandbox_mode: Option<&str>, cargo_home: &Path) -> config::Config {
    use shared::command_policy::{CommandPolicy, NetworkPolicy};

    let mut base = config::Config::default();
    base.security.approval_policy = config::ApprovalPolicy::Unattended;
    base.security
        .extra_child_env
        .insert("CARGO_HOME".to_string(), cargo_home.display().to_string());
    crate::routing::scoped_swarm_config(
        &base,
        &[],
        &CommandPolicy::default(),
        NetworkPolicy::default(),
        config::ApprovalPolicy::Unattended,
        None,
        &[],
        sandbox_mode,
    )
}

/// A tool context that permits exactly `cargo fetch` at read-write, so the
/// command policy is never the reason a leg fails.
#[cfg(unix)]
fn loopback_fetch_ctx(workspace: &Path, scoped: config::Config) -> tools::ToolContext {
    use shared::command_policy::{CommandPolicy, CommandRule, CommandWorkspaceAccess};

    let mut ctx = tools::ToolContext {
        session_id: "test".to_string(),
        user_id: None,
        channel: "test".to_string(),
        workspace: workspace.to_path_buf(),
        config: std::sync::Arc::new(scoped),
        run_id: None,
        tool_call_id: None,
        approval_broker: None,
        approved_command_prefixes: Vec::new(),
        command_policy: None,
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
        context_pressure: Default::default(),
        plan_mode: false,
        process_jobs: None,
    };
    ctx.command_policy = Some(CommandPolicy(vec![CommandRule::new(
        "cargo",
        vec!["fetch".to_string()],
        CommandWorkspaceAccess::ReadWrite,
        180,
    )]));
    ctx
}

/// A git checkout lands as `tiny-dep-<hash>` under `CARGO_HOME/git/checkouts`,
/// which is the durable trace of a fetch that actually reached the remote.
#[cfg(unix)]
fn fetched_tiny_dep(cargo_home: &Path) -> bool {
    std::fs::read_dir(cargo_home.join("git").join("checkouts"))
        .map(|entries| {
            entries
                .flatten()
                .any(|entry| entry.file_name().to_string_lossy().starts_with("tiny-dep"))
        })
        .unwrap_or(false)
}

/// A Full Access seat runs on the host path, so a dependency fetch over
/// loopback works: `scoped_swarm_config` builds the child config exactly as
/// the launch path does, `ProcessExecTool` runs the real `cargo fetch`, and
/// the checkout under the fresh `CARGO_HOME` proves that env reached the
/// child — nothing is reachable but loopback and nothing is read from the
/// operator's cache.
#[cfg(unix)]
#[tokio::test]
async fn a_full_access_child_fetches_a_git_dependency_over_loopback() {
    use tools::Tool as _;

    let mut fixture = serve_loopback_dependency();
    let cargo_home = fixture.workspace.join("cargo-home");
    let full_config = loopback_fetch_config(Some("full-access"), &cargo_home);
    assert_eq!(
        full_config.security.sandbox_mode,
        config::SandboxMode::FullAccess,
        "the full-access seat must carry the host sandbox"
    );
    assert!(
        !full_config
            .security
            .extra_child_env
            .contains_key("CARGO_NET_OFFLINE"),
        "a full-access seat must not be told to build offline"
    );
    let result = tools::ProcessExecTool
        .execute(
            loopback_fetch_ctx(&fixture.workspace, full_config),
            serde_json::json!({"command": "cargo", "args": ["fetch"]}),
        )
        .await
        .unwrap();
    let fetched = fetched_tiny_dep(&cargo_home);
    let outcome = format!("error={:?}\n{}", result.error, result.output);
    fixture.daemon.kill();
    assert!(
        result.error.is_none() && fetched,
        "a full-access child must fetch the loopback dependency: {outcome}"
    );
}

/// The control leg for the same fixture: a confined seat has no loopback
/// reach, so the identical fetch must fail and land no checkout. The
/// offline pin is the fail-fast rail — without it cargo's retry ladder
/// spends child turns on DNS timeouts before the build ever starts, which
/// is why the seat is told to resolve from the local registry cache.
#[cfg(unix)]
#[tokio::test]
async fn a_confined_child_cannot_fetch_a_git_dependency_over_loopback() {
    use tools::Tool as _;

    let mut fixture = serve_loopback_dependency();
    let cargo_home = fixture.workspace.join("confined-cargo-home");
    let confined = loopback_fetch_config(None, &cargo_home);
    assert_ne!(
        confined.security.sandbox_mode,
        config::SandboxMode::FullAccess,
        "no seat override must not land a confined child on the host sandbox"
    );
    assert_eq!(
        confined
            .security
            .extra_child_env
            .get("CARGO_NET_OFFLINE")
            .map(String::as_str),
        Some("true"),
        "a confined child carries the offline pin"
    );
    let result = tools::ProcessExecTool
        .execute(
            loopback_fetch_ctx(&fixture.workspace, confined),
            serde_json::json!({"command": "cargo", "args": ["fetch"]}),
        )
        .await
        .unwrap();
    let fetched = fetched_tiny_dep(&cargo_home);
    let outcome = format!("error={:?}\n{}", result.error, result.output);
    fixture.daemon.kill();
    assert!(
        result.error.is_some(),
        "a confined child must not fetch over loopback: {outcome}"
    );
    assert!(
        !fetched,
        "a refused confined fetch must land no checkout: {outcome}"
    );
}

#[tokio::test]
async fn f17_empty_final_halt_names_the_retry_budget() {
    // The empty-response ladder is bounded — the send plus two recovery
    // re-prompts — but the halt classified as `Other`, so it wrote no hint and
    // emitted no `provider_unhealthy` notice: the operator saw a bare error
    // with no budget and no next step.
    let dir = tempdir().unwrap();
    let llm = Arc::new(ScriptedProvider::new(vec![
        text_response(""),
        text_response(""),
        text_response(""),
        text_response("unexpected"),
    ]));
    let agent = Agent::new(
        Arc::new(test_config(dir.path())),
        llm.clone(),
        persistent_store(dir.path()).await,
    )
    .await
    .unwrap();

    let events = Arc::new(StdMutex::new(Vec::new()));
    let captured = Arc::clone(&events);
    agent
        .set_oxloop_event_sink(Some(Arc::new(move |_snapshot, event, _seq| {
            captured.lock().unwrap().push(event);
        })))
        .await;

    let session = "f17-budget".to_string();
    let error = run_turn(&agent, &session, "test").await.unwrap_err();
    assert!(
        error.to_string().contains("empty response after 2 retries"),
        "{error}"
    );
    // The bound itself: the send plus two re-prompts, never the fourth scripted
    // answer.
    assert_eq!(llm.messages().await.len(), 3);

    let history = agent.memory.get_history(&session).await.to_vec();
    let hint = history
        .iter()
        .find(|message| {
            message.role == shared::types::MessageRole::System && message.content.contains("2 of 2")
        })
        .unwrap_or_else(|| panic!("retry-budget hint missing from the thread: {history:?}"));
    assert!(hint.content.contains("empty response"), "{}", hint.content);
    assert!(hint.content.contains("0 left"), "{}", hint.content);

    let events = events.lock().unwrap().clone();
    let notice = events
        .iter()
        .find(|event| event.name == "oxloop.provider_unhealthy")
        .unwrap_or_else(|| {
            let names: Vec<_> = events.iter().map(|event| event.name.clone()).collect();
            panic!("no provider_unhealthy notice among {names:?}")
        });
    let payload = notice.payload.as_ref().expect("notice payload");
    assert_eq!(payload["class"], json!("empty_final"), "{payload}");
    assert_eq!(payload["retry_budget"]["spent"], json!(2), "{payload}");
    assert_eq!(payload["retry_budget"]["limit"], json!(2), "{payload}");
}

#[cfg(unix)]
#[tokio::test]
async fn f21_success_is_the_exit_signal_not_the_output_text() {
    // `data.success` mirrors the failure code the tool computed, not the
    // presence of `Error:` prose in the output. Both shapes persist, so a
    // failing call is distinguishable without parsing text.
    let dir = tempdir().unwrap();
    let memory_dir = tempdir().unwrap();
    let memory = persistent_store(memory_dir.path()).await;
    let mut config = test_config(dir.path());
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    config.security.sandbox_mode = config::SandboxMode::FullAccess;
    let llm = Arc::new(ScriptedProvider::new(vec![
        tool_response(
            "try succeeding command",
            vec![tool_call(
                "exit-ok",
                "process_exec",
                json!({
                    "command": "sh", "args": ["-c", "printf 'Error: ordinary stderr' >&2; exit 0"]
                }),
            )],
        ),
        tool_response(
            "try failing command",
            vec![tool_call(
                "exit-fail",
                "process_exec",
                json!({
                    "command": "sh", "args": ["-c", "printf 'Error: intentional failure' >&2; exit 7"]
                }),
            )],
        ),
        text_response("done"),
    ]));
    let agent = Agent::new(Arc::new(config), llm, memory.clone())
        .await
        .unwrap();
    let session = "f21-success".to_string();
    run_turn(&agent, &session, "test").await.unwrap();

    let runs = memory.list_agent_runs(&session, 1, true).await.unwrap();
    let results: Vec<_> = runs[0]
        .steps
        .iter()
        .flat_map(|step| &step.tool_results)
        .collect();
    assert_eq!(results.len(), 2, "{results:?}");
    for (result, code, message) in [
        (results[0], 0, "Error: ordinary stderr"),
        (results[1], 7, "Error: intentional failure"),
    ] {
        let data = result.data.as_ref().expect("persisted exit metadata");
        println!(
            "persisted row: exit_code={} success={} error={:?}",
            data["exit_code"], data["success"], result.error
        );
        assert!(result.output.contains(message), "{result:?}");
        assert_eq!(data["exit_code"], code, "{result:?}");
        assert_eq!(data["success"], code == 0, "{result:?}");
        assert_eq!(result.error.is_none(), code == 0, "{result:?}");
    }
}
