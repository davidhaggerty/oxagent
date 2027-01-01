use super::*;
use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use runtime::llm_providers;
use runtime::llm_providers::{
    ChatChunk, ChatDelta, ChatMessage, ChatResponse, LLMProvider, TokenUsage,
};
use runtime::memory::{
    BenchmarkScorecard, BenchmarkTaskRun, ChecklistItem, FlightReceipt, InboxItem, InboxStatus,
    ScheduledTask, ScheduledTaskDelivery, SessionGuidance, WorkerStatus,
};
use shared::supervisor::RunSupervisor;
use shared::test_artifacts::TempArtifact;
use std::collections::VecDeque;
use std::path::Path;
use std::pin::Pin;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tokio::sync::Mutex;
use tower::util::ServiceExt;

const TEST_GATEWAY_TOKEN: &str = "test-gateway-token";
const TEST_AUTH_HEADER: &str = "Bearer test-gateway-token";

/// Fresh suite workspace, created. `TempArtifact` deletes it on drop, and the
/// prefix list it sweeps against is the one `scripts/clean-test-tmp.sh` reads.
fn new_temp_test_workspace(prefix: &str) -> TempArtifact {
    TempArtifact::workspace(prefix)
}

/// Fresh suite config-file path — not created here. The runtime writes this
/// file later, from a path it was handed at construction, so no guard owns it:
/// it is swept, not dropped.
fn new_temp_test_config_path(prefix: &str) -> PathBuf {
    // `benchmark_artifacts_root` is `config_dir.parent()/oxagent-artifacts`, so the
    // config sits two levels below temp_dir: directly in `/tmp` on Linux that puts
    // the artifacts root at `/oxagent-artifacts`, which CI cannot write.
    let dir = TempArtifact::unowned_path(prefix, "");
    let config_dir = dir.join("config");
    std::fs::create_dir_all(&config_dir).expect("test config dir");
    config_dir.join("config.toml")
}

/// Suite artifact path that must stay uncreated until the test's own step.
fn temp_test_artifact_path(prefix: &str) -> TempArtifact {
    TempArtifact::uncreated_path(prefix, "")
}

/// Build an authenticated request with no payload — the shape every GET,
/// DELETE and body-less POST in this suite uses. `method` is the HTTP verb.
fn auth_request(method: &str, uri: impl Into<String>) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri.into())
        .header("Authorization", TEST_AUTH_HEADER)
        .body(Body::empty())
        .unwrap()
}

/// Build an authenticated request carrying a payload. For the JSON routes
/// the bearer token and the JSON content type are the two conventions every
/// call site shares, so they are spelled once — the file had been writing
/// that header three ways, as `Content-Type`, as `content-type`, and via
/// `header::CONTENT_TYPE`.
///
/// The payload stays a `Body` at the call site: across the 91 sites swept
/// here there are 97 distinct `Body::from(..)` expressions. That is data,
/// not a shape, and normalising it would buy nothing but churn.
fn json_request(method: &str, uri: impl Into<String>, body: impl Into<Body>) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri.into())
        .header("Authorization", TEST_AUTH_HEADER)
        .header("content-type", "application/json")
        .body(body.into())
        .unwrap()
}

/// Drive one request through the router and return the response. The suite
/// always awaits a single response and unwraps it, so both live here.
///
/// The router is taken **by value** on purpose. The original `app.oneshot(..)`
/// moved it in, so the router — and the event-bus sender it holds — dropped
/// as soon as routing finished, and that drop is what closes an SSE stream.
/// Handing this a borrow and cloning inside keeps that sender alive, and
/// `global_events_stream_replays_with_seq_ids_and_no_duplicates` then waits
/// forever for a body that never ends. Pass `app` where the call site used
/// `app`, and `app.clone()` where it cloned.
async fn send_request(app: axum::Router, request: Request<Body>) -> axum::response::Response {
    app.oneshot(request).await.unwrap()
}

/// The persistent store the HTTP tests run against. The db filename is never
/// varied, so the caller supplies only the workspace it lives in.
async fn persistent_store(workspace: &Path) -> Arc<runtime::memory::Store> {
    Arc::new(runtime::memory::Store::from(
        Memory::load_persistent(workspace.join("memory.db"))
            .await
            .unwrap(),
    ))
}

struct TestEnvGuard(&'static str);
impl Drop for TestEnvGuard {
    fn drop(&mut self) {
        std::env::remove_var(self.0);
    }
}

async fn state_from_test_parts(
    config: Arc<config::Config>,
    config_path: PathBuf,
    memory: Arc<runtime::memory::Store>,
    agents: Arc<AgentPool>,
    api_keys: Vec<String>,
    event_tx: Option<crate::event_bus::EventBus>,
) -> TransportState {
    let runtime = runtime::RuntimeBuilder::from_config_and_store((*config).clone(), memory)
        .with_config_path(config_path.clone())
        .with_agent_pool(agents)
        .build()
        .await
        .unwrap();
    let mut state = TransportState::from_runtime(runtime, config_path, api_keys, event_tx, None);
    // The ChatGPT auth routes read, write, and delete a credential file. Pin
    // them at a scratch store so a test that drives one of those routes can
    // only ever touch scratch state; the default location is the operator's
    // live sign-in under the config dir.
    state.chatgpt_auth = Arc::new(super::chatgpt_auth::ChatGptAuthFlows::scratch());
    state
}

#[derive(Debug)]
struct RecordingProvider {
    model: String,
    captured_messages: Arc<Mutex<Vec<Vec<ChatMessage>>>>,
    responses: Arc<Mutex<VecDeque<ChatResponse>>>,
    health_checks: AtomicUsize,
}

#[async_trait::async_trait]
impl LLMProvider for RecordingProvider {
    async fn chat_stream(
        &self,
        messages: &[ChatMessage],
        tools: &[runtime::llm_providers::ToolSchema],
    ) -> Result<Pin<Box<dyn futures::Stream<Item = Result<ChatChunk>> + Send>>> {
        let response = self.chat(messages, tools).await?;
        Ok(Box::pin(futures::stream::iter([Ok(ChatChunk {
            delta: ChatDelta {
                content: Some(response.content),
                reasoning_content: None,
                tool_calls: None,
                role: Some("assistant".to_string()),
            },
            finish_reason: response.finish_reason,
            tool_calls: response.tool_calls,
            reasoning_content: None,
            usage: response.usage,
        })])))
    }

    async fn chat(
        &self,
        messages: &[ChatMessage],
        _tools: &[runtime::llm_providers::ToolSchema],
    ) -> Result<ChatResponse> {
        self.captured_messages.lock().await.push(messages.to_vec());
        self.responses
            .lock()
            .await
            .pop_front()
            .ok_or_else(|| Error::Llm("No scripted response left".to_string()))
    }

    fn model(&self) -> &str {
        &self.model
    }

    fn provider_name(&self) -> &str {
        "recording-provider"
    }

    fn provider_type(&self) -> runtime::llm_providers::ProviderType {
        runtime::llm_providers::ProviderType::Local
    }

    async fn health_check(&self) -> bool {
        self.health_checks.fetch_add(1, Ordering::Relaxed);
        true
    }

    // Test mock: temperature is irrelevant to scripted responses, but the
    // override wrapper must SHARE the scripted responses + capture buffer —
    // benchmark runs now stamp a default temperature, so the runner calls
    // with_temperature on every cell. A fresh empty provider would starve
    // each cell of its scripted response.
    fn with_temperature(
        &self,
        _temperature: f32,
    ) -> std::sync::Arc<dyn runtime::llm_providers::LLMProvider> {
        std::sync::Arc::new(RecordingProvider {
            model: self.model.clone(),
            captured_messages: Arc::clone(&self.captured_messages),
            responses: Arc::clone(&self.responses),
            health_checks: AtomicUsize::new(0),
        }) as std::sync::Arc<dyn runtime::llm_providers::LLMProvider>
    }
    fn with_reasoning_effort(
        &self,
        _effort: shared::ReasoningEffort,
    ) -> std::sync::Arc<dyn runtime::llm_providers::LLMProvider> {
        std::sync::Arc::new(RecordingProvider {
            model: self.model.clone(),
            captured_messages: Arc::clone(&self.captured_messages),
            responses: Arc::clone(&self.responses),
            health_checks: AtomicUsize::new(0),
        }) as std::sync::Arc<dyn runtime::llm_providers::LLMProvider>
    }
}

/// A scripted assistant turn: the text is the only field these tests vary.
/// Sites that need reasoning content, tool calls, a different finish reason
/// or real token usage restate it through a struct update.
fn assistant_reply(content: &str) -> ChatResponse {
    ChatResponse {
        content: content.to_string(),
        reasoning_content: None,
        tool_calls: None,
        finish_reason: Some("stop".to_string()),
        usage: TokenUsage::default(),
    }
}

/// A `RecordingProvider` with nothing scripted: an empty response queue, a
/// fresh capture buffer and zero health checks. Sites that script replies
/// build their own provider instead.
fn recording_provider(model: &str) -> RecordingProvider {
    RecordingProvider {
        model: model.to_string(),
        captured_messages: Arc::new(Mutex::new(Vec::new())),
        responses: Arc::new(Mutex::new(VecDeque::new())),
        health_checks: AtomicUsize::new(0),
    }
}

/// The mined GLM windowed-usage-cap body: every title generation against a
/// capped provider returned exactly this shape (429 + "Usage limit reached
/// … Your limit will reset at …"), and the sweep re-offered into it every
/// cooldown window.
const QUOTA_BODY: &str = "HTTP error: 429 Too Many Requests: {\"error\":{\"code\":\"1308\",\"message\":\"Usage limit reached for 5 hour. Your limit will reset at 2026-11-19 03:24:15\"}}";

/// A provider whose every call fails with the mined quota body — the shape
/// the title path must classify instead of retrying blind.
struct QuotaErrorProvider {
    inner: RecordingProvider,
}

#[async_trait::async_trait]
impl LLMProvider for QuotaErrorProvider {
    async fn chat_stream(
        &self,
        _messages: &[ChatMessage],
        _tools: &[runtime::llm_providers::ToolSchema],
    ) -> Result<Pin<Box<dyn futures::Stream<Item = Result<ChatChunk>> + Send>>> {
        Err(Error::Llm(QUOTA_BODY.to_string()))
    }

    async fn chat(
        &self,
        _messages: &[ChatMessage],
        _tools: &[runtime::llm_providers::ToolSchema],
    ) -> Result<ChatResponse> {
        Err(Error::Llm(QUOTA_BODY.to_string()))
    }

    fn model(&self) -> &str {
        self.inner.model()
    }

    fn provider_name(&self) -> &str {
        "quota-error-provider"
    }

    fn provider_type(&self) -> runtime::llm_providers::ProviderType {
        runtime::llm_providers::ProviderType::Local
    }

    async fn health_check(&self) -> bool {
        true
    }

    // The override wrappers hand back a plain recording provider: the title
    // path never re-stamps generation overrides, so the wrapper identity is
    // irrelevant here.
    fn with_temperature(
        &self,
        _temperature: f32,
    ) -> std::sync::Arc<dyn runtime::llm_providers::LLMProvider> {
        std::sync::Arc::new(QuotaErrorProvider {
            inner: recording_provider(self.inner.model()),
        })
    }

    fn with_reasoning_effort(
        &self,
        _effort: shared::ReasoningEffort,
    ) -> std::sync::Arc<dyn runtime::llm_providers::LLMProvider> {
        std::sync::Arc::new(QuotaErrorProvider {
            inner: recording_provider(self.inner.model()),
        })
    }
}

/// A provider that parks every model call on a `Notify` that never fires —
/// holds a run mid-call so the single-active-run guard and the mid-run
/// steering (inject) path can be tested against a genuinely in-flight run.
struct ParkingProvider {
    inner: RecordingProvider,
    park: std::sync::Arc<tokio::sync::Notify>,
    parks_remaining: std::sync::Arc<AtomicUsize>,
}

impl ParkingProvider {
    fn new(inner: RecordingProvider, park: std::sync::Arc<tokio::sync::Notify>) -> Self {
        Self {
            inner,
            park,
            parks_remaining: std::sync::Arc::new(AtomicUsize::new(usize::MAX)),
        }
    }

    fn park_first_n(mut self, n: usize) -> Self {
        self.parks_remaining = std::sync::Arc::new(AtomicUsize::new(n));
        self
    }
}

#[async_trait::async_trait]
impl LLMProvider for ParkingProvider {
    async fn chat_stream(
        &self,
        messages: &[ChatMessage],
        tools: &[runtime::llm_providers::ToolSchema],
    ) -> Result<Pin<Box<dyn futures::Stream<Item = Result<ChatChunk>> + Send>>> {
        if self.parks_remaining.fetch_sub(1, Ordering::SeqCst) >= 1 {
            self.park.notified().await;
        }
        self.inner.chat_stream(messages, tools).await
    }

    async fn chat(
        &self,
        messages: &[ChatMessage],
        tools: &[runtime::llm_providers::ToolSchema],
    ) -> Result<ChatResponse> {
        if self.parks_remaining.fetch_sub(1, Ordering::SeqCst) >= 1 {
            self.park.notified().await;
        }
        self.inner.chat(messages, tools).await
    }

    fn model(&self) -> &str {
        self.inner.model()
    }

    fn provider_name(&self) -> &str {
        "parking-provider"
    }

    fn provider_type(&self) -> runtime::llm_providers::ProviderType {
        runtime::llm_providers::ProviderType::Local
    }

    async fn health_check(&self) -> bool {
        true
    }

    fn with_temperature(
        &self,
        _temperature: f32,
    ) -> std::sync::Arc<dyn runtime::llm_providers::LLMProvider> {
        std::sync::Arc::new(ParkingProvider {
            inner: RecordingProvider {
                model: self.inner.model.clone(),
                captured_messages: Arc::clone(&self.inner.captured_messages),
                responses: Arc::clone(&self.inner.responses),
                health_checks: AtomicUsize::new(0),
            },
            park: Arc::clone(&self.park),
            parks_remaining: Arc::clone(&self.parks_remaining),
        }) as std::sync::Arc<dyn runtime::llm_providers::LLMProvider>
    }
    fn with_reasoning_effort(
        &self,
        _effort: shared::ReasoningEffort,
    ) -> std::sync::Arc<dyn runtime::llm_providers::LLMProvider> {
        std::sync::Arc::new(ParkingProvider {
            inner: RecordingProvider {
                model: self.inner.model.clone(),
                captured_messages: Arc::clone(&self.inner.captured_messages),
                responses: Arc::clone(&self.inner.responses),
                health_checks: AtomicUsize::new(0),
            },
            park: Arc::clone(&self.park),
            parks_remaining: Arc::clone(&self.parks_remaining),
        }) as std::sync::Arc<dyn runtime::llm_providers::LLMProvider>
    }
}

/// The state helpers below return their workspace guard alongside the state:
/// the store, the agent pool, and the config all point into that workspace, so
/// a guard dropped when the helper returned would delete a directory the
/// returned state is still using.
async fn make_test_state_with_responses(
    responses: Vec<ChatResponse>,
) -> (TransportState, Arc<RecordingProvider>, TempArtifact) {
    make_test_state_with_provider_config(
        responses,
        "http://127.0.0.1:9/v1".to_string(),
        "upstream-secret".to_string(),
        false,
        shared::features::FeatureFlags::default(),
    )
    .await
}

async fn make_persistent_test_state_with_responses(
    responses: Vec<ChatResponse>,
) -> (TransportState, Arc<RecordingProvider>, TempArtifact) {
    make_test_state_with_provider_config(
        responses,
        "http://127.0.0.1:9/v1".to_string(),
        "upstream-secret".to_string(),
        true,
        shared::features::FeatureFlags::default(),
    )
    .await
}

async fn make_test_state_with_provider_config(
    responses: Vec<ChatResponse>,
    base_url: String,
    api_key: String,
    persist_memory: bool,
    features: shared::features::FeatureFlags,
) -> (TransportState, Arc<RecordingProvider>, TempArtifact) {
    make_test_state_with_config(responses, base_url, api_key, persist_memory, |config| {
        config.features = features;
    })
    .await
}

async fn make_test_state_with_config(
    responses: Vec<ChatResponse>,
    base_url: String,
    api_key: String,
    _persist_memory: bool,
    mutate: impl FnOnce(&mut config::Config),
) -> (TransportState, Arc<RecordingProvider>, TempArtifact) {
    let workspace = new_temp_test_workspace("oxagent-http-test");

    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config.agent.model = "scripted-model".to_string();
    mutate(&mut config);
    if let Some(agent) = config.multi_agent.agents.get_mut("local") {
        agent.provider.base_url = base_url;
        let env_name = format!(
            "OXAGENT_TEST_PROVIDER_KEY_{}",
            uuid::Uuid::new_v4().simple()
        );
        std::env::set_var(&env_name, api_key);
        agent.provider.api_key_ref = Some(format!("env:{env_name}"));
        agent.provider.model = config.agent.model.clone();
    }
    config.gateway.auth.token = Some(TEST_GATEWAY_TOKEN.to_string());

    let provider = Arc::new(RecordingProvider {
        model: config.agent.model.clone(),
        captured_messages: Arc::new(Mutex::new(Vec::new())),
        responses: Arc::new(Mutex::new(VecDeque::from(responses))),
        health_checks: AtomicUsize::new(0),
    });
    let llm: Arc<dyn LLMProvider> = provider.clone();
    let memory = Memory::load_persistent(config.agent.workspace.join("memory.db"))
        .await
        .unwrap();
    let memory = Arc::new(runtime::memory::Store::from(memory));
    let agents = Arc::new(
        AgentPool::from_test_provider(Arc::new(config.clone()), Arc::clone(&memory), llm)
            .await
            .unwrap(),
    );
    let state = state_from_test_parts(
        Arc::new(config),
        new_temp_test_config_path("oxagent-http-test-config"),
        memory,
        agents,
        Vec::new(),
        None,
    )
    .await;
    (state, provider, workspace)
}

async fn make_test_state_with_gateway_token(
    token: &str,
    responses: Vec<ChatResponse>,
) -> (TransportState, TempArtifact) {
    let workspace = new_temp_test_workspace("oxagent-http-test");

    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config.agent.model = "scripted-model".to_string();
    config.gateway.auth.token = Some(token.to_string());

    let provider = Arc::new(RecordingProvider {
        model: config.agent.model.clone(),
        captured_messages: Arc::new(Mutex::new(Vec::new())),
        responses: Arc::new(Mutex::new(VecDeque::from(responses))),
        health_checks: AtomicUsize::new(0),
    });
    let llm: Arc<dyn LLMProvider> = provider;
    let memory = persistent_store(&workspace).await;
    let agents = Arc::new(
        AgentPool::from_test_provider(Arc::new(config.clone()), Arc::clone(&memory), llm)
            .await
            .unwrap(),
    );
    let state = state_from_test_parts(
        Arc::new(config),
        new_temp_test_config_path("oxagent-http-test-config"),
        memory,
        agents,
        Vec::new(),
        None,
    )
    .await;
    (state, workspace)
}

/// Open an SSE route under test: the request runs on a background task so
/// frames can be published *after* the handler subscribes (a broadcast
/// receiver only sees sends that happen after its `subscribe()` call;
/// publishing before the request arrives would be lost). The 150 ms settle
/// lets the request land and the handler's subscribe attach before the first
/// publish. Returns the bus publisher and the task yielding the response.
async fn open_sse_stream(
    event_tx: crate::event_bus::EventBus,
    state: TransportState,
    uri: &'static str,
    extra_headers: &[(&'static str, &'static str)],
) -> (
    crate::event_bus::EventBus,
    tokio::task::JoinHandle<axum::response::Response>,
) {
    let app = build_rest_router(state);
    let headers: Vec<(&'static str, &'static str)> = extra_headers.to_vec();
    let request_task = tokio::spawn(async move {
        let mut builder = Request::builder()
            .uri(uri)
            .header("Authorization", TEST_AUTH_HEADER);
        for (name, value) in &headers {
            builder = builder.header(*name, *value);
        }
        app.oneshot(builder.body(Body::empty()).unwrap())
            .await
            .unwrap()
    });
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    (event_tx, request_task)
}

/// Await an opened SSE stream's response and return (status, body text).
async fn sse_text(
    request_task: tokio::task::JoinHandle<axum::response::Response>,
) -> (StatusCode, String) {
    let response = request_task.await.unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8_lossy(&body).into_owned())
}

/// Build a test TransportState wired to a live broadcast bus (the SSE swarm
/// progress endpoint taps `event_tx`). The existing builders pass `None`
/// for `event_tx`; this variant returns both the state and the bus sender
/// so a test can publish synthetic `swarm.progress` / `swarm.completed`
/// events and assert the SSE stream forwards + closes.
async fn make_test_state_with_event_bus(
    event_tx: crate::event_bus::EventBus,
) -> (TransportState, TempArtifact) {
    let workspace = new_temp_test_workspace("oxagent-http-test");

    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config.agent.model = "scripted-model".to_string();
    config.gateway.auth.token = Some(TEST_GATEWAY_TOKEN.to_string());

    let provider = Arc::new(recording_provider(&config.agent.model));
    let llm: Arc<dyn LLMProvider> = provider;
    let memory = persistent_store(&workspace).await;
    let agents = Arc::new(
        AgentPool::from_test_provider(Arc::new(config.clone()), Arc::clone(&memory), llm)
            .await
            .unwrap(),
    );
    let state = state_from_test_parts(
        Arc::new(config),
        new_temp_test_config_path("oxagent-http-test-config"),
        memory,
        agents,
        Vec::new(),
        Some(event_tx),
    )
    .await;
    (state, workspace)
}

#[tokio::test]
async fn test_selected_agent_for_session_resolves_explicit_model_profile() {
    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let selected = state
        .selected_agent_for_session("session-a", Some("scripted-model"))
        .await
        .unwrap();
    assert_eq!(selected.as_deref(), Some("default"));
}

#[tokio::test]
async fn test_selected_agent_for_session_resolves_stored_model_profile() {
    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let session_id = "session-b".to_string();
    {
        let memory = state.runtime.store().as_ref();
        memory.ensure_session(&session_id).await;
        memory
            .update_session_metadata(&session_id, |meta| {
                runtime::agent::apply_selected_agent(meta, Some("scripted-model"));
            })
            .await
            .unwrap();
    }

    let selected = state
        .selected_agent_for_session(&session_id, None)
        .await
        .unwrap();
    assert_eq!(selected.as_deref(), Some("default"));
}

#[tokio::test]
async fn test_agent_selector_for_session_preserves_stored_auto() {
    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let session_id = "session-auto".to_string();
    {
        let memory = state.runtime.store().as_ref();
        memory.ensure_session(&session_id).await;
        memory
            .update_session_metadata(&session_id, |meta| {
                runtime::agent::apply_selected_agent(meta, Some(runtime::agent::AUTO_AGENT_ID));
            })
            .await
            .unwrap();
    }

    let selected = state
        .agent_selector_for_session(&session_id, None)
        .await
        .unwrap();
    assert_eq!(selected.as_deref(), Some(runtime::agent::AUTO_AGENT_ID));
}

/// Build a test TransportState with two profiles — a chat-tuned `local` (the
/// global default) and a coding-tuned `coder` — plus
/// `default_project_agent = "coder"`. Used by the kind-aware-default tests.
async fn make_test_state_with_project_default() -> (TransportState, TempArtifact) {
    let workspace = new_temp_test_workspace("oxagent-project-default");

    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config.agent.model = "scripted-model".to_string();
    // Wire the default `local` profile to a dead endpoint (won't be called).
    if let Some(agent) = config.multi_agent.agents.get_mut("local") {
        agent.provider.base_url = "http://127.0.0.1:9/v1".to_string();
        agent.provider.model = "chat-model".to_string();
    }
    // Add a second, coding-tuned profile that project sessions should default to.
    // Clone the local profile (avoids hand-constructing ProviderConfig, which
    // has no Default) and override its model/name.
    let mut coder = config
        .multi_agent
        .agents
        .get("local")
        .cloned()
        .expect("default config has a local profile");
    coder.name = "Coder".to_string();
    coder.provider.model = "coder-model".to_string();
    config.multi_agent.agents.insert("coder".to_string(), coder);
    config.multi_agent.default_project_agent = Some("coder".to_string());
    config.gateway.auth.token = Some(TEST_GATEWAY_TOKEN.to_string());

    let provider = Arc::new(recording_provider(&config.agent.model));
    let _provider_unused = provider; // kept for parity; from_config builds its own providers
    let memory = persistent_store(&workspace).await;
    // Use from_config (not from_test_provider) so the pool reflects the
    // config's agents map — including the `coder` profile — and honors
    // `default_agent`. The dead endpoints are never contacted at build time
    // (provider keys resolve lazily on first request).
    let agents = Arc::new(
        AgentPool::from_config(Arc::new(config.clone()), Arc::clone(&memory))
            .await
            .unwrap(),
    );
    let state = state_from_test_parts(
        Arc::new(config),
        new_temp_test_config_path("oxagent-project-default-config"),
        memory,
        agents,
        Vec::new(),
        None,
    )
    .await;
    (state, workspace)
}

#[tokio::test]
async fn project_session_defaults_to_project_agent() {
    let (state, _workspace) = make_test_state_with_project_default().await;
    let session_id = "project-session".to_string();
    {
        let memory = state.runtime.store().as_ref();
        memory.ensure_session(&session_id).await;
        memory
            .update_session_metadata(&session_id, |meta| {
                runtime::agent::apply_project_root(meta, Some("/repo"));
            })
            .await
            .unwrap();
    }

    // No explicit or stored agent → project default ("coder") wins.
    let selected = state
        .selected_agent_for_session(&session_id, None)
        .await
        .unwrap();
    assert_eq!(selected.as_deref(), Some("coder"));
}

#[tokio::test]
async fn chat_session_ignores_project_default() {
    let (state, _workspace) = make_test_state_with_project_default().await;
    let session_id = "chat-session".to_string();
    {
        let memory = state.runtime.store().as_ref();
        memory.ensure_session(&session_id).await;
        // No project root → session_kind == Chat.
    }

    let selected = state
        .selected_agent_for_session(&session_id, None)
        .await
        .unwrap();
    // Global default ("local"), NOT the project default ("coder").
    assert_eq!(selected.as_deref(), Some("local"));
}

#[tokio::test]
async fn explicit_agent_beats_project_default() {
    let (state, _workspace) = make_test_state_with_project_default().await;
    let session_id = "project-explicit".to_string();
    {
        let memory = state.runtime.store().as_ref();
        memory.ensure_session(&session_id).await;
        memory
            .update_session_metadata(&session_id, |meta| {
                runtime::agent::apply_project_root(meta, Some("/repo"));
            })
            .await
            .unwrap();
    }

    // An explicit agent on the request overrides the project default.
    let selected = state
        .selected_agent_for_session(&session_id, Some("local"))
        .await
        .unwrap();
    assert_eq!(selected.as_deref(), Some("local"));
}

/// A stale `default_project_agent` naming a nonexistent profile must NOT
/// break the session — it falls back silently to the global default.
#[tokio::test]
async fn stale_project_default_falls_back_to_global() {
    // Build a state whose project default names a profile that doesn't exist.
    let workspace = new_temp_test_workspace("oxmark-stale-project");
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config.gateway.auth.token = Some(TEST_GATEWAY_TOKEN.to_string());
    config.multi_agent.default_project_agent = Some("nonexistent-profile".to_string());

    let memory = persistent_store(&workspace).await;
    let agents = Arc::new(
        AgentPool::from_config(Arc::new(config.clone()), Arc::clone(&memory))
            .await
            .unwrap(),
    );
    let state = state_from_test_parts(
        Arc::new(config),
        new_temp_test_config_path("oxmark-stale-config"),
        memory.clone(),
        agents,
        Vec::new(),
        None,
    )
    .await;

    let session_id = "stale-project".to_string();
    {
        let memory = memory.as_ref();
        memory.ensure_session(&session_id).await;
        memory
            .update_session_metadata(&session_id, |meta| {
                runtime::agent::apply_project_root(meta, Some("/repo"));
            })
            .await
            .unwrap();
    }

    // Falls back to the global default ("local"), does not error.
    let selected = state
        .selected_agent_for_session(&session_id, None)
        .await
        .unwrap();
    assert_eq!(selected.as_deref(), Some("local"));
}

#[tokio::test]
async fn test_checkpoint_list_and_restore_routes() {
    // The operator checkpoint surface (list + restore) rides the same
    // shadow repo as the model-facing tools.
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let workspace = tempfile::tempdir().unwrap();
    let session_id = "checkpoint-route-session".to_string();
    state
        .runtime
        .store()
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    state
        .runtime
        .store()
        .update_session_metadata(&session_id, |meta| {
            shared::types::apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
        })
        .await
        .unwrap();

    // Take a snapshot through the shadow repo (the tools' mechanism).
    std::fs::write(workspace.path().join("a.txt"), "v1\n").unwrap();
    let repo = git::ShadowRepo::open(
        workspace.path(),
        &workspace.path().join(".oxagent/checkpoints-git"),
    )
    .await
    .unwrap();
    let snapshot = repo.snapshot("before the refactor").await.unwrap();

    // GET /checkpoints lists it (root commit + snapshot).
    let response = send_request(
        app.clone(),
        auth_request("GET", format!("/api/v1/sessions/{session_id}/checkpoints")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let entries = json["checkpoints"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["hash"], snapshot.hash);
    assert_eq!(entries[0]["subject"], "before the refactor");

    // POST /restore rewinds the workspace to the root commit.
    std::fs::write(workspace.path().join("a.txt"), "v2\n").unwrap();
    let response = send_request(
        app.clone(),
        json_request(
            "POST",
            format!("/api/v1/sessions/{session_id}/checkpoints/restore"),
            Body::from(serde_json::json!({ "hash": entries[1]["hash"] }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json["reverted"]
        .as_array()
        .unwrap()
        .iter()
        .any(|path| path == "a.txt"));
    assert!(!workspace.path().join("a.txt").exists());

    // A missing hash is rejected.
    let response = send_request(
        app,
        json_request(
            "POST",
            format!("/api/v1/sessions/{session_id}/checkpoints/restore"),
            Body::from(r#"{}"#),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn undo_route_reverts_the_last_checkpoint() {
    // `POST /sessions/:id/undo` — the `/undo` slash command's REST sibling:
    // reverts the workspace to the most recent checkpoint and pops it, so
    // a second undo reports nothing left (undid: false).
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let workspace = tempfile::tempdir().unwrap();
    let session_id = "undo-route-session".to_string();
    state
        .runtime
        .store()
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    state
        .runtime
        .store()
        .update_session_metadata(&session_id, |meta| {
            shared::types::apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
        })
        .await
        .unwrap();

    // Simulate an auto-checkpointed edit, then undo it through the route.
    std::fs::write(workspace.path().join("a.txt"), "v1\n").unwrap();
    let repo = git::ShadowRepo::open(
        workspace.path(),
        &workspace.path().join(".oxagent/checkpoints-git"),
    )
    .await
    .unwrap();
    repo.snapshot("auto: before apply_patch").await.unwrap();
    std::fs::write(workspace.path().join("a.txt"), "v2\n").unwrap();

    let response = send_request(
        app.clone(),
        auth_request("POST", format!("/api/v1/sessions/{session_id}/undo")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["undid"], true);
    assert!(json["reverted"]
        .as_array()
        .unwrap()
        .iter()
        .any(|path| path == "a.txt"));
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("a.txt")).unwrap(),
        "v1\n"
    );

    // The popped checkpoint is gone, but the workspace started empty, so
    // the v1 residue is the first edit itself — dirty against the root.
    // The next undo rewinds to the root baseline (the first edit's only
    // guard), and only then is there nothing left to undo.
    let response = send_request(
        app.clone(),
        auth_request("POST", format!("/api/v1/sessions/{session_id}/undo")),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["undid"], true);
    assert!(!workspace.path().join("a.txt").exists());

    let response = send_request(
        app,
        auth_request("POST", format!("/api/v1/sessions/{session_id}/undo")),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["undid"], false);
    assert!(json["message"]
        .as_str()
        .unwrap()
        .contains("Nothing to undo"));
}

#[tokio::test]
async fn diff_route_returns_the_last_edit_diff() {
    // `GET /sessions/:id/diff` — the `/diff` slash command's REST sibling:
    // the tracked diff plus untracked files since the last checkpoint.
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let workspace = tempfile::tempdir().unwrap();
    let session_id = "diff-route-session".to_string();
    state
        .runtime
        .store()
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    state
        .runtime
        .store()
        .update_session_metadata(&session_id, |meta| {
            shared::types::apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
        })
        .await
        .unwrap();

    let response = send_request(
        app.clone(),
        auth_request("GET", format!("/api/v1/sessions/{session_id}/diff")),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["diff"], "");
    assert_eq!(json["truncated"], false);

    // After an edit since the last checkpoint, the diff shows it.
    std::fs::write(workspace.path().join("a.txt"), "v1\n").unwrap();
    let repo = git::ShadowRepo::open(
        workspace.path(),
        &workspace.path().join(".oxagent/checkpoints-git"),
    )
    .await
    .unwrap();
    repo.snapshot("auto: before apply_patch").await.unwrap();
    std::fs::write(workspace.path().join("a.txt"), "v2\n").unwrap();

    let response = send_request(
        app,
        auth_request("GET", format!("/api/v1/sessions/{session_id}/diff")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json["diff"].as_str().unwrap().contains("a.txt"), "{json}");
    assert_eq!(json["truncated"], false);
}

#[tokio::test]
async fn clear_route_truncates_the_transcript_only() {
    // `POST /sessions/:id/clear` — the `/clear` slash command's REST
    // sibling: truncates messages; the session row (goal, settings, work
    // state) survives.
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let session_id = "clear-route-session".to_string();
    state
        .runtime
        .store()
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    state
        .runtime
        .store()
        .update_session_metadata(&session_id, |meta| {
            shared::types::apply_project_root(
                meta,
                Some(std::env::temp_dir().to_string_lossy().as_ref()),
            );
        })
        .await
        .unwrap();
    state
        .runtime
        .store()
        .append_message(&session_id, shared::types::Message::user("hello"))
        .await;
    state
        .runtime
        .store()
        .append_message(&session_id, shared::types::Message::assistant("hi"))
        .await;

    let response = send_request(
        app.clone(),
        auth_request("POST", format!("/api/v1/sessions/{session_id}/clear")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["cleared"], 2);
    assert!(json["message"]
        .as_str()
        .unwrap()
        .contains("Cleared 2 messages"));

    // The session row survives — the transcript is truncated, not deleted.
    assert!(
        state.runtime.store().session_exists(&session_id).await,
        "session row must survive /clear"
    );
    assert_eq!(state.runtime.store().history_length(&session_id).await, 0);

    // Clearing an already-empty transcript is a no-op, not an error (the
    // service's index-0 guard would otherwise reject it).
    let response = send_request(
        app,
        auth_request("POST", format!("/api/v1/sessions/{session_id}/clear")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["cleared"], 0);
    assert!(json["message"].as_str().unwrap().contains("already empty"));
}

#[tokio::test]
async fn init_route_scaffolds_agents_md_only_when_missing() {
    // `POST /sessions/:id/init` — the `/init` slash command's REST sibling:
    // manifest-stack detection writes a starter AGENTS.md; an existing file
    // is never overwritten.
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(
        workspace.path().join("Cargo.toml"),
        "[package]\nname = \"demo\"\n",
    )
    .unwrap();
    let session_id = "init-route-session".to_string();
    state
        .runtime
        .store()
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    state
        .runtime
        .store()
        .update_session_metadata(&session_id, |meta| {
            shared::types::apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
        })
        .await
        .unwrap();

    let response = send_request(
        app.clone(),
        auth_request("POST", format!("/api/v1/sessions/{session_id}/init")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["written"], true);
    assert!(workspace.path().join("AGENTS.md").exists());
    let first_content = std::fs::read_to_string(workspace.path().join("AGENTS.md")).unwrap();
    assert!(first_content.contains("demo"), "{first_content}");

    // A second call leaves the operator's file untouched.
    std::fs::write(workspace.path().join("AGENTS.md"), "operator content\n").unwrap();
    let response = send_request(
        app,
        auth_request("POST", format!("/api/v1/sessions/{session_id}/init")),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["written"], false);
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("AGENTS.md")).unwrap(),
        "operator content\n"
    );
}

#[tokio::test]
async fn test_command_center_lists_enriches_and_controls_runs() {
    // The Command Center surface: the enriched in-flight list plus the
    // supervisor-level pause/resume/cancel controls.
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let session_id = "command-center-session".to_string();
    state
        .runtime
        .store()
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    state
        .runtime
        .store()
        .update_session_metadata(&session_id, |meta| {
            meta.title = Some("Command Center Thread".to_string());
            runtime::agent::apply_selected_agent(meta, Some("local"));
        })
        .await
        .unwrap();

    // Register a live chat run against that session, exactly like the
    // gateway's chat launch path does.
    let generation = state.runtime.generation();
    let run_id = "cc-run-1".to_string();
    state
        .runtime
        .runs()
        .register(shared::supervisor::RunTicket {
            run_id: run_id.clone(),
            session_id: Some(session_id.clone()),
            kind: shared::supervisor::RunKind::Chat,
            parent_run_id: None,
            generation_id: generation.id,
            created_at: chrono::Utc::now(),
        })
        .await
        .unwrap();
    state
        .runtime
        .runs()
        .transition(&run_id, shared::supervisor::RunStatus::Running)
        .await
        .unwrap();

    // GET /command-center lists it with the session + agent context.
    let response = send_request(app.clone(), auth_request("GET", "/api/v1/command-center")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let runs = json["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["run_id"], run_id);
    assert_eq!(runs[0]["kind"], "chat");
    assert_eq!(runs[0]["status"], "running");
    assert_eq!(runs[0]["session_title"], "Command Center Thread");
    assert_eq!(runs[0]["session_id"], session_id);
    assert_eq!(runs[0]["agent"]["profile_id"], "local");
    assert_eq!(runs[0]["pending_approvals"], 0);

    // POST pause flips the supervisor status to Paused...
    let response = send_request(
        app.clone(),
        auth_request("POST", format!("/api/v1/runs/{run_id}/pause")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let snapshot = state
        .runtime
        .runs()
        .snapshot(&run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(snapshot.status, shared::supervisor::RunStatus::Paused);

    // ...and resume brings it back to Running.
    let response = send_request(
        app.clone(),
        auth_request("POST", format!("/api/v1/runs/{run_id}/resume")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let snapshot = state
        .runtime
        .runs()
        .snapshot(&run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(snapshot.status, shared::supervisor::RunStatus::Running);

    // Resuming a non-paused run is a 409; unknown runs are 404.
    let response = send_request(
        app.clone(),
        auth_request("POST", format!("/api/v1/runs/{run_id}/resume")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let response = send_request(
        app.clone(),
        auth_request("POST", "/api/v1/runs/missing-run/pause"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    // Cancel still reaches the run through the global control.
    let response = send_request(
        app,
        auth_request("POST", format!("/api/v1/runs/{run_id}/cancel")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(state
        .runtime
        .runs()
        .cancellation_token(&run_id)
        .await
        .unwrap()
        .is_cancelled());
}

#[derive(Clone, Debug, Default)]
struct QuiescenceTool {
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
    exited: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl runtime::tools::Tool for QuiescenceTool {
    fn name(&self) -> &str {
        "quiescence_barrier"
    }

    fn schema(&self) -> runtime::tools::ToolSchema {
        runtime::tools::ToolSchema::new(
            self.name(),
            "Wait on the test-controlled barrier",
            serde_json::json!({"type": "object"}),
        )
    }

    async fn execute(
        &self,
        _context: runtime::tools::ToolContext,
        _params: serde_json::Value,
    ) -> Result<shared::types::ToolResult> {
        struct MarkExit<'a>(&'a AtomicUsize);
        impl Drop for MarkExit<'_> {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }

        let _exit = MarkExit(&self.exited);
        self.entered.notify_one();
        self.release.notified().await;
        Ok(shared::types::ToolResult {
            tool_name: self.name().to_string(),
            output: "barrier released".to_string(),
            error: None,
            data: None,
        })
    }
}

#[tokio::test]
async fn test_guarded_cancel_quiesces_a_run_blocked_in_a_tool() {
    use runtime::agent::{Agent, RunBindings};
    use shared::supervisor::{RunKind, RunStatus, RunTicket};
    use std::time::Duration;

    let (state, provider, _workspace) = make_test_state_with_responses(vec![ChatResponse {
        tool_calls: Some(vec![shared::types::ToolCall {
            id: "call-barrier".to_string(),
            name: "quiescence_barrier".to_string(),
            arguments: serde_json::json!({}),
        }]),
        finish_reason: Some("tool_calls".to_string()),
        ..assistant_reply("")
    }])
    .await;
    let control_client = build_rest_router(state.clone());
    let runs = state.runtime.runs().clone();
    let generation = state.runtime.generation();
    let run_id = uuid::Uuid::new_v4().to_string();
    let session_id = uuid::Uuid::new_v4().to_string();
    runs.register(RunTicket {
        run_id: run_id.clone(),
        session_id: Some(session_id.clone()),
        kind: RunKind::Chat,
        parent_run_id: None,
        generation_id: generation.id,
        created_at: chrono::Utc::now(),
    })
    .await
    .unwrap();
    runs.transition(&run_id, RunStatus::Running).await.unwrap();
    let token = runs.cancellation_token(&run_id).await.unwrap();

    let tool = QuiescenceTool::default();
    let catalog = runtime::tools::ToolCatalogBuilder::new()
        .register(tool.clone())
        .build();
    let agent = Agent::new_with_catalog(
        generation.config.clone(),
        provider.clone(),
        state.runtime.store().clone(),
        catalog,
        None,
    )
    .await
    .unwrap();
    let iterations = Arc::new(AtomicUsize::new(0));
    agent
        .set_oxloop_event_sink(Some(Arc::new({
            let iterations = iterations.clone();
            move |_, event, _| {
                if event.name == "oxloop.iteration.started" {
                    iterations.fetch_add(1, Ordering::SeqCst);
                }
            }
        })))
        .await;
    let runner = tokio::spawn({
        let runs = runs.clone();
        let bindings = RunBindings {
            run_id: run_id.clone(),
            generation_id: generation.id,
            cancellation: token.clone(),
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
        async move {
            let answer = agent
                .process_message_with_bindings(
                    session_id,
                    "Call the barrier tool.",
                    "chat",
                    None,
                    bindings.clone(),
                    None,
                )
                .await
                .expect("a cancelled run answers as cancelled, not as an error");
            assert!(
                answer
                    .content
                    .starts_with("Cancelled during tool execution"),
                "the runner must surface cancellation from the tool boundary: {answer:?}"
            );
            runs.transition(&bindings.run_id, RunStatus::Cancelled)
                .await
                .unwrap();
        }
    });

    let deadline = Duration::from_secs(10);
    tokio::time::timeout(deadline, tool.entered.notified())
        .await
        .expect("the fake provider must park the real runner inside the tool");
    assert_eq!(provider.captured_messages.lock().await.len(), 1);
    assert_eq!(iterations.load(Ordering::SeqCst), 1);

    let reload = state
        .runtime
        .reload(runtime::ConfigEdit::Replace((*generation.config).clone()))
        .await
        .unwrap();
    assert_eq!(reload.previous_generation_id, generation.id);
    assert_ne!(reload.generation_id, generation.id);
    let cancel = |expected_generation| {
        send_request(
            control_client.clone(),
            auth_request(
                "POST",
                format!("/api/v1/runs/{run_id}/cancel?generation={expected_generation}"),
            ),
        )
    };

    // Reload advances the host epoch, not the ticket of the in-flight run.
    let stale = cancel(reload.generation_id).await;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    let body = to_bytes(stale.into_body(), usize::MAX).await.unwrap();
    let refusal: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(refusal["reason"], "stale_generation");
    let snapshot = runs.snapshot(&run_id).await.unwrap().unwrap();
    assert_eq!(snapshot.status, RunStatus::Running);
    assert_eq!(snapshot.ticket.generation_id, generation.id);
    assert!(!token.is_cancelled());
    assert!(!runner.is_finished());
    assert_eq!(tool.exited.load(Ordering::SeqCst), 0);
    assert_eq!(provider.captured_messages.lock().await.len(), 1);
    assert_eq!(iterations.load(Ordering::SeqCst), 1);

    assert_eq!(cancel(generation.id).await.status(), StatusCode::OK);
    assert!(token.is_cancelled());
    tool.release.notify_one();
    tokio::time::timeout(deadline, runner)
        .await
        .expect("the cancelled runner must join")
        .unwrap();
    assert_eq!(tool.exited.load(Ordering::SeqCst), 1);
    assert_eq!(provider.captured_messages.lock().await.len(), 1);
    assert_eq!(iterations.load(Ordering::SeqCst), 1);
    assert_eq!(
        runs.snapshot(&run_id).await.unwrap().unwrap().status,
        RunStatus::Cancelled
    );
}

#[tokio::test]
async fn session_delete_stops_and_settles_an_active_run() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let session_id = "delete-active".to_string();
    let run_id = "delete-active-run".to_string();
    state
        .runtime
        .sessions()
        .create(&session_id, None, "cli")
        .await
        .unwrap();
    let runs = state.runtime.runs().clone();
    runs.register(shared::supervisor::RunTicket {
        run_id: run_id.clone(),
        session_id: Some(session_id.clone()),
        kind: shared::supervisor::RunKind::Chat,
        parent_run_id: None,
        generation_id: 7,
        created_at: chrono::Utc::now(),
    })
    .await
    .unwrap();
    let token = runs.cancellation_token(&run_id).await.unwrap();
    let runtime = state.runtime.clone();
    let settling_session = session_id.clone();
    let finalizer = tokio::spawn(async move {
        token.cancelled().await;
        assert!(runtime.sessions().exists(&settling_session).await);
        runs.transition(&run_id, shared::supervisor::RunStatus::Cancelled)
            .await
            .unwrap();
    });
    let response = send_request(
        app,
        auth_request("DELETE", format!("/api/v1/sessions/{session_id}")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    tokio::time::timeout(std::time::Duration::from_secs(1), finalizer)
        .await
        .unwrap()
        .unwrap();
    assert!(!state.runtime.sessions().exists(&session_id).await);
}

#[tokio::test]
async fn requested_base_and_guarded_stop_artifact_capture() {
    assert_requested_base_and_guarded_stop(true).await;
}

#[tokio::test]
async fn guarded_stop_capture_records_no_changes_without_a_ref() {
    assert_requested_base_and_guarded_stop(false).await;
}

async fn assert_requested_base_and_guarded_stop(write_artifact: bool) {
    use runtime::swarm::PoolOrchestrator;
    use runtime::tools::SwarmOrchestrator;
    use shared::swarm::SWARM_BASE_SHA_KEY;
    use std::time::Duration;

    let (state, _, workspace) = make_test_state_with_responses(Vec::new()).await;
    // Keep Git's linked-worktree admin paths short on Windows.
    let checkout = tempfile::tempdir().unwrap();
    let repo = checkout.path().to_path_buf();
    runtime::git::ensure_repository(&repo).await.unwrap();
    let git = |cwd: &Path, args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(cwd)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    git(&repo, &["config", "core.autocrlf", "false"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    git(&repo, &["tag", "requested"]);
    git(
        &repo,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "--allow-empty",
            "-m",
            "local checkout only",
        ],
    );
    let requested = git(&repo, &["rev-parse", "requested^{commit}"]);
    let stale = git(&repo, &["rev-parse", "HEAD"]);
    assert_ne!(
        stale, requested,
        "fixture checkout must differ from requested base"
    );

    let memory = Arc::clone(state.runtime.store());
    let parent = "f27b-parent".to_owned();
    memory
        .create_session(parent.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    let park = Arc::new(tokio::sync::Notify::new());
    let provider = Arc::new(ParkingProvider::new(RecordingProvider {
        model: "scripted-model".into(),
        captured_messages: Arc::new(Mutex::new(Vec::new())),
        responses: Arc::new(Mutex::new(VecDeque::from([ChatResponse {
            tool_calls: Some(vec![shared::types::ToolCall {
                id: "write-artifact".into(),
                name: if write_artifact { "apply_patch" } else { "read" }.into(),
                arguments: if write_artifact {
                    serde_json::json!({"patch": "*** Begin Patch\n*** Add File: child.txt\n+salvaged work\n*** End Patch"})
                } else {
                    serde_json::json!({"path": "child.txt"})
                },
            }]),
            finish_reason: Some("tool_calls".into()),
            ..assistant_reply("")
        }]))),
        health_checks: AtomicUsize::new(0),
    }, Arc::clone(&park)).park_first_n(2));
    let mut config = config::Config::default();
    config.agent.workspace = runtime::git::strip_verbatim_prefix(&repo.canonicalize().unwrap());
    let pool = Arc::new(
        AgentPool::from_test_provider(Arc::new(config), memory.clone(), provider.clone())
            .await
            .unwrap(),
    );
    let supervisor: Arc<dyn RunSupervisor> = state.runtime.runs().clone();
    let wave_id = "f27b-wave";
    let orchestrator = PoolOrchestrator::new(
        Arc::downgrade(&pool),
        Arc::new(config::SwarmConfig::default()),
        ["default".to_owned()].into_iter().collect(),
        serde_json::from_value(serde_json::json!({
            "swarm_run_id": wave_id, "worker_count": 1, "approval_policy": "workspace",
            "worker_profiles": ["default"], "parent_session_id": parent,
            "started_at": chrono::Utc::now(), "child_channel": false,
        }))
        .unwrap(),
    )
    .with_supervisor(supervisor, 27);
    let request = serde_json::from_value(serde_json::json!({
        "tasks": [{"task": "Write child.txt", "access": "workspace_write"}], "base_ref": "requested", "background": false,
    }))
    .unwrap();
    let mut wave = tokio::spawn(async move { orchestrator.swarm_spawn(request).await });
    let registered = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(snapshot) = state
                .runtime
                .runs()
                .active_runs()
                .await
                .unwrap()
                .into_iter()
                .find(|r| r.ticket.parent_run_id.as_deref() == Some(wave_id))
            {
                break snapshot.ticket;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    let ticket = tokio::select! {
        ticket = registered => ticket.expect("seat must register"),
        result = &mut wave => panic!("wave ended before Stop: {result:?}"),
    };
    let session = ticket.session_id.unwrap();
    let metadata = memory.get_session_metadata(&session).await.unwrap();
    assert_eq!(
        metadata.metadata[SWARM_BASE_SHA_KEY], requested,
        "seat used stale checkout instead of requested base"
    );
    let root = pool.session_workspace("default", &session).await.unwrap();
    assert_eq!(
        git(&root, &["rev-parse", "HEAD"]),
        requested,
        "worktree used stale checkout instead of requested base"
    );

    park.notify_one();
    tokio::time::timeout(Duration::from_secs(10), async {
        while provider.parks_remaining.load(Ordering::SeqCst) != 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("seat must enter its second model iteration");
    if write_artifact {
        assert_eq!(
            std::fs::read_to_string(root.join("child.txt")).unwrap(),
            "salvaged work\n"
        );
    } else {
        assert!(!root.join("child.txt").exists());
    }
    let execution_id = ticket.run_id;
    let stop = send_request(build_rest_router(state.clone()), auth_request("POST", format!(
        "/api/v1/sessions/{session}/oxloop/cancel?expected_generation={}&expected_run_id={execution_id}", ticket.generation_id
    ))).await;
    assert_eq!(stop.status(), StatusCode::OK);
    let result = tokio::time::timeout(Duration::from_secs(10), wave)
        .await
        .expect("guarded Stop must end the seat")
        .unwrap()
        .unwrap();
    assert_eq!(
        provider.parks_remaining.load(Ordering::SeqCst),
        0,
        "no model iterations after Stop"
    );
    let reader = runtime::memory::Store::open_sqlite(workspace.join("memory.db"))
        .await
        .unwrap();
    let run = reader
        .get_agent_run(&execution_id)
        .await
        .unwrap()
        .expect("terminal outcome row");
    assert_eq!(run.status, "canceled", "{result:?}");
    assert!(run.finished_at.is_some());
    assert_eq!(run.total_tool_calls, 1);
    let receipt = reader
        .get_flight_receipt(&format!("oxloop:{execution_id}"))
        .await
        .unwrap()
        .expect("receipt for exact execution id");
    if write_artifact {
        let artifact_ref = receipt.metadata["artifact_ref"].as_str().unwrap_or_else(|| {
            panic!(
                "cancelled seat's artifact must be retrievable by exact execution id; receipt metadata: {}, refs: {}, wave: {result:?}",
                receipt.metadata,
                git(&repo, &["for-each-ref", "refs/oxagent/swarm/"])
            )
        });
        assert_eq!(receipt.metadata["integration_state"], "pending_review");
        assert_eq!(receipt.base_revision.as_deref(), Some(requested.as_str()));
        assert_eq!(
            git(&repo, &["show", &format!("{artifact_ref}:child.txt")]),
            "salvaged work"
        );
    } else {
        assert_eq!(receipt.metadata["integration_state"], "no_changes");
        assert!(receipt.metadata.get("artifact_ref").is_none());
        assert!(git(&repo, &["for-each-ref", "refs/oxagent/swarm/"]).is_empty());
    }
    assert_eq!(git(&repo, &["rev-parse", "HEAD"]), stale);
    assert!(
        !repo.join("child.txt").exists(),
        "Stop must not apply child changes"
    );
    assert!(!root.exists(), "the artifact must survive seat disposal");
}

#[tokio::test]
async fn session_stop_checks_generation_before_cancelling() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let session_id = "guarded-stop".to_string();
    let run_id = "guarded-run".to_string();
    state
        .runtime
        .sessions()
        .create(&session_id, None, "cli")
        .await
        .unwrap();
    state
        .runtime
        .runs()
        .register(shared::supervisor::RunTicket {
            run_id: run_id.clone(),
            session_id: Some(session_id.clone()),
            kind: shared::supervisor::RunKind::Chat,
            parent_run_id: None,
            generation_id: 7,
            created_at: chrono::Utc::now(),
        })
        .await
        .unwrap();
    let response = send_request(
        app.clone(),
        json_request(
            "PATCH",
            format!("/api/v1/sessions/{session_id}/goal"),
            Body::from(serde_json::json!({"objective": "keep working"}).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    state
        .runtime
        .store()
        .update_work_state(&session_id, |work| {
            work.worker.auto_run = true;
            work.worker.run_requested = true;
        })
        .await
        .unwrap();
    let token = state
        .runtime
        .runs()
        .cancellation_token(&run_id)
        .await
        .unwrap();
    let path = format!("/api/v1/sessions/{session_id}/oxloop");
    let response = send_request(
        app.clone(),
        auth_request("GET", format!("{path}?detail=false&limit=0")),
    )
    .await;
    let active: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    for (query, status, reason) in [
        (
            "expected_generation=99",
            StatusCode::CONFLICT,
            "stale_generation",
        ),
        (
            "expected_generation=7&expected_run_id=previous-run",
            StatusCode::CONFLICT,
            "unreachable",
        ),
    ] {
        let response = send_request(
            app.clone(),
            auth_request("POST", format!("{path}/cancel?{query}")),
        )
        .await;
        assert_eq!(response.status(), status);
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(body["reason"], reason);
        assert_ne!(body["cancelled"], true);
        assert!(!token.is_cancelled());
        let goal = runtime::goal::get_or_seed_goal(&state.runtime, &session_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(goal.status, shared::goal::GoalStatus::Active);
        assert!(
            state
                .runtime
                .store()
                .get_work_state(&session_id)
                .await
                .unwrap()
                .worker
                .auto_run
        );
    }
    assert_eq!(active["active_run"]["generation_id"], 7);
    let response = send_request(
        app,
        auth_request(
            "POST",
            format!("{path}/cancel?expected_generation=7&expected_run_id={run_id}"),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(body["cancelled"], true);
    assert_eq!(body["goal_paused"], true);
    assert_eq!(body["worker_parked"], true);
    assert!(token.is_cancelled());
}

#[tokio::test]
async fn test_run_cancel_generation_guard_refusals() {
    // The epoch guard on the cancel path: a stale `?generation=` refuses
    // loudly and cancels nothing, the live generation cancels, and an
    // unknown run id is a distinct 404 — the three refusal bodies stay
    // distinguishable to the client.
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let run_id = "cc-epoch-guard".to_string();
    state
        .runtime
        .runs()
        .register(shared::supervisor::RunTicket {
            run_id: run_id.clone(),
            session_id: None,
            kind: shared::supervisor::RunKind::Consult,
            parent_run_id: None,
            generation_id: 7,
            created_at: chrono::Utc::now(),
        })
        .await
        .unwrap();
    state
        .runtime
        .runs()
        .transition(&run_id, shared::supervisor::RunStatus::Running)
        .await
        .unwrap();

    // Stale: 409 with a distinct body, and the run keeps running.
    let response = send_request(
        app.clone(),
        auth_request(
            "POST",
            format!("/api/v1/runs/{run_id}/cancel?generation=999"),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let json: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(json["reason"], "stale_generation");
    assert!(
        !state
            .runtime
            .runs()
            .cancellation_token(&run_id)
            .await
            .unwrap()
            .is_cancelled(),
        "a stale stop must cancel nothing"
    );

    // The live generation cancels.
    let response = send_request(
        app.clone(),
        auth_request("POST", format!("/api/v1/runs/{run_id}/cancel?generation=7")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let json: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(json["status"], "cancelled");
    assert!(state
        .runtime
        .runs()
        .cancellation_token(&run_id)
        .await
        .unwrap()
        .is_cancelled());

    // Unknown run: 404 with a distinct body.
    let response = send_request(app, auth_request("POST", "/api/v1/runs/missing-run/cancel")).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let json: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(json["reason"], "unknown_run");
}

/// Seed `count` autonomous sessions (no goal) — each one a waiting-thread
/// candidate: armed with nothing to work, and with no live run, so
/// the board's `runs` cannot speak for it. Created oldest first, and
/// `update_session_metadata` stamps `updated_at` on every write, so the
/// returned order is also ascending `stalled_since`.
async fn seed_autonomous_sessions(
    state: &TransportState,
    prefix: &str,
    count: usize,
) -> Vec<String> {
    let mut ids = Vec::with_capacity(count);
    for index in 0..count {
        let session_id = format!("{prefix}-{index}");
        state
            .runtime
            .store()
            .create_session(session_id.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        state
            .runtime
            .store()
            .update_session_metadata(&session_id, |meta| {
                meta.title = Some(format!("Stalled {index}"));
                shared::types::apply_autonomous(meta, true);
            })
            .await
            .unwrap();
        ids.push(session_id);
    }
    ids
}

fn attention_order(json: &serde_json::Value) -> Vec<String> {
    json["attention"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["session_id"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn test_command_center_attention_orders_the_newest_stall_first() {
    // The attention scan walks a HashMap and the batch is re-read on every
    // poll, so before this list was sorted the rows reshuffled under a
    // 2-second poll and no two snapshots agreed on the order.
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let ids = seed_autonomous_sessions(&state, "cc-attention-order", 3).await;

    let response = send_request(app.clone(), auth_request("GET", "/api/v1/command-center")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    // Newest stall first: the freshest thing demanding an eye leads.
    assert_eq!(
        attention_order(&json),
        vec![ids[2].clone(), ids[1].clone(), ids[0].clone()]
    );
    assert_eq!(json["attention_total"], 3, "counted before the cap");
    for row in json["attention"].as_array().unwrap() {
        assert_eq!(row["kind"], "autonomous_no_plan");
        // The age the board files the row under is always present, so a row is
        // never filed under an unknown age.
        let stalled = row["stalled_since"].as_str().unwrap();
        assert!(
            chrono::DateTime::parse_from_rfc3339(stalled).is_ok(),
            "stalled_since must be a timestamp, got {stalled}"
        );
    }

    // The order holds across polls — which is the whole point of the sort.
    let response = send_request(app, auth_request("GET", "/api/v1/command-center")).await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let again: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(attention_order(&json), attention_order(&again));
}

#[tokio::test]
async fn test_command_center_attention_cap_keeps_the_freshest_stalls() {
    // The cap was applied DURING the arbitrary walk, so a full board showed an
    // arbitrary 20 of the stalled threads — a fresh stall could be crowded out
    // entirely by old ones, with nothing on screen to say so.
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let ids = seed_autonomous_sessions(&state, "cc-attention-cap", 21).await;

    let response = send_request(app, auth_request("GET", "/api/v1/command-center")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let listed = attention_order(&json);
    assert_eq!(listed.len(), 20, "the section's cap");
    assert_eq!(
        json["attention_total"], 21,
        "the pre-cap count, so a client can say 20 of 21"
    );
    assert_eq!(listed[0], ids[20], "the newest stall leads");
    assert!(
        !listed.contains(&ids[0]),
        "the oldest stall is the one the cap drops"
    );
}

#[tokio::test]
async fn test_command_center_settings_round_trip_and_snapshot_echo() {
    use axum::body::Body;

    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());

    // The defaults, straight out of CommandCenterConfig::default().
    let response = send_request(
        app.clone(),
        auth_request("GET", "/api/v1/command-center-settings"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["stalled_after_minutes"], 120);

    let response = send_request(
        app.clone(),
        json_request(
            "PATCH",
            "/api/v1/command-center-settings",
            Body::from(serde_json::json!({ "stalled_after_minutes": 45 }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["stalled_after_minutes"], 45);

    // The knob persists to disk like every other settings surface — it is a
    // config value, not a session pref.
    let reloaded = config::Config::load_from_path(state.config_path.as_ref().as_path()).unwrap();
    assert_eq!(reloaded.command_center.stalled_after_minutes, 45);

    // And the board reads the same number, so the window and the config cannot
    // disagree about what counts as news.
    let response = send_request(app, auth_request("GET", "/api/v1/command-center")).await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["stalled_after_minutes"], 45);
}

#[tokio::test]
async fn test_command_center_recently_ended_lists_terminal_runs() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());

    let session_id = "cc-recently-ended-session".to_string();
    state
        .runtime
        .store()
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    state
        .runtime
        .store()
        .update_session_metadata(&session_id, |meta| {
            meta.title = Some("Recently Ended Thread".to_string());
        })
        .await
        .unwrap();

    let now = chrono::Utc::now();
    // A failure three minutes ago (inside the window, carries error text),
    // an operator cancellation ten minutes ago, an older completion on the
    // first thread, and a still-running row (no finish stamp). Only the
    // first two belong in the tail, newest finish first — the two-hour-old
    // row condenses away (its thread's newest ending is the failure) and the
    // unfinished row never enters the terminal tail. The two live rows sit
    // on separate sessions: the tail is condensed per session, so one thread's
    // two endings would legitimately collapse to one row.
    let cancelled_session_id = "cc-recently-ended-cancelled-session".to_string();
    state
        .runtime
        .store()
        .create_session(
            cancelled_session_id.clone(),
            shared::types::SessionMetadata::new(),
        )
        .await
        .unwrap();
    let mut failed = test_run_row(
        "cc-ended-failed",
        &session_id,
        "failed",
        now - chrono::Duration::minutes(3),
    );
    failed.error = Some("provider exploded".to_string());
    state
        .runtime
        .store()
        .record_agent_run(failed)
        .await
        .unwrap();
    let cancelled = test_run_row(
        "cc-ended-cancelled",
        &cancelled_session_id,
        "cancelled",
        now - chrono::Duration::minutes(10),
    );
    state
        .runtime
        .store()
        .record_agent_run(cancelled)
        .await
        .unwrap();
    let stale = test_run_row(
        "cc-ended-stale",
        &session_id,
        "completed",
        now - chrono::Duration::hours(2),
    );
    state.runtime.store().record_agent_run(stale).await.unwrap();
    let mut running = test_run_row("cc-ended-running", &session_id, "running", now);
    running.finished_at = None;
    state
        .runtime
        .store()
        .record_agent_run(running)
        .await
        .unwrap();

    let response = send_request(app.clone(), auth_request("GET", "/api/v1/command-center")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let ended = json["recently_ended"].as_array().unwrap();
    assert_eq!(ended.len(), 2);
    assert_eq!(ended[0]["run_id"], "cc-ended-failed");
    assert_eq!(ended[0]["status"], "failed");
    assert_eq!(ended[0]["channel"], "chat");
    assert_eq!(ended[0]["session_title"], "Recently Ended Thread");
    assert_eq!(ended[0]["error"], "provider exploded");
    assert!(ended[0]["duration_ms"].is_u64());
    assert_eq!(ended[1]["run_id"], "cc-ended-cancelled");
    assert_eq!(ended[1]["error"], serde_json::Value::Null);
    assert!(ended
        .iter()
        .all(|row| row["run_id"] != "cc-ended-stale" && row["run_id"] != "cc-ended-running"));
}

/// The swarm-uptake trend section lists finished swarm runs across sessions,
/// newest finish first, each with its parsed terminal rollup — and a
/// pre-rollup record degrades to an explicit null, never a zero that would
/// read as "no collaboration".
#[tokio::test]
async fn test_command_center_swarm_uptake_trend_lists_rollups() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());

    let session_id = "cc-uptake-session".to_string();
    state
        .runtime
        .store()
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();

    let now = chrono::Utc::now();
    // A rollup-bearing run (result_json exactly as finalize writes it) and a
    // pre-rollup record — the trend must show both honestly.
    let with_rollup = serde_json::json!({
        "status": "completed",
        "content": "done",
        "agent": null,
        "tokens_used": null,
        "duration_ms": 1200,
        "error": null,
        "planners_tried": [],
        "rollup": {
            "children_recorded": 2,
            "children_posted": 1,
            "channel_posts": 3,
            "channel_reads": 1,
            "channel_automatic_deliveries": 0,
            "completed_children": 1,
            "max_iterations_children": 0,
            "cancelled_children": 0,
            "failed_children": 1,
            "waves_retained": 1,
        }
    });
    state
        .runtime
        .store()
        .upsert_swarm_run(
            "cc-uptake-1",
            &session_id,
            "ship the thing",
            "completed",
            2,
            "workspace",
            &now,
            Some(&now),
            Some(&with_rollup.to_string()),
            None,
        )
        .await
        .unwrap();
    let legacy = serde_json::json!({
        "status": "failed",
        "content": "",
        "agent": null,
        "tokens_used": null,
        "duration_ms": 5,
        "error": "pre-rollup burn",
        "planners_tried": [],
    });
    state
        .runtime
        .store()
        .upsert_swarm_run(
            "cc-uptake-0",
            &session_id,
            "older burn",
            "failed",
            2,
            "workspace",
            &(now - chrono::Duration::minutes(5)),
            Some(&(now - chrono::Duration::minutes(4))),
            Some(&legacy.to_string()),
            None,
        )
        .await
        .unwrap();

    let response = send_request(app, auth_request("GET", "/api/v1/command-center")).await;
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "snapshot failed: {}",
        String::from_utf8_lossy(&body)
    );
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let trend = json["swarm_uptake_recent"]
        .as_array()
        .expect("swarm-uptake trend section present");
    assert_eq!(trend.len(), 2, "both finished runs listed, newest first");
    assert_eq!(trend[0]["swarm_run_id"], "cc-uptake-1");
    assert_eq!(trend[0]["rollup"]["children_posted"], 1);
    assert_eq!(trend[0]["rollup"]["channel_posts"], 3);
    assert_eq!(trend[0]["rollup"]["failed_children"], 1);
    assert_eq!(trend[1]["swarm_run_id"], "cc-uptake-0");
    assert!(
        trend[1]["rollup"].is_null(),
        "pre-rollup records degrade to an explicit null, never zeros"
    );
}

/// The tail's bounds are operator-tunable: `ended_window_minutes` +
/// `ended_limit` widen or narrow the page (clamped server-side), and
/// `ended_channel` narrows to one side of the chat vs benchmarks split. The
/// payload echoes the effective values so a client pages "show older" from
/// the server's truth.
#[tokio::test]
async fn test_command_center_recently_ended_query_params() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let now = chrono::Utc::now();
    for (run_id, session_id, channel, age_minutes) in [
        ("cc-qp-chat-new", "cc-qp-chat-new-session", "chat", 10),
        ("cc-qp-bench", "benchmark:cc-qp-bench-run", "benchmark", 20),
        ("cc-qp-chat-old", "cc-qp-chat-old-session", "desktop", 180),
    ] {
        let mut row = test_run_row(
            run_id,
            session_id,
            "completed",
            now - chrono::Duration::minutes(age_minutes),
        );
        row.channel = channel.to_string();
        state.runtime.store().record_agent_run(row).await.unwrap();
    }

    fn ended_ids(json: &serde_json::Value) -> Vec<&str> {
        json["recently_ended"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["run_id"].as_str().unwrap())
            .collect()
    }

    // Defaults: the 24-hour window carries all three, newest finish first.
    let response = send_request(app.clone(), auth_request("GET", "/api/v1/command-center")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let json: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(
        ended_ids(&json),
        ["cc-qp-chat-new", "cc-qp-bench", "cc-qp-chat-old"]
    );
    assert_eq!(json["recently_ended_window_minutes"], 1440);
    assert_eq!(json["recently_ended_limit"], 40);
    assert_eq!(json["recently_ended_channel"], "all");

    // One hour back: the three-hour-old row drops out of the window.
    let response = send_request(
        app.clone(),
        auth_request("GET", "/api/v1/command-center?ended_window_minutes=60"),
    )
    .await;
    let json: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(ended_ids(&json), ["cc-qp-chat-new", "cc-qp-bench"]);
    assert_eq!(json["recently_ended_window_minutes"], 60);

    // Limit one: only the newest ending ships, echoed as the effective page.
    let response = send_request(
        app.clone(),
        auth_request("GET", "/api/v1/command-center?ended_limit=1"),
    )
    .await;
    let json: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(ended_ids(&json), ["cc-qp-chat-new"]);
    assert_eq!(json["recently_ended_limit"], 1);

    // Bench side only: the harness channel lands, the thread rows stay out.
    let response = send_request(
        app.clone(),
        auth_request("GET", "/api/v1/command-center?ended_channel=bench"),
    )
    .await;
    let json: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(ended_ids(&json), ["cc-qp-bench"]);
    assert_eq!(json["recently_ended_channel"], "bench");

    // Chat side only: both thread rows, the harness run held out.
    let response = send_request(
        app.clone(),
        auth_request("GET", "/api/v1/command-center?ended_channel=chat"),
    )
    .await;
    let json: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(ended_ids(&json), ["cc-qp-chat-new", "cc-qp-chat-old"]);

    // An unknown channel value is a client bug, not a silent "all".
    let response = send_request(
        app.clone(),
        auth_request("GET", "/api/v1/command-center?ended_channel=bogus"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

/// The tail is condensed against the live board: a session whose next turn is
/// already in flight is dropped (the board speaks for it), and a session that
/// ran several times in the window contributes only its NEWEST ending. A raw
/// audit page does neither — it repeats one chatty thread down the list and
/// double-lists any session that restarted.
#[tokio::test]
async fn test_command_center_recently_ended_condenses_against_live_runs() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());

    for session_id in [
        "cc-condense-busy",
        "cc-condense-chatty",
        "cc-condense-quiet",
    ] {
        state
            .runtime
            .store()
            .create_session(
                session_id.to_string(),
                shared::types::SessionMetadata::new(),
            )
            .await
            .unwrap();
    }

    let now = chrono::Utc::now();
    // Busy: one ended turn, then a live run on the same session. The ended row
    // must not ship — the board already carries this session.
    let mut busy_old = test_run_row(
        "cc-busy-old",
        "cc-condense-busy",
        "failed",
        now - chrono::Duration::minutes(5),
    );
    busy_old.error = Some("first attempt".to_string());
    state
        .runtime
        .store()
        .record_agent_run(busy_old)
        .await
        .unwrap();
    // Chatty: three turns inside the window — only the newest survives.
    for (index, minutes_ago) in [9, 6, 2].into_iter().enumerate() {
        state
            .runtime
            .store()
            .record_agent_run(test_run_row(
                &format!("cc-chatty-{index}"),
                "cc-condense-chatty",
                "completed",
                now - chrono::Duration::minutes(minutes_ago),
            ))
            .await
            .unwrap();
    }
    let mut quiet = test_run_row(
        "cc-quiet-only",
        "cc-condense-quiet",
        "completed",
        now - chrono::Duration::minutes(4),
    );
    quiet.error = Some("ignored".to_string());
    state.runtime.store().record_agent_run(quiet).await.unwrap();

    let generation = state.runtime.generation();
    state
        .runtime
        .runs()
        .register(shared::supervisor::RunTicket {
            run_id: "cc-busy-live".to_string(),
            session_id: Some("cc-condense-busy".to_string()),
            kind: shared::supervisor::RunKind::Chat,
            parent_run_id: None,
            generation_id: generation.id,
            created_at: chrono::Utc::now(),
        })
        .await
        .unwrap();
    state
        .runtime
        .runs()
        .transition("cc-busy-live", shared::supervisor::RunStatus::Running)
        .await
        .unwrap();

    let response = send_request(app.clone(), auth_request("GET", "/api/v1/command-center")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let runs = json["runs"].as_array().unwrap();
    let ended = json["recently_ended"].as_array().unwrap();

    // The live session is on the board, not in the tail.
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["session_id"], "cc-condense-busy");
    assert!(ended
        .iter()
        .all(|row| row["session_id"] != "cc-condense-busy"));

    // One row per session, the chatty thread's NEWEST turn (2 minutes ago),
    // and the untouched session alongside it.
    let chatty = ended
        .iter()
        .filter(|row| row["session_id"] == "cc-condense-chatty")
        .collect::<Vec<_>>();
    assert_eq!(chatty.len(), 1, "one row per session, newest wins");
    assert_eq!(chatty[0]["run_id"], "cc-chatty-2");
    assert_eq!(
        ended
            .iter()
            .filter(|row| row["session_id"] == "cc-condense-quiet")
            .count(),
        1
    );
    assert_eq!(ended.len(), 2);
}

#[tokio::test]
async fn test_project_memory_routes_round_trip() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let workspace = tempfile::tempdir().unwrap();
    let session_id = "memory-route-session".to_string();
    state
        .runtime
        .store()
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    state
        .runtime
        .store()
        .update_session_metadata(&session_id, |meta| {
            shared::types::apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
        })
        .await
        .unwrap();

    // GET before any write: content is null.
    let response = send_request(
        app.clone(),
        auth_request("GET", format!("/api/v1/sessions/{session_id}/memory")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json["content"].is_null());

    // PUT seeds the memory; GET reads it back.
    let response = send_request(
        app.clone(),
        json_request(
            "PUT",
            format!("/api/v1/sessions/{session_id}/memory"),
            Body::from(serde_json::json!({ "content": "- Tests: run with `uv run`" }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let response = send_request(
        app.clone(),
        auth_request("GET", format!("/api/v1/sessions/{session_id}/memory")),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["content"], "- Tests: run with `uv run`");

    // DELETE clears it; GET reports null again.
    let response = send_request(
        app.clone(),
        auth_request("DELETE", format!("/api/v1/sessions/{session_id}/memory")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["removed"], true);
}

#[tokio::test]
async fn test_project_raw_route_serves_media_bytes_behind_auth() {
    // The raw-bytes route is what makes a `view_image` row (or an image or
    // audio file in the Files panel) displayable and playable: `.../project/file`
    // reports `binary: true` with no content, so the bytes need their own route.
    // Pinned here through the real router: auth, the base64 payload for both
    // media families, and every refusal.
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let workspace = tempfile::tempdir().unwrap();
    let session_id = "raw-route-session".to_string();
    state
        .runtime
        .store()
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    state
        .runtime
        .store()
        .update_session_metadata(&session_id, |meta| {
            shared::types::apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
        })
        .await
        .unwrap();

    let png: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3];
    std::fs::write(workspace.path().join("shot.png"), png).unwrap();
    std::fs::write(workspace.path().join("notes.txt"), "hello\n").unwrap();
    std::fs::write(
        workspace.path().join("huge.png"),
        vec![0u8; 8 * 1024 * 1024 + 1],
    )
    .unwrap();

    // A minimal RIFF/WAVE header followed by samples — the route does not parse
    // audio, it serves bytes, but a real header keeps the fixture honest.
    let wav: Vec<u8> = [
        &b"RIFF"[..],
        &(36u32.to_le_bytes()),
        &b"WAVEfmt "[..],
        &(16u32.to_le_bytes()),
        &(1u16.to_le_bytes()),
        &(1u16.to_le_bytes()),
        &(44_100u32.to_le_bytes()),
        &(176_400u32.to_le_bytes()),
        &(2u16.to_le_bytes()),
        &(16u16.to_le_bytes()),
        &b"data"[..],
        &(16u32.to_le_bytes()),
        &[0u8; 16][..],
    ]
    .concat();
    std::fs::write(workspace.path().join("beat.wav"), &wav).unwrap();
    std::fs::write(
        workspace.path().join("huge.wav"),
        vec![0u8; 8 * 1024 * 1024 + 1],
    )
    .unwrap();

    let uri = |path: &str| format!("/api/v1/sessions/{session_id}/project/file/raw?path={path}");
    let request = |path: &str| {
        Request::builder()
            .uri(uri(path))
            .header("Authorization", TEST_AUTH_HEADER)
            .body(Body::empty())
            .unwrap()
    };

    let unauthorized = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(uri("shot.png"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);

    let served = app.clone().oneshot(request("shot.png")).await.unwrap();
    assert_eq!(served.status(), StatusCode::OK);
    let body = to_bytes(served.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["path"], "shot.png");
    assert_eq!(json["mime"], "image/png");
    assert_eq!(json["size"], png.len());
    use base64::Engine as _;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(json["data_base64"].as_str().unwrap())
        .unwrap();
    assert_eq!(decoded, png, "the route serves the file's exact bytes");

    // Audio is admitted beside images so the Files panel can hand a playable
    // file to its `<audio>` viewer — same shape, same policy, its own MIME.
    let served_audio = app.clone().oneshot(request("beat.wav")).await.unwrap();
    assert_eq!(served_audio.status(), StatusCode::OK);
    let body = to_bytes(served_audio.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["path"], "beat.wav");
    assert_eq!(json["mime"], "audio/wav");
    assert_eq!(json["size"], wav.len());
    let decoded_audio = base64::engine::general_purpose::STANDARD
        .decode(json["data_base64"].as_str().unwrap())
        .unwrap();
    assert_eq!(decoded_audio, wav, "the audio bytes survive the round trip");

    // A text file is not a viewer payload, an oversize image is refused with
    // the same ceiling `view_image` enforces, and a miss keeps the explorer's
    // not-found dialect. The size check runs after the MIME check, so an
    // oversize AUDIO file is a 413 too — never a 415 that would claim the
    // format is unsupported.
    assert_eq!(
        app.clone()
            .oneshot(request("notes.txt"))
            .await
            .unwrap()
            .status(),
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
    assert_eq!(
        app.clone()
            .oneshot(request("huge.png"))
            .await
            .unwrap()
            .status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
    assert_eq!(
        app.clone()
            .oneshot(request("huge.wav"))
            .await
            .unwrap()
            .status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
    let missing = app.clone().oneshot(request("missing.png")).await.unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    let body = to_bytes(missing.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["error"], "Path not found in workspace: missing.png");
}

#[tokio::test]
async fn test_project_file_opens_a_workspace_absolute_path() {
    // The live report: clicking a tool row's path chip left the Explorer on
    // "Path not found in workspace: Volumes/…/crates/gateway/src/http/tests.rs"
    // — leading `/` eaten, the rest re-rooted under the workspace — about a file
    // the workspace plainly held. The chip carries the tool call's own path, and
    // an agent nearly always names a file absolutely, so the explorer routes
    // resolve an absolute path that sits inside the workspace.
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let workspace = tempfile::tempdir().unwrap();
    let session_id = "absolute-path-session".to_string();
    state
        .runtime
        .store()
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    state
        .runtime
        .store()
        .update_session_metadata(&session_id, |meta| {
            shared::types::apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
        })
        .await
        .unwrap();

    // Canonical here because `resolve_workspace` canonicalizes (/var is a
    // symlink to /private/var on macOS), and the chip carries the real path.
    let root = workspace.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("crates/gateway/src/http")).unwrap();
    std::fs::write(
        root.join("crates/gateway/src/http/tests.rs"),
        "fn held() {}\n",
    )
    .unwrap();
    let relative = "crates/gateway/src/http/tests.rs";

    let uri = |path: &str| format!("/api/v1/sessions/{session_id}/project/file?path={path}");
    let request = |path: &str| {
        Request::builder()
            .uri(uri(path))
            .header("Authorization", TEST_AUTH_HEADER)
            .body(Body::empty())
            .unwrap()
    };

    // Absolute and inside the workspace: the file opens, and the response names
    // it the way the tree, the diff scope, and the viewer's title do.
    let absolute = root.join(relative);
    let served = app
        .clone()
        .oneshot(request(absolute.to_str().unwrap()))
        .await
        .unwrap();
    assert_eq!(served.status(), StatusCode::OK);
    let body = to_bytes(served.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["path"], relative);
    assert_eq!(json["content"], "fn held() {}\n");

    // The workspace-relative reading every other explorer client uses is intact.
    let relative_served = app.clone().oneshot(request(relative)).await.unwrap();
    assert_eq!(relative_served.status(), StatusCode::OK);

    // The Review tab's scoped diff takes the same path chip: an absolute scope
    // names the file it named, so the diff is that file's and not a scope that
    // matches nothing.
    std::fs::write(root.join("other.txt"), "other\n").unwrap();
    let diff_uri = format!(
        "/api/v1/sessions/{session_id}/project/diff?path={}",
        absolute.to_str().unwrap()
    );
    let diff_response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(diff_uri)
                .header("Authorization", TEST_AUTH_HEADER)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(diff_response.status(), StatusCode::OK);
    let body = to_bytes(diff_response.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let diff = json["diff"].as_str().unwrap_or_default();
    assert!(
        diff.contains(relative),
        "the scoped diff names the file: {diff}"
    );
    assert!(!diff.contains("other.txt"), "and nothing else: {diff}");

    // And the absolute reading is not jailed to the workspace. A file outside it
    // — the live case: a full-access session rendered into
    // `/Volumes/…/blender-bench-scratch/gee`, the chip carried that absolute
    // path, and the viewer answered "Path not found in workspace" about a file
    // that was right there — opens, because reads are free except masked
    // operator state. The response names it absolutely: no tree entry exists to
    // name it instead.
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("hd3_still_013.txt"), "rendered\n").unwrap();
    let outside_path = outside
        .path()
        .join("hd3_still_013.txt")
        .canonicalize()
        .unwrap();
    let free = app
        .clone()
        .oneshot(request(outside_path.to_str().unwrap()))
        .await
        .unwrap();
    assert_eq!(free.status(), StatusCode::OK);
    let body = to_bytes(free.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["path"], outside_path.to_string_lossy().as_ref());
    assert_eq!(json["content"], "rendered\n");

    // The free read is not a traversal primitive: a `..` component is still a
    // 400, so no client spells its way through the workspace jail.
    let traversal = app.clone().oneshot(request("../secret.txt")).await.unwrap();
    assert_eq!(traversal.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_fleet_refresh_respects_health_cache_ttl() {
    let (state, provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state);

    for uri in [
        "/api/v1/fleet?refresh=1",
        "/api/v1/fleet?refresh=1",
        "/api/v1/fleet?refresh=1&force=1",
    ] {
        let response = send_request(app.clone(), auth_request("GET", uri)).await;
        assert_eq!(response.status(), StatusCode::OK);
    }

    assert_eq!(provider.health_checks.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn test_benchmark_run_completes_with_failed_tasks_when_provider_errors() {
    let (state, provider, _workspace) = make_persistent_test_state_with_responses(Vec::new()).await;
    state
        .runtime
        .store()
        .upsert_benchmark(::runtime::benchmarks::default_benchmark())
        .await
        .unwrap();
    let app = build_rest_router(state.clone());

    let run_response = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/benchmarks/oxmark-14/runs",
            Body::from(r#"{"agents":["default"],"samples":1}"#),
        ),
    )
    .await;
    assert_eq!(run_response.status(), StatusCode::OK);
    let body = to_bytes(run_response.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let run_id = json["run"]["run_id"].as_str().unwrap();

    let mut stored = None;
    let in_flight: Arc<tokio::sync::Mutex<std::collections::HashSet<String>>> =
        Arc::new(tokio::sync::Mutex::new(std::collections::HashSet::new()));
    for _ in 0..600 {
        // The HTTP handler only seeds the queued run; the worker drains it.
        // Drive one drain tick per poll so the spawned execution makes
        // progress (mirroring the runtime-owned queue worker's loop).
        state
            .runtime
            .drain_benchmark_queue_once(Arc::clone(&in_flight))
            .await;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        stored = state
            .runtime
            .store()
            .get_benchmark_run(run_id)
            .await
            .unwrap();
        if stored.as_ref().is_some_and(|r| r.finished_at.is_some()) {
            break;
        }
    }
    // All 14 cells executed (each failed quality) — completion status is
    // "complete"; the score/passed/failed columns carry the quality story.
    // A task_run is stored per cell even when callers opt into
    // multi-sampling, so task_runs.len() is still 14.
    let stored = stored.unwrap();
    assert_eq!(stored.status, "complete");
    assert_eq!(stored.task_runs.len(), 14);
    assert_eq!(stored.failed, 14);
    assert!(stored.finished_at.is_some());
    assert!(stored
        .task_runs
        .iter()
        .all(|task| task.status == "failed" && task.failure_reason.is_some()));

    let memory = state.runtime.store().as_ref();
    let progress_session_id = format!("benchmark:{run_id}");
    assert!(memory
        .sessions()
        .await
        .iter()
        .any(|id| id == &progress_session_id));
    // With samples:1 (single-shot), there's exactly one task session per cell.
    assert_eq!(
        memory
            .sessions()
            .await
            .iter()
            .filter(|id| id.starts_with(&format!("benchmark-task:{run_id}:")))
            .count(),
        14
    );
    let response = send_request(app, auth_request("GET", "/api/v1/sessions")).await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let sessions = json["sessions"].as_array().unwrap();
    // Benchmark sessions are hidden from the thread list.
    assert_eq!(sessions.len(), 0);

    let captured = provider.captured_messages.lock().await;
    assert_eq!(
        captured.len(),
        14,
        "task results: {:?}",
        stored
            .task_runs
            .iter()
            .map(|task| (&task.task_id, &task.failure_reason))
            .collect::<Vec<_>>()
    );
    assert!(captured.iter().all(|request| {
        request
            .iter()
            .filter(|message| message.role == "user")
            .count()
            == 1
    }));
}

#[tokio::test]
async fn test_benchmark_results_endpoint_returns_stored_db_results() {
    let (state, _, _workspace) = make_persistent_test_state_with_responses(Vec::new()).await;
    let benchmark = ::runtime::benchmarks::default_benchmark();
    let task_id = benchmark.tasks[0].task_id.clone();
    let now = Utc::now();
    let mut run = ::runtime::benchmarks::new_run(&benchmark.benchmark_id, vec!["auto".to_string()]);
    run.status = "complete".to_string();
    run.finished_at = Some(now);
    run.score = 1.0;
    run.passed = 1;
    run.task_runs.push(BenchmarkTaskRun {
        cached_input_tokens: 0,
        cache_write_tokens: 0,
        cache_miss_tokens: 0,
        cache_breakdown_calls: 0,

        pricing_revision: None,
        estimated_cost_usd: None,

        task_run_id: "bench-result-1:auto:exact_response".to_string(),
        run_id: run.run_id.clone(),
        task_id,
        target_agent: "auto".to_string(),
        requested_agent: Some("auto".to_string()),
        selected_agent: Some("local-q4".to_string()),
        model: Some("qwen2.5-coder".to_string()),
        provider_type: Some("local".to_string()),
        receipt_id: Some("oxloop:bench-result-1".to_string()),
        status: "passed".to_string(),
        score: 1.0,
        passed: true,
        duration_ms: Some(42),
        tool_call_count: 2,
        disallowed_tool_attempt_count: 0,
        verification_count: 1,
        verification_failed_count: 0,
        changed_file_count: 1,
        failure_reason: None,
        failure_category: None,
        prompt_tokens: 0,
        completion_tokens: 0,
        total_tokens: 0,
        scoring_details: serde_json::json!({"expected_contains": "ACK"}),
        review_state: None,
        review_note: None,
        reviewed_at: None,
        created_at: now,
        updated_at: now,
    });
    let scorecard = BenchmarkScorecard {
        scorecard_id: format!("scorecard:{}:markdown", run.run_id),
        run_id: run.run_id.clone(),
        format: "markdown".to_string(),
        content: "# Scorecard".to_string(),
        summary_json: serde_json::json!({"score": 1.0}),
        created_at: now,
        updated_at: now,
    };
    {
        let memory = state.runtime.store().as_ref();
        memory.upsert_benchmark(benchmark).await.unwrap();
        memory
            .upsert_flight_receipt(FlightReceipt {
                receipt_id: "oxloop:bench-result-1".to_string(),
                kind: "oxloop".to_string(),
                run_id: "bench-result-1".to_string(),
                session_id: "benchmark-session".to_string(),
                thread_id: "benchmark-session".to_string(),
                route_mode: Some("auto".to_string()),
                requested_agent: Some("auto".to_string()),
                selected_agent: Some("local-q4".to_string()),
                status: "succeeded".to_string(),
                outcome_reason: None,
                channel: Some("benchmark".to_string()),
                user_id: Some("benchmark".to_string()),
                model: Some("qwen2.5-coder".to_string()),
                trigger: None,
                workspace_path: None,
                branch_name: None,
                base_revision: None,
                head_revision: None,
                started_at: Some(now),
                finished_at: Some(now),
                duration_ms: Some(42),
                total_tool_calls: 2,
                verification_count: 1,
                verification_failed_count: 0,
                approval_count: 0,
                approval_denied_count: 0,
                changed_file_count: 1,
                changes_diff: None,
                final_response: Some("ACK".to_string()),
                final_reasoning: None,
                error: None,
                summary: None,
                prompt_tokens: 0,
                completion_tokens: 0,
                total_tokens: 0,
                metadata: serde_json::json!({}),
                created_at: now,
                updated_at: now,
                tool_calls: Vec::new(),
                command_approvals: Vec::new(),
                verifications: Vec::new(),
                files: Vec::new(),
                events: Vec::new(),
                skills: Vec::new(),
            })
            .await
            .unwrap();
        memory.upsert_benchmark_run(run.clone()).await.unwrap();
        memory.upsert_benchmark_scorecard(scorecard).await.unwrap();
    }
    let app = build_rest_router(state);

    let response = send_request(
        app,
        auth_request("GET", "/api/v1/benchmark-results?include_scorecards=true"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(json["benchmark_count"], 1);
    assert_eq!(json["run_count"], 1);
    assert_eq!(json["scorecard_count"], 1);
    let task_run = &json["runs"][0]["task_runs"][0];
    assert_eq!(task_run["model"], "qwen2.5-coder");
    assert_eq!(task_run["receipt_id"], "oxloop:bench-result-1");
    assert_eq!(task_run["scoring_details"]["expected_contains"], "ACK");
    // Terminal runs are served re-rendered with the current honesty policy
    // (the stored artifact is finalize-time only): a single-execution run
    // shows the n=1 caveat, not a point score masquerading as a
    // measurement. The stored "# Scorecard" content is never served
    // verbatim for a resolvable run.
    let content = json["scorecards"][0]["content"].as_str().unwrap();
    assert!(content.starts_with("# Benchmark Scorecard"));
    assert!(
        content.contains("Samples per task: 1 — point score only, no confidence interval"),
        "single-execution run must render the n=1 caveat"
    );
    assert!(!content.contains("95% CI"));
}

#[tokio::test]
async fn test_flight_receipt_by_id_returns_receipt_with_final_response() {
    // The benchmark task-run row links to a receipt by id; the desktop lazy-
    // loads the model's actual output (final_response) via this endpoint.
    // The in-memory store returns Ok(None), so a persistent state is required.
    let (state, _, _workspace) = make_persistent_test_state_with_responses(Vec::new()).await;
    let now = Utc::now();
    {
        let memory = state.runtime.store().as_ref();
        memory
            .upsert_flight_receipt(FlightReceipt {
                receipt_id: "oxloop:receipt-by-id-1".to_string(),
                kind: "oxloop".to_string(),
                run_id: "receipt-by-id-1".to_string(),
                session_id: "benchmark-session".to_string(),
                thread_id: "benchmark-session".to_string(),
                route_mode: Some("auto".to_string()),
                requested_agent: Some("auto".to_string()),
                selected_agent: Some("local-q4".to_string()),
                status: "succeeded".to_string(),
                outcome_reason: None,
                channel: Some("benchmark".to_string()),
                user_id: Some("benchmark".to_string()),
                model: Some("qwen2.5-coder".to_string()),
                trigger: None,
                workspace_path: None,
                branch_name: None,
                base_revision: None,
                head_revision: None,
                started_at: Some(now),
                finished_at: Some(now),
                duration_ms: Some(412),
                total_tool_calls: 1,
                verification_count: 0,
                verification_failed_count: 0,
                approval_count: 0,
                approval_denied_count: 0,
                changed_file_count: 0,
                changes_diff: None,
                final_response: Some("READY".to_string()),
                final_reasoning: None,
                error: None,
                summary: None,
                prompt_tokens: 38,
                completion_tokens: 2,
                total_tokens: 40,
                metadata: serde_json::json!({}),
                created_at: now,
                updated_at: now,
                tool_calls: Vec::new(),
                command_approvals: Vec::new(),
                verifications: Vec::new(),
                files: Vec::new(),
                events: Vec::new(),
                skills: Vec::new(),
            })
            .await
            .unwrap();
    }
    let app = build_rest_router(state);

    // 200 + payload: the model's actual output is surfaced.
    let response = send_request(
        app.clone(),
        auth_request(
            "GET",
            "/api/v1/flight-recorder/receipts/oxloop:receipt-by-id-1",
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["receipt"]["receipt_id"], "oxloop:receipt-by-id-1");
    assert_eq!(json["receipt"]["final_response"], "READY");
    assert_eq!(json["receipt"]["total_tokens"], 40);
    assert_eq!(json["receipt"]["model"], "qwen2.5-coder");

    // 404 for an unknown receipt id.
    let response = send_request(
        app.clone(),
        auth_request("GET", "/api/v1/flight-recorder/receipts/does-not-exist"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    // 401 without an auth header.
    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/flight-recorder/receipts/oxloop:receipt-by-id-1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_require_api_key_falls_back_to_gateway_token() {
    let (state, _workspace) = make_test_state_with_gateway_token("rest-secret", Vec::new()).await;
    let mut headers = axum::http::HeaderMap::new();
    headers.insert("x-api-key", "rest-secret".parse().unwrap());
    assert!(require_api_key(&headers, &state).await.is_ok());

    let mut bad_headers = axum::http::HeaderMap::new();
    bad_headers.insert("x-api-key", "wrong-secret".parse().unwrap());
    assert!(require_api_key(&bad_headers, &state).await.is_err());
}

#[tokio::test]
async fn test_startup_recovery_requeues_in_flight_benchmark_runs() {
    let (state, _, _workspace) = make_persistent_test_state_with_responses(Vec::new()).await;
    let benchmark = ::runtime::benchmarks::default_benchmark();
    let mut running =
        ::runtime::benchmarks::new_run(&benchmark.benchmark_id, vec!["local".to_string()]);
    running.status = "running".to_string();
    let mut queued = running.clone();
    queued.run_id = uuid::Uuid::new_v4().to_string();
    queued.status = "queued".to_string();
    // Distinct start instants so each row is a separate run under the
    // (benchmark_id, started_at, target_agents) natural key — the three
    // share benchmark + agent set, so the timestamp is what distinguishes
    // them. Spaced by a day so they can never collide regardless of clock
    // resolution.
    queued.started_at = running.started_at + chrono::Duration::days(1);
    let mut finished = running.clone();
    finished.run_id = uuid::Uuid::new_v4().to_string();
    finished.status = "complete".to_string();
    finished.started_at = running.started_at + chrono::Duration::days(2);
    finished.finished_at = Some(finished.started_at);
    {
        let memory = state.runtime.store().as_ref();
        memory.upsert_benchmark(benchmark).await.unwrap();
        memory.upsert_benchmark_run(running.clone()).await.unwrap();
        memory.upsert_benchmark_run(queued.clone()).await.unwrap();
        memory.upsert_benchmark_run(finished.clone()).await.unwrap();
    }

    // Sweep a throwaway worktrees root: recovery prunes orphaned swarm
    // worktrees, and the default root holds whatever the operator's live
    // gateway is running.
    let worktrees = tempfile::tempdir().unwrap();
    assert_eq!(
        runtime::recover_startup(Arc::clone(state.runtime.store()), worktrees.path())
            .await
            .unwrap()
            .benchmark_runs,
        2
    );

    let memory = state.runtime.store().as_ref();
    for run_id in [&running.run_id, &queued.run_id] {
        let recovered = memory.get_benchmark_run(run_id).await.unwrap().unwrap();
        // Runs are now re-queued (not failed) so the worker can resume
        // unfinished task cells. finished_at stays None — not terminal.
        assert_eq!(recovered.status, "queued");
        assert!(recovered.finished_at.is_none());
        assert!(recovered.metadata["resumed_after_restart"].is_string());
    }
    assert_eq!(
        memory
            .get_benchmark_run(&finished.run_id)
            .await
            .unwrap()
            .unwrap()
            .status,
        "complete"
    );
}

#[tokio::test]
async fn agent_settings_round_trips_projects_root_and_rejects_relative_paths() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    state
        .runtime
        .generation()
        .config
        .save_to_path(state.config_path.as_ref().as_path())
        .unwrap();
    let app = build_rest_router(state.clone());

    let response = send_request(app.clone(), auth_request("GET", "/api/v1/agent-settings")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    // Both paths are absolute and distinct knobs: scratch workspace vs the
    // parent a new project folder is created under.
    assert!(std::path::Path::new(json["projects_root"].as_str().unwrap()).is_absolute());
    assert!(std::path::Path::new(json["workspace"].as_str().unwrap()).is_absolute());

    // A relative root would resolve against the gateway's launch directory.
    let response = send_request(
        app.clone(),
        json_request(
            "PATCH",
            "/api/v1/agent-settings",
            Body::from(serde_json::json!({ "projects_root": "relative/projects" }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let projects_root_target = std::env::temp_dir().join("projects-root-under-test");
    let response = send_request(
        app,
        json_request(
            "PATCH",
            "/api/v1/agent-settings",
            Body::from(
                serde_json::json!({ "projects_root": projects_root_target.to_string_lossy() })
                    .to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        std::path::Path::new(json["projects_root"].as_str().unwrap()),
        projects_root_target.as_path()
    );
}

#[tokio::test]
async fn test_gateway_settings_endpoint_persists_and_clamps_refresh_seconds() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    state
        .runtime
        .generation()
        .config
        .save_to_path(state.config_path.as_ref().as_path())
        .unwrap();
    let app = build_rest_router(state.clone());

    let response = send_request(app.clone(), auth_request("GET", "/api/v1/gateway-settings")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["background_refresh_seconds"], 60);

    let response = send_request(
        app,
        json_request(
            "PATCH",
            "/api/v1/gateway-settings",
            Body::from(
                serde_json::json!({
                    "background_refresh_seconds": 1,
                    "provider_health_refresh_seconds": 7,
                })
                .to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["background_refresh_seconds"], 5);
    assert_eq!(json["provider_health_refresh_seconds"], 7);
    assert_eq!(
        state
            .config_snapshot()
            .unwrap()
            .gateway
            .runtime
            .effective()
            .background_refresh_seconds,
        5
    );
}

#[tokio::test]
async fn test_recovery_profile_settings_are_sqlite_backed_and_session_overridable() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let response = send_request(
        app.clone(),
        auth_request("GET", "/api/v1/recovery-settings"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["active_profile"], "daily-driver");
    assert!(json["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .any(|profile| profile["id"] == "consult-escalating"));

    let response = send_request(
        app.clone(),
        json_request(
            "PATCH",
            "/api/v1/recovery-settings",
            Body::from(serde_json::json!({"active_profile": "consult-escalating"}).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["active_profile"], "consult-escalating");

    state
        .runtime
        .store()
        .ensure_session(&"recovery-session".to_string())
        .await;
    let response = send_request(
        app,
        json_request(
            "PATCH",
            "/api/v1/sessions/recovery-session/recovery-profile",
            Body::from(serde_json::json!({"profile": "daily-driver"}).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["value"], "daily-driver");
    assert_eq!(json["default"], "consult-escalating");
}

#[tokio::test]
async fn test_prompt_drafts_crud_round_trip() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());

    // Create.
    let response = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/prompt-drafts",
            Body::from(
                serde_json::json!({
                    "title": "  Code review pass  ",
                    "body": "Review the diff, list risks, and suggest tests.",
                    "tags": [" review ", "", "review", "code"]
                })
                .to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["draft"]["title"], "Code review pass", "edge-trimmed");
    assert_eq!(
        json["draft"]["tags"],
        serde_json::json!(["review", "code"]),
        "empties dropped, duplicates folded in order"
    );
    let draft_id = json["draft"]["id"].as_str().unwrap().to_string();
    assert!(!draft_id.is_empty());

    // List (unfiltered + ?q= filter across title/body/tags).
    let response = send_request(app.clone(), auth_request("GET", "/api/v1/prompt-drafts")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["draft_count"], 1);

    let response = send_request(
        app.clone(),
        auth_request("GET", "/api/v1/prompt-drafts?q=RISKS"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["draft_count"], 1, "body substring, case-folded");

    let response = send_request(
        app.clone(),
        auth_request("GET", "/api/v1/prompt-drafts?q=nothing-matches"),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["draft_count"], 0);

    // Single get + unknown-id 404.
    let response = send_request(
        app.clone(),
        auth_request("GET", format!("/api/v1/prompt-drafts/{draft_id}")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        json["draft"]["body"],
        "Review the diff, list risks, and suggest tests."
    );

    let response = send_request(
        app.clone(),
        auth_request("GET", "/api/v1/prompt-drafts/missing-id"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    // Update: content replaced, created_at preserved, updated_at bumped. No
    // delay needed before the update — the stored timestamp carries sub-second
    // precision, so the bump is observable without one.
    let response = send_request(
        app.clone(),
        json_request(
            "PUT",
            format!("/api/v1/prompt-drafts/{draft_id}"),
            Body::from(serde_json::json!({"title": "Renamed", "body": "New body."}).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["draft"]["title"], "Renamed");
    assert_eq!(
        json["draft"]["tags"],
        serde_json::json!([]),
        "tags replaced"
    );

    let response = send_request(
        app.clone(),
        json_request(
            "PUT",
            "/api/v1/prompt-drafts/missing-id",
            Body::from(serde_json::json!({"title": "x", "body": "y"}).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    // Validation: empty title is a 400.
    let response = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/prompt-drafts",
            Body::from(serde_json::json!({"title": "   ", "body": "y"}).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    // Delete: gone afterward, repeat delete still OK.
    let response = send_request(
        app.clone(),
        auth_request("DELETE", format!("/api/v1/prompt-drafts/{draft_id}")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let response = send_request(app.clone(), auth_request("GET", "/api/v1/prompt-drafts")).await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["draft_count"], 0);

    // Auth still gates the surface.
    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/prompt-drafts")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_process_message_generates_title_for_new_thread() {
    // Both placeholder forms must generate: the plain legacy title and the
    // desktop's timestamped `freshThreadTitle` form (`New Thread · HH:MM`).
    for (placeholder, session_id) in [
        ("New Thread", "title-gen-test"),
        ("New Thread · 09:05", "title-gen-ts-test"),
    ] {
        let session_id = session_id.to_string();
        let (state, _provider, _workspace) = make_test_state_with_responses(vec![
            assistant_reply("Check the borrow checker lifetime rules."),
            assistant_reply("\"Rust borrow help\""),
        ])
        .await;

        {
            let memory = state.runtime.store().as_ref();
            let mut meta = shared::types::SessionMetadata::new();
            meta.title = Some(placeholder.to_string());
            memory
                .create_session(session_id.clone(), meta)
                .await
                .unwrap();
        }

        let result = state
            .process_message(
                session_id.clone(),
                "How do I fix this borrow error?",
                "desktop",
                Some("tauri"),
                None,
            )
            .await;
        assert!(result.is_ok());
        let mut generated_title = None;
        for _ in 0..50 {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            let memory = state.runtime.store().as_ref();
            if let Some(meta) = memory.get_session_metadata(&session_id).await {
                if let Some(title) = &meta.title {
                    if title != placeholder {
                        generated_title = Some(title.clone());
                        break;
                    }
                }
            }
        }
        assert_eq!(
            generated_title.as_deref(),
            Some("Rust borrow help"),
            "placeholder {placeholder:?} never generated a title"
        );
    }
}

#[tokio::test]
async fn test_info_endpoint_requires_auth() {
    let (state, _workspace) = make_test_state_with_gateway_token("rest-secret", Vec::new()).await;
    let app = build_rest_router(state);

    let unauthorized = Request::builder()
        .method("GET")
        .uri("/api/v1/info")
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(unauthorized).await.unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(json["error"]
        .as_str()
        .unwrap_or_default()
        .contains("Missing Authorization or x-api-key"));

    let authorized = Request::builder()
        .method("GET")
        .uri("/api/v1/info")
        .header("Authorization", "Bearer rest-secret")
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(authorized).await.unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["name"], "OxAgent");
    assert_eq!(json["features"]["schedules"], true);
    // Build identity rides beside the version so same-version stale binaries
    // are detectable (the desktop manager compares both).
    assert!(json["build"].as_str().is_some_and(|b| !b.is_empty()));
    // F-08: the info payload exposes the effective web_search backend
    // (default config → duckduckgo, no fallback note).
    assert_eq!(json["web_search_backend"], "duckduckgo");
}

#[tokio::test]
async fn info_exposes_the_web_search_fallback_note() {
    // F-08 honesty arm: a paid backend without an api_key_ref must be
    // visible on the operator's info surface, not silently swapped.
    // (State built inline with the tavily config — the shared constructor
    // hardcodes a default config.)
    let workspace = new_temp_test_workspace("oxagent-http-test");
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config.agent.model = "scripted-model".to_string();
    config.gateway.auth.token = Some(TEST_GATEWAY_TOKEN.to_string());
    config.web_search.provider = config::WebSearchProviderKind::Tavily;
    config.web_search.api_key_ref = None;
    let provider = Arc::new(recording_provider(&config.agent.model));
    let llm: Arc<dyn LLMProvider> = provider;
    let memory = persistent_store(&workspace).await;
    let agents = Arc::new(
        AgentPool::from_test_provider(Arc::new(config.clone()), Arc::clone(&memory), llm)
            .await
            .unwrap(),
    );
    let state = state_from_test_parts(
        Arc::new(config),
        new_temp_test_config_path("oxagent-http-test-config"),
        memory,
        agents,
        Vec::new(),
        None,
    )
    .await;
    let app = build_rest_router(state);
    let response = send_request(app, auth_request("GET", "/api/v1/info")).await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let backend = json["web_search_backend"].as_str().unwrap();
    assert!(backend.contains("duckduckgo"), "{backend}");
    assert!(backend.contains("fallback"), "{backend}");
    assert!(backend.contains("tavily"), "{backend}");
}

#[tokio::test]
async fn info_names_the_configured_web_search_backend_with_a_key_ref() {
    // The other branch of the honesty contract: with a configured
    // api_key_ref, /api/v1/info names the paid backend directly (secret
    // resolution stays out of the info path — the runtime factory warns
    // if the ref then fails to resolve).
    let workspace = new_temp_test_workspace("oxagent-http-test");
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config.agent.model = "scripted-model".to_string();
    config.gateway.auth.token = Some(TEST_GATEWAY_TOKEN.to_string());
    config.web_search.provider = config::WebSearchProviderKind::Exa;
    config.web_search.api_key_ref = Some("env:EXA_API_KEY".to_string());
    let provider = Arc::new(recording_provider(&config.agent.model));
    let llm: Arc<dyn LLMProvider> = provider;
    let memory = persistent_store(&workspace).await;
    let agents = Arc::new(
        AgentPool::from_test_provider(Arc::new(config.clone()), Arc::clone(&memory), llm)
            .await
            .unwrap(),
    );
    let state = state_from_test_parts(
        Arc::new(config),
        new_temp_test_config_path("oxagent-http-test-config"),
        memory,
        agents,
        Vec::new(),
        None,
    )
    .await;
    let app = build_rest_router(state);
    let response = send_request(app, auth_request("GET", "/api/v1/info")).await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["web_search_backend"].as_str().unwrap(), "exa");
}

#[tokio::test]
async fn export_session_returns_the_transcript_as_an_attachment() {
    // The desktop "Export Thread…" route:
    // session metadata + full message transcript as one JSON attachment.
    let (state, _workspace) =
        make_test_state_with_gateway_token("test-gateway-token", Vec::new()).await;
    let store = state.runtime.store();
    store
        .create_session(
            "sess-export".to_string(),
            runtime::memory::SessionMetadata::new(),
        )
        .await
        .unwrap();
    store
        .append_message(
            &"sess-export".to_string(),
            shared::types::Message::user("hello export"),
        )
        .await;
    let app = build_rest_router(state);
    let response = send_request(
        app,
        auth_request("GET", "/api/v1/sessions/sess-export/export"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let disposition = response
        .headers()
        .get("content-disposition")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    assert!(
        disposition.contains("attachment"),
        "the export must be served as a download: {disposition}"
    );
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["session_id"], "sess-export");
    assert_eq!(json["message_count"], 1);
    assert_eq!(json["messages"][0]["content"], "hello export");
}

#[tokio::test]
async fn export_session_requires_auth_and_404s_unknown_sessions() {
    // No auth → 401 (one request per app, like the other auth tests).
    let (state, _workspace) =
        make_test_state_with_gateway_token("test-gateway-token", Vec::new()).await;
    let app = build_rest_router(state);
    let unauthorized = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/sessions/ghost/export")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);

    // Auth + unknown session → the canonical 404 JSON error (not a panic).
    let (state, _workspace) =
        make_test_state_with_gateway_token("test-gateway-token", Vec::new()).await;
    let app = build_rest_router(state);
    let missing = send_request(app, auth_request("GET", "/api/v1/sessions/ghost/export")).await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    let body = to_bytes(missing.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(
        json["error"]
            .as_str()
            .is_some_and(|e| e.contains("not found")),
        "{json}"
    );
}

/// PC-4.2: `?detail=false` lightens `active_run` too. The light shape
/// carries identity/liveness scalars plus `last_event_at` and (when a call
/// is in flight) `running_step` — never the `events`/`steps` history Vecs,
/// whose full-RunState clone was the point of F-DP-22's remaining half.
/// The default `detail=true` keeps the full shape the hydration path reads.
#[tokio::test]
async fn get_session_runs_detail_false_lightens_active_run() {
    let workspace = new_temp_test_workspace("oxagent-http-test");
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config.agent.model = "scripted-model".to_string();
    config.gateway.auth.token = Some("test-gateway-token".to_string());
    let park = std::sync::Arc::new(tokio::sync::Notify::new());
    let provider = Arc::new(ParkingProvider::new(
        RecordingProvider {
            model: config.agent.model.clone(),
            captured_messages: Arc::new(Mutex::new(Vec::new())),
            responses: Arc::new(Mutex::new(VecDeque::new())),
            health_checks: AtomicUsize::new(0),
        },
        Arc::clone(&park),
    ));
    let llm: Arc<dyn LLMProvider> = provider;
    let memory = persistent_store(&workspace).await;
    memory
        .create_session(
            "light-run-sess".to_string(),
            runtime::memory::SessionMetadata::new(),
        )
        .await
        .unwrap();
    let agents = Arc::new(
        AgentPool::from_test_provider(Arc::new(config.clone()), Arc::clone(&memory), llm)
            .await
            .unwrap(),
    );
    let state = state_from_test_parts(
        Arc::new(config),
        new_temp_test_config_path("oxagent-http-test-config"),
        memory,
        agents,
        Vec::new(),
        None,
    )
    .await;
    let app = build_rest_router(state.clone());
    let fetch = |uri: &'static str| {
        let app = app.clone();
        async move {
            let response = send_request(app, auth_request("GET", uri)).await;
            assert_eq!(response.status(), StatusCode::OK);
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
            json
        }
    };

    // Launch a run that parks in the model call — live in the pool map.
    let park_app = app.clone();
    let parked_request = tokio::spawn(async move {
        send_request(
            park_app,
            json_request(
                "POST",
                "/api/v1/sessions/light-run-sess/message",
                Body::from(r#"{"message":"first message"}"#),
            ),
        )
        .await
    });
    let mut active = false;
    for _ in 0..100 {
        if state
            .active_run_for_session("light-run-sess")
            .await
            .is_some()
        {
            active = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(active, "the run must park in the model call");

    // The light poll: identity/liveness scalars plus the activity reads —
    // never the history Vecs.
    let json = fetch("/api/v1/sessions/light-run-sess/oxloop?detail=false").await;
    let active = &json["active_run"];
    assert!(!active.is_null(), "the parked run must be the active_run");
    assert!(
        !active["run_id"].as_str().unwrap_or("").is_empty(),
        "attach keys on the run id: {active}"
    );
    assert_eq!(active["status"], "Running");
    assert!(
        active["events"].is_null(),
        "the light shape must not ship the events history: {active}"
    );
    assert!(
        active["steps"].is_null(),
        "the light shape must not ship the steps history: {active}"
    );
    assert!(
        active["last_event_at"].is_null() || active["last_event_at"].is_string(),
        "last_event_at is the stall clock's reading: {active}"
    );

    // The default detail keeps the full shape the hydration path reads.
    let json = fetch("/api/v1/sessions/light-run-sess/oxloop").await;
    let active = &json["active_run"];
    assert!(!active.is_null());
    assert!(
        active["events"].is_array(),
        "the full shape keeps the events history: {active}"
    );
    assert!(
        active["steps"].is_array(),
        "the full shape keeps the steps history: {active}"
    );
    drop(parked_request);
}

/// A live swarm child is watchable from its own thread (the case that made a
/// working child read as a failed run): the child's OxLoop runs on a scoped
/// `Agent` outside the pool's per-session map and its ticket is deliberately
/// not top-level, so `active_run` was absent from the one session that
/// displays it. The snapshot reports it; the dispatch guards stay blind.
#[tokio::test]
async fn get_session_runs_reports_a_swarm_child_to_its_own_thread() {
    let (event_tx, _event_rx) =
        tokio::sync::broadcast::channel::<std::sync::Arc<crate::event_bus::BusEvent>>(16);
    let (state, _workspace) = make_test_state_with_event_bus(event_tx).await;
    for session_id in ["child-sess", "parent-sess", "other-sess"] {
        state
            .runtime
            .store()
            .create_session(
                session_id.to_string(),
                runtime::memory::SessionMetadata::new(),
            )
            .await
            .unwrap();
    }
    state
        .runtime
        .runs()
        .register(shared::supervisor::RunTicket {
            run_id: "child-run".to_string(),
            session_id: Some("child-sess".to_string()),
            kind: shared::supervisor::RunKind::SwarmChild,
            parent_run_id: Some("swarm-run".to_string()),
            generation_id: state.runtime.generation().id,
            created_at: chrono::Utc::now(),
        })
        .await
        .unwrap();
    let app = build_rest_router(state.clone());
    let fetch = |uri: &'static str| {
        let app = app.clone();
        async move {
            let response = send_request(app, auth_request("GET", uri)).await;
            assert_eq!(response.status(), StatusCode::OK);
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
            json
        }
    };

    let body = fetch("/api/v1/sessions/child-sess/oxloop?detail=false").await;
    assert_eq!(body["active_run"]["run_id"], "child-run");
    // The send guard keeps its top-level-only semantics: a child never holds
    // its session's dispatch slot.
    assert!(!state.has_active_run("child-sess").await);
    // Neither the parent's nor a stranger's snapshot claims it.
    let parent = fetch("/api/v1/sessions/parent-sess/oxloop?detail=false").await;
    assert!(parent["active_run"].is_null(), "{parent}");
    let other = fetch("/api/v1/sessions/other-sess/oxloop?detail=false").await;
    assert!(other["active_run"].is_null(), "{other}");
}

#[tokio::test]
async fn has_active_run_tracks_the_parked_run_without_cloning_it() {
    // F-DP-22: the followup waiter polls run liveness every 500ms and the
    // message-send guards check it per send — each check paid a full
    // RunState clone (~600 KB late-run) for a boolean. `has_active_run` is
    // the same predicate with no clone; it must agree with
    // `active_run_for_session` across the run's whole lifecycle.
    let workspace = new_temp_test_workspace("oxagent-http-test");
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config.agent.model = "scripted-model".to_string();
    config.gateway.auth.token = Some("test-gateway-token".to_string());
    let park = std::sync::Arc::new(tokio::sync::Notify::new());
    let provider = Arc::new(ParkingProvider::new(
        RecordingProvider {
            model: config.agent.model.clone(),
            captured_messages: Arc::new(Mutex::new(Vec::new())),
            responses: Arc::new(Mutex::new(VecDeque::new())),
            health_checks: AtomicUsize::new(0),
        },
        Arc::clone(&park),
    ));
    let llm: Arc<dyn LLMProvider> = provider;
    let memory = persistent_store(&workspace).await;
    memory
        .create_session(
            "has-run-sess".to_string(),
            runtime::memory::SessionMetadata::new(),
        )
        .await
        .unwrap();
    let agents = Arc::new(
        AgentPool::from_test_provider(Arc::new(config.clone()), Arc::clone(&memory), llm)
            .await
            .unwrap(),
    );
    let state = state_from_test_parts(
        Arc::new(config),
        new_temp_test_config_path("oxagent-http-test-config"),
        memory,
        agents,
        Vec::new(),
        None,
    )
    .await;
    let app = build_rest_router(state.clone());

    // No run yet — the predicate reads false, in agreement with the clone
    // accessor it replaces.
    assert!(
        !state.has_active_run("has-run-sess").await,
        "no run has been launched"
    );

    // Launch a run that parks in the model call.
    let parked_request = tokio::spawn(async move {
        send_request(
            app,
            json_request(
                "POST",
                "/api/v1/sessions/has-run-sess/message",
                Body::from(r#"{"message":"first message"}"#),
            ),
        )
        .await
    });

    let mut active = false;
    for _ in 0..100 {
        if state.active_run_for_session("has-run-sess").await.is_some() {
            active = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(active, "the run must park in the model call");
    assert!(
        state.has_active_run("has-run-sess").await,
        "the boolean predicate must agree with the clone accessor while the run is parked"
    );
    assert_eq!(
        state.has_active_run("has-run-sess").await,
        state.active_run_for_session("has-run-sess").await.is_some()
    );

    drop(parked_request);
}

#[tokio::test]
async fn mid_run_inject_appends_the_message_and_keeps_the_run_active() {
    // Steer semantics: a message sent with delivery: "inject"
    // while a run is active is appended to the transcript for the active
    // run's next iteration boundary — no second run, no 409. The plain
    // mid-run send keeps the historical single-active-run rejection.
    let workspace = new_temp_test_workspace("oxagent-http-test");
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config.agent.model = "scripted-model".to_string();
    config.gateway.auth.token = Some("test-gateway-token".to_string());
    let park = std::sync::Arc::new(tokio::sync::Notify::new());
    let provider = Arc::new(ParkingProvider::new(
        RecordingProvider {
            model: config.agent.model.clone(),
            captured_messages: Arc::new(Mutex::new(Vec::new())),
            responses: Arc::new(Mutex::new(VecDeque::new())),
            health_checks: AtomicUsize::new(0),
        },
        Arc::clone(&park),
    ));
    let llm: Arc<dyn LLMProvider> = provider;
    let memory = persistent_store(&workspace).await;
    memory
        .create_session(
            "steer-sess".to_string(),
            runtime::memory::SessionMetadata::new(),
        )
        .await
        .unwrap();
    let agents = Arc::new(
        AgentPool::from_test_provider(Arc::new(config.clone()), Arc::clone(&memory), llm)
            .await
            .unwrap(),
    );
    let state = state_from_test_parts(
        Arc::new(config),
        new_temp_test_config_path("oxagent-http-test-config"),
        memory,
        agents,
        Vec::new(),
        None,
    )
    .await;
    let app = build_rest_router(state.clone());

    // Launch a run that parks in the model call (the parking provider's
    // Notify never fires). The request task is aborted when the test ends.
    let parked_request = tokio::spawn({
        let app = app.clone();
        async move {
            send_request(
                app,
                json_request(
                    "POST",
                    "/api/v1/sessions/steer-sess/message",
                    Body::from(r#"{"message":"first message"}"#),
                ),
            )
            .await
        }
    });

    let mut active = false;
    for _ in 0..100 {
        if state.active_run_for_session("steer-sess").await.is_some() {
            active = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(active, "the run must park in the model call");

    // Plain mid-run send → the historical 409.
    let conflict = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/sessions/steer-sess/message",
            Body::from(r#"{"message":"plain send"}"#),
        ),
    )
    .await;
    assert_eq!(conflict.status(), StatusCode::CONFLICT);

    // delivery: "inject" → steered, message appended, run still active.
    let steered = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/sessions/steer-sess/message",
            Body::from(r#"{"message":"steer now","delivery":"inject"}"#),
        ),
    )
    .await;
    assert_eq!(steered.status(), StatusCode::OK);
    let body = to_bytes(steered.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["steered"], true, "{json}");
    assert_eq!(json["session_id"], "steer-sess");

    // The message landed in the transcript (the active run's next
    // iteration boundary will pick it up; the run is still in flight).
    let history = state
        .runtime
        .store()
        .get_history(&"steer-sess".to_string())
        .await;
    assert!(
        history.iter().any(|m| m.content == "steer now"),
        "injected message must be in the transcript"
    );
    assert!(
        state.active_run_for_session("steer-sess").await.is_some(),
        "inject must not disturb the active run"
    );

    drop(parked_request);
}

#[tokio::test]
async fn followup_message_queues_and_runs_after_the_active_run_clears() {
    // Followup semantics: a message sent with delivery:
    // "followup" while a run is active is queued (session inbox, source
    // "followup") and auto-runs once the active run clears — never lost,
    // never interrupting. The parking provider parks the FIRST model call
    // only, so releasing it lets run 1 finish and the waiter launch run 2.
    let workspace = new_temp_test_workspace("oxagent-http-test");
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config.agent.model = "scripted-model".to_string();
    config.gateway.auth.token = Some("test-gateway-token".to_string());

    let park = std::sync::Arc::new(tokio::sync::Notify::new());
    let provider = Arc::new(
        ParkingProvider::new(
            RecordingProvider {
                model: config.agent.model.clone(),
                captured_messages: Arc::new(Mutex::new(Vec::new())),
                responses: Arc::new(Mutex::new(VecDeque::from([
                    assistant_reply("first answer"),
                    assistant_reply("followup answer"),
                ]))),
                health_checks: AtomicUsize::new(0),
            },
            Arc::clone(&park),
        )
        .park_first_n(1),
    );
    let llm: Arc<dyn LLMProvider> = provider;
    let memory = persistent_store(&workspace).await;
    memory
        .create_session(
            "followup-sess".to_string(),
            runtime::memory::SessionMetadata::new(),
        )
        .await
        .unwrap();
    let agents = Arc::new(
        AgentPool::from_test_provider(Arc::new(config.clone()), Arc::clone(&memory), llm)
            .await
            .unwrap(),
    );
    let state = state_from_test_parts(
        Arc::new(config),
        new_temp_test_config_path("oxagent-http-test-config"),
        memory,
        agents,
        Vec::new(),
        None,
    )
    .await;
    let app = build_rest_router(state.clone());

    // Run 1 parks in its model call.
    let run_task = tokio::spawn({
        let app = app.clone();
        async move {
            send_request(
                app,
                json_request(
                    "POST",
                    "/api/v1/sessions/followup-sess/message",
                    Body::from(r#"{"message":"first"}"#),
                ),
            )
            .await
        }
    });
    let mut active = false;
    for _ in 0..100 {
        if state
            .active_run_for_session("followup-sess")
            .await
            .is_some()
        {
            active = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(active, "run 1 must park");

    // The followup queues instead of 409ing.
    let queued = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/sessions/followup-sess/message",
            Body::from(r#"{"message":"followup msg","delivery":"followup"}"#),
        ),
    )
    .await;
    assert_eq!(queued.status(), StatusCode::OK);
    let body = to_bytes(queued.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["queued"], true, "{json}");
    assert_eq!(json["delivery"], "followup");

    // Release run 1; the waiter must launch run 2 with the followup.
    // Poll for the followup's transcript presence (the waiter polls at
    // 500ms, then run 2 executes) rather than racing the assertions.
    park.notify_one();
    let mut followup_answered = false;
    for _ in 0..150 {
        let history = state
            .runtime
            .store()
            .get_history(&"followup-sess".to_string())
            .await;
        if history.iter().any(|m| m.content == "followup msg")
            && history.iter().any(|m| {
                m.role == shared::types::MessageRole::Assistant
                    && m.content.contains("followup answer")
            })
        {
            followup_answered = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    assert!(
        followup_answered,
        "the followup must appear in the transcript and be answered"
    );

    drop(run_task);
}

#[tokio::test]
async fn followup_waiter_waits_while_only_the_supervisor_registry_sees_a_run() {
    // The waiter must honor BOTH run registries: a dispatched run that has
    // not started looping is visible only to the supervisor, and a waiter
    // keyed on the pool view alone fires while the run is live, claims the
    // queued item, and strands it when the claimed run is rejected behind
    // the still-active one (field finding: a steered message was marked
    // processed 1 ms after its POST while the run ran four more minutes).
    let workspace = new_temp_test_workspace("oxagent-http-test");
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config.agent.model = "scripted-model".to_string();
    config.gateway.auth.token = Some("test-gateway-token".to_string());

    let provider = Arc::new(RecordingProvider {
        model: config.agent.model.clone(),
        captured_messages: Arc::new(Mutex::new(Vec::new())),
        responses: Arc::new(Mutex::new(std::collections::VecDeque::from([
            assistant_reply("followup answer"),
        ]))),
        health_checks: AtomicUsize::new(0),
    });
    let llm: Arc<dyn LLMProvider> = provider;
    let memory = persistent_store(&workspace).await;
    memory
        .create_session(
            "followup-sess-2".to_string(),
            runtime::memory::SessionMetadata::new(),
        )
        .await
        .unwrap();
    let agents = Arc::new(
        AgentPool::from_test_provider(Arc::new(config.clone()), Arc::clone(&memory), llm)
            .await
            .unwrap(),
    );
    let state = state_from_test_parts(
        Arc::new(config),
        new_temp_test_config_path("oxagent-http-test-config"),
        memory,
        agents,
        Vec::new(),
        None,
    )
    .await;
    let app = build_rest_router(state.clone());

    // A run only the supervisor registry can see (dispatched, not looping).
    let generation = state.runtime.generation();
    state
        .runtime
        .runs()
        .register(shared::supervisor::RunTicket {
            run_id: "blind-run".to_string(),
            session_id: Some("followup-sess-2".to_string()),
            kind: shared::supervisor::RunKind::Chat,
            parent_run_id: None,
            generation_id: generation.id,
            created_at: chrono::Utc::now(),
        })
        .await
        .unwrap();
    state
        .runtime
        .runs()
        .transition("blind-run", shared::supervisor::RunStatus::Running)
        .await
        .unwrap();
    assert!(
        !state.has_active_run("followup-sess-2").await,
        "precondition: the pool view alone is blind to the run"
    );

    // The followup queues instead of 409ing.
    let queued = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/sessions/followup-sess-2/message",
            Body::from(r#"{"message":"followup msg","delivery":"followup"}"#),
        ),
    )
    .await;
    assert_eq!(queued.status(), StatusCode::OK);

    // The item must stay Pending for multiple waiter poll intervals while
    // the supervisor-only run is live (the old single-registry waiter
    // claimed within its first poll).
    for _ in 0..4 {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let work = state
            .runtime
            .sessions()
            .work_state(&"followup-sess-2".to_string())
            .await
            .expect("work state exists after the queueing POST");
        let item = work
            .inbox
            .iter()
            .find(|item| item.source.as_deref() == Some("followup"))
            .expect("the followup inbox item exists");
        assert_eq!(
            item.status,
            shared::types::InboxStatus::Pending,
            "the waiter claimed the item while the supervisor-only run was live"
        );
    }

    // Clear the blind run; the waiter must then run the item.
    state
        .runtime
        .runs()
        .transition("blind-run", shared::supervisor::RunStatus::Completed)
        .await
        .unwrap();
    state.runtime.runs().remove("blind-run").await.unwrap();
    let mut followup_answered = false;
    for _ in 0..150 {
        let history = state
            .runtime
            .store()
            .get_history(&"followup-sess-2".to_string())
            .await;
        if history.iter().any(|m| m.content == "followup msg")
            && history.iter().any(|m| {
                m.role == shared::types::MessageRole::Assistant
                    && m.content.contains("followup answer")
            })
        {
            followup_answered = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    assert!(
        followup_answered,
        "the followup must run once the run clears both registries"
    );
}

#[tokio::test]
async fn conflict_classifier_and_requeue_return_a_claimed_item_to_pending() {
    // (a) the classifier keys on the supervisor register error's wording —
    // the collision the respawn decision rides on.
    assert!(super::messaging::conflict_with_active_run(
        &shared::error::Error::Agent("session s already has an active top-level run".to_string())
    ));
    assert!(!super::messaging::conflict_with_active_run(
        &shared::error::Error::Agent("unknown agent profile".to_string())
    ));

    // (b) a rejected inbox-item run re-queues its item instead of stranding
    // it as Processed.
    let workspace = new_temp_test_workspace("oxagent-http-test");
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config.agent.model = "scripted-model".to_string();
    config.gateway.auth.token = Some("test-gateway-token".to_string());
    let provider = Arc::new(recording_provider(&config.agent.model));
    let llm: Arc<dyn LLMProvider> = provider;
    let memory = persistent_store(&workspace).await;
    memory
        .create_session(
            "requeue-sess".to_string(),
            runtime::memory::SessionMetadata::new(),
        )
        .await
        .unwrap();
    let agents = Arc::new(
        AgentPool::from_test_provider(Arc::new(config.clone()), Arc::clone(&memory), llm)
            .await
            .unwrap(),
    );
    let state = state_from_test_parts(
        Arc::new(config),
        new_temp_test_config_path("oxagent-http-test-config"),
        memory,
        agents,
        Vec::new(),
        None,
    )
    .await;

    let item = state
        .runtime
        .sessions()
        .add_inbox_item(&"requeue-sess".to_string(), "steer me", Some("inject"))
        .await
        .unwrap();
    // Claim it the way the waiter does.
    let claimed_id = item.id.clone();
    let _ = state
        .runtime
        .sessions()
        .update_work_state(&"requeue-sess".to_string(), |work| {
            if let Some(entry) = work.inbox.iter_mut().find(|entry| entry.id == claimed_id) {
                entry.status = shared::types::InboxStatus::Processed;
                entry.processed_at = Some(chrono::Utc::now());
            }
        })
        .await;
    super::messaging::requeue_inbox_item(&state, "requeue-sess", &item.id).await;

    let work = state
        .runtime
        .sessions()
        .work_state(&"requeue-sess".to_string())
        .await
        .expect("work state exists");
    let entry = work
        .inbox
        .iter()
        .find(|entry| entry.id == item.id)
        .expect("the re-queued item exists");
    assert_eq!(entry.status, shared::types::InboxStatus::Pending);
    assert!(entry.processed_at.is_none());
}

#[tokio::test]
async fn enqueue_only_acks_immediately_on_an_idle_session_and_the_waiter_drains_it() {
    // The overnight contract: `enqueue_only` + `delivery: "followup"` on an
    // IDLE session must queue (inbox + waiter) and ack instantly — the
    // historical behavior ran the message inline and blocked the POST for
    // the whole run, so a batch of nightly tasks could never queue. The
    // plain-JSON ack (content null) is itself the proof the task did not
    // run inline; the waiter drain then answers it like any followup.
    let workspace = new_temp_test_workspace("oxagent-http-test");
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config.agent.model = "scripted-model".to_string();
    config.gateway.auth.token = Some("test-gateway-token".to_string());

    let provider = Arc::new(RecordingProvider {
        model: config.agent.model.clone(),
        captured_messages: Arc::new(Mutex::new(Vec::new())),
        responses: Arc::new(Mutex::new(std::collections::VecDeque::from([
            assistant_reply("task answer"),
        ]))),
        health_checks: AtomicUsize::new(0),
    });
    let llm: Arc<dyn LLMProvider> = provider;
    let memory = persistent_store(&workspace).await;
    memory
        .create_session(
            "overnight-sess".to_string(),
            runtime::memory::SessionMetadata::new(),
        )
        .await
        .unwrap();
    let agents = Arc::new(
        AgentPool::from_test_provider(Arc::new(config.clone()), Arc::clone(&memory), llm)
            .await
            .unwrap(),
    );
    let state = state_from_test_parts(
        Arc::new(config),
        new_temp_test_config_path("oxagent-http-test-config"),
        memory,
        agents,
        Vec::new(),
        None,
    )
    .await;
    let app = build_rest_router(state.clone());

    // enqueue_only without delivery: "followup" is a config error, not a
    // silent inline run.
    let rejected = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/sessions/overnight-sess/message",
            Body::from(r#"{"message":"x","enqueue_only":true}"#),
        ),
    )
    .await;
    assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);

    // The queue ack: immediate, content null — never the run result.
    let queued = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/sessions/overnight-sess/message",
            Body::from(r#"{"message":"nightly task","delivery":"followup","enqueue_only":true}"#),
        ),
    )
    .await;
    assert_eq!(queued.status(), StatusCode::OK);
    let body = to_bytes(queued.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["queued"], true, "{json}");
    assert_eq!(json["delivery"], "followup");
    assert!(
        json["content"].is_null(),
        "an enqueue ack must not carry a run result — the task queues, it does not run inline"
    );

    // The waiter (idle session → immediate drain) answers the task.
    let mut answered = false;
    for _ in 0..150 {
        let history = state
            .runtime
            .store()
            .get_history(&"overnight-sess".to_string())
            .await;
        if history.iter().any(|m| m.content == "nightly task")
            && history.iter().any(|m| {
                m.role == shared::types::MessageRole::Assistant && m.content.contains("task answer")
            })
        {
            answered = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    assert!(
        answered,
        "the queued task must be drained by the followup waiter and answered"
    );
}

#[tokio::test]
async fn streamed_run_reports_running_in_the_command_center() {
    // The Command Center's status pill must read "running" for a live chat
    // run. The supervisor snapshot starts Queued at registration; the send
    // surfaces flip it to Running right after. Without that flip a run
    // that is never paused reads "queued" for its whole life — only
    // pause/resume ever corrected the status (R17).
    use axum::body::Body;

    let workspace = new_temp_test_workspace("oxagent-http-test");
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config.agent.model = "scripted-model".to_string();
    config.gateway.auth.token = Some("test-gateway-token".to_string());
    let park = std::sync::Arc::new(tokio::sync::Notify::new());
    let provider = Arc::new(ParkingProvider::new(
        RecordingProvider {
            model: config.agent.model.clone(),
            captured_messages: Arc::new(Mutex::new(Vec::new())),
            responses: Arc::new(Mutex::new(VecDeque::new())),
            health_checks: AtomicUsize::new(0),
        },
        Arc::clone(&park),
    ));
    let llm: Arc<dyn LLMProvider> = provider;
    let memory = persistent_store(&workspace).await;
    memory
        .create_session(
            "cc-running-sess".to_string(),
            runtime::memory::SessionMetadata::new(),
        )
        .await
        .unwrap();
    let agents = Arc::new(
        AgentPool::from_test_provider(Arc::new(config.clone()), Arc::clone(&memory), llm)
            .await
            .unwrap(),
    );
    let state = state_from_test_parts(
        Arc::new(config),
        new_temp_test_config_path("oxagent-http-test-config"),
        memory,
        agents,
        Vec::new(),
        None,
    )
    .await;
    let app = build_rest_router(state.clone());

    // Launch a streamed run that parks in the model call (the parking
    // provider's Notify never fires). The request task is aborted when the
    // test ends.
    let parked_request = tokio::spawn({
        let app = app.clone();
        async move {
            send_request(
                app,
                json_request(
                    "POST",
                    "/api/v1/sessions/cc-running-sess/stream",
                    Body::from(r#"{"message":"park me"}"#),
                ),
            )
            .await
        }
    });

    let mut active = false;
    for _ in 0..100 {
        if state
            .active_run_for_session("cc-running-sess")
            .await
            .is_some()
        {
            active = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(active, "the run must park in the model call");

    // THE REGRESSION: the Command Center reports the run as RUNNING — not the
    // registration-time Queued status held for the run's whole life.
    let response = send_request(app.clone(), auth_request("GET", "/api/v1/command-center")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let json: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    let run = json["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["session_id"] == "cc-running-sess")
        .expect("the parked run to be listed in the command center");
    assert_eq!(
        run["status"], "running",
        "a live chat run must report running, not the registration-time queued: {run}"
    );

    drop(parked_request);
    park.notify_one();
}

#[tokio::test]
async fn router_run_snapshot_answers_ok_for_cancelled_runs() {
    // R19: the snapshot's `error` field is DOMAIN data (why a cancelled or
    // failed run ended), not an HTTP error marker. Routing the row through
    // the shared error-sniffing responder made every cancelled/failed
    // snapshot answer 400, so the client's reconnect poll (`gateway(...)
    // .catch(() => null)`) never finalized — the Auto banner stayed
    // "Running" forever after a cancel.

    let workspace = new_temp_test_workspace("oxagent-http-test");
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config.agent.model = "scripted-model".to_string();
    config.gateway.auth.token = Some("test-gateway-token".to_string());
    let provider = Arc::new(recording_provider(&config.agent.model));
    let llm: Arc<dyn LLMProvider> = provider;
    let memory = persistent_store(&workspace).await;
    memory
        .create_session(
            "cc-cancel-sess".to_string(),
            runtime::memory::SessionMetadata::new(),
        )
        .await
        .unwrap();
    let agents = Arc::new(
        AgentPool::from_test_provider(Arc::new(config.clone()), Arc::clone(&memory), llm)
            .await
            .unwrap(),
    );
    let state = state_from_test_parts(
        Arc::new(config),
        new_temp_test_config_path("oxagent-http-test-config"),
        memory,
        agents,
        Vec::new(),
        None,
    )
    .await;

    // A cancelled router run whose domain error explains the cancel.
    state
        .runtime
        .store()
        .upsert_router_run(
            "cc-cancel-run",
            "cc-cancel-sess",
            "slow please",
            "running",
            Some("local"),
            Some("big"),
            Some("deterministic"),
            Some(0.5),
            Some("quick question — small brain"),
            None,
            None,
            &chrono::Utc::now(),
            None,
        )
        .await
        .unwrap();
    state
        .runtime
        .store()
        .update_router_run_status(
            "cc-cancel-run",
            "cancelled",
            Some(&chrono::Utc::now()),
            None,
            None,
            Some("Auto run cancelled by the operator"),
        )
        .await
        .unwrap();

    let app = build_rest_router(state);
    let response = send_request(
        app,
        auth_request(
            "GET",
            "/api/v1/sessions/cc-cancel-sess/router/runs/cc-cancel-run",
        ),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "a cancelled run's snapshot must answer OK — its error field is domain data"
    );
    let json: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(json["status"], "cancelled");
    assert_eq!(json["error"], "Auto run cancelled by the operator");
    assert_eq!(json["decision"]["chosen_agent"], "local");
}

#[tokio::test]
async fn work_state_reads_answer_empty_for_fresh_sessions() {
    // R22: the guidance/checklist reads treated an absent work state as an
    // error, and the domain `error` field flowed through the shared
    // error-sniffing responder as a 400 — so the desktop's Guidance modal
    // (the only surface that CREATES guidance) could never open for a
    // fresh session. Empty is a valid state: 200 + empty structures, the
    // same shape the schedules read already used. A missing session still
    // answers the not-found error.

    let workspace = new_temp_test_workspace("oxagent-http-test");
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config.agent.model = "scripted-model".to_string();
    config.gateway.auth.token = Some("test-gateway-token".to_string());
    let provider = Arc::new(recording_provider(&config.agent.model));
    let llm: Arc<dyn LLMProvider> = provider;
    let memory = persistent_store(&workspace).await;
    memory
        .create_session(
            "fresh-work-sess".to_string(),
            runtime::memory::SessionMetadata::new(),
        )
        .await
        .unwrap();
    let agents = Arc::new(
        AgentPool::from_test_provider(Arc::new(config.clone()), Arc::clone(&memory), llm)
            .await
            .unwrap(),
    );
    let state = state_from_test_parts(
        Arc::new(config),
        new_temp_test_config_path("oxagent-http-test-config"),
        memory,
        agents,
        Vec::new(),
        None,
    )
    .await;

    let app = build_rest_router(state);
    for (path, list_key) in [
        ("/api/v1/sessions/fresh-work-sess/guidance", "guidance"),
        ("/api/v1/sessions/fresh-work-sess/tasks", "checklist"),
    ] {
        let response = send_request(app.clone(), auth_request("GET", path)).await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "a fresh session's {list_key} read must answer OK — empty is not an error"
        );
        let json: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(
            json[list_key],
            serde_json::json!([]),
            "the {list_key} list must read as empty, not error"
        );
    }

    // A missing session keeps the not-found contract.
    let response = send_request(
        app,
        auth_request("GET", "/api/v1/sessions/no-such-session/guidance"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn consults_read_omits_turn_budget_when_nothing_is_reported() {
    // R32: the consults read extracted `turn_budget` through `json!`,
    // which converts the DTO's `None` into an explicit `null` on the wire
    // — defeating the DTO's `skip_serializing_if`. "No budget to report"
    // (uncapped, no active turn, or not yet charged) must be an ABSENT
    // key so a client can distinguish it from a reported null. The row
    // itself (status, profile, answer) is the consult read surface the
    // desktop's /consult slash and the CLI share.

    let workspace = new_temp_test_workspace("oxagent-http-test");
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config.agent.model = "scripted-model".to_string();
    config.gateway.auth.token = Some("test-gateway-token".to_string());
    // The read surface is gated on the switch, which is opt-in by default.
    config.consult.enabled = true;

    let provider = Arc::new(recording_provider(&config.agent.model));
    let llm: Arc<dyn LLMProvider> = provider;
    let memory = persistent_store(&workspace).await;
    // Parent (the Small Brain's session) + consult child (channel
    // "consult", parent-linked) with a completed run row — the projection
    // shape a finished reach-up leaves behind.
    memory
        .create_session(
            "consult-parent".to_string(),
            runtime::memory::SessionMetadata::new(),
        )
        .await
        .unwrap();
    let mut child_meta = runtime::memory::SessionMetadata::new();
    child_meta.channel = Some("consult".to_string());
    child_meta.parent_session_id = Some("consult-parent".to_string());
    memory
        .create_session("consult-child".to_string(), child_meta)
        .await
        .unwrap();
    let now = chrono::Utc::now();
    memory
        .record_agent_run(runtime::memory::AgentRunRecord {
            final_message_id: None,
            harness_snapshot_id: None,
            thinking_style: None,
            reasoning_effort: None,
            run_id: "run-consult-1".to_string(),
            session_id: "consult-child".to_string(),
            channel: "consult".to_string(),
            user_id: None,
            model: "big-brain".to_string(),
            thread_id: "consult-child".to_string(),
            route_mode: None,
            requested_agent: Some("big-brain".to_string()),
            selected_agent: Some("big-brain".to_string()),
            status: "completed".to_string(),
            started_at: now,
            finished_at: Some(now),
            final_response: Some("use jittered backoff".to_string()),
            final_reasoning: None,
            error: None,
            total_tool_calls: 0,
            steps: Vec::new(),
            events: Vec::new(),
            command_approvals: Vec::new(),
            prompt_tokens: 10,
            completion_tokens: 20,
            total_tokens: 30,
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

    let agents = Arc::new(
        AgentPool::from_test_provider(Arc::new(config.clone()), Arc::clone(&memory), llm)
            .await
            .unwrap(),
    );
    let state = state_from_test_parts(
        Arc::new(config),
        new_temp_test_config_path("oxagent-http-test-config"),
        memory,
        agents,
        Vec::new(),
        None,
    )
    .await;

    let app = build_rest_router(state);
    let response = send_request(
        app,
        auth_request("GET", "/api/v1/sessions/consult-parent/consults"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let json: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(
        json["consults"][0]["status"], "completed",
        "the consult row projects with its terminal status"
    );
    assert_eq!(
        json["consults"][0]["final_response"], "use jittered backoff",
        "the consult row carries the Big Brain's answer"
    );
    assert!(
        json.get("turn_budget").is_none(),
        "turn_budget must be ABSENT when there is nothing to report — an explicit null \
         defeats the DTO's skip_serializing_if (R32): {json}"
    );
}

#[tokio::test]
async fn followup_drain_runs_items_stranded_by_a_restart() {
    // The followup waiter is process-local: a restart strands queued
    // followups in the durable inbox. The startup drain must run them —
    // with no active run after recovery, each waiter drains immediately.
    let workspace = new_temp_test_workspace("oxagent-http-test");
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config.agent.model = "scripted-model".to_string();
    config.gateway.auth.token = Some("test-gateway-token".to_string());

    let provider = Arc::new(RecordingProvider {
        model: config.agent.model.clone(),
        captured_messages: Arc::new(Mutex::new(Vec::new())),
        responses: Arc::new(Mutex::new(VecDeque::from([ChatResponse {
            content: "drained answer".to_string(),
            reasoning_content: None,
            tool_calls: None,
            finish_reason: Some("stop".to_string()),
            usage: TokenUsage::default(),
        }]))),
        health_checks: AtomicUsize::new(0),
    });
    let llm: Arc<dyn LLMProvider> = provider;
    let memory = persistent_store(&workspace).await;
    memory
        .create_session(
            "drain-sess".to_string(),
            runtime::memory::SessionMetadata::new(),
        )
        .await
        .unwrap();
    // The stranded followup: queued by a pre-restart gateway process.
    memory
        .add_inbox_item(
            &"drain-sess".to_string(),
            "stranded followup",
            Some("followup"),
        )
        .await
        .unwrap();
    let agents = Arc::new(
        AgentPool::from_test_provider(Arc::new(config.clone()), Arc::clone(&memory), llm)
            .await
            .unwrap(),
    );
    let state = state_from_test_parts(
        Arc::new(config),
        new_temp_test_config_path("oxagent-http-test-config"),
        memory,
        agents,
        Vec::new(),
        None,
    )
    .await;

    let spawned = crate::http::messaging::spawn_followup_drain(&state).await;
    assert_eq!(spawned, 1, "one stranded followup must spawn a waiter");

    let mut drained = false;
    for _ in 0..150 {
        let history = state
            .runtime
            .store()
            .get_history(&"drain-sess".to_string())
            .await;
        if history.iter().any(|m| m.content == "stranded followup")
            && history.iter().any(|m| {
                m.role == shared::types::MessageRole::Assistant
                    && m.content.contains("drained answer")
            })
        {
            drained = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    assert!(drained, "the stranded followup must run after the drain");
}

/// The queue's liveness backstop. A queued message whose launch died of a
/// transient failure has nothing polling it, and `pending` is exactly what the
/// goal loop refuses to continue past — so the item is both invisible to the
/// operator and silently fatal to a goal session. One sweep pass must launch it
/// with no send and no restart in between.
#[tokio::test]
async fn inbox_sweep_launches_a_stranded_queued_message() {
    let (state, _provider, _workspace) = make_test_state_with_responses(vec![ChatResponse {
        content: "swept answer".to_string(),
        reasoning_content: None,
        tool_calls: None,
        finish_reason: Some("stop".to_string()),
        usage: TokenUsage::default(),
    }])
    .await;
    let session_id = "sweep-stranded-session".to_string();
    state
        .runtime
        .store()
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    // The stranded shape: one launch already died (an attempt recorded, its
    // backoff long past) with no waiter alive for the session.
    let item = state
        .runtime
        .store()
        .add_inbox_item(
            &session_id,
            "stranded by a provider flake",
            Some("followup"),
        )
        .await
        .unwrap();
    state
        .runtime
        .store()
        .update_work_state(&session_id, |work| {
            let entry = work
                .inbox
                .iter_mut()
                .find(|entry| entry.id == item.id)
                .expect("the seeded item is in the work state");
            entry.attempts = 1;
            entry.last_attempt_at = Some(chrono::Utc::now() - chrono::Duration::minutes(10));
        })
        .await
        .unwrap();

    let spawned = crate::http::messaging::sweep_once(&state).await;
    assert_eq!(spawned, 1, "the sweep must re-arm the stranded session");

    let mut answered = false;
    for _ in 0..150 {
        let history = state.runtime.store().get_history(&session_id).await;
        if history
            .iter()
            .any(|message| message.content.contains("swept answer"))
        {
            answered = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    assert!(
        answered,
        "the sweep must launch the stranded queued message"
    );
    let work = state
        .runtime
        .sessions()
        .work_state(&session_id)
        .await
        .unwrap();
    assert_eq!(
        work.inbox
            .iter()
            .find(|entry| entry.id == item.id)
            .expect("the item survives the launch")
            .status,
        shared::types::InboxStatus::Processed,
        "the launch consumes the item"
    );
}

/// A retry waits out its backoff: a provider that is still failing must not be
/// re-dialed on every sweep tick. The negative half (nothing runs) is paired
/// with the positive one (the same pass launches it once the window has
/// elapsed), so the test can only pass because of the backoff.
#[tokio::test]
async fn inbox_sweep_respects_the_retry_backoff_window() {
    let (state, _provider, _workspace) = make_test_state_with_responses(vec![ChatResponse {
        content: "backoff answer".to_string(),
        reasoning_content: None,
        tool_calls: None,
        finish_reason: Some("stop".to_string()),
        usage: TokenUsage::default(),
    }])
    .await;
    let session_id = "sweep-backoff-session".to_string();
    state
        .runtime
        .store()
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    let item = state
        .runtime
        .store()
        .add_inbox_item(&session_id, "backoff probe", Some("followup"))
        .await
        .unwrap();
    // One attempt, just now: the exponential wait has only just started.
    state
        .runtime
        .store()
        .update_work_state(&session_id, |work| {
            let entry = work
                .inbox
                .iter_mut()
                .find(|entry| entry.id == item.id)
                .expect("the seeded item is in the work state");
            entry.attempts = 1;
            entry.last_attempt_at = Some(chrono::Utc::now());
        })
        .await
        .unwrap();

    assert_eq!(crate::http::messaging::sweep_once(&state).await, 1);
    // A launch inside its backoff window must NOT run, so the wait is for
    // absence — there is no event for "the sweep skipped it".
    // negative-wait: absence of a launched answer is the assertion.
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    let history = state.runtime.store().get_history(&session_id).await;
    assert!(
        !history
            .iter()
            .any(|message| message.content.contains("backoff answer")),
        "a launch inside its backoff window must not run"
    );
    let work = state
        .runtime
        .sessions()
        .work_state(&session_id)
        .await
        .unwrap();
    assert_eq!(
        work.inbox
            .iter()
            .find(|entry| entry.id == item.id)
            .expect("the item survives")
            .status,
        shared::types::InboxStatus::Pending,
        "the item stays queued while it backs off"
    );

    // Wind the clock past the window: the same pass now launches it.
    state
        .runtime
        .store()
        .update_work_state(&session_id, |work| {
            let entry = work
                .inbox
                .iter_mut()
                .find(|entry| entry.id == item.id)
                .expect("the seeded item is in the work state");
            entry.last_attempt_at = Some(chrono::Utc::now() - chrono::Duration::minutes(10));
        })
        .await
        .unwrap();
    assert_eq!(crate::http::messaging::sweep_once(&state).await, 1);
    let mut answered = false;
    for _ in 0..150 {
        let history = state.runtime.store().get_history(&session_id).await;
        if history
            .iter()
            .any(|message| message.content.contains("backoff answer"))
        {
            answered = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    assert!(answered, "a retry past its backoff window must run");
}

/// A spent retry budget parks the message `failed` rather than leaving it
/// `pending`: `pending` is what holds the session's goal loop, so an item
/// nothing will ever launch has to leave that state — and `failed` (not
/// `processed`) keeps it honest, because the message never ran.
#[tokio::test]
async fn a_spent_retry_budget_parks_the_queued_message_failed() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let session_id = "sweep-exhausted-session".to_string();
    state
        .runtime
        .store()
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    let budget = state
        .config_snapshot()
        .expect("the test config is loaded")
        .gateway
        .runtime
        .effective()
        .inbox_max_attempts;
    let item = state
        .runtime
        .store()
        .add_inbox_item(&session_id, "budget spent", Some("followup"))
        .await
        .unwrap();
    state
        .runtime
        .store()
        .update_work_state(&session_id, |work| {
            let entry = work
                .inbox
                .iter_mut()
                .find(|entry| entry.id == item.id)
                .expect("the seeded item is in the work state");
            entry.attempts = budget;
            entry.last_attempt_at = Some(chrono::Utc::now() - chrono::Duration::minutes(30));
        })
        .await
        .unwrap();

    assert_eq!(crate::http::messaging::sweep_once(&state).await, 1);
    let mut parked = false;
    for _ in 0..50 {
        let work = state
            .runtime
            .sessions()
            .work_state(&session_id)
            .await
            .unwrap();
        let entry = work
            .inbox
            .iter()
            .find(|entry| entry.id == item.id)
            .expect("the item survives");
        if entry.status == shared::types::InboxStatus::Failed {
            parked = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    assert!(parked, "the spent budget must park the item");
    // No run was spent on it: the park is the whole answer to an exhausted item.
    let history = state.runtime.store().get_history(&session_id).await;
    assert!(
        !history
            .iter()
            .any(|message| message.content.contains("budget spent")),
        "a parked item is not launched"
    );
}

/// The operator's half of the parking contract: `POST .../inbox/:id/retry`
/// re-arms a parked message (spent budget cleared, back in line, waiter woken),
/// and refuses anything that is not parked — re-queueing a pending item would
/// reset a backoff the queue is deliberately waiting out.
#[tokio::test]
async fn retry_route_re_arms_a_parked_inbox_item() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let session_id = "retry-route-session".to_string();
    state
        .runtime
        .store()
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    let item = state
        .runtime
        .store()
        .add_inbox_item(&session_id, "parked message", Some("followup"))
        .await
        .unwrap();
    state
        .runtime
        .store()
        .update_work_state(&session_id, |work| {
            let entry = work
                .inbox
                .iter_mut()
                .find(|entry| entry.id == item.id)
                .expect("the seeded item is in the work state");
            entry.status = shared::types::InboxStatus::Failed;
            entry.attempts = 5;
            entry.last_attempt_at = Some(chrono::Utc::now());
        })
        .await
        .unwrap();

    let response = send_request(
        app.clone(),
        auth_request(
            "POST",
            format!("/api/v1/sessions/{session_id}/inbox/{}/retry", item.id),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["requeued"], true, "{json}");
    let work = state
        .runtime
        .sessions()
        .work_state(&session_id)
        .await
        .unwrap();
    let entry = work
        .inbox
        .iter()
        .find(|entry| entry.id == item.id)
        .expect("the item survives the retry");
    assert_eq!(entry.status, shared::types::InboxStatus::Pending);
    assert_eq!(entry.attempts, 0, "the spent budget is cleared");
    assert!(entry.last_attempt_at.is_none(), "the backoff restarts");

    // A second retry on the now-pending item is refused: only a parked item can
    // be re-armed.
    let refused = send_request(
        app,
        auth_request(
            "POST",
            format!("/api/v1/sessions/{session_id}/inbox/{}/retry", item.id),
        ),
    )
    .await;
    let body = to_bytes(refused.into_body(), usize::MAX).await.unwrap();
    let body = String::from_utf8_lossy(&body).into_owned();
    assert!(
        body.contains("only a failed item can be retried"),
        "a pending item is not re-armed: {body}"
    );
}

#[tokio::test]
async fn approval_resolution_resumes_the_parked_run() {
    // P1 regression (live-reproduced twice): a run parked on a command
    // approval must resume after resolve-oxloop commits the DB row. The
    // broker polls every 2s, so the run must complete within a few
    // seconds of the resolution — a permanently parked run is the bug.
    let workspace = new_temp_test_workspace("oxagent-http-test");
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config.agent.model = "scripted-model".to_string();
    config.gateway.auth.token = Some("test-gateway-token".to_string());
    config.security.approval_policy = config::ApprovalPolicy::Prompt;

    let write_call = shared::types::ToolCall {
        id: "call-w".to_string(),
        name: "write".to_string(),
        arguments: serde_json::json!({
            "path": "new.txt", "content": "hello"
        }),
    };
    let provider = Arc::new(RecordingProvider {
        model: config.agent.model.clone(),
        captured_messages: Arc::new(Mutex::new(Vec::new())),
        responses: Arc::new(Mutex::new(VecDeque::from([
            ChatResponse {
                content: String::new(),
                reasoning_content: None,
                tool_calls: Some(vec![write_call]),
                finish_reason: Some("tool_calls".to_string()),
                usage: TokenUsage::default(),
            },
            assistant_reply("done"),
        ]))),
        health_checks: AtomicUsize::new(0),
    });
    let llm: Arc<dyn LLMProvider> = provider;
    let memory = persistent_store(&workspace).await;
    memory
        .create_session(
            "approval-resume".to_string(),
            runtime::memory::SessionMetadata::new(),
        )
        .await
        .unwrap();
    let agents = Arc::new(
        AgentPool::from_test_provider(Arc::new(config.clone()), Arc::clone(&memory), llm)
            .await
            .unwrap(),
    );
    let state = state_from_test_parts(
        Arc::new(config),
        new_temp_test_config_path("oxagent-http-test-config"),
        memory,
        agents,
        Vec::new(),
        None,
    )
    .await;
    let app = build_rest_router(state.clone());

    let _run_task = tokio::spawn({
        let app = app.clone();
        async move {
            send_request(
                app,
                json_request(
                    "POST",
                    "/api/v1/sessions/approval-resume/message",
                    Body::from(r#"{"message":"write the file"}"#),
                ),
            )
            .await
        }
    });

    // The write parks the run on an approval card.
    let mut approval_id = None;
    for _ in 0..100 {
        let list = send_request(
            app.clone(),
            auth_request("GET", "/api/v1/sessions/approval-resume/approvals"),
        )
        .await;
        let body = to_bytes(list.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        if let Some(first) = json["approvals"].as_array().and_then(|a| a.first()) {
            // The listing carries the structured arguments — the desktop's
            // approval-recovery path builds answerable cards (question asks
            // included) from this field alone.
            let arguments = first["arguments_json"]
                .as_str()
                .expect("the listing carries the row's arguments_json");
            let parsed: serde_json::Value = serde_json::from_str(arguments).unwrap();
            // The write tool normalizes its call into an operations list; the
            // listing must carry that structured payload verbatim.
            let operations = parsed["operations"]
                .as_array()
                .expect("the write approval carries its operations list");
            assert_eq!(operations.len(), 1);
            assert_eq!(operations[0]["path"], "new.txt");
            assert_eq!(operations[0]["content"], "hello");
            assert_eq!(operations[0]["op"], "overwrite");
            approval_id = first["id"].as_str().map(str::to_string);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let approval_id = approval_id.expect("the write must park on a pending approval");

    // Resolve through the same route the desktop floater uses.
    let resolved = send_request(
        app.clone(),
        json_request(
            "POST",
            format!("/api/v1/sessions/approval-resume/oxloop/approvals/{approval_id}"),
            Body::from(r#"{"approved": true}"#),
        ),
    )
    .await;
    assert_eq!(resolved.status(), StatusCode::OK);

    // The run must resume and complete within the broker's poll horizon
    // (2s interval + margins) — a permanent park is the regression.
    let mut completed = false;
    for _ in 0..100 {
        if state
            .active_run_for_session("approval-resume")
            .await
            .is_none()
        {
            completed = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    assert!(completed, "run must resume after approval resolution");
    assert!(
        workspace.join("new.txt").exists(),
        "the approved write must land on disk"
    );
}

/// R15: `delivery: "inject"` (the desktop Steer's gateway path) appends
/// the message to the transcript AND arms the followup machinery with
/// source `inject` — the waiter runs it as the next turn once the active
/// run clears (ahead of queued followups), so the steered question is
/// always answered. Before the fix the appended row stranded: the runner
/// holds its message list in memory and never re-reads the transcript,
/// so no model ever saw the steered message.
#[tokio::test]
async fn injected_steer_is_answered_by_the_live_run_mid_run() {
    let workspace = new_temp_test_workspace("oxagent-http-test");
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config.agent.model = "scripted-model".to_string();
    config.gateway.auth.token = Some("test-gateway-token".to_string());
    config.security.approval_policy = config::ApprovalPolicy::Prompt;

    let write_call = shared::types::ToolCall {
        id: "call-w".to_string(),
        name: "write".to_string(),
        arguments: serde_json::json!({
            "path": "new.txt", "content": "hello"
        }),
    };
    let provider = Arc::new(RecordingProvider {
        model: config.agent.model.clone(),
        captured_messages: Arc::new(Mutex::new(Vec::new())),
        responses: Arc::new(Mutex::new(VecDeque::from([
            ChatResponse {
                content: String::new(),
                reasoning_content: None,
                tool_calls: Some(vec![write_call]),
                finish_reason: Some("tool_calls".to_string()),
                usage: TokenUsage::default(),
            },
            assistant_reply("done"),
            assistant_reply("steer answer"),
        ]))),
        health_checks: AtomicUsize::new(0),
    });
    let llm: Arc<dyn LLMProvider> = provider;
    let memory = persistent_store(&workspace).await;
    memory
        .create_session(
            "inject-steer".to_string(),
            runtime::memory::SessionMetadata::new(),
        )
        .await
        .unwrap();
    let agents = Arc::new(
        AgentPool::from_test_provider(Arc::new(config.clone()), Arc::clone(&memory), llm)
            .await
            .unwrap(),
    );
    let state = state_from_test_parts(
        Arc::new(config),
        new_temp_test_config_path("oxagent-http-test-config"),
        memory,
        agents,
        Vec::new(),
        None,
    )
    .await;
    let app = build_rest_router(state.clone());

    // Start the run; its first response parks on an approval.
    let run_task = tokio::spawn({
        let app = app.clone();
        async move {
            send_request(
                app,
                json_request(
                    "POST",
                    "/api/v1/sessions/inject-steer/message",
                    Body::from(r#"{"message":"write the file"}"#),
                ),
            )
            .await
        }
    });

    let mut approval_id = None;
    for _ in 0..100 {
        let list = send_request(
            app.clone(),
            auth_request("GET", "/api/v1/sessions/inject-steer/approvals"),
        )
        .await;
        let body = to_bytes(list.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        if let Some(first) = json["approvals"].as_array().and_then(|a| a.first()) {
            approval_id = first["id"].as_str().map(str::to_string);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let approval_id = approval_id.expect("the write must park on a pending approval");

    // Steer mid-run (the run is parked = active): appended + armed.
    let steer = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/sessions/inject-steer/message",
            Body::from(
                r#"{"message":"steer: answer about planets","delivery":"inject","channel":"desktop"}"#,
            ),
        ),
    )
    .await;
    assert_eq!(steer.status(), StatusCode::OK);
    let steer_json: serde_json::Value =
        serde_json::from_slice(&to_bytes(steer.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(steer_json["steered"], true, "{steer_json}");
    // Steering × swarm join: the response reports whether the words also
    // landed on a live wave board — false here (no wave in flight), and
    // the steer's next-turn contract is unchanged either way.
    assert_eq!(steer_json["wave_note"], false, "{steer_json}");

    // Resume the parked run; it completes with "done".
    let resolved = send_request(
        app.clone(),
        json_request(
            "POST",
            format!("/api/v1/sessions/inject-steer/oxloop/approvals/{approval_id}"),
            Body::from(r#"{"approved": true}"#),
        ),
    )
    .await;
    assert_eq!(resolved.status(), StatusCode::OK);
    let _ = run_task.await.unwrap();

    // The steer is claimed by the LIVE run at its next iteration boundary,
    // so the run answers it in place: the transcript shows the run's own
    // reply after the steered row. The provider's third scripted response
    // is never used, because no waiter-spawned followup run exists.
    let mut answered_in_place = false;
    for _ in 0..150 {
        let history = state
            .runtime
            .sessions()
            .history(&"inject-steer".to_string())
            .await;
        let steer_idx = history
            .iter()
            .position(|m| m.content.contains("steer: answer about planets"));
        let done_idx = history.iter().position(|m| m.content.contains("done"));
        if let (Some(s), Some(d)) = (steer_idx, done_idx) {
            if d > s {
                answered_in_place = true;
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    assert!(
        answered_in_place,
        "the live run must answer the steered turn at its own next boundary"
    );

    // One run, not two: the waiter found the item already claimed and
    // exited, so the operator's steer never becomes a second billed turn.
    let runs = state
        .session_service()
        .list_runs(&"inject-steer".to_string(), 10, false)
        .await
        .expect("run history reads");
    assert_eq!(runs.len(), 1, "{runs:?}");
}

#[tokio::test]
async fn test_system_prompts_require_auth() {
    let (state, _workspace) =
        make_test_state_with_gateway_token("test-gateway-token", Vec::new()).await;
    let app = build_rest_router(state);

    // No auth header -> 401, like every other protected route.
    let unauthorized = Request::builder()
        .method("GET")
        .uri("/api/v1/system-prompts")
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(unauthorized).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_system_prompts_list_and_preview() {
    let (state, _workspace) =
        make_test_state_with_gateway_token(TEST_GATEWAY_TOKEN, Vec::new()).await;
    let app = build_rest_router(state);

    // GET catalog.
    let request = Request::builder()
        .method("GET")
        .uri("/api/v1/system-prompts")
        .header("Authorization", TEST_AUTH_HEADER)
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let presets = json["prompts"].as_array().expect("prompts array");
    assert!(!presets.is_empty());
    assert!(presets.iter().any(|prompt| prompt["id"] == "default"));
    // Every preset carries the fields the dropdown needs.
    for preset in presets {
        assert!(!preset["id"].as_str().unwrap().is_empty());
        assert!(!preset["name"].as_str().unwrap().is_empty());
        assert!(preset.get("description").is_some());
        assert!(preset.get("body").is_some());
    }

    // POST preview: compact + a custom prompt.
    let request = Request::builder()
        .method("POST")
        .uri("/api/v1/system-prompts/preview")
        .header("Authorization", TEST_AUTH_HEADER)
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({
                "compact_mode": true,
                "system_prompt_ids": ["default"]
            })
            .to_string(),
        ))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["mode"], "compact");
    assert!(json["custom_prompt"].as_str().unwrap().contains("OxAgent"));
    // A selected catalog prompt overrides the base: the combined prompt is
    // the selected text + a compact tool appendix, and overrides_base is true.
    assert_eq!(json["overrides_base"], true);
    assert!(json["combined"]
        .as_str()
        .unwrap()
        .contains("Long-horizon discipline"));
    assert!(json["combined"].as_str().unwrap().contains("Tools:"));
    // base_prompt is still surfaced for reference, but not in combined.
    assert!(json["base_prompt"].as_str().unwrap().contains("Rules:"));
    assert!(!json["combined"].as_str().unwrap().contains("Rules:"));

    // POST preview: full mode, no custom prompt → base runs unchanged.
    let request = Request::builder()
        .method("POST")
        .uri("/api/v1/system-prompts/preview")
        .header("Authorization", TEST_AUTH_HEADER)
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({"compact_mode": false}).to_string(),
        ))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["mode"], "full");
    assert!(json["custom_prompt"].is_null());
    assert_eq!(json["overrides_base"], false);
    assert_eq!(json["base_prompt"], json["combined"]);
}

#[tokio::test]
async fn test_health_endpoint_open_and_minimal() {
    // /api/v1/health is intentionally unauthenticated (the only /api/v1
    // route without a token) so external monitors can probe liveness. It
    // must NOT leak operational metadata — model name, the agent roster,
    // version, or the multi-agent flag — which live on authenticated
    // /api/v1/info instead.
    let (state, _workspace) = make_test_state_with_gateway_token("rest-secret", Vec::new()).await;
    let app = build_rest_router(state);

    let response = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    // The minimal contract.
    assert_eq!(json["status"], "ok");
    assert!(json.get("timestamp").is_some());
    // Fields that were removed because they leak operational detail.
    assert!(
        json.get("model").is_none(),
        "health endpoint must not leak the model name"
    );
    assert!(
        json.get("agents").is_none(),
        "health endpoint must not leak the agent roster"
    );
    assert!(
        json.get("version").is_none(),
        "health endpoint must not leak the gateway version"
    );
    assert!(
        json.get("default_agent").is_none(),
        "health endpoint must not leak the default agent name"
    );
    assert!(
        json.get("multi_agent_enabled").is_none(),
        "health endpoint must not leak the multi-agent flag"
    );
}

#[tokio::test]
async fn test_create_session_title_creates_auto_workspace() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let base_workspace = state.runtime.generation().config.agent.workspace.clone();
    let app = build_rest_router(state.clone());

    let response = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/sessions",
            Body::from(
                serde_json::json!({
                    "session_id": "thread-workspace-create",
                    "title": "title_formatted_like_this"
                })
                .to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let expected = PathBuf::from(json["project_root"].as_str().unwrap());

    assert_eq!(expected.parent(), Some(base_workspace.as_path()));
    assert!(expected
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap()
        .starts_with("title_formatted_like_this-"));
    assert!(expected.is_dir());
    assert_eq!(
        state
            .workspace_for_session("thread-workspace-create")
            .await
            .as_path(),
        expected.as_path()
    );

    let session_response = send_request(
        app,
        auth_request("GET", "/api/v1/sessions/thread-workspace-create"),
    )
    .await;
    let body = to_bytes(session_response.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["session"]["title"], "title_formatted_like_this");
    assert_eq!(
        json["session"]["project_root"],
        expected.to_string_lossy().as_ref()
    );
}

#[tokio::test]
async fn test_create_session_without_title_uses_unique_auto_workspace() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let base_workspace = state.runtime.generation().config.agent.workspace.clone();
    let app = build_rest_router(state);

    let mut project_roots = Vec::new();
    for session_id in ["thread-one", "thread-two"] {
        let response = send_request(
            app.clone(),
            json_request(
                "POST",
                "/api/v1/sessions",
                Body::from(serde_json::json!({ "session_id": session_id }).to_string()),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let project_root = PathBuf::from(json["project_root"].as_str().unwrap());
        assert_eq!(project_root.parent(), Some(base_workspace.as_path()));
        assert!(project_root
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap()
            .starts_with("untitled-"));
        project_roots.push(project_root);
    }

    assert_ne!(project_roots[0], project_roots[1]);
}

#[tokio::test]
async fn test_rename_session_updates_auto_workspace_but_preserves_manual_project() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let base_workspace = state.runtime.generation().config.agent.workspace.clone();
    let manual_workspace = base_workspace.join("manual-project");
    std::fs::create_dir_all(&manual_workspace).unwrap();
    let session_id = "thread-workspace-rename";
    {
        let memory = state.runtime.store();
        memory.ensure_session(&session_id.to_string()).await;
    }
    let app = build_rest_router(state.clone());

    let rename = Request::builder()
        .method("PATCH")
        .uri(format!("/api/v1/sessions/{session_id}"))
        .header("Authorization", TEST_AUTH_HEADER)
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({ "title": "first_thread_title" }).to_string(),
        ))
        .unwrap();
    let response = app.clone().oneshot(rename).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let first_workspace = state.workspace_for_session(session_id).await;
    assert_eq!(first_workspace.parent(), Some(base_workspace.as_path()));
    assert!(first_workspace
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap()
        .starts_with("first_thread_title-"));
    assert!(first_workspace.is_dir());

    let rename_again = Request::builder()
        .method("PATCH")
        .uri(format!("/api/v1/sessions/{session_id}"))
        .header("Authorization", TEST_AUTH_HEADER)
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({ "title": "second_thread_title" }).to_string(),
        ))
        .unwrap();
    let response = app.clone().oneshot(rename_again).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let second_workspace = state.workspace_for_session(session_id).await;
    assert_eq!(second_workspace.parent(), Some(base_workspace.as_path()));
    assert!(second_workspace
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap()
        .starts_with("second_thread_title-"));
    assert!(second_workspace.is_dir());

    let set_manual = Request::builder()
        .method("PATCH")
        .uri(format!("/api/v1/sessions/{session_id}/project"))
        .header("Authorization", TEST_AUTH_HEADER)
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({ "project_root": manual_workspace }).to_string(),
        ))
        .unwrap();
    let response = app.clone().oneshot(set_manual).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let rename_after_manual = Request::builder()
        .method("PATCH")
        .uri(format!("/api/v1/sessions/{session_id}"))
        .header("Authorization", TEST_AUTH_HEADER)
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({ "title": "third_thread_title" }).to_string(),
        ))
        .unwrap();
    let response = app.oneshot(rename_after_manual).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        state.workspace_for_session(session_id).await.as_path(),
        manual_workspace.as_path()
    );
}

#[tokio::test]
async fn test_schedule_crud_endpoints() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let session_id = "session-schedule-api".to_string();
    let guidance_id = {
        let memory = state.runtime.store();
        memory.ensure_session(&session_id).await;
        let entry = SessionGuidance::new(
            "Ops review",
            "Review the ops queue and produce the next action.",
            vec!["ops".to_string()],
        );
        let guidance_id = entry.id.clone();
        memory
            .update_work_state(&session_id, |work| {
                work.guidance.push(entry);
            })
            .await
            .unwrap();
        guidance_id
    };

    let app = build_rest_router(state);
    let create = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/sessions/{session_id}/schedules"))
        .header("Authorization", TEST_AUTH_HEADER)
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({
                "title": "Morning inbox review",
                "prompt": "Review the support inbox and capture the first action.",
                "schedule": "*/15 * * * *",
                "guidance_ids": [guidance_id],
                "delivery": "task"
            })
            .to_string(),
        ))
        .unwrap();
    let response = app.clone().oneshot(create).await.unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let schedule_id = json["schedule"]["id"].as_str().unwrap().to_string();
    assert_eq!(json["schedule"]["title"], "Morning inbox review");
    assert_eq!(json["schedules"].as_array().unwrap().len(), 1);
    assert!(json["schedule"]["next_run_at"].as_str().is_some());

    let list = Request::builder()
        .method("GET")
        .uri(format!("/api/v1/sessions/{session_id}/schedules"))
        .header("Authorization", TEST_AUTH_HEADER)
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(list).await.unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["schedules"].as_array().unwrap().len(), 1);

    let update = Request::builder()
        .method("PATCH")
        .uri(format!(
            "/api/v1/sessions/{session_id}/schedules/{schedule_id}"
        ))
        .header("Authorization", TEST_AUTH_HEADER)
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({
                "title": "Hourly inbox review",
                "schedule": "0 * * * *",
                "delivery": "inbox",
                "enabled": false
            })
            .to_string(),
        ))
        .unwrap();
    let response = app.clone().oneshot(update).await.unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["schedule"]["title"], "Hourly inbox review");
    assert_eq!(json["schedule"]["delivery"], "inbox");
    assert_eq!(json["schedule"]["enabled"], false);
    assert!(json["schedule"]["next_run_at"].is_null());

    let delete = Request::builder()
        .method("DELETE")
        .uri(format!(
            "/api/v1/sessions/{session_id}/schedules/{schedule_id}"
        ))
        .header("Authorization", TEST_AUTH_HEADER)
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(delete).await.unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["deleted"], true);
    assert!(json["schedules"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn test_missing_session_mutations_do_not_create_session() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let session_id = "typoed-session-id";

    let update = Request::builder()
        .method("PATCH")
        .uri(format!("/api/v1/sessions/{session_id}"))
        .header("Authorization", TEST_AUTH_HEADER)
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({ "title": "Should not create" }).to_string(),
        ))
        .unwrap();
    let response = app.clone().oneshot(update).await.unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(json["error"]
        .as_str()
        .unwrap_or_default()
        .contains("not found"));

    let run = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/sessions/{session_id}/run"))
        .header("Authorization", TEST_AUTH_HEADER)
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({ "auto_run": true }).to_string(),
        ))
        .unwrap();
    let response = app.oneshot(run).await.unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(json["error"]
        .as_str()
        .unwrap_or_default()
        .contains("not found"));

    let memory = state.runtime.store();
    assert!(!memory.sessions().await.iter().any(|id| id == session_id));
    assert!(memory
        .get_work_state(&session_id.to_string())
        .await
        .is_none());
}

#[tokio::test]
async fn test_archive_session_moves_between_session_lists() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    state
        .runtime
        .store()
        .ensure_session(&"archive-me".to_string())
        .await;
    let app = build_rest_router(state);

    let archive = Request::builder()
        .method("POST")
        .uri("/api/v1/sessions/archive-me/archive")
        .header("Authorization", TEST_AUTH_HEADER)
        .header("content-type", "application/json")
        .body(Body::from("{}"))
        .unwrap();
    let response = app.clone().oneshot(archive).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    for (uri, expected_count) in [
        ("/api/v1/sessions", 0),
        ("/api/v1/sessions?archived=true", 1),
    ] {
        let response = send_request(app.clone(), auth_request("GET", uri)).await;
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["sessions"].as_array().unwrap().len(), expected_count);
    }

    let unarchive = Request::builder()
        .method("POST")
        .uri("/api/v1/sessions/archive-me/unarchive")
        .header("Authorization", TEST_AUTH_HEADER)
        .header("content-type", "application/json")
        .body(Body::from("{}"))
        .unwrap();
    let response = app.clone().oneshot(unarchive).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let response = send_request(app, auth_request("GET", "/api/v1/sessions")).await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(json["sessions"][0]["session_id"], "archive-me");
}

#[tokio::test]
async fn test_schedule_endpoints_validate_request_and_auth() {
    let (state, _workspace) = make_test_state_with_gateway_token("rest-secret", Vec::new()).await;
    let app = build_rest_router(state);

    let unauthorized = Request::builder()
        .method("GET")
        .uri("/api/v1/sessions/session-auth/schedules")
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(unauthorized).await.unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(json["error"]
        .as_str()
        .unwrap_or_default()
        .contains("Missing Authorization or x-api-key"));

    let invalid = Request::builder()
        .method("POST")
        .uri("/api/v1/sessions/session-auth/schedules")
        .header("Authorization", "Bearer rest-secret")
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({
                "title": "  ",
                "prompt": "Review the queue",
                "schedule": "0 0 *"
            })
            .to_string(),
        ))
        .unwrap();
    let response = app.oneshot(invalid).await.unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(json["error"]
        .as_str()
        .unwrap_or_default()
        .contains("cannot be empty"));
}

#[tokio::test]
async fn test_provider_config_endpoint_upserts_and_deletes_profiles() {
    let (mut state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let config_path = new_temp_test_config_path("oxagent-provider-config");
    config::Config::default()
        .save_to_path(&config_path)
        .unwrap();
    state.config_path = Arc::new(config_path.clone());

    let app = build_rest_router(state.clone());
    // Upsert a provider with a secret reference but no plaintext key. Under
    // the metadata model, `secret_configured` is write-driven — a ref-only
    // upsert with no prior state leaves it `false` (no keychain write, no
    // keychain *read*). The projection must report exactly that persisted
    // flag without resolving the secret.
    let upsert = Request::builder()
        .method("PUT")
        .uri("/api/v1/provider-config/providers/openai_planner")
        .header("Authorization", TEST_AUTH_HEADER)
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({
                "display_name": "OpenAI Planner",
                "base_url": "https://api.openai.com/v1",
                "api_key_ref": "env:OXAGENT_TEST_PLANNER_KEY",
                "model": "gpt-4.1",
                "temperature": 0.8,
                "timeout_seconds": 120,
                "max_retries": 3,
                "role": "small",
                "set_default": true,
                "compact_mode": false,
                "inline_images": true,
                "max_iterations": 18,
                "max_history_window": 24,
                "max_tool_output_chars": 3200
            })
            .to_string(),
        ))
        .unwrap();
    let response = app.clone().oneshot(upsert).await.unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["default_agent_id"], "openai_planner");
    let planner = json["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|provider| provider["agent_id"] == "openai_planner")
        .unwrap();
    assert_eq!(planner["provider_kind"], "openai_compatible");
    assert_eq!(planner["role"], "small");
    // Write-driven flag: no plaintext was supplied, so the key is not
    // recorded as configured. The hint is the prefix-derived label only.
    assert_eq!(planner["api_key_configured"], false);
    assert_eq!(planner["api_key_hint"], "env");
    let live_agents = state.agent_pool().await;
    assert!(live_agents.has_agent("openai_planner"));
    assert_eq!(live_agents.default_agent_name(), Some("openai_planner"));

    let saved = state.config_snapshot().unwrap();
    assert!(saved.multi_agent.agents.contains_key("openai_planner"));
    assert_eq!(
        saved.multi_agent.default_agent.as_deref(),
        Some("openai_planner")
    );
    assert_eq!(
        saved.multi_agent.agents["openai_planner"].role,
        llm_providers::AgentRole::Small
    );

    let delete = Request::builder()
        .method("DELETE")
        .uri("/api/v1/provider-config/providers/openai_planner")
        .header("Authorization", TEST_AUTH_HEADER)
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(delete).await.unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["providers"].as_array().unwrap().len(), 1);
    assert_eq!(json["providers"][0]["agent_id"], "local");
    let live_agents = state.agent_pool().await;
    assert!(!live_agents.has_agent("openai_planner"));
    assert_eq!(live_agents.default_agent_name(), Some("local"));

    let saved = state.config_snapshot().unwrap();
    assert!(saved.multi_agent.agents.contains_key("local"));
    assert_eq!(saved.multi_agent.default_agent.as_deref(), Some("local"));
}

#[tokio::test]
async fn test_provider_role_switch_writes_only_the_role() {
    // The role is toggled while picking or running a model, so its route must
    // not disturb the rest of the profile — a name the operator typed above all.
    let (mut state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let config_path = new_temp_test_config_path("oxagent-role");
    config::Config::default()
        .save_to_path(&config_path)
        .unwrap();
    state.config_path = Arc::new(config_path);
    let app = build_rest_router(state.clone());

    let upsert = Request::builder()
        .method("PUT")
        .uri("/api/v1/provider-config/providers/night_shift")
        .header("Authorization", TEST_AUTH_HEADER)
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({
                "display_name": "Night Shift",
                "base_url": "https://api.deepseek.com/v1",
                "model": "deepseek-v4.1-flash",
                "temperature": 0.4,
                "role": "big"
            })
            .to_string(),
        ))
        .unwrap();
    let response = app.clone().oneshot(upsert).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let switch = Request::builder()
        .method("PATCH")
        .uri("/api/v1/provider-config/providers/night_shift/role")
        .header("Authorization", TEST_AUTH_HEADER)
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({ "role": "small" }).to_string(),
        ))
        .unwrap();
    let response = app.clone().oneshot(switch).await.unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let row = json["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|provider| provider["agent_id"] == "night_shift")
        .unwrap();
    assert_eq!(row["role"], "small");
    // Everything else the profile carried is untouched — the point of a narrow
    // route: the round-trip never restates the name or the behavior.
    assert_eq!(row["display_name"], "Night Shift");
    assert_eq!(row["name_is_custom"], true);
    assert_eq!(row["model"], "deepseek-v4.1-flash");
    assert_eq!(row["temperature"], 0.4);

    let saved = state.config_snapshot().unwrap();
    assert_eq!(
        saved.multi_agent.agents["night_shift"].role,
        llm_providers::AgentRole::Small
    );

    // An unknown profile is a 400 naming the id, not a silent success.
    let missing = Request::builder()
        .method("PATCH")
        .uri("/api/v1/provider-config/providers/ghost/role")
        .header("Authorization", TEST_AUTH_HEADER)
        .header("content-type", "application/json")
        .body(Body::from(serde_json::json!({ "role": "big" }).to_string()))
        .unwrap();
    let response = app.oneshot(missing).await.unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json["error"].as_str().unwrap_or_default().contains("ghost"));
}

#[tokio::test]
async fn test_provider_archive_hides_a_retired_model_and_keeps_its_history_row() {
    // Archiving is a visibility latch, not a delete: the payload keeps the row
    // (the provider screen shows it under Archived and can restore it) and keeps
    // the model string every recorded run and artifact resolves through, while
    // the live config — what the picker and automatic selection filter on —
    // carries the latch. A default stranded on the archived profile re-pairs to
    // the first live one, named in the response.
    let (mut state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let config_path = new_temp_test_config_path("oxagent-provider-config");
    config::Config::default()
        .save_to_path(&config_path)
        .unwrap();
    state.config_path = Arc::new(config_path);
    let app = build_rest_router(state.clone());

    let upsert = Request::builder()
        .method("PUT")
        .uri("/api/v1/provider-config/providers/retired_free")
        .header("Authorization", TEST_AUTH_HEADER)
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({
                "display_name": "Retired Free",
                "base_url": "https://openrouter.ai/api/v1",
                "model": "free-model:free",
                "role": "big",
                "set_default": true
            })
            .to_string(),
        ))
        .unwrap();
    let response = app.clone().oneshot(upsert).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        state
            .config_snapshot()
            .unwrap()
            .multi_agent
            .default_agent
            .as_deref(),
        Some("retired_free")
    );

    let archive = Request::builder()
        .method("PATCH")
        .uri("/api/v1/provider-config/providers/retired_free/archive")
        .header("Authorization", TEST_AUTH_HEADER)
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({ "archived": true }).to_string(),
        ))
        .unwrap();
    let response = app.clone().oneshot(archive).await.unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let row = json["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["agent_id"] == "retired_free")
        .expect("an archived profile still rides the payload");
    assert_eq!(row["archived"], true);
    assert_eq!(
        row["model"], "free-model:free",
        "the model string the run history and artifacts resolve through is untouched"
    );
    assert_eq!(json["default_agent_repaired_to"], "local");
    assert_eq!(json["default_agent_id"], "local");

    let saved = state.config_snapshot().unwrap();
    assert!(saved.multi_agent.agents["retired_free"].archived);
    assert_eq!(saved.multi_agent.default_agent.as_deref(), Some("local"));

    // Restoring is the same narrow write with the other value, and it moves no
    // default (nothing was stranded by it).
    let restore = Request::builder()
        .method("PATCH")
        .uri("/api/v1/provider-config/providers/retired_free/archive")
        .header("Authorization", TEST_AUTH_HEADER)
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({ "archived": false }).to_string(),
        ))
        .unwrap();
    let response = app.clone().oneshot(restore).await.unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["default_agent_repaired_to"], serde_json::Value::Null);
    let row = json["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["agent_id"] == "retired_free")
        .unwrap();
    assert_eq!(row["archived"], false);
    assert!(!state.config_snapshot().unwrap().multi_agent.agents["retired_free"].archived);

    // An unknown profile is a 400 naming the id, not a silent success.
    let missing = Request::builder()
        .method("PATCH")
        .uri("/api/v1/provider-config/providers/ghost/archive")
        .header("Authorization", TEST_AUTH_HEADER)
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({ "archived": true }).to_string(),
        ))
        .unwrap();
    let response = app.oneshot(missing).await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json["error"].as_str().unwrap_or_default().contains("ghost"));
}

#[tokio::test]
async fn test_connection_archive_cascades_to_its_profiles_and_repairs_the_default() {
    // The wholesale form of the profile archive: a canceled provider
    // subscription retires every model on the connection in one write. Each
    // covered profile gets the same latch the per-profile route writes; a
    // profile OUTSIDE the connection is untouched; and a default stranded
    // inside the cascade re-pairs to the first live profile, named in the
    // response.
    let (mut state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let config_path = new_temp_test_config_path("oxagent-connection-archive");
    config::Config::default()
        .save_to_path(&config_path)
        .unwrap();
    state.config_path = Arc::new(config_path);
    let app = build_rest_router(state.clone());

    let connection = Request::builder()
        .method("PUT")
        .uri("/api/v1/provider-config/connections/opencode_zen")
        .header("Authorization", TEST_AUTH_HEADER)
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({
                "display_name": "OpenCode Zen",
                "base_url": "https://opencode.ai/zen/go/v1",
            })
            .to_string(),
        ))
        .unwrap();
    let response = app.clone().oneshot(connection).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let upsert = |id: &'static str, set_default: bool| {
        let app = app.clone();
        async move {
            let request = Request::builder()
                .method("PUT")
                .uri(format!("/api/v1/provider-config/providers/{id}"))
                .header("Authorization", TEST_AUTH_HEADER)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "display_name": id,
                        "connection": "opencode_zen",
                        "model": format!("{id}-model"),
                        "role": "big",
                        "set_default": set_default,
                    })
                    .to_string(),
                ))
                .unwrap();
            let response = app.oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
        }
    };
    upsert("zen_default", true).await;
    upsert("zen_other", false).await;
    // A profile OUTSIDE the connection: the cascade must not touch it.
    let standalone = Request::builder()
        .method("PUT")
        .uri("/api/v1/provider-config/providers/standalone")
        .header("Authorization", TEST_AUTH_HEADER)
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({
                "display_name": "standalone",
                "base_url": "https://openrouter.ai/api/v1",
                "model": "standalone-model",
                "role": "small",
            })
            .to_string(),
        ))
        .unwrap();
    let response = app.clone().oneshot(standalone).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let archive = Request::builder()
        .method("PATCH")
        .uri("/api/v1/provider-config/connections/opencode_zen/archive")
        .header("Authorization", TEST_AUTH_HEADER)
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({ "archived": true }).to_string(),
        ))
        .unwrap();
    let response = app.clone().oneshot(archive).await.unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let mut covered = json["archived_profile_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    covered.sort();
    assert_eq!(covered, vec!["zen_default", "zen_other"]);
    assert_eq!(json["default_agent_repaired_to"], "local");
    for agent_id in ["zen_default", "zen_other"] {
        let row = json["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["agent_id"] == agent_id)
            .unwrap_or_else(|| panic!("{agent_id} still rides the payload"));
        assert_eq!(row["archived"], true);
        assert_eq!(
            row["model"],
            format!("{agent_id}-model"),
            "the model string the run history resolves through is untouched"
        );
    }
    let standalone_row = json["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["agent_id"] == "standalone")
        .unwrap();
    assert_eq!(standalone_row["archived"], false);
    let saved = state.config_snapshot().unwrap();
    assert!(saved.multi_agent.agents["zen_default"].archived);
    assert!(saved.multi_agent.agents["zen_other"].archived);
    assert!(!saved.multi_agent.agents["standalone"].archived);
    assert_eq!(saved.multi_agent.default_agent.as_deref(), Some("local"));

    // Restoring brings the whole group back and re-points nothing.
    let restore = Request::builder()
        .method("PATCH")
        .uri("/api/v1/provider-config/connections/opencode_zen/archive")
        .header("Authorization", TEST_AUTH_HEADER)
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({ "archived": false }).to_string(),
        ))
        .unwrap();
    let response = app.clone().oneshot(restore).await.unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["default_agent_repaired_to"], serde_json::Value::Null);
    assert_eq!(json["archived_profile_ids"].as_array().unwrap().len(), 2);
    let saved = state.config_snapshot().unwrap();
    assert!(!saved.multi_agent.agents["zen_default"].archived);
    assert!(!saved.multi_agent.agents["zen_other"].archived);
    assert_eq!(
        saved.multi_agent.default_agent.as_deref(),
        Some("local"),
        "a restore never re-points the default"
    );

    // An unknown connection is a 400 naming the id, not a silent success.
    let missing = Request::builder()
        .method("PATCH")
        .uri("/api/v1/provider-config/connections/ghost/archive")
        .header("Authorization", TEST_AUTH_HEADER)
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({ "archived": true }).to_string(),
        ))
        .unwrap();
    let response = app.oneshot(missing).await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json["error"].as_str().unwrap_or_default().contains("ghost"));
}

#[tokio::test]
async fn test_connection_delete_cascades_its_profiles_and_keeps_the_rest() {
    // A connection owns its model rows: deleting it must remove the whole group
    // in one call. Refusing while profiles still referenced it made a populated
    // group undeletable — the operator had to delete a dozen model rows one
    // click at a time first. A profile outside the connection survives, and a
    // default stranded inside the cascade re-pairs to a survivor.
    let (mut state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let config_path = new_temp_test_config_path("oxagent-connection-delete");
    config::Config::default()
        .save_to_path(&config_path)
        .unwrap();
    state.config_path = Arc::new(config_path);
    let app = build_rest_router(state.clone());

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/provider-config/connections/local_lm")
                .header("Authorization", TEST_AUTH_HEADER)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "display_name": "Local LM",
                        "base_url": "http://127.0.0.1:1234/v1",
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let upsert_profile = |id: &'static str, set_default: bool, connection: bool| {
        let app = app.clone();
        async move {
            let mut body = serde_json::json!({
                "display_name": id,
                "model": format!("{id}-model"),
                "role": "big",
                "set_default": set_default,
            });
            if connection {
                body["connection"] = serde_json::json!("local_lm");
            } else {
                body["base_url"] = serde_json::json!("https://openrouter.ai/api/v1");
            }
            let request = Request::builder()
                .method("PUT")
                .uri(format!("/api/v1/provider-config/providers/{id}"))
                .header("Authorization", TEST_AUTH_HEADER)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap();
            let response = app.oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
        }
    };
    upsert_profile("conn_default", true, true).await;
    upsert_profile("conn_other", false, true).await;
    upsert_profile("cloud_keep", false, false).await;

    let delete = Request::builder()
        .method("DELETE")
        .uri("/api/v1/provider-config/connections/local_lm")
        .header("Authorization", TEST_AUTH_HEADER)
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(delete).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

    let profile_ids: Vec<&str> = json["providers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|profile| profile["agent_id"].as_str().unwrap())
        .collect();
    assert!(
        !profile_ids.contains(&"conn_default") && !profile_ids.contains(&"conn_other"),
        "the cascade takes the connection's profiles: {profile_ids:?}"
    );
    assert!(
        profile_ids.contains(&"cloud_keep"),
        "a profile outside the connection survives: {profile_ids:?}"
    );
    assert!(
        json["connections"]
            .as_array()
            .unwrap()
            .iter()
            .all(|connection| connection["id"] != "local_lm"),
        "the connection row itself is gone"
    );
    assert_eq!(
        json["default_agent_id"], "cloud_keep",
        "a default stranded inside the cascade lands on a survivor"
    );
}

#[tokio::test]
async fn test_connection_delete_refuses_when_it_owns_every_profile() {
    // The one case the cascade must not win: emptying the roster leaves the
    // pool with nothing to send to, so the operator must add a provider first.
    let (mut state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let config_path = new_temp_test_config_path("oxagent-connection-delete-last");
    config::Config::default()
        .save_to_path(&config_path)
        .unwrap();
    state.config_path = Arc::new(config_path);
    let app = build_rest_router(state.clone());

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/v1/provider-config/connections/only_one")
                .header("Authorization", TEST_AUTH_HEADER)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "display_name": "Only One",
                        "base_url": "http://127.0.0.1:8000/v1",
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let upsert_profile = |id: &'static str| {
        let app = app.clone();
        async move {
            let request = Request::builder()
                .method("PUT")
                .uri(format!("/api/v1/provider-config/providers/{id}"))
                .header("Authorization", TEST_AUTH_HEADER)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "display_name": id,
                        "connection": "only_one",
                        "model": format!("{id}-model"),
                        "role": "big",
                    })
                    .to_string(),
                ))
                .unwrap();
            let response = app.oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
        }
    };
    // Re-point the harness's baseline profile at the connection too, so the
    // connection owns the entire roster — the only state the cascade refuses.
    upsert_profile("only_model").await;
    upsert_profile("local").await;

    let delete = Request::builder()
        .method("DELETE")
        .uri("/api/v1/provider-config/connections/only_one")
        .header("Authorization", TEST_AUTH_HEADER)
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(delete).await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json["error"]
        .as_str()
        .unwrap_or_default()
        .contains("add another provider first"));

    // Nothing was removed by the refused attempt.
    let response = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/provider-config")
                .header("Authorization", TEST_AUTH_HEADER)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let survivors: Vec<&str> = json["providers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|profile| profile["agent_id"].as_str().unwrap())
        .collect();
    assert!(
        survivors.contains(&"only_model") && survivors.contains(&"local"),
        "the refused delete removed nothing: {survivors:?}"
    );
}

#[tokio::test]
async fn test_provider_delete_repairs_a_stranded_default_and_names_the_replacement() {
    // Delete is the destructive half: the row goes. The one thing it must not
    // do is leave the default pointing at the removed profile, because a name
    // the pool cannot resolve fails every unpinned send.
    let (mut state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let config_path = new_temp_test_config_path("oxagent-provider-delete");
    config::Config::default()
        .save_to_path(&config_path)
        .unwrap();
    state.config_path = Arc::new(config_path);
    let app = build_rest_router(state.clone());

    let upsert = |id: &'static str, set_default: bool| {
        let app = app.clone();
        async move {
            let request = Request::builder()
                .method("PUT")
                .uri(format!("/api/v1/provider-config/providers/{id}"))
                .header("Authorization", TEST_AUTH_HEADER)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "display_name": id,
                        "base_url": "https://openrouter.ai/api/v1",
                        "model": format!("{id}-model"),
                        "role": "big",
                        "set_default": set_default
                    })
                    .to_string(),
                ))
                .unwrap();
            let response = app.oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
        }
    };
    upsert("retired_free", true).await;
    upsert("keeper", false).await;
    assert_eq!(
        state
            .config_snapshot()
            .unwrap()
            .multi_agent
            .default_agent
            .as_deref(),
        Some("retired_free"),
        "the first save claims the default; the second must not hijack it"
    );

    // Deleting a profile that is not the default re-pairs nothing.
    let delete = Request::builder()
        .method("DELETE")
        .uri("/api/v1/provider-config/providers/keeper")
        .header("Authorization", TEST_AUTH_HEADER)
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(delete).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["default_agent_repaired_to"], serde_json::Value::Null);
    assert!(
        !json["providers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["agent_id"] == "keeper"),
        "the row is gone from the payload, unlike an archived profile"
    );

    // Deleting the default moves it to the first remaining live profile by id
    // and says so.
    let delete = Request::builder()
        .method("DELETE")
        .uri("/api/v1/provider-config/providers/retired_free")
        .header("Authorization", TEST_AUTH_HEADER)
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(delete).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["default_agent_repaired_to"], "local");
    assert_eq!(json["default_agent_id"], "local");
    assert_eq!(
        state
            .config_snapshot()
            .unwrap()
            .multi_agent
            .default_agent
            .as_deref(),
        Some("local")
    );
}

#[tokio::test]
async fn test_a_thread_pinned_to_a_deleted_profile_falls_back_to_the_default() {
    // Deleting a profile out from under a thread leaves that thread's session
    // key naming a profile the pool does not have. Resolving it must not brick
    // the thread, and the picker already paints the default (there is no row
    // left to paint), so the send path falls back — while an EXPLICIT request
    // for the gone profile still reports what went missing.
    let (mut state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let config_path = new_temp_test_config_path("oxagent-provider-delete-pin");
    config::Config::default()
        .save_to_path(&config_path)
        .unwrap();
    state.config_path = Arc::new(config_path);
    let app = build_rest_router(state.clone());

    let upsert = Request::builder()
        .method("PUT")
        .uri("/api/v1/provider-config/providers/retired_free")
        .header("Authorization", TEST_AUTH_HEADER)
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({
                "display_name": "Retired Free",
                "base_url": "https://openrouter.ai/api/v1",
                "model": "free-model:free",
                "role": "big",
                "set_default": false
            })
            .to_string(),
        ))
        .unwrap();
    assert_eq!(
        app.clone().oneshot(upsert).await.unwrap().status(),
        StatusCode::OK
    );

    let session_id = "pinned-thread";
    state
        .runtime
        .store()
        .ensure_session(&session_id.to_string())
        .await;
    let pin = Request::builder()
        .method("PATCH")
        .uri(format!("/api/v1/sessions/{session_id}/agent"))
        .header("Authorization", TEST_AUTH_HEADER)
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({ "agent": "retired_free" }).to_string(),
        ))
        .unwrap();
    assert_eq!(
        app.clone().oneshot(pin).await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(
        state
            .selected_agent_for_session(session_id, None)
            .await
            .unwrap()
            .as_deref(),
        Some("retired_free")
    );

    let delete = Request::builder()
        .method("DELETE")
        .uri("/api/v1/provider-config/providers/retired_free")
        .header("Authorization", TEST_AUTH_HEADER)
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        app.clone().oneshot(delete).await.unwrap().status(),
        StatusCode::OK
    );

    assert_eq!(
        state
            .selected_agent_for_session(session_id, None)
            .await
            .unwrap()
            .as_deref(),
        Some("local"),
        "a stale pin falls back to the default instead of failing the send"
    );
    assert!(
        state
            .selected_agent_for_session(session_id, Some("retired_free"))
            .await
            .is_err(),
        "an explicit request for the deleted profile still reports it"
    );
}

#[tokio::test]
async fn test_provider_config_projection_is_metadata_only() {
    // Regression guard for the keychain-prompt-spam fix: the provider-config
    // projection must report secret status purely from persisted metadata —
    // the `secret_configured` flag and a prefix-derived label — and never
    // resolve the secret itself. The desktop polls this endpoint every 60s,
    // so any keychain read here would re-prompt on every tick.
    //
    // We prove it by seeding two providers with *deliberately wrong* flags
    // (configured=true with a bogus keyring ref that holds no entry;
    // configured=false with an env var that IS set) and asserting the
    // projection echoes the persisted flags verbatim. If it resolved live,
    // these assertions would flip.
    std::env::set_var("OXAGENT_PROJECTION_PRESENT", "sk-resolved-but-ignored");
    let _guard = TestEnvGuard("OXAGENT_PROJECTION_PRESENT");

    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let _config_path = new_temp_test_config_path("oxagent-provider-projection");
    // Seed the config directly so we control the persisted flags.
    let mut config = config::Config::default();
    config.multi_agent.agents.insert(
        "flagged_configured".to_string(),
        llm_providers::AgentConfig {
            name: "Flagged Configured".to_string(),
            name_is_custom: true,
            archived: false,
            provider: llm_providers::ProviderConfig {
                stream_output_char_cap: None,
                stream_stall_seconds: None,
                recover_leaked_tool_calls: false,
                reasoning_effort: None,
                thinking_style: None,
                base_url: "https://api.openai.com/v1".to_string(),
                api_key_ref: Some("keyring:oxmark/nonexistent/entry".to_string()),
                model: "gpt-4.1".to_string(),
                temperature: 0.7,
                timeout_seconds: 60,
                max_retries: 3,
                provider_type: Some(llm_providers::ProviderType::Cloud),
                api_mode: llm_providers::ApiMode::ChatCompletions,
                auth_mode: llm_providers::AuthMode::ApiKey,
                experimental_text_tool_protocol: false,
                vision: false,
                fallback_providers: Vec::new(),
                request_options: std::collections::BTreeMap::new(),
                headers: std::collections::BTreeMap::new(),
                secret_configured: true, // persisted flag says configured…
            },
            behavior: llm_providers::AgentBehaviorConfig::default(),
            role: llm_providers::AgentRole::Big,
            connection: None,
        },
    );
    config.multi_agent.agents.insert(
        "flagged_unset".to_string(),
        llm_providers::AgentConfig {
            name: "Flagged Unset".to_string(),
            name_is_custom: true,
            archived: false,
            provider: llm_providers::ProviderConfig {
                stream_output_char_cap: None,
                stream_stall_seconds: None,
                recover_leaked_tool_calls: false,
                reasoning_effort: None,
                thinking_style: None,
                base_url: "https://api.openai.com/v1".to_string(),
                api_key_ref: Some("env:OXAGENT_PROJECTION_PRESENT".to_string()),
                model: "gpt-4.1".to_string(),
                temperature: 0.7,
                timeout_seconds: 60,
                max_retries: 3,
                provider_type: Some(llm_providers::ProviderType::Cloud),
                api_mode: llm_providers::ApiMode::ChatCompletions,
                auth_mode: llm_providers::AuthMode::ApiKey,
                experimental_text_tool_protocol: false,
                vision: false,
                fallback_providers: Vec::new(),
                request_options: std::collections::BTreeMap::new(),
                headers: std::collections::BTreeMap::new(),
                secret_configured: false, // …even though this env var IS set
            },
            behavior: llm_providers::AgentBehaviorConfig::default(),
            role: llm_providers::AgentRole::Big,
            connection: None,
        },
    );
    // Provider profiles are SQLite-authoritative now. Persist the two rows
    // before reloading the runtime; mutating only the TOML-shaped snapshot
    // would be intentionally discarded by the hydrator.
    for (ordinal, (id, agent)) in config.multi_agent.agents.iter().enumerate() {
        if id == "flagged_configured" || id == "flagged_unset" {
            runtime::save_profile(id, agent, ordinal as i64, state.runtime.store())
                .await
                .unwrap();
        }
    }
    state.apply_config(config).await.unwrap();

    let app = build_rest_router(state);
    let request = Request::builder()
        .method("GET")
        .uri("/api/v1/provider-config")
        .header("Authorization", TEST_AUTH_HEADER)
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let providers = json["providers"].as_array().unwrap();

    let flagged_configured = providers
        .iter()
        .find(|p| p["agent_id"] == "flagged_configured")
        .unwrap();
    // Echoes the persisted flag, not a live keychain probe (the keyring
    // entry doesn't exist, so a live resolve would report false).
    assert_eq!(flagged_configured["api_key_configured"], true);
    assert_eq!(flagged_configured["api_key_hint"], "keyring");

    let flagged_unset = providers
        .iter()
        .find(|p| p["agent_id"] == "flagged_unset")
        .unwrap();
    // Echoes the persisted flag, not a live env resolve (the var IS set, so
    // a live resolve would report true).
    assert_eq!(flagged_unset["api_key_configured"], false);
    assert_eq!(flagged_unset["api_key_hint"], "env");
}

#[tokio::test]
async fn test_get_session_briefing_endpoint_returns_compiled_view() {
    let (state, _provider, _workspace) = make_test_state_with_responses(vec![ChatResponse {
        content: "unused".to_string(),
        reasoning_content: None,
        tool_calls: None,
        finish_reason: Some("stop".to_string()),
        usage: TokenUsage::default(),
    }])
    .await;
    {
        let memory = state.runtime.store();
        memory
            .update_work_state(&"session-briefing".to_string(), |work| {
                work.goal = Some("Ship a standout autonomous mode".to_string());
                work.guidance.push(SessionGuidance::new(
                    "Context compiler",
                    "Prefer the compiled mission brief over raw long-form context.",
                    vec!["product".to_string(), "agent".to_string()],
                ));
                work.checklist.push(ChecklistItem::pending(
                    "Polish the briefing output",
                    Some("Keep it compact and useful"),
                ));
            })
            .await
            .unwrap();
    }

    let app = build_rest_router(state);
    let request = Request::builder()
        .method("GET")
        .uri("/api/v1/sessions/session-briefing/briefing")
        .header("Authorization", TEST_AUTH_HEADER)
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(json["session_id"], "session-briefing");
    assert!(json["briefing"]["rendered"]
        .as_str()
        .unwrap_or_default()
        .contains("Mission Brief"));
    assert!(json["briefing"]["token_estimate"].as_u64().unwrap_or(0) > 0);
}

/// A session that never ran must preview its AGENTS.md pickup
/// instead of answering "has no briefing yet" — the pre-run briefing embeds
/// the workspace-context preview, and every payload carries the structured
/// preview alongside the briefing.
#[tokio::test]
async fn test_get_session_briefing_previews_workspace_pickup_before_first_run() {
    let (state, _provider, _workspace) = make_test_state_with_responses(vec![ChatResponse {
        content: "unused".to_string(),
        reasoning_content: None,
        tool_calls: None,
        finish_reason: Some("stop".to_string()),
        usage: TokenUsage::default(),
    }])
    .await;

    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("AGENTS.md"), "# repo conventions\n").unwrap();
    state
        .runtime
        .sessions()
        .create_with_metadata(
            "session-prerun-briefing".to_string(),
            runtime::memory::SessionMetadata::new(),
        )
        .await
        .unwrap();
    state
        .runtime
        .sessions()
        .update_metadata(&"session-prerun-briefing".to_string(), |meta| {
            shared::types::apply_project_root(meta, Some(&workspace.path().to_string_lossy()));
        })
        .await
        .unwrap();

    let app = build_rest_router(state);
    let request = Request::builder()
        .method("GET")
        .uri("/api/v1/sessions/session-prerun-briefing/briefing")
        .header("Authorization", TEST_AUTH_HEADER)
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

    assert!(json.get("error").is_none(), "{json}");
    assert_eq!(json["briefing"]["headline"], "No work yet");
    assert!(
        json["briefing"]["rendered"]
            .as_str()
            .unwrap_or_default()
            .contains("Instructions from AGENTS.md:"),
        "{}",
        json["briefing"]["rendered"]
    );
    // The user instruction tier (`~/.agents/AGENTS.md`) prepends when the
    // host has one — assert the workspace file is present, tolerating the
    // machine-dependent head, so the test stays portable.
    let instructions = json["workspace_context"]["instructions"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        instructions
            .iter()
            .any(|value| value.as_str() == Some("AGENTS.md")),
        "instructions: {instructions:?}"
    );
    assert_eq!(
        json["workspace_context"]["root"].as_str(),
        Some(workspace.path().to_str().unwrap())
    );
}

///, negative arms: a session with no workspace attached previews
/// as "attach one", and a never-heard-of id still 404s rather than rendering
/// a pre-run brief.
#[tokio::test]
async fn test_get_session_briefing_without_a_workspace_or_for_a_missing_session() {
    let (state, _provider, _workspace) = make_test_state_with_responses(vec![ChatResponse {
        content: "unused".to_string(),
        reasoning_content: None,
        tool_calls: None,
        finish_reason: Some("stop".to_string()),
        usage: TokenUsage::default(),
    }])
    .await;
    state
        .runtime
        .sessions()
        .create_with_metadata(
            "session-no-workspace".to_string(),
            runtime::memory::SessionMetadata::new(),
        )
        .await
        .unwrap();

    let app = build_rest_router(state.clone());
    let request = Request::builder()
        .method("GET")
        .uri("/api/v1/sessions/session-no-workspace/briefing")
        .header("Authorization", TEST_AUTH_HEADER)
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json.get("error").is_none(), "{json}");
    assert!(
        json["briefing"]["rendered"]
            .as_str()
            .unwrap_or_default()
            .contains("No workspace is attached"),
        "{}",
        json["briefing"]["rendered"]
    );
    assert!(json["workspace_context"].is_null());

    let app = build_rest_router(state);
    let request = Request::builder()
        .method("GET")
        .uri("/api/v1/sessions/session-never-existed/briefing")
        .header("Authorization", TEST_AUTH_HEADER)
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(
        json["error"]
            .as_str()
            .unwrap_or_default()
            .contains("not found"),
        "{json}"
    );
}

#[tokio::test]
async fn test_get_session_context_endpoint_returns_prompt_breakdown() {
    let (state, _provider, _workspace) = make_test_state_with_responses(vec![ChatResponse {
        content: "unused".to_string(),
        reasoning_content: None,
        tool_calls: None,
        finish_reason: Some("stop".to_string()),
        usage: TokenUsage::default(),
    }])
    .await;

    {
        let memory = state.runtime.store();
        memory
            .update_work_state(&"session-context".to_string(), |work| {
                work.goal = Some("Recover from the deploy regression".to_string());
                work.guidance.push(SessionGuidance::new(
                    "Deploy triage",
                    "Check the latest rollout logs first.",
                    vec!["ops".to_string()],
                ));
                work.checklist.push(ChecklistItem::pending(
                    "Inspect deploy logs",
                    Some("Capture the first timeout"),
                ));
            })
            .await
            .unwrap();
    }

    let app = build_rest_router(state);
    let request = Request::builder()
        .method("GET")
        .uri(
            "/api/v1/sessions/session-context/context?message=Investigate%20the%20deploy%20timeout",
        )
        .header("Authorization", TEST_AUTH_HEADER)
        .body(Body::empty())
        .unwrap();

    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["session_id"], "session-context");
    assert!(json["context"]["recent_history"]["estimated_tokens"].is_u64());
    assert!(json["context"]["session_brief"]["estimated_tokens"].is_u64());
}

// REST/session regression coverage follows the transport split.
#[tokio::test]
async fn test_context_endpoint_includes_reasoning_category() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    state
        .runtime
        .store()
        .create_session(
            "context-marker-test".to_string(),
            runtime::memory::SessionMetadata::new(),
        )
        .await
        .unwrap();
    let app = build_rest_router(state);
    let response = send_request(
        app,
        auth_request("GET", "/api/v1/sessions/context-marker-test/context"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json["context"]["reasoning"]["estimated_tokens"].is_u64());
}

#[tokio::test]
async fn test_refresh_session_work_generates_checklist() {
    let (state, _provider, _workspace) =
        make_test_state_with_responses(vec![ChatResponse {
        content: serde_json::json!({
            "checklist": [
                {"title": "Inspect the new bug report", "details": "Summarize the failure mode"},
                {"title": "Draft a fix plan", "details": "List the code changes"}
            ]
        })
        .to_string(),
        reasoning_content: None,
        tool_calls: None,
        finish_reason: Some("stop".to_string()),
        usage: TokenUsage {
            prompt_tokens: 20,
            completion_tokens: 12,
            total_tokens: 32, ..Default::default() },
    }])
        .await;

    {
        let memory = state.runtime.store().as_ref();
        memory
            .update_work_state(&"session-plan".to_string(), |work| {
                work.goal = Some("Fix the production bug".to_string());
                work.inbox.push(InboxItem::pending(
                    "The error started after yesterday's deploy",
                    Some("user"),
                ));
            })
            .await
            .unwrap();
    }

    let work = state
        .runtime
        .refresh_work("session-plan", Some(true))
        .await
        .unwrap();
    assert_eq!(work.goal.as_deref(), Some("Fix the production bug"));
    assert_eq!(work.checklist.len(), 2);
    assert!(work
        .inbox
        .iter()
        .all(|item| item.status == InboxStatus::Processed));
    assert!(work.worker.run_requested);
    assert_eq!(work.worker.status, WorkerStatus::Idle);
}

#[tokio::test]
async fn test_refresh_session_work_includes_compiled_mission_brief() {
    let (state, provider, _workspace) = make_test_state_with_responses(vec![ChatResponse {
        content: serde_json::json!({
            "checklist": [
                {"title": "Check the rollout health", "details": "Inspect the latest deploy and error logs"}
            ]
        })
        .to_string(),
        reasoning_content: None,
        tool_calls: None,
        finish_reason: Some("stop".to_string()),
        usage: TokenUsage {
            prompt_tokens: 22,
            completion_tokens: 10,
            total_tokens: 32, ..Default::default() },
    }])
    .await;

    {
        let memory = state.runtime.store().as_ref();
        memory
            .update_work_state(&"session-guidance-memory".to_string(), |work| {
                work.goal = Some("Recover from the deploy regression".to_string());
                work.guidance.push(SessionGuidance::new(
                    "Deploy triage",
                    "Inspect the latest deployment before touching code.",
                    vec!["deploy".to_string(), "ops".to_string()],
                ));
            })
            .await
            .unwrap();
    }

    let _ = state
        .runtime
        .refresh_work("session-guidance-memory", Some(true))
        .await
        .unwrap();

    let captured = provider.captured_messages.lock().await;
    let planning_messages = captured.last().unwrap();
    let planning_prompt = planning_messages.last().unwrap().content.text_content();
    let _system_texts = planning_messages
        .iter()
        .filter(|message| message.role == "system")
        .map(|message| message.content.text_content())
        .collect::<Vec<_>>();
    assert!(planning_prompt.contains("Compiled mission brief"));
    assert!(planning_prompt.contains("Mission Brief"));
    assert!(planning_prompt.contains("Deploy triage"));
    // System prompt is included if set; this test focuses on mission brief content
}

#[tokio::test]
async fn test_execute_checklist_item_marks_done() {
    let (state, _provider, _workspace) = make_test_state_with_responses(vec![ChatResponse {
        content: "Reviewed the logs and isolated the regression.\nSTATUS: done".to_string(),
        reasoning_content: None,
        tool_calls: None,
        finish_reason: Some("stop".to_string()),
        usage: TokenUsage {
            prompt_tokens: 18,
            completion_tokens: 10,
            total_tokens: 28,
            ..Default::default()
        },
    }])
    .await;

    let session_id = "session-exec".to_string();
    let item = ChecklistItem::pending("Inspect logs", Some("Look for the first failing request"));
    let item_id = item.id.clone();

    {
        let memory = state.runtime.store().as_ref();
        memory
            .update_work_state(&session_id, |work| {
                work.goal = Some("Fix the outage".to_string());
                work.worker.run_requested = true;
                work.checklist.push(item.clone());
            })
            .await
            .unwrap();
    }

    {
        let memory = state.runtime.store().as_ref();
        let mut work = memory.get_work_state(&session_id).await.unwrap();
        work.worker.status = WorkerStatus::Running;
        work.worker.current_item_id = Some(item_id.clone());
        work.checklist[0].status = runtime::memory::ChecklistStatus::InProgress;
        memory.set_work_state(&session_id, work).await.unwrap();
    }

    state.runtime.execute_work_item(&session_id, &item_id).await;

    let memory = state.runtime.store().as_ref();
    let work = memory.get_work_state(&session_id).await.unwrap();
    let updated = work
        .checklist
        .iter()
        .find(|entry| entry.id == item_id)
        .unwrap();

    assert_eq!(updated.status, runtime::memory::ChecklistStatus::Done);
    assert!(updated
        .outcome
        .as_deref()
        .unwrap_or_default()
        .contains("Reviewed the logs"));
    assert_eq!(work.worker.status, WorkerStatus::Idle);
    assert!(!work.worker.run_requested);
}

#[tokio::test]
async fn test_blocked_worker_stays_blocked_until_requeued() {
    let (state, provider, _workspace) = make_test_state_with_responses(vec![ChatResponse {
        content: "Could not continue because the deploy token is missing.\nSTATUS: blocked - missing deploy token".to_string(),
        reasoning_content: None,
        tool_calls: None,
        finish_reason: Some("stop".to_string()),
        usage: TokenUsage {
            prompt_tokens: 18,
            completion_tokens: 11,
            total_tokens: 29, ..Default::default() },
    }])
    .await;

    let session_id = "session-blocked".to_string();
    let item = ChecklistItem::pending("Ship the hotfix", Some("Deploy the latest patch"));
    let item_id = item.id.clone();

    {
        let memory = state.runtime.store().as_ref();
        memory
            .update_work_state(&session_id, |work| {
                work.goal = Some("Restore production".to_string());
                work.worker.auto_run = true;
                work.worker.run_requested = true;
                work.checklist.push(item.clone());
            })
            .await
            .unwrap();
        let mut work = memory.get_work_state(&session_id).await.unwrap();
        work.worker.status = WorkerStatus::Running;
        work.worker.current_item_id = Some(item_id.clone());
        work.checklist[0].status = runtime::memory::ChecklistStatus::InProgress;
        memory.set_work_state(&session_id, work).await.unwrap();
    }

    state.runtime.execute_work_item(&session_id, &item_id).await;
    state.runtime.work_tick().await.unwrap();

    let memory = state.runtime.store().as_ref();
    let work = memory.get_work_state(&session_id).await.unwrap();
    assert_eq!(work.worker.status, WorkerStatus::Blocked);
    assert!(!work.worker.run_requested);
    assert!(work
        .inbox
        .iter()
        .any(|entry| entry.message.contains("missing deploy token")));
    let captured = provider.captured_messages.lock().await;
    assert_eq!(captured.len(), 1);
}

#[tokio::test]
async fn test_worker_tick_enqueues_due_schedule_as_task() {
    let (state, _provider, _workspace) = make_test_state_with_responses(vec![ChatResponse {
        content: "Reviewed the scheduled work and captured the next step.\nSTATUS: done"
            .to_string(),
        reasoning_content: None,
        tool_calls: None,
        finish_reason: Some("stop".to_string()),
        usage: TokenUsage {
            prompt_tokens: 16,
            completion_tokens: 9,
            total_tokens: 25,
            ..Default::default()
        },
    }])
    .await;

    let session_id = "session-schedule".to_string();
    let guidance = SessionGuidance::new(
        "Inbox sweep",
        "Review the queue and summarize the next concrete action.",
        vec!["ops".to_string()],
    );
    let mut schedule = ScheduledTask::new(
        "Morning inbox review",
        "Review the support inbox and capture the first action.",
        "*/15 * * * *",
        vec![guidance.id.clone()],
        Some(Utc::now() - chrono::Duration::minutes(1)),
    );
    schedule.last_run_at = Some(Utc::now() - chrono::Duration::minutes(16));

    {
        let memory = state.runtime.store().as_ref();
        memory
            .update_work_state(&session_id, |work| {
                work.guidance.push(guidance.clone());
                work.scheduled_tasks.push(schedule.clone());
            })
            .await
            .unwrap();
    }

    state.runtime.work_tick().await.unwrap();

    // The tick spawns the worker run asynchronously; poll for completion
    // instead of sleeping a fixed 50ms — a fixed sleep is a load-dependent
    // race, and this test flaked twice in the audit pipeline while a live
    // benchmark drain contended for SQLite.
    let memory = state.runtime.store().as_ref();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let (item, work) = loop {
        let work = memory.get_work_state(&session_id).await.unwrap();
        if let Some(item) = work
            .checklist
            .iter()
            .find(|entry| entry.title == "Morning inbox review")
        {
            let item = item.clone();
            let done = item.status == runtime::memory::ChecklistStatus::Done
                && item.guidance_ids == vec![guidance.id.clone()]
                && work.scheduled_tasks[0].last_run_at.is_some()
                && work.scheduled_tasks[0].next_run_at.is_some();
            if done {
                break (item, work);
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "scheduled work did not complete within 5s"
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    };
    assert_eq!(item.status, runtime::memory::ChecklistStatus::Done);
    assert_eq!(item.guidance_ids, vec![guidance.id]);
    assert!(work.scheduled_tasks[0].last_run_at.is_some());
    assert!(work.scheduled_tasks[0].next_run_at.is_some());
}

#[tokio::test]
async fn test_worker_tick_enqueues_due_schedule_as_inbox_and_replans() {
    let (state, _provider, _workspace) = make_test_state_with_responses(vec![ChatResponse {
        content: serde_json::json!({
            "checklist": [
                {"title": "Review the support inbox", "details": "Summarize the top issue"}
            ]
        })
        .to_string(),
        reasoning_content: None,
        tool_calls: None,
        finish_reason: Some("stop".to_string()),
        usage: TokenUsage {
            prompt_tokens: 18,
            completion_tokens: 12,
            total_tokens: 30,
            ..Default::default()
        },
    }])
    .await;

    let session_id = "session-schedule-inbox".to_string();
    let mut schedule = ScheduledTask::new(
        "Support inbox cadence",
        "Review the support inbox and queue the first concrete follow-up.",
        "*/15 * * * *",
        Vec::new(),
        Some(Utc::now() - chrono::Duration::minutes(1)),
    );
    schedule.delivery = ScheduledTaskDelivery::Inbox;
    schedule.last_run_at = Some(Utc::now() - chrono::Duration::minutes(16));

    {
        let memory = state.runtime.store().as_ref();
        memory
            .update_work_state(&session_id, |work| {
                work.goal = Some("Keep support operations current".to_string());
                work.worker.auto_run = true;
                work.scheduled_tasks.push(schedule.clone());
            })
            .await
            .unwrap();
    }

    state.runtime.work_tick().await.unwrap();

    // Same poll-not-sleep contract as the sibling schedule test above: the
    // tick's spawned work is asynchronous and a fixed sleep races under load.
    let memory = state.runtime.store().as_ref();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let work = loop {
        let work = memory.get_work_state(&session_id).await.unwrap();
        let settled = work
            .checklist
            .iter()
            .any(|entry| entry.title == "Review the support inbox")
            && work
                .inbox
                .iter()
                .all(|entry| entry.status == InboxStatus::Processed)
            && work.scheduled_tasks[0].last_run_at.is_some()
            && work.scheduled_tasks[0].next_run_at.is_some();
        if settled {
            break work;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "scheduled work did not complete within 5s"
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    };
    assert!(work
        .checklist
        .iter()
        .any(|entry| entry.title == "Review the support inbox"));
    assert!(work
        .inbox
        .iter()
        .all(|entry| entry.status == InboxStatus::Processed));
    assert!(work.scheduled_tasks[0].last_run_at.is_some());
    assert!(work.scheduled_tasks[0].next_run_at.is_some());
}

// Helper: seed a finished run with a couple of task runs into the given
// memory and return its run_id. Used by the analytics/rename HTTP tests.
async fn seed_finished_run(
    memory: &Arc<runtime::memory::Store>,
    run_id: &str,
    model: &str,
    score: f64,
    failure_category: Option<&str>,
) {
    let now = Utc::now();
    // Use the canonical benchmark definition so its task rows exist and the
    // benchmark_task_runs FK targets are satisfied. Definitions are
    // immutable once any run exists, so only seed it on the first call.
    let benchmark = ::runtime::benchmarks::default_benchmark();
    let task_ids: Vec<String> = benchmark.tasks.iter().map(|t| t.task_id.clone()).collect();
    let task_a = task_ids[0].clone();
    let task_b = task_ids.get(1).cloned().unwrap_or_else(|| task_a.clone());
    let needs_benchmark = memory.get_benchmark("oxmark-14").await.unwrap().is_none();
    if needs_benchmark {
        memory.upsert_benchmark(benchmark).await.unwrap();
    }
    let passed = if score >= 1.0 { 2 } else { 1 };
    memory
        .upsert_benchmark_run(runtime::memory::BenchmarkRun {
            run_id: run_id.to_string(),
            benchmark_id: "oxmark-14".to_string(),
            status: "complete".to_string(),
            target_agents: vec!["auto".to_string()],
            started_at: now,
            finished_at: Some(now),
            score,
            passed,
            failed: 2 - passed,
            metadata: serde_json::json!({}),
            created_at: now,
            updated_at: now,
            label: None,
            definition_version: None,
            task_runs: vec![
                runtime::memory::BenchmarkTaskRun {
                    cached_input_tokens: 0,
                    cache_write_tokens: 0,
                    cache_miss_tokens: 0,
                    cache_breakdown_calls: 0,

                    pricing_revision: None,
                    estimated_cost_usd: None,

                    task_run_id: format!("{run_id}:task-a"),
                    run_id: run_id.to_string(),
                    task_id: task_a,
                    target_agent: "auto".to_string(),
                    requested_agent: None,
                    selected_agent: None,
                    model: Some(model.to_string()),
                    provider_type: Some("local".to_string()),
                    receipt_id: None,
                    status: "passed".to_string(),
                    score: 1.0,
                    passed: true,
                    duration_ms: Some(500),
                    tool_call_count: 0,
                    disallowed_tool_attempt_count: 0,
                    verification_count: 1,
                    verification_failed_count: 0,
                    changed_file_count: 0,
                    failure_reason: None,
                    failure_category: None,
                    prompt_tokens: 100,
                    completion_tokens: 50,
                    total_tokens: 150,
                    scoring_details: serde_json::json!({}),
                    review_state: None,
                    review_note: None,
                    reviewed_at: None,
                    created_at: now,
                    updated_at: now,
                },
                runtime::memory::BenchmarkTaskRun {
                    cached_input_tokens: 0,
                    cache_write_tokens: 0,
                    cache_miss_tokens: 0,
                    cache_breakdown_calls: 0,

                    pricing_revision: None,
                    estimated_cost_usd: None,

                    task_run_id: format!("{run_id}:task-b"),
                    run_id: run_id.to_string(),
                    task_id: task_b,
                    target_agent: "auto".to_string(),
                    requested_agent: None,
                    selected_agent: None,
                    model: Some(model.to_string()),
                    provider_type: Some("local".to_string()),
                    receipt_id: None,
                    status: if failure_category.is_some() {
                        "failed".to_string()
                    } else {
                        "passed".to_string()
                    },
                    score: if failure_category.is_some() { 0.0 } else { 1.0 },
                    passed: failure_category.is_none(),
                    duration_ms: Some(800),
                    tool_call_count: 0,
                    disallowed_tool_attempt_count: 0,
                    verification_count: 1,
                    verification_failed_count: if failure_category.is_some() { 1 } else { 0 },
                    changed_file_count: 0,
                    failure_reason: failure_category.map(|c| format!("failed via {c}")),
                    failure_category: failure_category.map(|c| c.to_string()),
                    prompt_tokens: 80,
                    completion_tokens: 40,
                    total_tokens: 120,
                    scoring_details: serde_json::json!({}),
                    review_state: None,
                    review_note: None,
                    reviewed_at: None,
                    created_at: now,
                    updated_at: now,
                },
            ],
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn test_patch_benchmark_run_sets_and_clears_label() {
    let (state, _provider, _workspace) =
        make_persistent_test_state_with_responses(Vec::new()).await;
    seed_finished_run(state.runtime.store(), "run-rename-1", "qwen", 1.0, None).await;
    let app = build_rest_router(state.clone());

    // Set a label.
    let response = send_request(
        app.clone(),
        json_request(
            "PATCH",
            "/api/v1/benchmark-runs/run-rename-1",
            Body::from(r#"{"label":"release candidate"}"#),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["run"]["label"], "release candidate");
    // Persisted.
    assert_eq!(
        state
            .runtime
            .store()
            .get_benchmark_run("run-rename-1")
            .await
            .unwrap()
            .unwrap()
            .label
            .as_deref(),
        Some("release candidate")
    );

    // Clear the label with an empty string.
    let response = send_request(
        app.clone(),
        json_request(
            "PATCH",
            "/api/v1/benchmark-runs/run-rename-1",
            Body::from(r#"{"label":""}"#),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        state
            .runtime
            .store()
            .get_benchmark_run("run-rename-1")
            .await
            .unwrap()
            .unwrap()
            .label,
        None
    );

    // Unknown run → 404.
    let response = send_request(
        app,
        json_request(
            "PATCH",
            "/api/v1/benchmark-runs/does-not-exist",
            Body::from(r#"{"label":"x"}"#),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_benchmark_runs_list_carries_the_suite_name() {
    // The analytics explorer's Benchmark column names the SUITE, not the raw
    // id: the list response injects each run's `benchmark_name` from the
    // definitions the benchmark service holds (a definition since deleted
    // carries no name, and the client falls back to the id).
    let (state, _provider, _workspace) =
        make_persistent_test_state_with_responses(Vec::new()).await;
    seed_finished_run(state.runtime.store(), "run-named-1", "qwen", 1.0, None).await;
    let app = build_rest_router(state.clone());

    let response = send_request(
        app,
        json_request(
            "GET",
            "/api/v1/benchmark-runs?benchmark_id=oxmark-14",
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let rows = json["runs"].as_array().expect("runs array");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["run_id"], "run-named-1");
    assert_eq!(rows[0]["benchmark_id"], "oxmark-14");
    assert_eq!(rows[0]["benchmark_name"], "OxMark 14");
}

#[tokio::test]
async fn test_benchmark_runs_purge_route_scopes_dry_run_and_cascade() {
    // The REST reach of the CLI purge: exactly one scope (age or keep),
    // dry_run lists without deleting, and the real purge rides the same
    // audited per-run cascade as DELETE /benchmark-runs/:run_id.
    let (state, _provider, _workspace) =
        make_persistent_test_state_with_responses(Vec::new()).await;
    // Distinct started_at per seed call (each takes its own `now`), so
    // the UNIQUE(benchmark_id, started_at, target_agents_json) constraint
    // holds; the keep window's recency tiebreak falls to run_id DESC.
    seed_finished_run(state.runtime.store(), "run-p1", "qwen", 1.0, None).await;
    seed_finished_run(state.runtime.store(), "run-p2", "qwen", 1.0, None).await;
    seed_finished_run(state.runtime.store(), "run-p3", "qwen", 1.0, None).await;
    let app = build_rest_router(state.clone());

    // Dry run: keep=2 → only the oldest (recency tiebreak: run_id DESC)
    // falls beyond the window; nothing is deleted.
    let response = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/benchmark-runs/purge",
            Body::from(r#"{"keep": 2, "dry_run": true}"#),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["count"], 1);
    assert_eq!(json["would_purge"][0], "run-p1");
    // The candidate pairs with its benchmark — the grouping signal for
    // clients reviewing the destructive action. Additive alongside the
    // flat would_purge shape.
    assert_eq!(json["candidates"][0]["run_id"], "run-p1");
    assert!(json["candidates"][0]["benchmark_id"]
        .as_str()
        .is_some_and(|id| !id.is_empty()));
    assert!(
        state
            .runtime
            .store()
            .get_benchmark_run("run-p1")
            .await
            .unwrap()
            .is_some(),
        "dry run deletes nothing"
    );

    // Scope validation: neither scope, and both scopes, are 400s.
    for body in [r#"{}"#, r#"{"keep": 2, "older_than_days": 30}"#] {
        let response = send_request(
            app.clone(),
            json_request("POST", "/api/v1/benchmark-runs/purge", Body::from(body)),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "body: {body}");
    }

    // Real purge (keep=2): the oldest run is deleted through the audited
    // cascade; the kept runs remain.
    let response = send_request(
        app,
        json_request(
            "POST",
            "/api/v1/benchmark-runs/purge",
            Body::from(r#"{"keep": 2}"#),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["count"], 1);
    assert_eq!(json["purged"][0], "run-p1");
    // The real-purge response carries the same pairing — a client
    // rendering the outcome can label what went, not just count it.
    assert_eq!(json["candidates"][0]["run_id"], "run-p1");
    assert!(state
        .runtime
        .store()
        .get_benchmark_run("run-p1")
        .await
        .unwrap()
        .is_none());
    assert!(state
        .runtime
        .store()
        .get_benchmark_run("run-p2")
        .await
        .unwrap()
        .is_some());
    assert!(state
        .runtime
        .store()
        .get_benchmark_run("run-p3")
        .await
        .unwrap()
        .is_some());
}

/// Unknown fields in the run-create body must fail loudly, not silently
/// fall back to the default agent: a stale/misspelled field (e.g. the
/// pre-`agents` name `targets`) would otherwise queue a run against
/// "auto" and corrupt the measurement with no error.
#[tokio::test]
async fn test_benchmark_run_create_rejects_unknown_fields() {
    let (state, _provider, _workspace) =
        make_persistent_test_state_with_responses(Vec::new()).await;
    state
        .runtime
        .store()
        .upsert_benchmark(::runtime::benchmarks::default_benchmark())
        .await
        .unwrap();
    let app = build_rest_router(state.clone());

    let response = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/benchmarks/oxmark-14/runs",
            Body::from(r#"{"targets":["ds_v4_pro"],"samples":1}"#),
        ),
    )
    .await;
    // 422 (axum's JSON-extraction rejection) — the point is the loud
    // failure, not the exact status.
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // The correct field name still works.
    let response = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/benchmarks/oxmark-14/runs",
            Body::from(r#"{"agents":["default"],"samples":1}"#),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_benchmark_analytics_aggregates_seeded_runs() {
    let (state, _provider, _workspace) =
        make_persistent_test_state_with_responses(Vec::new()).await;
    seed_finished_run(state.runtime.store(), "run-ana-1", "qwen", 1.0, None).await;
    seed_finished_run(
        state.runtime.store(),
        "run-ana-2",
        "qwen",
        0.5,
        Some("mismatch"),
    )
    .await;
    let app = build_rest_router(state.clone());

    let response = send_request(app, auth_request("GET", "/api/v1/benchmark-analytics")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

    // Two terminal runs feed the trend, oldest-first.
    let trend = json["trend"].as_array().unwrap();
    assert_eq!(trend.len(), 2);
    assert_eq!(trend[0]["run_id"], "run-ana-1");
    assert_eq!(trend[1]["run_id"], "run-ana-2");

    // Leaderboard rolls up both models under `qwen` (4 task runs total).
    let leaderboard = json["leaderboard"].as_array().unwrap();
    assert_eq!(leaderboard.len(), 1);
    assert_eq!(leaderboard[0]["model"], "qwen");
    assert_eq!(leaderboard[0]["run_count"], 2);
    assert_eq!(leaderboard[0]["task_count"], 4);

    // Failure breakdown: one mismatch across the seeded runs.
    let failures = json["failures"].as_array().unwrap();
    let mismatch = failures
        .iter()
        .find(|f| f["category"] == "mismatch")
        .expect("a mismatch failure slice");
    assert_eq!(mismatch["count"], 1);

    // Token bars: one per terminal run, largest first.
    let tokens = json["tokens"].as_array().unwrap();
    assert_eq!(tokens.len(), 2);
    assert!(
        tokens[0]["total_tokens"].as_u64().unwrap() >= tokens[1]["total_tokens"].as_u64().unwrap()
    );
}

/// `GET /api/v1/usage-stats` rolls the seeded terminal runs into the
/// operator-spend shape: interactive and benchmark surfaces separate, cache
/// rate coverage-gated, day series merged from both.
#[tokio::test]
async fn test_usage_stats_rolls_up_seeded_runs() {
    let (state, _provider, _workspace) =
        make_persistent_test_state_with_responses(Vec::new()).await;
    let store = state.runtime.store();

    // One terminal interactive run with cache accounting.
    store
        .create_session("usage-s".to_string(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    store
        .record_agent_run(runtime::memory::AgentRunRecord {
            final_message_id: None,
            harness_snapshot_id: None,
            thinking_style: None,
            reasoning_effort: None,
            run_id: "usage-run-1".to_string(),
            session_id: "usage-s".to_string(),
            channel: "chat".to_string(),
            user_id: None,
            model: "model-a".to_string(),
            thread_id: "usage-s".to_string(),
            route_mode: None,
            requested_agent: None,
            selected_agent: None,
            status: "completed".to_string(),
            started_at: "2026-08-01T10:00:00Z".parse().unwrap(),
            finished_at: Some("2026-08-01T10:01:00Z".parse().unwrap()),
            final_response: Some("done".to_string()),
            final_reasoning: None,
            error: None,
            total_tool_calls: 0,
            steps: Vec::new(),
            events: Vec::new(),
            command_approvals: Vec::new(),
            prompt_tokens: 1000,
            completion_tokens: 200,
            total_tokens: 1200,
            reported_reasoning_tokens: 0,
            reasoning_tokens_complete: true,
            estimated_reasoning_tokens: 0,
            usage_source: "provider_reported".to_string(),
            provider_attempts: None,
            provider_retry_count: None,
            provider_attempts_complete: true,
            cached_input_tokens: 800,
            cache_write_tokens: 0,
            cache_miss_tokens: 200,
            cache_breakdown_calls: 1,

            prompt_section_sizes: Vec::new(),
            tool_surface_bytes: None,
        })
        .await
        .unwrap();

    // A benchmark bookkeeping run (channel 'benchmark') whose tokens belong
    // to the benchmark surface, never the interactive bill.
    store
        .create_session(
            "usage-hidden".to_string(),
            shared::types::SessionMetadata::new(),
        )
        .await
        .unwrap();
    store
        .record_agent_run(runtime::memory::AgentRunRecord {
            final_message_id: None,
            harness_snapshot_id: None,
            thinking_style: None,
            reasoning_effort: None,
            run_id: "usage-run-hidden".to_string(),
            session_id: "usage-hidden".to_string(),
            channel: "benchmark".to_string(),
            user_id: None,
            model: "model-a".to_string(),
            thread_id: "usage-hidden".to_string(),
            route_mode: None,
            requested_agent: None,
            selected_agent: None,
            status: "completed".to_string(),
            started_at: "2026-08-01T11:00:00Z".parse().unwrap(),
            finished_at: Some("2026-08-01T11:01:00Z".parse().unwrap()),
            final_response: None,
            final_reasoning: None,
            error: None,
            total_tool_calls: 0,
            steps: Vec::new(),
            events: Vec::new(),
            command_approvals: Vec::new(),
            prompt_tokens: 55_000,
            completion_tokens: 0,
            total_tokens: 55_000,
            reported_reasoning_tokens: 0,
            reasoning_tokens_complete: true,
            estimated_reasoning_tokens: 0,
            usage_source: "provider_reported".to_string(),
            provider_attempts: None,
            provider_retry_count: None,
            provider_attempts_complete: true,
            cached_input_tokens: 0,
            cache_write_tokens: 0,
            cache_miss_tokens: 0,
            cache_breakdown_calls: 0,

            prompt_section_sizes: Vec::new(),
            tool_surface_bytes: None,
        })
        .await
        .unwrap();

    // A terminal benchmark run with one model-tagged cell.
    seed_finished_run(store, "usage-brun", "model-b", 1.0, None).await;

    let app = build_rest_router(state.clone());
    let response = send_request(app, auth_request("GET", "/api/v1/usage-stats")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

    // Interactive: the bookkeeping channel's 55k tokens stay out.
    assert_eq!(json["interactive"]["run_count"], 1);
    assert_eq!(json["interactive"]["total_tokens"], 1200);
    assert_eq!(json["interactive"]["cached_tokens"], 800);
    assert_eq!(json["interactive"]["cache_hit_rate_bps"], 8000);
    assert_eq!(json["interactive"]["runs_by_status"]["completed"], 1);

    // Endpoint-resolved spend rides the same population: the provider rows
    // sum to the interactive total (the seeded run's profile may or may not
    // exist in the test store, so the label is not pinned), and the peaks
    // are a window list keyed by the three horizon lengths.
    let providers = json["providers"].as_array().expect("providers array");
    let provider_total: u64 = providers
        .iter()
        .map(|row| row["total_tokens"].as_u64().unwrap_or(0))
        .sum();
    assert_eq!(provider_total, 1200);
    // The seeded run carries no counted steps, so the peaks are honestly
    // absent rather than zero windows; a counted series yields exactly the
    // three horizon lengths (unit-tested in runtime::usage_stats).
    assert!(json["peaks"].is_null());

    // Benchmark: the seeded run's task cells (seed_finished_run makes 2 per
    // run) keyed by the cell model.
    assert_eq!(json["benchmark"]["run_count"], 2);
    assert!(json["benchmark"]["total_tokens"].as_u64().unwrap() > 0);
    assert_eq!(
        json["benchmark"]["cache_hit_rate_bps"],
        serde_json::Value::Null
    );

    // Day series merges both surfaces on their UTC dates.
    let days = json["days"].as_array().unwrap();
    assert!(!days.is_empty());
    let day_one = days
        .iter()
        .find(|d| d["date"] == "2026-08-01")
        .expect("an 2026-08-01 day row");
    assert_eq!(day_one["interactive_runs"], 1);
    assert_eq!(day_one["interactive_tokens"], 1200);
}

/// `GET /api/v1/agent-runs/:run_id/usage` serves one run's cost drill-down:
/// the durable line on the same camelCase wire shape the transcript reads,
/// the per-call rows behind it (with their usage provenance), and a 404 for a
/// run the store never held.
#[tokio::test]
async fn test_agent_run_usage_serves_the_drill_down() {
    let (state, _provider, _workspace) =
        make_persistent_test_state_with_responses(Vec::new()).await;
    let store = state.runtime.store();
    store
        .create_session("drill-s".to_string(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    store
        .record_agent_run(runtime::memory::AgentRunRecord {
            final_message_id: Some(7),
            harness_snapshot_id: None,
            thinking_style: None,
            reasoning_effort: None,
            run_id: "drill-run".to_string(),
            session_id: "drill-s".to_string(),
            channel: "chat".to_string(),
            user_id: None,
            model: "model-a".to_string(),
            thread_id: "drill-s".to_string(),
            route_mode: None,
            requested_agent: None,
            selected_agent: Some("researcher".to_string()),
            status: "completed".to_string(),
            started_at: "2026-08-01T10:00:00Z".parse().unwrap(),
            finished_at: Some("2026-08-01T10:01:00Z".parse().unwrap()),
            final_response: Some("done".to_string()),
            final_reasoning: None,
            error: None,
            total_tool_calls: 3,
            steps: Vec::new(),
            events: Vec::new(),
            command_approvals: Vec::new(),
            prompt_tokens: 900,
            completion_tokens: 300,
            total_tokens: 1200,
            reported_reasoning_tokens: 0,
            reasoning_tokens_complete: true,
            estimated_reasoning_tokens: 0,
            usage_source: "provider_reported".to_string(),
            provider_attempts: None,
            provider_retry_count: None,
            provider_attempts_complete: true,
            cached_input_tokens: 700,
            cache_write_tokens: 0,
            cache_miss_tokens: 200,
            cache_breakdown_calls: 1,

            prompt_section_sizes: Vec::new(),
            tool_surface_bytes: None,
        })
        .await
        .unwrap();
    // One provider call: 300 completion tokens over a 2s decode window, with
    // the connect and first-token windows the latency cohort needs.
    store
        .record_agent_run_event(runtime::memory::AgentRunEventRecord {
            event_id: "drill-run-usage-0".to_string(),
            run_id: "drill-run".to_string(),
            session_id: "drill-s".to_string(),
            name: "oxloop.usage.captured".to_string(),
            iteration: Some(0),
            message: "Captured provider usage for this model turn".to_string(),
            payload: serde_json::json!({
                "prompt_tokens": 900,
                "completion_tokens": 300,
                "total_tokens": 1200,
                "total_tokens_source": "provider_reported",
                "reasoning_tokens": 0,
                "cached_input_tokens": 700,
                "cache_write_tokens": 0,
                "provider_retry_count": 0,
                "stream_open_ms": 40,
                "first_token_ms": 260,
                "stream_decode_ms": 2000,
                "reasoning_decode_ms": null,
                "content_decode_ms": null,
            }),
            created_at: "2026-08-01T10:00:30Z".parse().unwrap(),
        })
        .await
        .unwrap();

    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        auth_request("GET", "/api/v1/agent-runs/drill-run/usage"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

    // Identity rides the run row the panel's table reads.
    assert_eq!(json["run_id"], "drill-run");
    assert_eq!(json["session_id"], "drill-s");
    assert_eq!(json["model"], "model-a");
    assert_eq!(json["selected_agent"], "researcher");
    assert_eq!(json["status"], "completed");
    assert_eq!(json["failed"], false);
    assert_eq!(json["duration_ms"], 60_000);
    assert_eq!(json["total_tool_calls"], 3);
    // The line keeps the transcript's camelCase shape — one builder, two
    // surfaces — and folds the frame it was given.
    assert_eq!(json["usage"]["calls"], 1);
    assert_eq!(json["usage"]["prompt"], 900);
    assert_eq!(json["usage"]["completion"], 300);
    assert_eq!(json["usage"]["total"], 1200);
    assert_eq!(json["usage"]["cached"], 700);
    assert_eq!(json["usage"]["decodeTokens"], 300);
    assert_eq!(json["usage"]["decodeMs"], 2000);
    assert_eq!(json["usage"]["decodeCalls"], 1);
    assert_eq!(json["usage"]["firstTokenMs"], 260);
    // Spend is absent by design: the line carries no dollar figure.
    assert!(json["usage"].get("costUsd").is_none());
    // The per-call rows are the line's inputs.
    let calls = json["calls"].as_array().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["call"], 1);
    assert_eq!(calls[0]["prompt"], 900);
    assert_eq!(calls[0]["completion"], 300);
    assert_eq!(calls[0]["usage_counted"], true);
    assert_eq!(calls[0]["first_token_ms"], 260);
    assert_eq!(calls[0]["connect_ms"], 40);
    assert_eq!(calls[0]["decode_ms"], 2000);

    // An unknown run is a 404, not an empty line.
    let app = build_rest_router(state);
    let response = send_request(
        app,
        auth_request("GET", "/api/v1/agent-runs/no-such-run/usage"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_benchmark_pivot_groups_by_model() {
    let (state, _provider, _workspace) =
        make_persistent_test_state_with_responses(Vec::new()).await;
    seed_finished_run(state.runtime.store(), "run-piv-1", "qwen", 1.0, None).await;
    seed_finished_run(state.runtime.store(), "run-piv-2", "qwen", 0.5, None).await;
    let app = build_rest_router(state.clone());

    // POST a pivot body grouping by model, measuring pass_rate.
    let response = send_request(
        app,
        json_request(
            "POST",
            "/api/v1/benchmark-analytics/pivot",
            Body::from(serde_json::json!({"group_by": "model", "metric": "pass_rate"}).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(json["group_by"], "model");
    assert_eq!(json["metric"], "pass_rate");
    let rows = json["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "all seeded runs are model `qwen`");
    assert_eq!(rows[0]["key"], "qwen");
    // 2 runs × 2 tasks = 4 task runs. `seed_finished_run` marks all task
    // rows `passed: true`, so the group's pass_rate is 1.0 — the point of
    // this test is the endpoint shape, aggregation, and Wilson CI presence,
    // not the rate's value.
    assert_eq!(rows[0]["count"], 4);
    let rate = rows[0]["value"].as_f64().unwrap();
    assert!((rate - 1.0).abs() < 1e-9, "seeded tasks all pass: {rate}");
    assert!(rows[0]["ci_low"].as_f64().is_some());
    assert!(rows[0]["ci_high"].as_f64().is_some());
    assert_eq!(json["run_count"], 2);
    assert_eq!(json["task_run_count"], 4);
}

#[tokio::test]
async fn test_benchmark_pivot_rejects_unknown_dimension_with_400() {
    let (state, _provider, _workspace) =
        make_persistent_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state);

    let response = send_request(
        app,
        json_request(
            "POST",
            "/api/v1/benchmark-analytics/pivot",
            Body::from(
                serde_json::json!({"group_by": "nonsense", "metric": "pass_rate"}).to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let msg = json["error"].as_str().unwrap();
    assert!(msg.contains("group_by"), "{msg}");
    assert!(msg.contains("model"), "{msg}");
}

#[tokio::test]
async fn test_list_benchmark_runs_paginates_with_offset() {
    let (state, _provider, _workspace) =
        make_persistent_test_state_with_responses(Vec::new()).await;
    // Seed three finished runs.
    seed_finished_run(state.runtime.store(), "run-page-1", "qwen", 1.0, None).await;
    seed_finished_run(state.runtime.store(), "run-page-2", "qwen", 1.0, None).await;
    seed_finished_run(state.runtime.store(), "run-page-3", "qwen", 1.0, None).await;
    let app = build_rest_router(state);

    let first = send_request(
        app.clone(),
        auth_request("GET", "/api/v1/benchmark-runs?limit=2&offset=0"),
    )
    .await;
    assert_eq!(first.status(), StatusCode::OK);
    let body = to_bytes(first.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let page1: Vec<&str> = json["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["run_id"].as_str().unwrap())
        .collect();
    assert_eq!(page1.len(), 2);

    let second = send_request(
        app,
        auth_request("GET", "/api/v1/benchmark-runs?limit=2&offset=2"),
    )
    .await;
    assert_eq!(second.status(), StatusCode::OK);
    let body = to_bytes(second.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let page2: Vec<&str> = json["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["run_id"].as_str().unwrap())
        .collect();
    assert_eq!(page2.len(), 1);
    // The two pages cover disjoint runs.
    assert!(page1.iter().all(|id| !page2.contains(id)));
}

/// `POST /api/v1/sessions` with an explicit `project_root` binds the session
/// to that folder (skipping the per-title auto-derivation) and stamps it as
/// an explicit project. The folder is NOT created unless `create_project_root`
/// is true.
#[tokio::test]
async fn test_create_session_with_explicit_project_root_binds_without_creating() {
    use axum::body::Body;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    // A path that doesn't exist yet — we'll assert it stays absent.
    let project_root = temp_test_artifact_path("oxmark-project-root-test");
    let project_root_str = project_root.to_string_lossy().to_string();
    assert!(!project_root.exists());

    let app = build_rest_router(state);
    let response = send_request(
        app,
        json_request(
            "POST",
            "/api/v1/sessions",
            Body::from(
                serde_json::json!({
                    "title": "My Repo Project",
                    "project_root": project_root_str,
                })
                .to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["created"], true);
    assert_eq!(json["project_root"], project_root_str);

    // The folder was NOT created (create_project_root was absent).
    assert!(!project_root.exists());
}

#[tokio::test]
async fn test_create_session_initializes_existing_empty_project_root() {
    use axum::body::Body;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let project = tempfile::tempdir().unwrap();
    let project_root = project.path().to_string_lossy().to_string();

    let response = send_request(
        build_rest_router(state),
        json_request(
            "POST",
            "/api/v1/sessions",
            Body::from(
                serde_json::json!({
                    "title": "Existing Empty Project",
                    "project_root": project_root,
                })
                .to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(project.path().join(".git").is_dir());
    let head = std::process::Command::new("git")
        .args(["-C", &project_root, "rev-parse", "HEAD"])
        .output()
        .unwrap();
    assert!(head.status.success());
    // The .gitignore written for a fresh project must land IN the baseline
    // commit — an untracked file leaves the tree dirty, which blocks every
    // later swarm child apply ("Target tree has uncommitted changes").
    let status = std::process::Command::new("git")
        .args(["-C", &project_root, "status", "--porcelain"])
        .output()
        .unwrap();
    assert!(status.status.success());
    assert!(
        String::from_utf8_lossy(&status.stdout).trim().is_empty(),
        "fresh project tree must be clean after create, got: {}",
        String::from_utf8_lossy(&status.stdout)
    );
}

/// Attaching a session to an EXISTING repository never touches the tracked
/// `.gitignore` — the `.oxagent/` ignore lands in the repo's local-only
/// `.git/info/exclude` instead, so the tree stays clean and the pattern is
/// live from the first second. Non-destructive: the user's own ignore content
/// is preserved verbatim.
#[tokio::test]
async fn test_create_session_writes_local_exclude_for_an_existing_repo() {
    use axum::body::{to_bytes, Body};

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let project = tempfile::tempdir().unwrap();
    let project_root = project.path().to_string_lossy().to_string();

    // An existing repo with its own committed .gitignore.
    for args in [
        vec!["init", "--quiet"],
        vec!["config", "user.email", "t@t"],
        vec!["config", "user.name", "t"],
        vec!["config", "commit.gpgsign", "false"],
    ] {
        let status = std::process::Command::new("git")
            .args(&args)
            .current_dir(&project_root)
            .status()
            .unwrap();
        assert!(status.success());
    }
    std::fs::write(project.path().join(".gitignore"), "target/\n").unwrap();
    let gitignore_before = std::fs::read_to_string(project.path().join(".gitignore")).unwrap();
    for args in [vec!["add", "-A"], vec!["commit", "--quiet", "-m", "init"]] {
        let status = std::process::Command::new("git")
            .args(&args)
            .current_dir(&project_root)
            .status()
            .unwrap();
        assert!(status.success());
    }

    let response = send_request(
        build_rest_router(state),
        json_request(
            "POST",
            "/api/v1/sessions",
            Body::from(
                serde_json::json!({
                    "title": "Existing Repo Project",
                    "project_root": project_root,
                })
                .to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["created"], true);

    // The tracked .gitignore is byte-identical; the ignore lives in the
    // local-only exclude instead.
    assert_eq!(
        std::fs::read_to_string(project.path().join(".gitignore")).unwrap(),
        gitignore_before,
        "an attached repo's .gitignore must never be modified"
    );
    let exclude = std::fs::read_to_string(project.path().join(".git/info/exclude")).unwrap();
    assert!(
        exclude.lines().any(|l| l.trim() == ".oxagent/"),
        "the local exclude must carry the .oxagent pattern: {exclude}"
    );

    // The attach itself left the tree clean, and real git honors the pattern.
    let status = std::process::Command::new("git")
        .args(["-C", &project_root, "status", "--porcelain"])
        .output()
        .unwrap();
    assert!(status.status.success());
    assert!(
        String::from_utf8_lossy(&status.stdout).trim().is_empty(),
        "attaching must not dirty the tree, got: {}",
        String::from_utf8_lossy(&status.stdout)
    );
    std::fs::create_dir_all(project.path().join(".oxagent/spool")).unwrap();
    std::fs::write(project.path().join(".oxagent/spool/fat.txt"), "x").unwrap();
    let check = std::process::Command::new("git")
        .args([
            "-C",
            &project_root,
            "check-ignore",
            "-q",
            ".oxagent/spool/fat.txt",
        ])
        .output()
        .unwrap();
    assert!(
        check.status.success(),
        "git must honor the appended local exclude"
    );
}

#[tokio::test]
async fn project_session_creation_allows_a_dirty_working_tree() {
    use axum::body::{to_bytes, Body};
    use std::fs;
    use std::process::Command;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let project = tempfile::tempdir().unwrap();
    let project_root = project.path().to_string_lossy().to_string();

    assert!(Command::new("git")
        .args(["-C", &project_root, "init", "--quiet"])
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args([
            "-C",
            &project_root,
            "-c",
            "user.name=OxMark",
            "-c",
            "user.email=project@localhost",
            "commit",
            "--quiet",
            "--allow-empty",
            "-m",
            "baseline"
        ])
        .status()
        .unwrap()
        .success());
    fs::write(project.path().join("dirty.txt"), "work in progress\n").unwrap();

    let app = build_rest_router(state);
    let create = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/sessions",
            Body::from(
                serde_json::json!({
                    "title": "Dirty Local Project",
                    "project_root": project_root,
                })
                .to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(create.status(), StatusCode::OK);
    let create_body = to_bytes(create.into_body(), usize::MAX).await.unwrap();
    let create_json: serde_json::Value = serde_json::from_slice(&create_body).unwrap();
    let session_id = create_json["session_id"].as_str().unwrap();

    let response = send_request(
        app,
        json_request(
            "POST",
            format!("/api/v1/sessions/{session_id}/message"),
            Body::from(serde_json::json!({"message": ""}).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["error"], "Message or attachments are required");
}

/// Slash commands (/goal, /plan, /status, /compact, /clear, /help) are
/// handled by the message endpoint without running the agent loop, and a
/// plain message still reaches the provider.
#[tokio::test]
async fn slash_command_in_message_never_runs_the_agent() {
    use axum::body::Body;

    let (state, provider, _workspace) = make_test_state_with_responses(vec![ChatResponse {
        content: "hi".to_string(),
        reasoning_content: None,
        tool_calls: None,
        finish_reason: Some("stop".to_string()),
        usage: TokenUsage::default(),
    }])
    .await;
    let app = build_rest_router(state.clone());
    let create = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/sessions",
            Body::from(serde_json::json!({"title": "slash"}).to_string()),
        ),
    )
    .await;
    assert_eq!(create.status(), StatusCode::OK);
    let create_json: serde_json::Value =
        serde_json::from_slice(&to_bytes(create.into_body(), usize::MAX).await.unwrap()).unwrap();
    let session_id = create_json["session_id"].as_str().unwrap().to_string();

    // /goal is handled locally: no provider call, and the objective is set.
    let response = send_request(
        app.clone(),
        json_request(
            "POST",
            format!("/api/v1/sessions/{session_id}/message"),
            Body::from(serde_json::json!({"message": "/goal win the benchmark"}).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert!(
        body["content"]
            .as_str()
            .unwrap()
            .contains("Goal set: win the benchmark"),
        "unexpected command response: {body}"
    );
    assert_eq!(
        provider.captured_messages.lock().await.len(),
        0,
        "a slash command must not run the agent"
    );
    let meta = state
        .runtime
        .sessions()
        .metadata(&session_id)
        .await
        .expect("session metadata must exist");
    assert_eq!(
        shared::types::session_objective(&meta).as_deref(),
        Some("win the benchmark"),
        "the /goal command must persist the session objective"
    );
    // …and the reply is silent: no assistant row is written, only the
    // operator's own command line (plus whatever the loop's iteration mark
    // adds), so nothing reads as chat.
    let history = state.runtime.sessions().history(&session_id).await;
    assert!(
        history
            .iter()
            .all(|message| message.role != shared::types::MessageRole::Assistant),
        "a goal set writes no assistant row: {history:?}"
    );
    assert_eq!(history[0].content, "/goal win the benchmark");

    // A plain message still runs the agent.
    let response = send_request(
        app,
        json_request(
            "POST",
            format!("/api/v1/sessions/{session_id}/message"),
            Body::from(serde_json::json!({"message": "hello"}).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(body["content"].as_str().unwrap(), "hi");
    assert_eq!(
        provider.captured_messages.lock().await.len(),
        1,
        "the agent must run for a plain message"
    );
}

/// The session objective exists only while an operator pins it: plain
/// messages never write one, `/goal` pins (and locks) it, sends never
/// touch a pin, and `/goal clear` leaves it unset for subsequent messages.
#[tokio::test]
async fn objective_exists_only_when_pinned() {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};

    let reply = || ChatResponse {
        content: "ok".to_string(),
        reasoning_content: None,
        tool_calls: None,
        finish_reason: Some("stop".to_string()),
        usage: TokenUsage::default(),
    };
    let (state, _provider, _workspace) =
        make_test_state_with_responses(std::iter::repeat_with(reply).take(8).collect()).await;
    let app = build_rest_router(state.clone());
    let create = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/sessions",
            Body::from(serde_json::json!({"title": "objective-pin"}).to_string()),
        ),
    )
    .await;
    assert_eq!(create.status(), StatusCode::OK);
    let create_json: serde_json::Value =
        serde_json::from_slice(&to_bytes(create.into_body(), usize::MAX).await.unwrap()).unwrap();
    let session_id = create_json["session_id"].as_str().unwrap().to_string();

    async fn send(app: axum::Router, session_id: &str, message: &str) {
        use tower::util::ServiceExt;
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/v1/sessions/{session_id}/message"))
                    .header("Authorization", TEST_AUTH_HEADER)
                    .header("Content-Type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"message": message}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(
            status,
            StatusCode::OK,
            "send {:?} failed: {}",
            message,
            String::from_utf8_lossy(&body)
        );
    }
    async fn objective(state: &TransportState, session_id: &str) -> Option<String> {
        let meta = state
            .runtime
            .sessions()
            .metadata(&session_id.to_string())
            .await
            .expect("session metadata must exist");
        shared::types::session_objective(&meta)
    }

    // Plain messages never write an objective — not the first send...
    send(app.clone(), &session_id, "fix the login bug").await;
    assert_eq!(
        objective(&state, &session_id).await,
        None,
        "a plain message must never write the session objective"
    );

    // ...and not a later one either.
    send(
        app.clone(),
        &session_id,
        "actually, also handle the retry case",
    )
    .await;
    assert_eq!(objective(&state, &session_id).await, None);

    // An operator pin sets and locks it; sends never touch it.
    send(app.clone(), &session_id, "/goal ship it all").await;
    assert_eq!(
        objective(&state, &session_id).await.as_deref(),
        Some("ship it all")
    );
    send(app.clone(), &session_id, "one more thing").await;
    assert_eq!(
        objective(&state, &session_id).await.as_deref(),
        Some("ship it all"),
        "a pinned objective must survive later sends"
    );

    // Clearing removes it; subsequent messages still never write one.
    send(app.clone(), &session_id, "/goal clear").await;
    assert_eq!(objective(&state, &session_id).await, None);
    send(app, &session_id, "start the fresh task").await;
    assert_eq!(
        objective(&state, &session_id).await,
        None,
        "after a clear, a plain message must still never write the objective"
    );
}

/// A slash command sent through the SSE stream endpoint synthesizes the
/// full terminal sequence a real run emits: `content_delta` (the reply,
/// so the client renders it like a chat message), `run_completed` with
/// `status: "completed"` (clients finalize the stream on this activity —
/// the trailing `summary` only enriches attribution), then `summary`.
/// Without `run_completed` every composer slash command ended in the
/// desktop's "connection dropped" error card (drop
/// detection fires when the SSE closes with the client still live).
#[tokio::test]
async fn slash_command_over_stream_synthesizes_a_terminal_run_completed() {
    use axum::body::Body;

    let (state, provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let create = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/sessions",
            Body::from(serde_json::json!({"title": "slash-stream"}).to_string()),
        ),
    )
    .await;
    assert_eq!(create.status(), StatusCode::OK);
    let create_json: serde_json::Value =
        serde_json::from_slice(&to_bytes(create.into_body(), usize::MAX).await.unwrap()).unwrap();
    let session_id = create_json["session_id"].as_str().unwrap().to_string();

    let response = send_request(
        app,
        json_request(
            "POST",
            format!("/api/v1/sessions/{session_id}/stream"),
            Body::from(serde_json::json!({"message": "/help"}).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let sse = String::from_utf8_lossy(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
        .into_owned();

    let events: Vec<&str> = sse
        .lines()
        .filter_map(|line| line.strip_prefix("event:"))
        .map(str::trim)
        .collect();
    assert_eq!(
        events,
        vec!["content_delta", "run_completed", "summary"],
        "the synthesized sequence must end with a terminal activity: {sse}"
    );
    let completed = sse
        .lines()
        .find(|line| line.starts_with("data:") && line.contains("run_completed"))
        .and_then(|line| {
            line.strip_prefix("data:")
                .and_then(|data| serde_json::from_str::<serde_json::Value>(data.trim()).ok())
        })
        .expect("a run_completed data frame");
    assert_eq!(completed["activity"]["status"], "completed");
    assert!(
        completed["activity"]["content"]
            .as_str()
            .unwrap_or("")
            .contains("commands"),
        "the terminal activity must carry the command reply: {completed}"
    );
    assert_eq!(
        provider.captured_messages.lock().await.len(),
        0,
        "a slash command must not run the agent"
    );

    // The exchange persists as two transcript rows so the client's
    // history refresh keeps the reply after the live bubble retires.
    let history = state.runtime.sessions().history(&session_id).await;
    let roles: Vec<&str> = history
        .iter()
        .map(|m| match m.role {
            shared::types::MessageRole::User => "user",
            shared::types::MessageRole::Assistant => "assistant",
            _ => "other",
        })
        .collect();
    assert_eq!(
        roles,
        vec!["user", "assistant"],
        "the command and its reply must land in history: {history:?}"
    );
    assert_eq!(history[0].content, "/help");
    assert!(history[1].content.contains("commands"));
}

/// A `/goal` set has no chat voice on the streaming surface either: no
/// `content_delta`, an empty terminal, and no assistant row. The operator's
/// command line and the loop's iteration mark are the acknowledgment.
#[tokio::test]
async fn goal_set_over_stream_sends_no_chat_reply() {
    use axum::body::Body;

    let (state, provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let create = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/sessions",
            Body::from(serde_json::json!({"title": "goal-stream"}).to_string()),
        ),
    )
    .await;
    assert_eq!(create.status(), StatusCode::OK);
    let create_json: serde_json::Value =
        serde_json::from_slice(&to_bytes(create.into_body(), usize::MAX).await.unwrap()).unwrap();
    let session_id = create_json["session_id"].as_str().unwrap().to_string();

    let response = send_request(
        app,
        json_request(
            "POST",
            format!("/api/v1/sessions/{session_id}/stream"),
            Body::from(serde_json::json!({"message": "/goal pin the objective"}).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let sse = String::from_utf8_lossy(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
        .into_owned();

    let events: Vec<&str> = sse
        .lines()
        .filter_map(|line| line.strip_prefix("event:"))
        .map(str::trim)
        .collect();
    assert_eq!(
        events,
        vec!["run_completed", "summary"],
        "a goal set synthesizes no content delta: {sse}"
    );
    let completed = sse
        .lines()
        .find(|line| line.starts_with("data:") && line.contains("run_completed"))
        .and_then(|line| {
            line.strip_prefix("data:")
                .and_then(|data| serde_json::from_str::<serde_json::Value>(data.trim()).ok())
        })
        .expect("a run_completed data frame");
    assert_eq!(completed["activity"]["status"], "completed");
    assert_eq!(
        completed["activity"]["content"], "",
        "the terminal must carry no chat text: {completed}"
    );
    assert_eq!(
        provider.captured_messages.lock().await.len(),
        0,
        "a slash command must not run the agent"
    );

    let history = state.runtime.sessions().history(&session_id).await;
    assert!(
        history
            .iter()
            .all(|message| message.role != shared::types::MessageRole::Assistant),
        "a goal set writes no assistant row: {history:?}"
    );
    assert_eq!(history[0].content, "/goal pin the objective");
}

/// With `create_project_root: true`, a non-existent path is `mkdir -p`'d
/// and initialized with an empty Git baseline before the session is bound.
/// This is the "create new folder" path the desktop New Project modal uses.
#[tokio::test]
async fn test_create_session_creates_project_root_when_requested() {
    use axum::body::Body;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let project_root_base = temp_test_artifact_path("oxmark-project-create-test");
    let project_root = project_root_base.join("sub/deep");
    let project_root_str = project_root.to_string_lossy().to_string();

    let app = build_rest_router(state);
    let response = send_request(
        app,
        json_request(
            "POST",
            "/api/v1/sessions",
            Body::from(
                serde_json::json!({
                    "title": "Fresh Project",
                    "project_root": project_root_str,
                    "create_project_root": true,
                })
                .to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    // The nested folder was created and has a valid HEAD, so Grug Swarm
    // can immediately create detached child worktrees from it.
    assert!(project_root.exists());
    assert!(project_root.is_dir());
    assert!(project_root.join(".git").is_dir());
    let head = std::process::Command::new("git")
        .args(["-C", &project_root_str, "rev-parse", "HEAD"])
        .output()
        .unwrap();
    assert!(head.status.success());
}

/// A relative `project_root` is rejected with the absolute-path error
/// before any session is created. `json_value` infers a 400 from the
/// `"error"` field, so the response carries the proper status code.
#[tokio::test]
async fn test_create_session_rejects_relative_project_root() {
    use axum::body::Body;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state);
    let response = send_request(
        app,
        json_request(
            "POST",
            "/api/v1/sessions",
            Body::from(
                serde_json::json!({
                    "title": "Bad Path",
                    "project_root": "relative/path",
                })
                .to_string(),
            ),
        ),
    )
    .await;
    // json_value infers 400 from the "error" field in the body.
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json["error"].as_str().unwrap().contains("absolute path"));
}

#[tokio::test]
async fn test_temperature_patch_sets_reads_and_clears() {
    use axum::body::Body;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let session_id = "temp-session".to_string();
    {
        let memory = state.runtime.store().as_ref();
        memory.ensure_session(&session_id).await;
    }
    let app = build_rest_router(state);

    // Fresh session has no override.
    let response = send_request(
        app.clone(),
        auth_request("GET", format!("/api/v1/sessions/{session_id}/temperature")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json["temperature"].is_null());

    // PATCH sets the override.
    let response = send_request(
        app.clone(),
        json_request(
            "PATCH",
            format!("/api/v1/sessions/{session_id}/temperature"),
            Body::from(serde_json::json!({ "temperature": 0.2 }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    // The override is stored/wired as f64, so the exact decimal the caller
    // set must come back — an f32 round-trip would serialize 0.2 as
    // 0.20000000298023224 (see temperature_round_trips_exactly_without_f32_noise).
    assert_eq!(json["temperature"], serde_json::json!(0.2));
    assert_eq!(json["updated"].as_bool(), Some(true));

    // GET reads it back.
    let response = send_request(
        app.clone(),
        auth_request("GET", format!("/api/v1/sessions/{session_id}/temperature")),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["temperature"], serde_json::json!(0.2));

    // PATCH null clears it.
    let response = send_request(
        app,
        json_request(
            "PATCH",
            format!("/api/v1/sessions/{session_id}/temperature"),
            Body::from(serde_json::json!({ "temperature": null }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_temperature_patch_rejects_out_of_range() {
    use axum::body::Body;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let session_id = "temp-range".to_string();
    {
        let memory = state.runtime.store().as_ref();
        memory.ensure_session(&session_id).await;
    }
    let app = build_rest_router(state);

    let response = send_request(
        app,
        json_request(
            "PATCH",
            format!("/api/v1/sessions/{session_id}/temperature"),
            Body::from(serde_json::json!({ "temperature": 3.5 }).to_string()),
        ),
    )
    .await;
    // Out-of-range is rejected with 400, not silently clamped.
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json["error"].as_str().unwrap().contains("[0.0, 2.0]"));
}

#[tokio::test]
async fn test_send_reasoning_patch_sets_reads_clears_and_reports_default() {
    use axum::body::Body;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let session_id = "reasoning-session".to_string();
    {
        let memory = state.runtime.store().as_ref();
        memory.ensure_session(&session_id).await;
    }
    let app = build_rest_router(state);

    // Fresh session: override is null, but the configured default is present.
    let response = send_request(
        app.clone(),
        auth_request(
            "GET",
            format!("/api/v1/sessions/{session_id}/send-reasoning"),
        ),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json["send_reasoning_in_history"].is_null());
    assert!(
        json["default"].is_boolean(),
        "configured default is reported so the modal can show the effective value"
    );

    // PATCH sets the override.
    let response = send_request(
        app.clone(),
        json_request(
            "PATCH",
            format!("/api/v1/sessions/{session_id}/send-reasoning"),
            Body::from(serde_json::json!({ "send_reasoning_in_history": false }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["send_reasoning_in_history"].as_bool(), Some(false));
    assert_eq!(json["updated"].as_bool(), Some(true));

    // GET reads it back.
    let response = send_request(
        app.clone(),
        auth_request(
            "GET",
            format!("/api/v1/sessions/{session_id}/send-reasoning"),
        ),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["send_reasoning_in_history"].as_bool(), Some(false));

    // PATCH null clears it.
    let response = send_request(
        app,
        json_request(
            "PATCH",
            format!("/api/v1/sessions/{session_id}/send-reasoning"),
            Body::from(serde_json::json!({ "send_reasoning_in_history": null }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_autonomous_toggle_arms_the_session_work_worker() {
    // `oxagent.autonomous` reorders the dispatch failover ladder; the driver
    // that actually CONTINUES unattended work is the session work worker,
    // which only launches while `worker.auto_run` is set. Arming the toggle
    // must arm that driver, and disarming must stand it down — otherwise the
    // flag an operator reads as "keep going unattended" continues nothing and
    // the session sits idle until a human presses Continue.
    use axum::body::Body;
    use axum::http::StatusCode;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let session_id = "autonomous-session".to_string();
    state
        .runtime
        .store()
        .as_ref()
        .ensure_session(&session_id)
        .await;
    let app = build_rest_router(state);

    let patch = |autonomous: bool| {
        json_request(
            "PATCH",
            format!("/api/v1/sessions/{session_id}/autonomous"),
            Body::from(serde_json::json!({ "autonomous": autonomous }).to_string()),
        )
    };
    let read_back = |app: axum::Router| {
        send_request(
            app,
            json_request(
                "GET",
                format!("/api/v1/sessions/{session_id}/autonomous"),
                Body::empty(),
            ),
        )
    };
    let body_json = |response: axum::response::Response| async move {
        serde_json::from_slice::<serde_json::Value>(
            &to_bytes(response.into_body(), usize::MAX).await.unwrap(),
        )
        .unwrap()
    };

    let response = send_request(app.clone(), patch(true)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    assert_eq!(body["autonomous"], serde_json::json!(true));
    assert_eq!(
        body["worker_auto_run"],
        serde_json::json!(true),
        "arming autonomous mode must arm the work worker: {body}"
    );

    // Durable worker state, not an echoed request field: the GET re-reads it.
    let response = read_back(app.clone()).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    assert_eq!(
        body["work"]["worker"]["auto_run"],
        serde_json::json!(true),
        "the armed flag must be readable back from worker state: {body}"
    );

    // Disarming stands the driver down — an unattended session must not keep
    // launching checklist runs after the operator turned the mode off.
    let response = send_request(app.clone(), patch(false)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    assert_eq!(body["worker_auto_run"], serde_json::json!(false));

    let response = read_back(app).await;
    let body = body_json(response).await;
    assert_eq!(body["work"]["worker"]["auto_run"], serde_json::json!(false));
    // An unplanned session is armed-but-inert rather than wrong: no goal to
    // plan from and nothing open to work.
    assert_eq!(body["work"]["open_items"], serde_json::json!(0));
}

#[tokio::test]
async fn test_disarming_autonomous_mode_drops_the_queued_unattended_demand() {
    // The epilogue of every finished checklist item re-arms `run_requested`
    // while pending items remain, and `tick` launches on `auto_run ||
    // run_requested`. A disarm that clears only `auto_run` therefore keeps the
    // chain running: the operator reads "autonomous off" while the worker
    // launches the next item on the next tick.
    use axum::body::Body;
    use axum::http::StatusCode;
    use shared::session_work::ChecklistItem;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let session_id = "autonomous-disarm".to_string();
    state
        .runtime
        .store()
        .as_ref()
        .ensure_session(&session_id)
        .await;
    state
        .runtime
        .store()
        .update_work_state(&session_id, |work| {
            work.goal = Some("finish the checklist".to_string());
            work.checklist.push(ChecklistItem::pending(
                "first item",
                Some("do the first thing"),
            ));
            work.worker.auto_run = true;
            work.worker.run_requested = true;
        })
        .await
        .unwrap();
    let app = build_rest_router(state.clone());

    let response = send_request(
        app,
        json_request(
            "PATCH",
            format!("/api/v1/sessions/{session_id}/autonomous"),
            Body::from(serde_json::json!({ "autonomous": false }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    let work = state
        .runtime
        .store()
        .get_work_state(&session_id)
        .await
        .expect("seeded work state");
    assert!(!work.worker.auto_run, "the driver is stood down");
    assert!(
        !work.worker.run_requested,
        "a queued unattended demand dies with the mode; left set, the worker \
         chains the next pending item on the very next tick"
    );
}

#[tokio::test]
async fn test_command_center_attention_reports_stalled_threads() {
    // A parked goal and an armed-but-planless session have NO live run, so the
    // board's run list cannot carry them. Without these rows a loop that went
    // quiet is only discoverable by opening the thread — the observed shape
    // (a Continue pressed 10 minutes to 6 hours later).
    use axum::body::Body;
    use axum::http::StatusCode;
    use shared::goal::{GoalParkReason, GoalStatus};

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let parked = "cc-attention-parked".to_string();
    let armed = "cc-attention-armed".to_string();
    let healthy = "cc-attention-healthy".to_string();
    for id in [&parked, &armed, &healthy] {
        state.runtime.store().as_ref().ensure_session(id).await;
    }
    // A parked loop: a goal row the drain will never continue.
    runtime::goal::set_goal(&state.runtime, &parked, "keep the loop alive", None)
        .await
        .unwrap();
    let mut goal = state
        .runtime
        .store()
        .session_goal(&parked)
        .await
        .unwrap()
        .unwrap();
    goal.status = GoalStatus::Paused;
    goal.paused_reason = Some(GoalParkReason::IterationCap);
    goal.paused_detail = Some("reached the continuation cap".to_string());
    state
        .runtime
        .store()
        .save_session_goal(&goal)
        .await
        .unwrap();
    // Armed autonomous, no goal at all: armed with nothing to work.
    state
        .session_service()
        .update_metadata(&armed, |meta| shared::types::apply_autonomous(meta, true))
        .await
        .unwrap();
    // A live goal with nothing in its way: the drain continues it on its own,
    // so reporting it would be noise.
    runtime::goal::set_goal(&state.runtime, &healthy, "running fine", None)
        .await
        .unwrap();

    let app = build_rest_router(state);
    let response = send_request(
        app,
        json_request("GET", "/api/v1/command-center", Body::empty()),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    let rows = body["attention"]
        .as_array()
        .expect("the snapshot must carry an attention array");

    let parked_row = rows
        .iter()
        .find(|row| row["session_id"] == serde_json::json!(parked))
        .unwrap_or_else(|| panic!("a parked loop must be reported: {body}"));
    assert_eq!(parked_row["kind"], "goal_parked");
    assert_eq!(parked_row["reason"], "iteration_cap");
    assert_eq!(
        parked_row["resumable"],
        serde_json::json!(true),
        "a cap-parked loop can be resumed: {parked_row}"
    );

    let armed_row = rows
        .iter()
        .find(|row| row["session_id"] == serde_json::json!(armed))
        .unwrap_or_else(|| panic!("an armed session with no goal must be reported: {body}"));
    assert_eq!(armed_row["kind"], "autonomous_no_plan");
    assert_eq!(
        armed_row["resumable"],
        serde_json::json!(false),
        "there is no loop to resume: {armed_row}"
    );

    assert!(
        !rows
            .iter()
            .any(|row| row["session_id"] == serde_json::json!(healthy)),
        "a loop the drain will continue must not be reported: {body}"
    );
}

#[tokio::test]
async fn test_numeric_session_overrides_reject_below_floor() {
    // max_history_window (< 1) and max_tool_output_chars (< 128) are rejected
    // with a 400 rather than silently clamped — mirrors temperature's range gate.
    use axum::body::Body;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let session_id = "numeric-session".to_string();
    {
        let memory = state.runtime.store().as_ref();
        memory.ensure_session(&session_id).await;
    }
    let app = build_rest_router(state);

    let response = send_request(
        app.clone(),
        json_request(
            "PATCH",
            format!("/api/v1/sessions/{session_id}/max-history-window"),
            Body::from(serde_json::json!({ "max_history_window": 0 }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let response = send_request(
        app,
        json_request(
            "PATCH",
            format!("/api/v1/sessions/{session_id}/max-tool-output-chars"),
            Body::from(serde_json::json!({ "max_tool_output_chars": 10 }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

/// End-to-end test of the swarm progress SSE stream: publish synthetic
/// `swarm.progress` and `swarm.completed` events on the broadcast bus and
/// assert the handler forwards both as SSE frames and closes the stream
/// after the terminal event. Covers the mpsc bridge + SSE frame
/// serialization + terminal-close behavior that the pure filter predicate
/// tests in session_api.rs do not exercise.
#[tokio::test]
async fn test_swarm_progress_stream_forwards_events_and_closes_on_completed() {
    use axum::http::StatusCode;

    // Guard against a regression that hangs the stream (e.g. a missed
    // terminal event) — fail fast instead of stalling the test binary.
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let (event_tx, _event_rx) =
            tokio::sync::broadcast::channel::<std::sync::Arc<crate::event_bus::BusEvent>>(16);
        let (state, _workspace) = make_test_state_with_event_bus(event_tx.clone()).await;

        // Insert the Big-Brain session the SSE handler requires (it 404s
        // otherwise — swarm_progress_stream checks session_exists up front).
        {
            let memory = state.runtime.store().as_ref();
            memory
                .create_session("big-1".to_string(), shared::types::SessionMetadata::new())
                .await
                .unwrap();
        }

        // Drive the request on a background task so frames publish *after*
        // the handler subscribes; the helper settles 150 ms before returning.
        let (event_tx, request_task) = open_sse_stream(
            event_tx,
            state,
            "/api/v1/sessions/big-1/swarm/progress",
            &[],
        )
        .await;

        event_tx
            .send(std::sync::Arc::new(crate::event_bus::BusEvent::new(
                crate::protocol::GatewayMessage::event(
                    crate::protocol::events::SWARM_PROGRESS,
                    serde_json::json!({
                        "session_id": "big-1",
                        "wave_index": 1,
                        "phase": "started",
                        "child_index": 1,
                        "wave_size": 2,
                        "specialist": "researcher",
                        "task_preview": "investigate the auth flow"
                    }),
                ),
            )))
            .unwrap();
        event_tx
            .send(std::sync::Arc::new(crate::event_bus::BusEvent::new(
                crate::protocol::GatewayMessage::event(
                    crate::protocol::events::SWARM_COMPLETED,
                    serde_json::json!({
                        "session_id": "big-1",
                        "status": "completed",
                        "tokens_used": 4200,
                        "duration_ms": 32000
                    }),
                ),
            )))
            .unwrap();

        // The spawned forwarding task breaks on the terminal event, dropping tx
        // so the SSE body ends. sse_text awaits stream end.
        let (status, text) = sse_text(request_task).await;
        assert_eq!(status, StatusCode::OK);

        // Both events forwarded in order; the progress frame is non-terminal so
        // it appears before the completed frame.
        let progress_idx = text.find("event: swarm.progress").expect("progress frame");
        let completed_idx = text
            .find("event: swarm.completed")
            .expect("completed frame");
        assert!(progress_idx < completed_idx, "progress before completed");
        // The completed payload carries the totals we published.
        assert!(text.contains("\"tokens_used\":4200"));
        assert!(text.contains("\"status\":\"completed\""));
    })
    .await
    .expect("swarm SSE stream did not close within 10s");
}

// ── oxloop re-attach stream: replay ──
//
// The cursor contract: persisted rows past `Last-Event-ID` / `?since_seq=`
// replay as `replayed: true` frames, the live tail continues without
// duplicating them, a window overflow degrades to `resync.required`, and a
// run that finished while the client was away closes the replayed stream with
// `run.completed`. Together these are the golden property: a reattached
// client's frame sequence is indistinguishable from an uninterrupted stream.

/// Persist one event row through the test store and return its rowid.
async fn persist_event(
    state: &TransportState,
    session_id: &str,
    run_id: &str,
    name: &str,
    payload: serde_json::Value,
) -> i64 {
    state
        .runtime
        .store()
        .record_agent_run_event(runtime::memory::AgentRunEventRecord {
            event_id: format!("evt-{}", uuid::Uuid::new_v4()),
            run_id: run_id.to_string(),
            session_id: session_id.to_string(),
            name: name.to_string(),
            iteration: Some(1),
            message: format!("persisted {name}"),
            payload,
            created_at: chrono::Utc::now(),
        })
        .await
        .unwrap()
}

/// A minimal `agent_runs` row — the events table's FK target.
fn test_run_row(
    run_id: &str,
    session_id: &str,
    status: &str,
    now: chrono::DateTime<chrono::Utc>,
) -> runtime::memory::AgentRunRecord {
    runtime::memory::AgentRunRecord {
        final_message_id: None,
        harness_snapshot_id: None,
        thinking_style: None,
        reasoning_effort: None,
        run_id: run_id.to_string(),
        session_id: session_id.to_string(),
        channel: "chat".to_string(),
        user_id: None,
        model: "scripted-model".to_string(),
        thread_id: session_id.to_string(),
        route_mode: None,
        requested_agent: None,
        selected_agent: None,
        status: status.to_string(),
        started_at: now,
        finished_at: Some(now),
        final_response: None,
        final_reasoning: None,
        error: None,
        total_tool_calls: 0,
        steps: Vec::new(),
        events: Vec::new(),
        command_approvals: Vec::new(),
        prompt_tokens: 0,
        completion_tokens: 0,
        total_tokens: 12,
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
    }
}

/// Publish one live raw oxloop frame on the test bus (the shape the runtime
/// facade emits — `seq` is the persisted rowid when the write succeeded).
fn publish_live_oxloop(event_tx: &crate::event_bus::EventBus, session_id: &str, seq: i64) {
    event_tx
        .send(std::sync::Arc::new(crate::event_bus::BusEvent::new(
            crate::protocol::GatewayMessage::event(
                crate::protocol::events::OXLOOP_EVENT,
                serde_json::json!({
                    "runtime": "oxloop",
                    "status": "Running",
                    "event": {"name": "oxloop.live.frame"},
                    "session_id": session_id,
                    "run_id": "run-golden",
                    "seq": seq,
                }),
            ),
        )))
        .unwrap();
}

/// Publish the session's terminal `run.completed` (with the session scalar
/// the attach classifier filters on) so the stream closes and the test can
/// collect the body.
fn publish_live_terminal(event_tx: &crate::event_bus::EventBus, session_id: &str) {
    event_tx
        .send(std::sync::Arc::new(crate::event_bus::BusEvent::new(
            crate::protocol::GatewayMessage::event(
                crate::protocol::events::RUN_COMPLETED,
                serde_json::json!({
                    "run_id": "run-golden",
                    "kind": "chat",
                    "status": "completed",
                    "session_id": session_id,
                }),
            ),
        )))
        .unwrap();
}

#[tokio::test]
async fn test_oxloop_replay_then_live_continuation_is_gapless() {
    let (event_tx, _event_rx) =
        tokio::sync::broadcast::channel::<std::sync::Arc<crate::event_bus::BusEvent>>(64);
    let (state, _workspace) = make_test_state_with_event_bus(event_tx.clone()).await;
    {
        let memory = state.runtime.store().as_ref();
        memory
            .create_session(
                "replay-golden".to_string(),
                shared::types::SessionMetadata::new(),
            )
            .await
            .unwrap();
    }
    // Fresh database: rowids 1, 2, 3. The events FK needs the run row first.
    let now = chrono::Utc::now();
    state
        .runtime
        .store()
        .record_agent_run(test_run_row("run-golden", "replay-golden", "running", now))
        .await
        .unwrap();
    let first = persist_event(
        &state,
        "replay-golden",
        "run-golden",
        "oxloop.a",
        serde_json::json!({"n": 1}),
    )
    .await;
    let second = persist_event(
        &state,
        "replay-golden",
        "run-golden",
        "oxloop.b",
        serde_json::json!({"n": 2}),
    )
    .await;
    let third = persist_event(
        &state,
        "replay-golden",
        "run-golden",
        "oxloop.c",
        serde_json::json!({"n": 3}),
    )
    .await;
    assert_eq!((first, second, third), (1, 2, 3), "rowid is the cursor");

    let (event_tx, request_task) = open_sse_stream(
        event_tx,
        state,
        "/api/v1/sessions/replay-golden/oxloop/events",
        &[("Last-Event-ID", "1")],
    )
    .await;
    // A live frame duplicating replayed row 2 must be dropped (seq ≤ the
    // replayed frontier), a genuinely new one forwarded, and an activity
    // envelope (no seq) always forwarded.
    publish_live_oxloop(&event_tx, "replay-golden", 2);
    publish_live_oxloop(&event_tx, "replay-golden", 4);
    event_tx
        .send(std::sync::Arc::new(crate::event_bus::BusEvent::new(
            crate::protocol::GatewayMessage::event(
                crate::protocol::events::OXLOOP_EVENT,
                serde_json::json!({
                    "schema_version": 1,
                    "sequence": 9,
                    "session_id": "replay-golden",
                    "run_id": "run-golden",
                    "timestamp": "2026-09-21T00:00:00Z",
                    "activity": {"type": "run_started", "label": "live"},
                    "durable": false,
                }),
            ),
        )))
        .unwrap();
    publish_live_terminal(&event_tx, "replay-golden");

    let (status, text) = sse_text(request_task).await;
    assert_eq!(status, StatusCode::OK);

    // Rows 2 and 3 replayed with their cursor ids; row 1 (at/below the
    // cursor) is never re-sent.
    assert!(text.contains("id: 2"), "replayed row 2:\n{text}");
    assert!(text.contains("id: 3"), "replayed row 3:\n{text}");
    assert!(
        !text.contains("id: 1"),
        "cursor row must not replay:\n{text}"
    );
    assert_eq!(
        text.matches("\"replayed\":true").count(),
        2,
        "exactly the two replayed frames:\n{text}"
    );
    // The duplicated live seq 2 is skipped (exactly one id: 2 — the replayed
    // row); the frontier frame id 4 and the seq-less activity envelope both
    // flow. Live raw frames carry their seq as the frame id, so a mid-stream
    // reconnect resumes from the newest.
    assert_eq!(
        text.matches("id: 2").count(),
        1,
        "live dup of seq 2 dropped:\n{text}"
    );
    let id4 = text.find("id: 4").expect("live frontier frame id");
    assert!(
        text.contains("\"seq\":4"),
        "live frontier frame carries seq:\n{text}"
    );
    assert!(
        text.contains("\"type\":\"run_started\""),
        "activity frame flows"
    );
    assert!(
        text.find("id: 2").unwrap() < text.find("id: 3").unwrap()
            && text.find("id: 3").unwrap() < id4,
        "replay precedes live in order"
    );
    // Terminal closes the stream behind the replayed history.
    assert!(text[id4..].contains("event: run.completed"));
}

#[tokio::test]
async fn test_oxloop_replay_overflow_emits_resync_required() {
    let (event_tx, _event_rx) =
        tokio::sync::broadcast::channel::<std::sync::Arc<crate::event_bus::BusEvent>>(64);
    let (state, _workspace) = make_test_state_with_event_bus(event_tx.clone()).await;
    {
        let memory = state.runtime.store().as_ref();
        memory
            .create_session(
                "replay-flood".to_string(),
                shared::types::SessionMetadata::new(),
            )
            .await
            .unwrap();
    }
    state
        .runtime
        .store()
        .record_agent_run(test_run_row(
            "run-flood",
            "replay-flood",
            "running",
            chrono::Utc::now(),
        ))
        .await
        .unwrap();
    for index in 0..501 {
        persist_event(
            &state,
            "replay-flood",
            "run-flood",
            "oxloop.flood",
            serde_json::json!({"n": index}),
        )
        .await;
    }

    let (event_tx, request_task) = open_sse_stream(
        event_tx,
        state,
        "/api/v1/sessions/replay-flood/oxloop/events?since_seq=0",
        &[],
    )
    .await;
    publish_live_oxloop(&event_tx, "replay-flood", 502);
    publish_live_terminal(&event_tx, "replay-flood");

    let (status, text) = sse_text(request_task).await;
    assert_eq!(status, StatusCode::OK);

    assert!(
        text.contains("event: resync.required"),
        "overflow must degrade to resync:\n{}",
        &text[..text.len().min(2000)]
    );
    assert!(text.contains("replay window exceeded"));
    // No truncated replay slice: the client refetches instead.
    assert!(!text.contains("\"replayed\":true"));
    // After the resync notice the live tail still flows.
    assert!(text.contains("\"seq\":502"));
}

#[tokio::test]
async fn test_oxloop_replay_after_terminal_closes_with_run_completed() {
    use std::time::Duration;
    let (event_tx, _event_rx) =
        tokio::sync::broadcast::channel::<std::sync::Arc<crate::event_bus::BusEvent>>(64);
    let (state, _workspace) = make_test_state_with_event_bus(event_tx.clone()).await;
    {
        let memory = state.runtime.store().as_ref();
        memory
            .create_session(
                "replay-done".to_string(),
                shared::types::SessionMetadata::new(),
            )
            .await
            .unwrap();
    }
    let now = chrono::Utc::now();
    state
        .runtime
        .store()
        .record_agent_run(test_run_row("run-done", "replay-done", "completed", now))
        .await
        .unwrap();
    persist_event(
        &state,
        "replay-done",
        "run-done",
        "oxloop.a",
        serde_json::json!({}),
    )
    .await;
    persist_event(
        &state,
        "replay-done",
        "run-done",
        "oxloop.finished",
        serde_json::json!({"status": "completed"}),
    )
    .await;
    let app = build_rest_router(state);
    // The run is already terminal — the replayed history must close with the
    // terminal frame (and the stream must end at all, or this test times out).
    let response = tokio::time::timeout(
        Duration::from_secs(10),
        app.oneshot(
            Request::builder()
                .uri("/api/v1/sessions/replay-done/oxloop/events")
                .header("Authorization", TEST_AUTH_HEADER)
                .header("Last-Event-ID", "0")
                .body(Body::empty())
                .unwrap(),
        ),
    )
    .await
    .expect("stream did not close within 10s")
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);

    assert_eq!(
        text.matches("\"replayed\":true").count(),
        3,
        "two events + terminal:\n{text}"
    );
    assert!(
        text.contains("event: run.completed") && text.contains("\"status\":\"completed\""),
        "terminal frame closes the replay:\n{text}"
    );
    assert!(text.contains("\"tokens_used\":12"));
}

#[tokio::test]
async fn test_oxloop_replay_rejects_non_numeric_cursor() {
    let (event_tx, _event_rx) =
        tokio::sync::broadcast::channel::<std::sync::Arc<crate::event_bus::BusEvent>>(4);
    let (state, _workspace) = make_test_state_with_event_bus(event_tx).await;
    {
        let memory = state.runtime.store().as_ref();
        memory
            .create_session(
                "replay-bad".to_string(),
                shared::types::SessionMetadata::new(),
            )
            .await
            .unwrap();
    }
    let app = build_rest_router(state);
    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/sessions/replay-bad/oxloop/events")
                .header("Authorization", TEST_AUTH_HEADER)
                .header("Last-Event-ID", "banana")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("invalid replay cursor"), "{text}");
}

// ── per-device pairing (schema v73) ──

#[tokio::test]
async fn test_device_pairing_cancel_revokes_only_the_matching_arm() {
    let (event_tx, _event_rx) =
        tokio::sync::broadcast::channel::<std::sync::Arc<crate::event_bus::BusEvent>>(4);
    let (state, _workspace) = make_test_state_with_event_bus(event_tx).await;
    let app = build_rest_router(state);
    let issue = || async {
        let response =
            send_request(app.clone(), auth_request("POST", "/api/v1/pairing/code")).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice::<serde_json::Value>(&body).unwrap()
    };
    let old = issue().await;
    let current = issue().await;
    assert_eq!(current["expires_in_seconds"], 120);
    let cancel_path =
        |id: &serde_json::Value| format!("/api/v1/pairing/code/{}", id.as_str().unwrap());
    let claim = |code: serde_json::Value| {
        let app = app.clone();
        async move {
            app.oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/pairing/claim")
                    .header("Content-Type", "application/json")
                    .body(axum::body::Body::from(
                        serde_json::json!({"code": code}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap()
        }
    };
    let response = send_request(app.clone(), auth_request("DELETE", cancel_path(&old["id"]))).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        claim(old["code"].clone()).await.status(),
        StatusCode::UNAUTHORIZED
    );
    let response = claim(current["code"].clone()).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let device: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(device["device_id"], current["id"]);

    let canceled = issue().await;
    let path = cancel_path(&canceled["id"]);
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(&path)
                .header(
                    "Authorization",
                    format!("Bearer {}", device["token"].as_str().unwrap()),
                )
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let response = send_request(app.clone(), auth_request("DELETE", &path)).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        claim(canceled["code"].clone()).await.status(),
        StatusCode::UNAUTHORIZED
    );
}

/// The full pairing lifecycle: mint a claim code, claim a device token
/// (unauthenticated — the code is the credential), use the device token as a
/// bearer credential, kick the device, and watch the token die immediately.
/// Single-use and wrong-code cases ride along.
#[tokio::test]
async fn test_device_pairing_claim_use_and_kick() {
    let (event_tx, _event_rx) =
        tokio::sync::broadcast::channel::<std::sync::Arc<crate::event_bus::BusEvent>>(4);
    let (state, _workspace) = make_test_state_with_event_bus(event_tx).await;
    let app = build_rest_router(state);

    // Master token mints a claim code.
    let response = send_request(app.clone(), auth_request("POST", "/api/v1/pairing/code")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let code: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let code = code["code"].as_str().unwrap().to_string();
    assert_eq!(code.len(), 6, "6-digit code: {code}");

    // The phone claims WITHOUT a bearer credential — the code is the credential.
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/pairing/claim")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "code": code, "name": "Test Phone" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let claim: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let device_token = claim["token"].as_str().unwrap().to_string();
    let device_id = claim["device_id"].as_str().unwrap().to_string();
    assert!(device_token.starts_with("oxd_"), "self-describing prefix");
    assert_eq!(claim["name"], "Test Phone");

    // The device token authenticates against a protected route.
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/devices")
                .header("Authorization", format!("Bearer {device_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    // The master token kicks the device…
    let response = send_request(
        app.clone(),
        auth_request("DELETE", format!("/api/v1/devices/{device_id}")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    // …and the kicked token dies on its very next request.
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/devices")
                .header("Authorization", format!("Bearer {device_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    // The list never leaks token hashes.
    let response = send_request(app.clone(), auth_request("GET", "/api/v1/devices")).await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(!text.contains("token_hash"), "no hash on the wire: {text}");
    assert!(
        text.contains("Test Phone"),
        "kicked device stays listed: {text}"
    );
}

/// The device list's Clear, on the rows a claim leaves behind: one device at a
/// time means a fresh claim retires the one it replaces, and Clear drops the
/// retired rows without touching the live device. Device tokens are refused —
/// device management stays operator-only.
#[tokio::test]
async fn test_device_purge_revoked_clears_only_revoked_rows() {
    let (event_tx, _event_rx) =
        tokio::sync::broadcast::channel::<std::sync::Arc<crate::event_bus::BusEvent>>(4);
    let (state, _workspace) = make_test_state_with_event_bus(event_tx).await;
    let app = build_rest_router(state);

    async fn claim(app: axum::Router, name: &str) -> serde_json::Value {
        let response =
            send_request(app.clone(), auth_request("POST", "/api/v1/pairing/code")).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let parsed: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let code = parsed["code"].as_str().unwrap().to_string();
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/pairing/claim")
                    .header("Content-Type", "application/json")
                    .body(Body::from(
                        serde_json::json!({ "code": code, "name": name }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    let first = claim(app.clone(), "First Phone").await;
    let first_id = first["device_id"].as_str().unwrap().to_string();
    let first_token = first["token"].as_str().unwrap().to_string();
    assert_eq!(
        first["replaced"],
        serde_json::json!([]),
        "the first claim retires nothing"
    );

    let second = claim(app.clone(), "Second Phone").await;
    let second_token = second["token"].as_str().unwrap().to_string();
    // One device at a time: the fresh claim retires the one it replaces.
    assert_eq!(
        second["replaced"],
        serde_json::json!([first_id]),
        "the second claim retires the first device"
    );

    // The retired token fails auth on its very next request.
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/devices")
                .header("Authorization", format!("Bearer {first_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    // A device token is a phone-profile client: no device management.
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/v1/devices/revoked")
                .header("Authorization", format!("Bearer {second_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    // Clear drops the retired row the claim left behind.
    let response = send_request(
        app.clone(),
        auth_request("DELETE", "/api/v1/devices/revoked"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let purged: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(purged["purged"], 1);

    // The live device survives; the kicked one is gone.
    let response = send_request(app.clone(), auth_request("GET", "/api/v1/devices")).await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("Second Phone"), "{text}");
    assert!(!text.contains("First Phone"), "{text}");

    // A second clear has nothing to drop — still a success.
    let response = send_request(app, auth_request("DELETE", "/api/v1/devices/revoked")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let purged: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(purged["purged"], 0);
}

/// The bulk Kick on the ledger a pre-one-at-a-time build leaves behind: every
/// live row retires in one sweep, the rows stay listed as retired (a kick is
/// an audit record until Clear), a second sweep revokes nothing, and a device
/// token cannot reach the sweep. This Mac's own credential is the master
/// token, not a device row, so the sweep never touches the caller.
#[tokio::test]
async fn test_device_kick_all_retires_every_live_row() {
    let (event_tx, _event_rx) =
        tokio::sync::broadcast::channel::<std::sync::Arc<crate::event_bus::BusEvent>>(4);
    let (state, _workspace) = make_test_state_with_event_bus(event_tx).await;
    let app = build_rest_router(state.clone());

    // Rows minted before the one-device-at-a-time rule: several live devices at
    // once, each with its own live registry entry.
    for id in ["legacy-a", "legacy-b", "legacy-c"] {
        state
            .runtime
            .devices()
            .record(runtime::memory::DeviceRecord {
                device_id: id.to_string(),
                name: "Browser".to_string(),
                token_hash: format!("hash-{id}"),
                created_at: chrono::Utc::now(),
                last_seen_at: None,
                last_ip: None,
                revoked_at: None,
            })
            .await
            .unwrap();
        state.device_registry.register(
            format!("hash-{id}"),
            crate::devices::DeviceIdentity {
                device_id: id.to_string(),
                name: "Browser".to_string(),
            },
            chrono::Utc::now() + chrono::Duration::days(1),
        );
    }

    let response = send_request(app.clone(), auth_request("DELETE", "/api/v1/devices")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let swept: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(swept["revoked"], 3, "every live row retires: {swept}");
    let mut ids: Vec<&str> = swept["device_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap())
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, ["legacy-a", "legacy-b", "legacy-c"]);

    // Retired, not deleted: the rows stay as the kick's audit trail.
    let response = send_request(app.clone(), auth_request("GET", "/api/v1/devices")).await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let listed: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let devices = listed["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 3);
    assert!(
        devices.iter().all(|device| !device["revoked_at"].is_null()),
        "no live row survives the sweep: {listed}"
    );

    // Nothing left to retire — a success that revokes nothing.
    let response = send_request(app.clone(), auth_request("DELETE", "/api/v1/devices")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let swept: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(swept["revoked"], 0);

    // A device token is a phone-profile client: the sweep is operator-only, so
    // the phone it holds stays paired.
    let response = send_request(app.clone(), auth_request("POST", "/api/v1/pairing/code")).await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let issued: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/pairing/claim")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "code": issued["code"], "name": "Phone" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let claimed: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let phone_token = claimed["token"].as_str().unwrap().to_string();
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/v1/devices")
                .header("Authorization", format!("Bearer {phone_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let response = send_request(app, auth_request("GET", "/api/v1/devices")).await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let listed: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let live: Vec<&serde_json::Value> = listed["devices"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|device| device["revoked_at"].is_null())
        .collect();
    assert_eq!(
        live.len(),
        1,
        "the refused sweep left the phone paired: {listed}"
    );
}

/// The browser composer's upload route: a pasted or picked file lands in the
/// session workspace's uploads spool and the staged absolute path comes back
/// — the exact shape the send path already accepts as an attachment. Unknown
/// sessions 404; unsupported extensions are a bad request with the same
/// "Supported attachments" copy the ingest path uses.
#[tokio::test]
async fn test_session_upload_route_spools_into_the_workspace() {
    use base64::Engine as _;
    let (state, _provider, _workspace_guard) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let workspace = tempfile::tempdir().unwrap();
    let session_id = "upload-route-session".to_string();
    state
        .runtime
        .store()
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    state
        .runtime
        .store()
        .update_session_metadata(&session_id, |meta| {
            shared::types::apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
        })
        .await
        .unwrap();

    let bytes = b"\x89PNG-bytes";
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    let response = send_request(
        app.clone(),
        json_request(
            "POST",
            format!("/api/v1/sessions/{session_id}/uploads"),
            Body::from(
                serde_json::json!({ "filename": "shot.png", "bytes_base64": encoded }).to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let stored: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let staged = stored["path"].as_str().unwrap().to_string();
    assert_eq!(stored["name"], "shot.png");
    assert_eq!(stored["mime_type"], "image/png");
    let staged_path = std::path::PathBuf::from(&staged);
    assert!(
        staged_path.starts_with(workspace.path().join(".oxagent").join("uploads")),
        "staged inside the session workspace: {staged}"
    );
    assert_eq!(std::fs::read(&staged_path).unwrap(), bytes);

    // The staged path attaches like any desktop pick: the send-shape ingest
    // accepts it (an image is copied under uploads with its own uuid).
    let response = send_request(
        app.clone(),
        json_request(
            "POST",
            format!("/api/v1/sessions/{session_id}/uploads"),
            Body::from(
                serde_json::json!({ "filename": "movie.mov", "bytes_base64": "aGk=" }).to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("Supported attachments"), "{text}");

    // An unknown session is the client's bug, not a 500.
    let response = send_request(
        app,
        json_request(
            "POST",
            "/api/v1/sessions/no-such-session/uploads",
            Body::from(
                serde_json::json!({ "filename": "shot.png", "bytes_base64": "aGk=" }).to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

/// Wrong, expired, and reused claim codes all fail identically; a burst of
/// failures from one peer trips the throttle.
#[tokio::test]
async fn test_device_pairing_claim_rejects_bad_codes() {
    let (event_tx, _event_rx) =
        tokio::sync::broadcast::channel::<std::sync::Arc<crate::event_bus::BusEvent>>(4);
    let (state, _workspace) = make_test_state_with_event_bus(event_tx).await;
    let app = build_rest_router(state);

    let claim = |app: axum::Router, code: String| async move {
        app.oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/pairing/claim")
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::json!({ "code": code }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
    };

    // No code issued at all.
    let response = claim(app.clone(), "000000".to_string()).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    // A real code works exactly once.
    let response = send_request(app.clone(), auth_request("POST", "/api/v1/pairing/code")).await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let parsed: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let code = parsed["code"].as_str().unwrap().to_string();

    let response = claim(app.clone(), code.clone()).await;
    assert_eq!(response.status(), StatusCode::OK);
    let response = claim(app.clone(), code).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "single use");
}

/// A router served without connect info has no peer address to bucket, but the
/// claim throttle must still bound the code space: the sixth bad code is
/// refused rather than being an unlimited attempt.
#[tokio::test]
async fn test_device_pairing_claim_throttles_without_a_peer_address() {
    let (event_tx, _event_rx) =
        tokio::sync::broadcast::channel::<std::sync::Arc<crate::event_bus::BusEvent>>(4);
    let (state, _workspace) = make_test_state_with_event_bus(event_tx).await;
    let app = build_rest_router(state);

    let claim = |app: axum::Router| async move {
        app.oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/pairing/claim")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "code": "000000" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap()
    };

    for attempt in 1..=5 {
        let response = claim(app.clone()).await;
        assert_eq!(
            response.status(),
            StatusCode::UNAUTHORIZED,
            "attempt {attempt} is a plain rejection"
        );
    }
    let response = claim(app.clone()).await;
    assert_eq!(
        response.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "the only unauthenticated /api/v1 route stays throttled with no peer address"
    );
}

// ── swarm-settings GET/PATCH ───────────────────────────────────────────

#[tokio::test]
async fn test_swarm_settings_get_returns_defaults() {
    use axum::http::StatusCode;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state);
    let response = send_request(app, auth_request("GET", "/api/v1/swarm-settings")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    // The config defaults are set in SwarmConfig::default().
    assert_eq!(json["default_on"], false);
    assert_eq!(json["default_workers"], 3);
    assert_eq!(json["max_workers"], 64);
    assert_eq!(json["default_approval_policy"], "workspace");
    assert_eq!(json["preserve_worktrees"], false);
    assert_eq!(
        json["wave_retention"], 100,
        "the durable trail starts bounded out of the box"
    );
}

#[tokio::test]
async fn session_stats_disabled_returns_feature_disabled_404() {
    use axum::http::StatusCode;

    let (state, _, _workspace) = make_test_state_with_provider_config(
        Vec::new(),
        "http://127.0.0.1:9/v1".to_string(),
        "upstream-secret".to_string(),
        false,
        shared::features::FeatureFlags {
            session_stats: false,
            ..shared::features::FeatureFlags::default()
        },
    )
    .await;
    let app = build_rest_router(state);
    let response = send_request(
        app,
        auth_request("GET", "/api/v1/sessions/any-session/stats"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(
        json["error"].as_str().unwrap().contains("session_stats"),
        "expected a feature-disabled error body, got: {json}"
    );
}

#[tokio::test]
async fn test_swarm_settings_patch_updates_and_persists() {
    use axum::body::Body;
    use axum::http::StatusCode;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "PATCH",
            "/api/v1/swarm-settings",
            Body::from(
                serde_json::json!({
                    "default_on": true,
                    "default_workers": 4,
                    "max_workers": 1500,
                    "default_approval_policy": "unattended",
                    "child_channel": false,
                    "wave_retention": 250,
                })
                .to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["default_on"], true);
    assert_eq!(json["default_workers"], 4);
    assert_eq!(json["default_approval_policy"], "unattended");
    assert_eq!(
        json["child_channel"], false,
        "sibling communication toggles off"
    );
    assert_eq!(json["wave_retention"], 250);
    assert_eq!(json["max_workers"], 1500);

    // The PATCH persisted to disk — reload and confirm.
    let reloaded = config::Config::load_from_path(state.config_path.as_ref().as_path()).unwrap();
    assert!(reloaded.swarm.default_on);
    assert_eq!(reloaded.swarm.default_workers, 4);
    assert_eq!(reloaded.swarm.max_workers, 1500);
    assert_eq!(
        reloaded.swarm.default_approval_policy,
        config::ApprovalPolicy::Unattended
    );
    assert!(!reloaded.swarm.child_channel);
}

#[tokio::test]
async fn test_swarm_settings_max_iterations_override_and_clear() {
    use axum::body::Body;
    use axum::http::StatusCode;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    // Unset out of the box: the child follows its worker profile's own budget.
    let response = send_request(app.clone(), auth_request("GET", "/api/v1/swarm-settings")).await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json["max_iterations"].is_null());

    let response = send_request(
        app.clone(),
        json_request(
            "PATCH",
            "/api/v1/swarm-settings",
            Body::from(serde_json::json!({ "max_iterations": 32 }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["max_iterations"], 32);
    let reloaded = config::Config::load_from_path(state.config_path.as_ref().as_path()).unwrap();
    assert_eq!(reloaded.swarm.max_iterations, Some(32));

    // `0` clears the override rather than capping every child at zero turns.
    let response = send_request(
        app,
        json_request(
            "PATCH",
            "/api/v1/swarm-settings",
            Body::from(serde_json::json!({ "max_iterations": 0 }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json["max_iterations"].is_null());
    let reloaded = config::Config::load_from_path(state.config_path.as_ref().as_path()).unwrap();
    assert_eq!(reloaded.swarm.max_iterations, None);
}

#[tokio::test]
async fn test_approval_can_save_only_a_routine_pending_command_prefix() {
    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let session = "save-prefix-session".to_string();
    let store = state.runtime.store();
    store
        .create_session(session.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    store
        .record_agent_run(test_run_row(
            "run-save-prefix",
            &session,
            "running",
            chrono::Utc::now(),
        ))
        .await
        .unwrap();
    for (reason, status) in [
        (
            "process_exec requested command execution. Audit warning: grants network access",
            StatusCode::BAD_REQUEST,
        ),
        ("process_exec requested command execution", StatusCode::OK),
    ] {
        let approval = shared::types::AgentCommandApproval::pending(
            session.clone(),
            "run-save-prefix",
            reason,
            "process_exec",
            "cargo test -p tools",
            reason,
        );
        let path = format!(
            "/api/v1/sessions/{session}/oxloop/approvals/{}",
            approval.id
        );
        store.upsert_agent_command_approval(approval).await.unwrap();
        let response = send_request(
            app.clone(),
            json_request(
                "POST",
                &path,
                Body::from(r#"{"approved":true,"save_prefix":true}"#),
            ),
        )
        .await;
        assert_eq!(response.status(), status);
        if status == StatusCode::OK {
            let json: serde_json::Value =
                serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                    .unwrap();
            assert!(json["prefix_save_error"].is_null(), "{json}");
            assert_eq!(json["approval"]["status"], "approved");
        }
    }
    let reloaded = config::Config::load_from_path(state.config_path.as_ref().as_path()).unwrap();
    assert_eq!(
        reloaded.security.approved_command_prefixes,
        ["cargo test -p tools"]
    );
}

#[tokio::test]
async fn test_command_prefix_settings_persist_and_reject_empty_patterns() {
    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    for (body, status) in [
        (
            r#"{"approved_command_prefixes":["cargo test"],"denied_command_prefixes":["git push"]}"#,
            StatusCode::OK,
        ),
        (
            r#"{"denied_command_prefixes":["*"]}"#,
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let response = send_request(
            app.clone(),
            json_request("PATCH", "/api/v1/security-settings", Body::from(body)),
        )
        .await;
        assert_eq!(response.status(), status);
    }
    let reloaded = config::Config::load_from_path(state.config_path.as_ref().as_path()).unwrap();
    assert_eq!(reloaded.security.approved_command_prefixes, ["cargo test"]);
    assert_eq!(reloaded.security.denied_command_prefixes, ["git push"]);
}

#[tokio::test]
async fn test_swarm_child_clock_settings_default_and_override() {
    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let response = send_request(app.clone(), auth_request("GET", "/api/v1/swarm-settings")).await;
    let json: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(json["child_wall_clock_seconds"], 3600);
    for (seconds, status) in [(90, StatusCode::OK), (0, StatusCode::BAD_REQUEST)] {
        let response = send_request(
            app.clone(),
            json_request(
                "PATCH",
                "/api/v1/swarm-settings",
                Body::from(format!(r#"{{"child_wall_clock_seconds":{seconds}}}"#)),
            ),
        )
        .await;
        assert_eq!(response.status(), status);
    }
    let reloaded = config::Config::load_from_path(state.config_path.as_ref().as_path()).unwrap();
    assert_eq!(reloaded.swarm.child_wall_clock_seconds, 90);
}

#[tokio::test]
async fn test_swarm_wave_budget_settings_default_and_override() {
    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let response = send_request(app.clone(), auth_request("GET", "/api/v1/swarm-settings")).await;
    let json: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(json["max_waves"], 64);
    for (waves, status) in [(12, StatusCode::OK), (0, StatusCode::BAD_REQUEST)] {
        let response = send_request(
            app.clone(),
            json_request(
                "PATCH",
                "/api/v1/swarm-settings",
                Body::from(format!(r#"{{"max_waves":{waves}}}"#)),
            ),
        )
        .await;
        assert_eq!(response.status(), status);
    }
    let reloaded = config::Config::load_from_path(state.config_path.as_ref().as_path()).unwrap();
    assert_eq!(reloaded.swarm.max_waves, 12);
}

#[tokio::test]
async fn test_security_settings_network_policy_patch() {
    use axum::body::Body;
    use axum::http::StatusCode;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let response = send_request(
        app.clone(),
        auth_request("GET", "/api/v1/security-settings"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let initial = json["network_policy"]["enabled"]
        .as_bool()
        .expect("the payload carries the policy as a boolean");
    let flipped = !initial;
    assert_eq!(
        initial,
        state
            .runtime
            .generation()
            .config
            .security
            .network_policy
            .enabled,
        "GET reports the live config, not a default"
    );

    let response = send_request(
        app.clone(),
        json_request(
            "PATCH",
            "/api/v1/security-settings",
            Body::from(serde_json::json!({ "network_policy": { "enabled": flipped } }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["network_policy"]["enabled"], flipped);
    let reloaded = config::Config::load_from_path(state.config_path.as_ref().as_path()).unwrap();
    assert_eq!(reloaded.security.network_policy.enabled, flipped);

    // An absent field leaves the stored value alone.
    let response = send_request(
        app,
        json_request("PATCH", "/api/v1/security-settings", Body::from("{}")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["network_policy"]["enabled"], flipped);
}

#[tokio::test]
async fn test_swarm_settings_patch_rejects_invalid_approval_policy() {
    use axum::body::Body;
    use axum::http::StatusCode;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state);
    let response = send_request(
        app,
        json_request(
            "PATCH",
            "/api/v1/swarm-settings",
            Body::from(serde_json::json!({ "default_approval_policy": "yolo" }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

/// R25: discard deletes the durable ref but the commit object —
/// and the receipt's `artifact_commit` — both survive, so a stale inspector
/// or a raw API call could cherry-pick discarded work right back onto the
/// workspace. Apply must refuse a discarded artifact with 409, BEFORE any
/// git operation (the test workspace is a plain temp dir, not a repo — a
/// gate that fired after the git reads would 500 instead of 409).
#[tokio::test]
async fn apply_rejects_a_discarded_swarm_artifact() {
    use axum::body::Body;
    use axum::http::StatusCode;

    let (event_tx, _event_rx) =
        tokio::sync::broadcast::channel::<std::sync::Arc<crate::event_bus::BusEvent>>(16);
    let (state, _workspace) = make_test_state_with_event_bus(event_tx).await;

    let parent = "s-r25-parent".to_string();
    let child = "s-r25-child".to_string();
    let run_id = "run-r25".to_string();
    {
        let memory = state.runtime.store().as_ref();
        memory
            .create_session(parent.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        memory
            .create_session(child.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        let now = chrono::Utc::now();
        memory
            .upsert_swarm_run(
                &run_id,
                &parent,
                "goal",
                "completed",
                2,
                "unattended",
                &now,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        memory
            .upsert_swarm_child(
                &run_id,
                &child,
                1,
                1,
                "grug",
                "task",
                "completed",
                None,
                None,
                "pending_review",
                None,
            )
            .await
            .unwrap();
        // The child's agent-run row (the receipt lookup keys off it) + a
        // receipt carrying the artifact metadata. The commit is a valid
        // hex SHA; the gate must fire before any git operation touches it.
        state
            .runtime
            .approvals()
            .store()
            .record_agent_run(runtime::memory::AgentRunRecord {
                final_message_id: None,
                harness_snapshot_id: None,
                thinking_style: None,
                reasoning_effort: None,
                run_id: "run-r25-child".to_string(),
                session_id: child.clone(),
                channel: "swarm_task".to_string(),
                user_id: None,
                model: "grug-model".to_string(),
                thread_id: child.clone(),
                route_mode: None,
                requested_agent: None,
                selected_agent: Some("grug".to_string()),
                status: "completed".to_string(),
                started_at: now,
                finished_at: Some(now),
                final_response: None,
                final_reasoning: None,
                error: None,
                total_tool_calls: 1,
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
        memory
            .upsert_flight_receipt(runtime::memory::FlightReceipt {
                receipt_id: "oxloop:run-r25-child".to_string(),
                kind: "oxloop".to_string(),
                run_id: "run-r25-child".to_string(),
                session_id: child.clone(),
                thread_id: child.clone(),
                route_mode: None,
                requested_agent: None,
                selected_agent: None,
                status: "succeeded".to_string(),
                outcome_reason: None,
                channel: Some("swarm_task".to_string()),
                user_id: None,
                model: None,
                trigger: None,
                workspace_path: None,
                branch_name: None,
                base_revision: None,
                head_revision: None,
                started_at: Some(now),
                finished_at: Some(now),
                duration_ms: Some(10),
                total_tool_calls: 1,
                verification_count: 0,
                verification_failed_count: 0,
                approval_count: 0,
                approval_denied_count: 0,
                changed_file_count: 1,
                changes_diff: None,
                final_response: None,
                final_reasoning: None,
                error: None,
                summary: None,
                prompt_tokens: 0,
                completion_tokens: 0,
                total_tokens: 0,
                metadata: serde_json::json!({
                    "swarm_run_id": run_id,
                    "child_index": 1,
                    "artifact_commit": "deadbeefdeadbeefdeadbeefdeadbeefdeadbeef",
                    "artifact_ref": format!("refs/oxmark/swarm/{run_id}/1"),
                    "integration_state": "discarded",
                }),
                created_at: now,
                updated_at: now,
                tool_calls: Vec::new(),
                command_approvals: Vec::new(),
                verifications: Vec::new(),
                files: Vec::new(),
                events: Vec::new(),
                skills: Vec::new(),
            })
            .await
            .unwrap();
    }

    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "POST",
            format!("/api/v1/sessions/{parent}/swarm/runs/{run_id}/children/1/apply"),
            Body::from(serde_json::json!({ "expected_head": "abc" }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(
        json.to_string().contains("discarded"),
        "the 409 must name the discarded state: {json}"
    );
}

/// R27: the per-run swarm SSE is live-only, so a child whose
/// `approval_requested` fired before the subscription attached (or whose
/// `approval_resolved` was lost) never renders its approval card from
/// events. The snapshot must derive `pending_approval` from the
/// authoritative `agent_command_approvals` broker row — created BEFORE the
/// activity event is emitted — so the 3s poll heals the card. Terminal
/// children never derive (an approval on a finished child can't be
/// actioned usefully).
#[tokio::test]
async fn swarm_run_snapshot_derives_pending_child_approval_from_broker_rows() {
    let (event_tx, _event_rx) =
        tokio::sync::broadcast::channel::<std::sync::Arc<crate::event_bus::BusEvent>>(16);
    let (state, _workspace) = make_test_state_with_event_bus(event_tx).await;

    let parent = "s-r27-parent".to_string();
    let live_child = "s-r27-live".to_string();
    let done_child = "s-r27-done".to_string();
    let run_id = "run-r27".to_string();
    {
        let memory = state.runtime.store().as_ref();
        memory
            .create_session(parent.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        memory
            .create_session(live_child.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        memory
            .create_session(done_child.clone(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        let now = chrono::Utc::now();
        memory
            .upsert_swarm_run(
                &run_id, &parent, "goal", "running", 2, "prompt", &now, None, None, None,
            )
            .await
            .unwrap();
        memory
            .upsert_swarm_child(
                &run_id,
                &live_child,
                1,
                1,
                "grug",
                "write the note",
                "started",
                None,
                None,
                "pending_review",
                None,
            )
            .await
            .unwrap();
        memory
            .upsert_swarm_child(
                &run_id,
                &done_child,
                1,
                2,
                "grug",
                "other task",
                "completed",
                None,
                None,
                "pending_review",
                None,
            )
            .await
            .unwrap();
        // Both children have pending broker rows; only the live one may
        // surface one — the completed child's row is stale debris (e.g. a
        // crash before resolution), never an actionable card. The rows
        // FK-reference agent_runs, so record the child run first.
        let now = chrono::Utc::now();
        for session in [&live_child, &done_child] {
            state
                .runtime
                .approvals()
                .store()
                .record_agent_run(runtime::memory::AgentRunRecord {
                    final_message_id: None,
                    harness_snapshot_id: None,
                    thinking_style: None,
                    reasoning_effort: None,
                    run_id: "run-r27-child".to_string(),
                    session_id: session.clone(),
                    channel: "swarm_task".to_string(),
                    user_id: None,
                    model: "grug-model".to_string(),
                    thread_id: session.clone(),
                    route_mode: None,
                    requested_agent: None,
                    selected_agent: Some("grug".to_string()),
                    status: "running".to_string(),
                    started_at: now,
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
        }
        for (session, call) in [(&live_child, "call-live"), (&done_child, "call-done")] {
            let approval = shared::types::AgentCommandApproval::pending(
                session.clone(),
                "run-r27-child",
                call,
                "workspace_patch",
                "create note.txt",
                "child mutation",
            )
            .with_arguments_json(
                serde_json::json!({ "operations": [{ "op": "create", "path": "note.txt", "content": "hi" }] }).to_string(),
            );
            state
                .runtime
                .approvals()
                .store()
                .upsert_agent_command_approval(approval)
                .await
                .unwrap();
        }
    }

    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        auth_request(
            "GET",
            format!("/api/v1/sessions/{parent}/swarm/runs/{run_id}"),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let children = json["children"].as_array().expect("children array");
    assert_eq!(children.len(), 2);

    let live = children
        .iter()
        .find(|c| c["child_index"] == 1)
        .expect("live child");
    let approval = &live["pending_approval"];
    assert!(
        approval.is_object(),
        "live child must derive its pending approval: {live}"
    );
    // The card's actionability contract: approvalId + childSessionId drive
    // the resolve handler's POST to the child's broker endpoint.
    assert_eq!(approval["toolName"], "workspace_patch");
    assert_eq!(approval["preview"], "create note.txt");
    assert!(approval["approvalId"]
        .as_str()
        .is_some_and(|id| !id.is_empty()));
    assert_eq!(approval["childSessionId"], live_child);
    assert_eq!(approval["child_session_id"], live_child);
    assert!(
        approval["argumentsJson"]
            .as_str()
            .is_some_and(|args| args.contains("note.txt")),
        "file-write approvals carry the raw patch so the approver sees the content: {approval}"
    );

    let done = children
        .iter()
        .find(|c| c["child_index"] == 2)
        .expect("completed child");
    assert!(
        done["pending_approval"].is_null(),
        "terminal children never surface a derived approval: {done}"
    );

    // A terminal RUN suppresses derivation even for a still-"started"
    // child row (cancel/crash flipped the run but left the child mid-
    // flight): the card's Approve would resolve a broker row no runner
    // is polling.
    {
        let memory = state.runtime.store().as_ref();
        let now = chrono::Utc::now();
        memory
            .update_swarm_run_status(&run_id, "cancelled", Some(&now), None, Some("shutdown"))
            .await
            .unwrap();
    }
    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        auth_request(
            "GET",
            format!("/api/v1/sessions/{parent}/swarm/runs/{run_id}"),
        ),
    )
    .await;
    // R28: the cancelled run carries a top-level `error` field (the
    // shutdown reason) — the snapshot must still be a 200 success.
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    for child in json["children"].as_array().expect("children array") {
        assert!(
            child["pending_approval"].is_null(),
            "terminal run must not surface derived approvals: {child}"
        );
    }
}

// ── swarm launch: planner fallback + worker roster ─────────────────────

/// A swarm-ready test state: the default `local` profile (role per
/// `local_role`) plus two Small Brains (`grug`, ``), all wired to
/// dead endpoints. The launch route resolves roles from config and answers
/// 202 before the spawned planner turn ever runs, so the dead endpoints
/// never block the assertions. The workspace guard rides back with the state:
/// the pool and the store are built on it, so it must outlive this call.
async fn make_swarm_launch_state(
    local_role: llm_providers::AgentRole,
) -> (TransportState, TempArtifact) {
    make_swarm_launch_state_with(move |config| {
        if let Some(local) = config.multi_agent.agents.get_mut("local") {
            local.role = local_role;
        }
    })
    .await
}

/// Variant of [`make_swarm_launch_state`] letting a test shape the config
/// (extra Big Brains, base URLs) before the pool is built from it.
async fn make_swarm_launch_state_with(
    customize: impl FnOnce(&mut config::Config),
) -> (TransportState, TempArtifact) {
    let workspace = new_temp_test_workspace("oxagent-swarm-launch");
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config.agent.model = "scripted-model".to_string();
    config.gateway.auth.token = Some(TEST_GATEWAY_TOKEN.to_string());
    if let Some(local) = config.multi_agent.agents.get_mut("local") {
        local.role = llm_providers::AgentRole::Big;
        local.provider.base_url = "http://127.0.0.1:9/v1".to_string();
        local.provider.model = "big-model".to_string();
    }
    for (id, model) in [("grug", "grug-model"), ("grug2", "grug2-model")] {
        let mut agent = config
            .multi_agent
            .agents
            .get("local")
            .cloned()
            .expect("default config has a local profile");
        agent.name = id.to_string();
        agent.role = llm_providers::AgentRole::Small;
        agent.provider.model = model.to_string();
        config.multi_agent.agents.insert(id.to_string(), agent);
    }
    customize(&mut config);
    let memory = persistent_store(&workspace).await;
    let agents = Arc::new(
        AgentPool::from_config(Arc::new(config.clone()), Arc::clone(&memory))
            .await
            .unwrap(),
    );
    let state = state_from_test_parts(
        Arc::new(config),
        new_temp_test_config_path("oxagent-swarm-launch-config"),
        memory,
        agents,
        Vec::new(),
        None,
    )
    .await;
    (state, workspace)
}

/// Bind a session to a fresh workspace directory so the swarm launch's
/// auto-bootstrap has something to git-initialize (sessions without a
/// project root are rejected fail-loud). The guard comes back with the call:
/// the launch reads the workspace long after this function returns, so dropping
/// it here would delete the directory the session is bound to.
async fn bind_swarm_launch_workspace(state: &TransportState, session_id: &str) -> TempArtifact {
    let session_id = &session_id.to_string();
    let workspace = new_temp_test_workspace("swarm-launch-ws");
    let memory = state.runtime.store().as_ref();
    memory.ensure_session(session_id).await;
    memory
        .update_session_metadata(session_id, |meta| {
            shared::types::apply_project_root(meta, Some(&workspace.to_string_lossy()));
        })
        .await
        .unwrap();
    workspace
}

#[tokio::test]
async fn swarm_launch_uses_the_selected_small_profile_as_planner() {
    // Any picked model leads: a session whose selected chat agent is marked
    // Small launches with THAT profile as the planner (no Big-Brain fallback),
    // and the default worker pool stays every Small-marked profile.
    let (state, _workspace) = make_swarm_launch_state(llm_providers::AgentRole::Big).await;
    let session_id = "swarm-fallback";
    let _workspace = new_temp_test_workspace("swarm-launch-ws");
    {
        let memory = state.runtime.store().as_ref();
        memory.ensure_session(&session_id.to_string()).await;
        memory
            .update_session_metadata(&session_id.to_string(), |meta| {
                runtime::agent::apply_selected_agent(meta, Some("grug"));
                shared::types::apply_project_root(meta, Some(&_workspace.to_string_lossy()));
            })
            .await
            .unwrap();
    }
    let app = build_rest_router(state);
    let (status, json) = contract_request(
        app,
        "POST",
        &format!("/api/v1/sessions/{session_id}/swarm"),
        Some(serde_json::json!({"goal": "ship it"})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "launch body: {json}");
    assert_eq!(
        json["planner"], "grug",
        "the picked Small-role profile leads the swarm: {json}"
    );
    assert_eq!(
        json["workers"].as_array().map(Vec::len),
        Some(2),
        "default roster is every Small-marked profile: {json}"
    );
}

#[tokio::test]
async fn swarm_launch_rejections_leave_the_session_reusable() {
    use serde_json::json;
    let (state, _root) = make_swarm_launch_state(llm_providers::AgentRole::Big).await;
    let session = "swarm-rejected".to_string();
    let _workspace = bind_swarm_launch_workspace(&state, &session).await;
    let app = build_rest_router(state.clone());
    let route = format!("/api/v1/sessions/{session}/swarm");
    for mut body in [
        json!({"sandbox_mode":"full-access", "approval_policy":"prompt"}),
        json!({"sandbox_mode":"invalid"}),
        json!({"approval_policy":"invalid"}),
        json!({"apply_policy":"invalid"}),
        json!({"workers":["missing"]}),
        json!({"workers":["grug2"], "worker_reasoning":{"missing":"low"}}),
        json!({"workers":["grug2"], "worker_reasoning":{"grug2":"invalid"}}),
    ] {
        body["goal"] = json!("reject me");
        let (status, response) = contract_request(app.clone(), "POST", &route, Some(body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");
        let tickets = state.runtime.runs().session_runs(&session).await.unwrap();
        let rows = state
            .runtime
            .durable_runs()
            .swarm_runs_for_session(&session, 1)
            .await
            .unwrap();
        let metadata = state
            .runtime
            .store()
            .get_session_metadata(&session)
            .await
            .unwrap();
        assert_eq!(
            (
                tickets.len(),
                rows.len(),
                shared::types::swarm_tools_override(&metadata)
            ),
            (0, 0, None),
            "{response}"
        );
    }
    let (status, response) =
        contract_request(app, "POST", &route, Some(json!({"goal":"retry"}))).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{response}");
}

#[tokio::test]
async fn swarm_launch_worker_roster_takes_any_live_profile() {
    // An explicit `workers` list narrows the delegation pool; any configured
    // profile of any role is eligible (role is a preference hint).
    let (state, _workspace) = make_swarm_launch_state(llm_providers::AgentRole::Big).await;
    let session_id = "swarm-roster";
    let _workspace = bind_swarm_launch_workspace(&state, session_id).await;
    let big_session = "swarm-roster-big";
    let _big_workspace = bind_swarm_launch_workspace(&state, big_session).await;
    let app = build_rest_router(state);
    let (status, json) = contract_request(
        app.clone(),
        "POST",
        &format!("/api/v1/sessions/{session_id}/swarm"),
        Some(serde_json::json!({"goal": "ship it", "workers": ["grug2"]})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "launch body: {json}");
    assert_eq!(
        json["workers"],
        serde_json::json!(["grug2"]),
        "workers roster honors the request: {json}"
    );

    // A Big-marked profile is a legitimate worker too.
    let (status, json) = contract_request(
        app,
        "POST",
        &format!("/api/v1/sessions/{big_session}/swarm"),
        Some(serde_json::json!({"goal": "ship it", "workers": ["local"]})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "launch body: {json}");
    assert_eq!(
        json["workers"],
        serde_json::json!(["local"]),
        "a Big-role profile can be a worker: {json}"
    );
}

#[tokio::test]
async fn grug_roster_patch_persists_worker_count_and_bound_checks_it() {
    // The worker-slot dial persists on the session roster so delegated waves
    // (chat-path and implicit launches) read the number the knob shows. The
    // route validates against the live `[swarm] max_workers`.
    let (state, _workspace) = make_swarm_launch_state(llm_providers::AgentRole::Big).await;
    let session_id = "grug-roster-worker-count";
    let _workspace = bind_swarm_launch_workspace(&state, session_id).await;
    let app = build_rest_router(state);

    let (status, json) = contract_request(
        app.clone(),
        "PATCH",
        &format!("/api/v1/sessions/{session_id}/grug-roster"),
        Some(serde_json::json!({"roster": {"worker_count": 24}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "patch body: {json}");
    assert_eq!(json["roster"]["worker_count"], serde_json::json!(24));

    let (status, json) = contract_request(
        app.clone(),
        "GET",
        &format!("/api/v1/sessions/{session_id}/grug-roster"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "get body: {json}");
    assert_eq!(
        json["roster"]["worker_count"],
        serde_json::json!(24),
        "the count reads back from the stored roster: {json}"
    );

    for bad in [0, 65] {
        let (status, json) = contract_request(
            app.clone(),
            "PATCH",
            &format!("/api/v1/sessions/{session_id}/grug-roster"),
            Some(serde_json::json!({"roster": {"worker_count": bad}})),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "worker_count {bad}: {json}"
        );
        assert!(
            json.to_string().contains("roster.worker_count"),
            "the error names the axis: {json}"
        );
    }
}

#[tokio::test]
async fn swarm_launch_without_worker_count_uses_the_session_roster_count() {
    // An implicit launch (no worker_count in the body) sizes from the
    // session's saved roster count before the global default, so the dial
    // matches the launch's persisted width.
    let (state, _workspace) = make_swarm_launch_state(llm_providers::AgentRole::Big).await;
    let session_id = "swarm-roster-count";
    let _workspace = bind_swarm_launch_workspace(&state, session_id).await;
    let read_back = state.clone();
    let app = build_rest_router(state);
    let (status, json) = contract_request(
        app.clone(),
        "PATCH",
        &format!("/api/v1/sessions/{session_id}/grug-roster"),
        Some(serde_json::json!({"roster": {"worker_count": 5}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "patch body: {json}");
    let (status, json) = contract_request(
        app,
        "POST",
        &format!("/api/v1/sessions/{session_id}/swarm"),
        Some(serde_json::json!({"goal": "ship it"})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "launch body: {json}");
    let run_id = json["swarm_run_id"].as_str().expect("run id echoed");
    let row = read_back
        .runtime
        .durable_runs()
        .swarm_run(run_id)
        .await
        .expect("run row readable")
        .expect("run row persisted at 202 time");
    assert_eq!(
        row.worker_count, 5,
        "the session roster's worker_count reaches the persisted launch"
    );
}

#[tokio::test]
async fn grug_roster_patch_takes_any_profile_and_arms_full_access_children() {
    // The composer's roster picks name ANY configured profile — a Big Brain
    // is a legitimate subagent when the session says so — and the
    // full-access arm stores verbatim (the chat binding re-checks the
    // parent's Full Access posture). Unknown names stay a 400.
    let (state, _workspace) = make_swarm_launch_state(llm_providers::AgentRole::Big).await;
    let session_id = "grug-roster-patch";
    let _workspace = bind_swarm_launch_workspace(&state, session_id).await;
    let app = build_rest_router(state);

    // A Big-marked profile joins the roster.
    let (status, json) = contract_request(
        app.clone(),
        "PATCH",
        &format!("/api/v1/sessions/{session_id}/grug-roster"),
        Some(serde_json::json!({"roster": {"workers": ["local", "grug"]}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "patch body: {json}");
    assert_eq!(
        json["roster"]["workers"],
        serde_json::json!(["grug", "local"]),
        "the roster stores the picks sorted: {json}"
    );

    // The arm axis merges without touching the stored workers.
    let (status, json) = contract_request(
        app.clone(),
        "PATCH",
        &format!("/api/v1/sessions/{session_id}/grug-roster"),
        Some(serde_json::json!({"roster": {"full_access_children": true}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "patch body: {json}");
    let (status, json) = contract_request(
        app.clone(),
        "GET",
        &format!("/api/v1/sessions/{session_id}/grug-roster"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "get body: {json}");
    assert_eq!(
        json["roster"]["full_access_children"],
        serde_json::json!(true)
    );
    assert_eq!(
        json["roster"]["workers"],
        serde_json::json!(["grug", "local"]),
        "an omitted axis keeps the stored value: {json}"
    );
    assert_eq!(
        json["available_workers"],
        serde_json::json!(["grug", "grug2", "local"]),
        "the pickable universe is every configured profile, sorted: {json}"
    );

    // Unknown names are still rejected.
    let (status, json) = contract_request(
        app,
        "PATCH",
        &format!("/api/v1/sessions/{session_id}/grug-roster"),
        Some(serde_json::json!({"roster": {"workers": ["nope"]}})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "unknown profile: {json}");
    assert!(
        json["error"]
            .as_str()
            .unwrap()
            .contains("not a configured profile"),
        "the error names the pickable universe: {json}"
    );
}

#[tokio::test]
async fn swarm_launch_rejects_unknown_worker() {
    let (state, _workspace) = make_swarm_launch_state(llm_providers::AgentRole::Big).await;
    let session_id = "swarm-bad-worker";
    let _workspace = bind_swarm_launch_workspace(&state, session_id).await;
    let app = build_rest_router(state);
    let (status, json) = contract_request(
        app,
        "POST",
        &format!("/api/v1/sessions/{session_id}/swarm"),
        Some(serde_json::json!({"goal": "ship it", "workers": ["nope"]})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body: {json}");
    assert!(
        json.to_string().contains("nope"),
        "error names the bad entry: {json}"
    );
}

#[tokio::test]
async fn swarm_launch_stamps_the_session_swarm_tools_override() {
    // The per-session gate holds swarm_spawn/swarm_apply out of normal
    // chats' cached prefixes by default; a launch is the explicit opt-in
    // and must stamp `oxmark.swarm_tools` so the planner (and follow-up
    // waves on this session) can dispatch them.
    let (state, _workspace) = make_swarm_launch_state(llm_providers::AgentRole::Big).await;
    let session_id = "swarm-stamped";
    let _workspace = bind_swarm_launch_workspace(&state, session_id).await;
    let read_back = state.clone();
    let app = build_rest_router(state);
    let (status, json) = contract_request(
        app,
        "POST",
        &format!("/api/v1/sessions/{session_id}/swarm"),
        Some(serde_json::json!({"goal": "ship it"})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "launch body: {json}");
    let metadata = read_back
        .runtime
        .store()
        .get_session_metadata(&session_id.to_string())
        .await
        .expect("session metadata readable after launch");
    assert_eq!(
        shared::types::swarm_tools_override(&metadata),
        Some(true),
        "launch admits the swarm tools into this session's surface"
    );
}

#[tokio::test]
async fn swarm_launch_without_worker_count_persists_the_three_up_default() {
    // The 3-up audit default (docs/grug-swarm.md): a launch
    // body that omits `worker_count` picks up `[swarm] default_workers` (= 3
    // now), not the clamp floor. The clamp floor of 2 only applies to an
    // explicit lower request.
    let (state, _workspace) = make_swarm_launch_state(llm_providers::AgentRole::Big).await;
    let session_id = "swarm-default-count";
    let _workspace = bind_swarm_launch_workspace(&state, session_id).await;
    let read_back = state.clone();
    let app = build_rest_router(state);
    let (status, json) = contract_request(
        app,
        "POST",
        &format!("/api/v1/sessions/{session_id}/swarm"),
        Some(serde_json::json!({"goal": "ship it"})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "launch body: {json}");
    let run_id = json["swarm_run_id"].as_str().expect("run id echoed");
    let row = read_back
        .runtime
        .durable_runs()
        .swarm_run(run_id)
        .await
        .expect("run row readable")
        .expect("run row persisted at 202 time");
    assert_eq!(
        row.worker_count, 3,
        "the configured 3-up default reaches the persisted launch"
    );
}

#[tokio::test]
async fn swarm_launch_with_explicit_single_worker_is_persisted_as_one() {
    // The single-child swarm is a first-class shape (measured fastest and
    // green on bounded feature work): an explicit `worker_count: 1` must
    // reach the launch — only the implicit default floors at 2.
    let (state, _workspace) = make_swarm_launch_state(llm_providers::AgentRole::Big).await;
    let session_id = "swarm-single-count";
    let _workspace = bind_swarm_launch_workspace(&state, session_id).await;
    let read_back = state.clone();
    let app = build_rest_router(state);
    let (status, json) = contract_request(
        app,
        "POST",
        &format!("/api/v1/sessions/{session_id}/swarm"),
        Some(serde_json::json!({"goal": "ship it", "worker_count": 1})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "launch body: {json}");
    let run_id = json["swarm_run_id"].as_str().expect("run id echoed");
    let row = read_back
        .runtime
        .durable_runs()
        .swarm_run(run_id)
        .await
        .expect("run row readable")
        .expect("run row persisted at 202 time");
    assert_eq!(
        row.worker_count, 1,
        "an explicit single-worker launch must not be clamped to the default floor"
    );
}

#[tokio::test]
async fn launch_skips_a_dead_planner_after_probe_failure() {
    // Phase 3a (docs/grug-swarm.md): the explicit primary
    // planner's endpoint is dead; the pre-flight probe skips it and the
    // live Big Brain takes the first (failing) planning turn. The order the
    // planners were tried in is the probe's receipt: without it the dead
    // primary would bill its full provider-timeout turn first.
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    // A live /v1/models endpoint: enough for health_check to answer true.
    // The planner TURN against this mock still fails (it has no chat
    // completion) — the assertion is on the order the ladder was tried in.
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let mut buf = [0u8; 4096];
            let _ =
                tokio::time::timeout(std::time::Duration::from_millis(500), socket.read(&mut buf))
                    .await;
            let body = "[]";
            let _ = socket
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await;
            let _ = socket.shutdown().await;
        }
    });
    let (state, _workspace) = make_swarm_launch_state_with(|config| {
        let mut live = config
            .multi_agent
            .agents
            .get("local")
            .cloned()
            .expect("local profile");
        live.name = "aaa-live-planner".to_string();
        live.role = llm_providers::AgentRole::Big;
        live.provider.base_url = format!("http://{addr}/v1");
        live.provider.model = "live-model".to_string();
        config
            .multi_agent
            .agents
            .insert("aaa-live-planner".to_string(), live);
    })
    .await;
    let session_id = "swarm-probe-skip";
    let _workspace = bind_swarm_launch_workspace(&state, session_id).await;
    let read_back = state.clone();
    let app = build_rest_router(state);
    let (status, json) = contract_request(
        app.clone(),
        "POST",
        &format!("/api/v1/sessions/{session_id}/swarm"),
        Some(serde_json::json!({"goal": "ship it", "agent": "local"})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "launch body: {json}");
    let run_id = json["swarm_run_id"]
        .as_str()
        .expect("run id echoed")
        .to_string();

    // Wait for the supervised run to terminal-state, then read the persisted
    // planners_tried order.
    let mut result = None;
    for _ in 0..600 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        if let Ok(Some(row)) = read_back.runtime.durable_runs().swarm_run(&run_id).await {
            if ["completed", "failed", "cancelled", "interrupted"].contains(&row.status.as_str()) {
                result = row.result_json;
                break;
            }
        }
    }
    let result = result.expect("run finalized within the wait window");
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    let planners_tried: Vec<&str> = result["planners_tried"]
        .as_array()
        .map(|array| {
            array
                .iter()
                .filter_map(|value| value.as_str())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    assert_eq!(
        planners_tried.first(),
        Some(&"aaa-live-planner"),
        "the probe must skip the dead primary so the live planner turns first: {result}"
    );
    assert!(
        planners_tried.contains(&"local"),
        "the dead primary is still tried after the live one fails: {result}"
    );
}

#[tokio::test]
async fn test_swarm_tools_route_round_trips() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let session_id = "swarm-tools-route";
    {
        let memory = state.runtime.store();
        memory.ensure_session(&session_id.to_string()).await;
    }
    let app = build_rest_router(state.clone());
    let route = format!("/api/v1/sessions/{session_id}/swarm-tools");
    let request = |method: &str, body: Option<serde_json::Value>| {
        let builder = Request::builder()
            .method(method)
            .uri(route.clone())
            .header("Authorization", TEST_AUTH_HEADER)
            .header("content-type", "application/json");
        match body {
            Some(value) => builder.body(Body::from(value.to_string())),
            None => builder.body(Body::empty()),
        }
        .unwrap()
    };

    // Default read: no override — the gate holds the tools out.
    let response = app.clone().oneshot(request("GET", None)).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let value: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(value["swarm_tools"], serde_json::Value::Null);
    assert_eq!(value["default"], false);

    // Enable → reads back true; disable → key removed, reads back null.
    let response = app
        .clone()
        .oneshot(request(
            "PATCH",
            Some(serde_json::json!({"swarm_tools": true})),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let value: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(value["updated"], true);
    assert_eq!(value["previous"], serde_json::Value::Null);
    assert_eq!(value["swarm_tools"], true);

    let response = app
        .clone()
        .oneshot(request(
            "PATCH",
            Some(serde_json::json!({"swarm_tools": false})),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let response = app.oneshot(request("GET", None)).await.unwrap();
    let value: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(value["swarm_tools"], serde_json::Value::Null);
}

#[tokio::test]
async fn swarm_launch_accepts_a_small_only_fleet() {
    // With every profile marked Small, the selected/default profile still
    // leads and the default worker pool is every live profile.
    let (state, _workspace) = make_swarm_launch_state(llm_providers::AgentRole::Small).await;
    let session_id = "swarm-all-small";
    let _workspace = bind_swarm_launch_workspace(&state, session_id).await;
    let app = build_rest_router(state);
    let (status, json) = contract_request(
        app,
        "POST",
        &format!("/api/v1/sessions/{session_id}/swarm"),
        Some(serde_json::json!({"goal": "ship it"})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "body: {json}");
    assert_eq!(json["planner"], "local", "planner is the resolved profile");
    assert_eq!(
        json["workers"],
        serde_json::json!(["grug", "grug2", "local"]),
        "all Small-marked profiles form the default crew: {json}"
    );
}

// ── per-run snapshot + cancel ───────────────────────────────────────────

/// Helper: seed the durable run row for snapshot and cancel tests without
/// launching a full Big-Brain turn.
async fn insert_test_run(
    state: &TransportState,
    swarm_run_id: &str,
    session_id: &str,
    status: session_api::SwarmRunStatus,
) {
    let started_at = chrono::Utc::now();
    let memory = state.runtime.store().as_ref();
    memory.ensure_session(&session_id.to_string()).await;
    let status = match status {
        session_api::SwarmRunStatus::Queued => "queued",
        session_api::SwarmRunStatus::Running => "running",
        session_api::SwarmRunStatus::Completed => "completed",
        session_api::SwarmRunStatus::Failed => "failed",
        session_api::SwarmRunStatus::Cancelled => "cancelled",
        session_api::SwarmRunStatus::Interrupted => "interrupted",
    };
    memory
        .upsert_swarm_run(
            swarm_run_id,
            session_id,
            "test goal",
            status,
            4,
            "workspace",
            &started_at,
            None,
            None,
            None,
        )
        .await
        .expect("persist test swarm run");
}

#[tokio::test]
async fn test_get_swarm_run_returns_snapshot() {
    use axum::http::StatusCode;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    {
        let memory = state.runtime.store().as_ref();
        memory
            .create_session("big-1".to_string(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
    }
    insert_test_run(
        &state,
        "run-1",
        "big-1",
        session_api::SwarmRunStatus::Running,
    )
    .await;
    let app = build_rest_router(state);
    let response = send_request(
        app,
        auth_request("GET", "/api/v1/sessions/big-1/swarm/runs/run-1"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["swarm_run_id"], "run-1");
    assert_eq!(json["session_id"], "big-1");
    assert_eq!(json["status"], "running");
    assert_eq!(json["worker_count"], 4);
    assert_eq!(json["goal"], "test goal");
}

#[tokio::test]
async fn test_get_wave_board_empty_waves_for_live_session_and_404_unknown() {
    // The operator's read side of the wave board: a live session with no
    // wave in flight answers 200 with empty `waves` (a valid polled
    // state — the registry only holds running waves); an unknown session
    // 404s like the other session-scoped routes. Note content is pinned
    // by the registry's own snapshot test in the swarm crate.
    use axum::body::Body;
    use axum::http::StatusCode;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    {
        let memory = state.runtime.store().as_ref();
        memory
            .create_session("big-1".to_string(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
    }
    let app = build_rest_router(state);
    let response = send_request(
        app,
        auth_request("GET", "/api/v1/sessions/big-1/swarm/board"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["session_id"], "big-1");
    assert_eq!(
        json["waves"].as_array().map(Vec::len),
        Some(0),
        "no wave live — empty is a valid polled state"
    );

    let (state2, _, _workspace2) = make_test_state_with_responses(Vec::new()).await;
    let app2 = build_rest_router(state2);
    let response = app2
        .oneshot(
            Request::builder()
                .uri("/api/v1/sessions/never-made/swarm/board")
                .header("Authorization", TEST_AUTH_HEADER)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_get_wave_board_serves_durable_history_when_no_wave_is_live() {
    // Post-run the live registry is empty (the wave's registration drops
    // at drain), but the wave's notes persist at drain — the board read
    // must serve that trail, marked `historical`, so the #747 feed shows
    // a completed run's coordination trail + steers instead of going
    // dead. The response shape otherwise matches the live snapshot.
    use axum::http::StatusCode;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    {
        let memory = state.runtime.store().as_ref();
        memory
            .create_session(
                "big-hist".to_string(),
                shared::types::SessionMetadata::new(),
            )
            .await
            .unwrap();
        memory
            .replace_swarm_wave_notes(
                "big-hist",
                2,
                vec![
                    runtime::memory::sqlite::SwarmWaveNoteInput {
                        seq: 1,
                        author: "worker 1 (small)".to_string(),
                        message: "claiming src/parser.rs".to_string(),
                        at: chrono::Utc::now(),
                    },
                    runtime::memory::sqlite::SwarmWaveNoteInput {
                        seq: 2,
                        author: "operator (steer)".to_string(),
                        message: "prioritize the parser".to_string(),
                        at: chrono::Utc::now(),
                    },
                ],
            )
            .await
            .unwrap();
    }
    let app = build_rest_router(state);
    let response = send_request(
        app,
        auth_request("GET", "/api/v1/sessions/big-hist/swarm/board"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["historical"], true, "no live wave — trail from disk");
    let waves = json["waves"].as_array().expect("array");
    assert_eq!(waves.len(), 1);
    assert_eq!(waves[0]["wave"], 2, "historical wave index, not an ordinal");
    let notes = waves[0]["notes"].as_array().expect("array");
    assert_eq!(notes.len(), 2);
    assert_eq!(notes[0]["author"], "worker 1 (small)");
    assert_eq!(notes[1]["message"], "prioritize the parser");
}

/// Session-scoped swarm resources hide other sessions' data behind the same
/// plain 404 as a missing resource — existence is never disclosed across
/// sessions, on every route that keys a swarm resource by (session, run).
/// One seeded state + one table drives the (route, probe) cases.
#[tokio::test]
async fn test_swarm_session_scoping_404s_are_indistinguishable_from_missing() {
    use axum::http::StatusCode;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    {
        let memory = state.runtime.store().as_ref();
        for id in ["big-1", "big-2"] {
            memory
                .create_session(id.to_string(), shared::types::SessionMetadata::new())
                .await
                .unwrap();
        }
    }
    // run-1 (with child 1) belongs to big-1 only.
    insert_test_run_with_children(&state, "run-1", "big-1", &["child-1"]).await;

    let app = build_rest_router(state);
    let cases = [
        ("unknown run", "/api/v1/sessions/big-1/swarm/runs/nope"),
        (
            "foreign session's run",
            "/api/v1/sessions/big-2/swarm/runs/run-1",
        ),
        (
            "unknown run's child artifact",
            "/api/v1/sessions/big-1/swarm/runs/nope/children/1/artifact",
        ),
        (
            "foreign session's child artifact",
            "/api/v1/sessions/big-2/swarm/runs/run-1/children/1/artifact",
        ),
        (
            "unknown session's progress stream",
            "/api/v1/sessions/never-existed/swarm/progress",
        ),
    ];
    for (reason, uri) in cases {
        let response = send_request(app.clone(), auth_request("GET", uri)).await;
        assert_eq!(
            response.status(),
            StatusCode::NOT_FOUND,
            "{reason} must be indistinguishable from missing"
        );
    }
}

#[tokio::test]
async fn test_cancel_swarm_run_flips_status_and_returns_cancelled() {
    use axum::http::StatusCode;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    {
        let memory = state.runtime.store().as_ref();
        memory
            .create_session("big-1".to_string(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
    }
    insert_test_run(
        &state,
        "run-1",
        "big-1",
        session_api::SwarmRunStatus::Running,
    )
    .await;
    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        auth_request("POST", "/api/v1/sessions/big-1/swarm/runs/run-1/cancel"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["status"], "cancelled");
}

#[tokio::test]
async fn test_cancel_swarm_run_idempotent_on_terminal() {
    use axum::http::StatusCode;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    {
        let memory = state.runtime.store().as_ref();
        memory
            .create_session("big-1".to_string(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
    }
    // Insert a run that already finished.
    insert_test_run(
        &state,
        "run-1",
        "big-1",
        session_api::SwarmRunStatus::Completed,
    )
    .await;
    let app = build_rest_router(state);
    let response = send_request(
        app,
        auth_request("POST", "/api/v1/sessions/big-1/swarm/runs/run-1/cancel"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    // Idempotent — returns the existing terminal status, not "cancelled".
    assert_eq!(json["status"], "completed");
}

// ── per-run events SSE ──────────────────────────────────────────────────

/// End-to-end test of the per-run swarm events stream: the run's stream
/// forwards this run's frames — the planner's `AgentActivityEvent` envelope
/// (`swarm: null`), a child's envelope keyed on `swarm.swarm_run_id`, and
/// this run's `swarm.progress` — drops another run's frames, and closes on
/// the terminal `swarm.completed`. Complements the pure-filter tests in
/// swarm_routes.rs by exercising the durable-run gate + SSE framing end to
/// end.
#[tokio::test]
async fn test_swarm_run_events_stream_forwards_activity_and_closes() {
    use axum::http::StatusCode;

    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let (event_tx, _event_rx) =
            tokio::sync::broadcast::channel::<std::sync::Arc<crate::event_bus::BusEvent>>(16);
        let (state, _workspace) = make_test_state_with_event_bus(event_tx.clone()).await;
        {
            let memory = state.runtime.store().as_ref();
            memory
                .create_session("big-1".to_string(), shared::types::SessionMetadata::new())
                .await
                .unwrap();
            // The per-run stream 404s unless the run row exists for the session.
            memory
                .upsert_swarm_run(
                    "run-1",
                    "big-1",
                    "build it",
                    "running",
                    4,
                    "unattended",
                    &chrono::Utc::now(),
                    None,
                    None,
                    None,
                )
                .await
                .unwrap();
        }

        let (event_tx, request_task) = open_sse_stream(
            event_tx,
            state,
            "/api/v1/sessions/big-1/swarm/runs/run-1/events",
            &[],
        )
        .await;

        // The planner's live reasoning delta, serialized the way the launch
        // sink serializes it: the full envelope under `oxloop.event`, parent
        // scalars, `swarm: null`.
        let parent = shared::activity::AgentActivityEvent {
            transcript_attempt: None,
            schema_version: shared::activity::AGENT_ACTIVITY_SCHEMA_VERSION,
            sequence: 1,
            session_id: "big-1".into(),
            run_id: "run-1".into(),
            parent_session_id: None,
            swarm: None,
            timestamp: chrono::Utc::now(),
            activity: serde_json::from_value(serde_json::json!({
                "type": "reasoning_delta",
                "delta": "decomposing",
                "accumulated": "decomposing"
            }))
            .expect("valid activity"),
            durable: false,
        };
        event_tx
            .send(std::sync::Arc::new(crate::event_bus::BusEvent::new(
                crate::protocol::GatewayMessage::event(
                    crate::protocol::events::OXLOOP_EVENT,
                    serde_json::to_value(&parent).unwrap(),
                ),
            )))
            .unwrap();

        // A child's tool_started, the way the runtime hub forwards it: child
        // session/run scalars, SwarmChildRef stamped with the swarm run id —
        // the child frame is keyed on `swarm.swarm_run_id`, not on the
        // (child) session id.
        let child = shared::activity::AgentActivityEvent {
            transcript_attempt: None,
            schema_version: shared::activity::AGENT_ACTIVITY_SCHEMA_VERSION,
            sequence: 3,
            session_id: "child-sess-1".into(),
            run_id: "child-run-1".into(),
            parent_session_id: Some("big-1".into()),
            swarm: Some(shared::activity::SwarmChildRef {
                swarm_run_id: "run-1".into(),
                wave_index: 1,
                child_index: 2,
                worker_slot: 2,
                profile_id: "grug".into(),
            }),
            timestamp: chrono::Utc::now(),
            activity: serde_json::from_value(serde_json::json!({
                "type": "tool_started",
                "tool_call_id": "tc-9",
                "tool_name": "apply_patch",
                "summary": "Patching src/mod_b.py"
            }))
            .expect("valid activity"),
            durable: false,
        };
        event_tx
            .send(std::sync::Arc::new(crate::event_bus::BusEvent::new(
                crate::protocol::GatewayMessage::event(
                    crate::protocol::events::OXLOOP_EVENT,
                    serde_json::to_value(&child).unwrap(),
                ),
            )))
            .unwrap();

        // A progress event for a DIFFERENT run — must be dropped.
        event_tx
            .send(std::sync::Arc::new(crate::event_bus::BusEvent::new(
                crate::protocol::GatewayMessage::event(
                    crate::protocol::events::SWARM_PROGRESS,
                    serde_json::json!({
                        "swarm_run_id": "run-other",
                        "session_id": "big-1",
                        "phase": "started",
                    }),
                ),
            )))
            .unwrap();

        // A progress event for run-1 — should be forwarded.
        event_tx
            .send(std::sync::Arc::new(crate::event_bus::BusEvent::new(
                crate::protocol::GatewayMessage::event(
                    crate::protocol::events::SWARM_PROGRESS,
                    serde_json::json!({
                        "swarm_run_id": "run-1",
                        "session_id": "big-1",
                        "wave_index": 1,
                        "phase": "started",
                        "child_index": 1,
                        "wave_size": 2,
                        "specialist": "researcher",
                        "task_preview": "investigate",
                    }),
                ),
            )))
            .unwrap();

        // The terminal event for run-1 — forwarded, then stream closes.
        event_tx
            .send(std::sync::Arc::new(crate::event_bus::BusEvent::new(
                crate::protocol::GatewayMessage::event(
                    crate::protocol::events::SWARM_COMPLETED,
                    serde_json::json!({
                        "swarm_run_id": "run-1",
                        "session_id": "big-1",
                        "status": "completed",
                        "tokens_used": 4200,
                    }),
                ),
            )))
            .unwrap();

        let (status, text) = sse_text(request_task).await;
        assert_eq!(status, StatusCode::OK);

        // Both activity envelopes streamed through, then the run's progress,
        // then the terminal closed the stream. The foreign run's frame never
        // appears.
        let frames: Vec<usize> = text
            .match_indices("event: oxloop.event")
            .map(|(idx, _)| idx)
            .collect();
        assert_eq!(frames.len(), 2, "parent + child activity frames");
        assert!(text.contains("reasoning_delta"), "parent delta forwarded");
        assert!(
            text.contains("Patching src/mod_b.py"),
            "child payload forwarded"
        );
        assert!(!text.contains("run-other"), "foreign-run frame dropped");
        let progress_idx = text.find("event: swarm.progress").expect("progress frame");
        let completed_idx = text
            .find("event: swarm.completed")
            .expect("completed frame");
        assert!(
            frames[0] < frames[1] && frames[1] < progress_idx && progress_idx < completed_idx,
            "activity, progress, terminal in order"
        );
    })
    .await
    .expect("swarm run events stream did not close within 10s");
}

#[tokio::test]
async fn test_swarm_run_events_stream_replays_durable_terminal_for_late_subscriber() {
    use axum::http::StatusCode;

    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        let (event_tx, _event_rx) =
            tokio::sync::broadcast::channel::<std::sync::Arc<crate::event_bus::BusEvent>>(16);
        let (state, _workspace) = make_test_state_with_event_bus(event_tx.clone()).await;
        {
            let memory = state.runtime.store().as_ref();
            memory
                .create_session("big-1".to_string(), shared::types::SessionMetadata::new())
                .await
                .unwrap();
            let started = chrono::Utc::now();
            let finished = chrono::Utc::now();
            memory
                .upsert_swarm_run(
                    "run-late",
                    "big-1",
                    "build it",
                    "completed",
                    4,
                    "unattended",
                    &started,
                    Some(&finished),
                    Some(r#"{"status":"completed","tokens_used":4200,"duration_ms":610}"#),
                    None,
                )
                .await
                .unwrap();
        }

        let (event_tx, request_task) = open_sse_stream(
            event_tx,
            state,
            "/api/v1/sessions/big-1/swarm/runs/run-late/events",
            &[],
        )
        .await;

        // A terminal event for another run must never leak into this replay.
        event_tx
            .send(std::sync::Arc::new(crate::event_bus::BusEvent::new(
                crate::protocol::GatewayMessage::event(
                    crate::protocol::events::SWARM_COMPLETED,
                    serde_json::json!({
                        "swarm_run_id": "run-foreign",
                        "session_id": "big-1",
                        "status": "completed",
                    }),
                ),
            )))
            .unwrap();

        let (status, text) = sse_text(request_task).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            text.matches("event: swarm.completed").count(),
            1,
            "exactly one terminal frame: {text}"
        );
        assert!(!text.contains("run-foreign"), "foreign terminal leaked");
        let payload_line = text
            .lines()
            .find_map(|line| line.strip_prefix("data: "))
            .expect("terminal data frame");
        let payload: serde_json::Value = serde_json::from_str(payload_line).unwrap();
        assert_eq!(payload["session_id"], "big-1");
        assert_eq!(payload["swarm_run_id"], "run-late");
        assert_eq!(payload["status"], "completed");
        assert_eq!(payload["tokens_used"], 4200);
        assert_eq!(payload["duration_ms"], 610);
    })
    .await
    .expect("late swarm run subscriber must receive the durable terminal");
}

#[tokio::test]
async fn test_swarm_run_events_stream_completion_during_attach_emits_once() {
    use axum::http::StatusCode;

    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        let (event_tx, _event_rx) =
            tokio::sync::broadcast::channel::<std::sync::Arc<crate::event_bus::BusEvent>>(16);
        let (state, _workspace) = make_test_state_with_event_bus(event_tx.clone()).await;
        let memory = state.runtime.store().clone();
        memory
            .create_session("big-1".to_string(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        memory
            .upsert_swarm_run(
                "run-race",
                "big-1",
                "build it",
                "running",
                4,
                "unattended",
                &chrono::Utc::now(),
                None,
                None,
                None,
            )
            .await
            .unwrap();

        let app = build_rest_router(state);
        let request_task = tokio::spawn(async move {
            let request = Request::builder()
                .uri("/api/v1/sessions/big-1/swarm/runs/run-race/events")
                .header("Authorization", TEST_AUTH_HEADER)
                .body(Body::empty())
                .unwrap();
            app.oneshot(request).await.unwrap()
        });

        // Completion races the attach: whether the handler subscribes before
        // or after these statements, it must observe the queued event or the
        // durable terminal and emit exactly one terminal frame.
        let finished = chrono::Utc::now();
        memory
            .update_swarm_run_status(
                "run-race",
                "completed",
                Some(&finished),
                Some(r#"{"status":"completed","tokens_used":900,"duration_ms":55}"#),
                None,
            )
            .await
            .unwrap();
        event_tx
            .send(std::sync::Arc::new(crate::event_bus::BusEvent::new(
                crate::protocol::GatewayMessage::event(
                    crate::protocol::events::SWARM_COMPLETED,
                    serde_json::json!({
                        "swarm_run_id": "run-race",
                        "session_id": "big-1",
                        "status": "completed",
                        "tokens_used": 900,
                        "duration_ms": 55,
                    }),
                ),
            )))
            .unwrap();

        let (status, text) = sse_text(request_task).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            text.matches("event: swarm.completed").count(),
            1,
            "one terminal across the attach race: {text}"
        );
        assert!(text.contains("\"swarm_run_id\":\"run-race\""), "{text}");
        assert!(text.contains("\"status\":\"completed\""), "{text}");
    })
    .await
    .expect("a terminal during attach must close the stream");
}

// ── swarm child artifact routes (P3-c coverage) ────────────────────────

/// Helper: insert a run handle WITH populated child_session_ids so the
/// artifact routes can resolve a child by index. Each child session is also
/// created in memory (the artifact routes look up receipts by child session).
async fn insert_test_run_with_children(
    state: &TransportState,
    swarm_run_id: &str,
    session_id: &str,
    child_session_ids: &[&str],
) {
    insert_test_run(
        state,
        swarm_run_id,
        session_id,
        session_api::SwarmRunStatus::Running,
    )
    .await;
    let memory = state.runtime.store().as_ref();
    for (index, id) in child_session_ids.iter().enumerate() {
        memory
            .create_session((*id).to_string(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        memory
            .upsert_swarm_child(
                swarm_run_id,
                id,
                1,
                index + 1,
                "",
                "test child",
                "started",
                None,
                None,
                "pending_review",
                None,
            )
            .await
            .expect("persist test swarm child");
    }
}

#[tokio::test]
async fn test_child_artifact_404_for_out_of_range_index() {
    use axum::http::StatusCode;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    {
        let memory = state.runtime.store().as_ref();
        memory
            .create_session("big-1".to_string(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
    }
    insert_test_run_with_children(&state, "run-1", "big-1", &["child-1"]).await;
    let app = build_rest_router(state);

    // child_index 0 is invalid (1-based).
    let response = send_request(
        app.clone(),
        auth_request(
            "GET",
            "/api/v1/sessions/big-1/swarm/runs/run-1/children/0/artifact",
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    // child_index 5 is beyond the single child.
    let response = send_request(
        app,
        auth_request(
            "GET",
            "/api/v1/sessions/big-1/swarm/runs/run-1/children/5/artifact",
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_child_activity_patch_persists_and_404s_for_missing_run() {
    use axum::body::Body;
    use axum::http::StatusCode;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    {
        let memory = state.runtime.store().as_ref();
        memory
            .create_session("big-1".to_string(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
    }
    insert_test_run_with_children(&state, "run-1", "big-1", &["child-1"]).await;
    let app = build_rest_router(state.clone());

    // Seed a swarm_children row so the PATCH has a row to update. The run
    // handle populates child_session_ids but not the DB child row.
    {
        let memory = state.runtime.store().as_ref();
        memory
            .upsert_swarm_child(
                "run-1",
                "child-1",
                1,
                1,
                "researcher",
                "task",
                "started",
                None,
                None,
                "pending_review",
                None,
            )
            .await
            .expect("upsert child");
    }

    // PATCH activity for child 1 — should succeed (200).
    let response = send_request(
        app.clone(),
        json_request(
            "PATCH",
            "/api/v1/sessions/big-1/swarm/runs/run-1/children/1/activity",
            Body::from(
                r#"{"tool_timeline":[{"name":"read","summary":"read file","success":true}]}"#,
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    // PATCH for an unknown run — 404.
    let response = send_request(
        app,
        json_request(
            "PATCH",
            "/api/v1/sessions/big-1/swarm/runs/nope/children/1/activity",
            Body::from(r#"{"tool_timeline":[]}"#),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_get_swarm_run_db_fallback_hydrates_children_activity() {
    use axum::http::StatusCode;

    // Persistent (SQLite-backed) memory is required — the test asserts the
    // DB-fallback path of get_swarm_run, which reads from SQLite.
    let (state, _, _workspace) = make_persistent_test_state_with_responses(Vec::new()).await;
    {
        let memory = state.runtime.store().as_ref();
        memory
            .create_session("big-1".to_string(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
    }
    // Persist a completed run + a child with activity directly to the DB
    // (no in-memory handle — simulates a post-restart reload).
    {
        let memory = state.runtime.store().as_ref();
        memory
            .upsert_swarm_run(
                "run-1",
                "big-1",
                "test goal",
                "completed",
                4,
                "workspace",
                &chrono::Utc::now(),
                Some(&chrono::Utc::now()),
                None,
                None,
            )
            .await
            .unwrap();
        memory
            .upsert_swarm_child(
                "run-1",
                "child-1",
                1,
                1,
                "researcher",
                "task",
                "completed",
                None,
                None,
                "applied",
                None,
            )
            .await
            .unwrap();
        memory
            .update_swarm_child_activity(
                "run-1",
                1,
                Some(r#"[{"name":"read","success":true}]"#),
                Some(r#"{"approval_id":"a1","tool_name":"shell"}"#),
            )
            .await
            .unwrap();
    }
    let app = build_rest_router(state);
    let response = send_request(
        app,
        auth_request("GET", "/api/v1/sessions/big-1/swarm/runs/run-1"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    // The DB fallback now hydrates children with persisted activity.
    let children = json["children"].as_array().expect("children array");
    assert_eq!(children.len(), 1);
    assert_eq!(children[0]["child_index"], 1);
    assert_eq!(children[0]["integration_state"], "applied");
    assert!(children[0]["tool_timeline"].is_array());
    assert_eq!(children[0]["tool_timeline"][0]["name"], "read");
    // R27: `pending_approval` is derived live from the broker
    // rows, never echoed from the client-persisted column — and this
    // child sits on a terminal run, so no card is derived even though a
    // stale `pending_approval_json` value is still persisted.
    assert!(children[0]["pending_approval"].is_null());
}

/// No ghost cards: a `started` seat whose child run is gone must not render as
/// a live card (observed live: a dead parent's board drew three live children
/// while nothing was running), while a child whose own run IS live keeps its
/// card even with a dead planner — the wave owns the child, not the turn.
#[tokio::test]
async fn test_get_swarm_run_settles_orphaned_child_seats_but_not_live_ones() {
    use axum::http::StatusCode;

    let (state, _, _workspace) = make_persistent_test_state_with_responses(Vec::new()).await;
    {
        let memory = state.runtime.store().as_ref();
        memory
            .create_session("big-1".to_string(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
        memory
            .upsert_swarm_run(
                "run-ghost",
                "big-1",
                "goal",
                "completed",
                3,
                "workspace",
                &chrono::Utc::now(),
                Some(&chrono::Utc::now()),
                None,
                None,
            )
            .await
            .unwrap();
        for (index, child_session) in [(1, "child-a"), (2, "child-b"), (3, "child-c")] {
            memory
                .upsert_swarm_child(
                    "run-ghost",
                    child_session,
                    1,
                    index,
                    "grug",
                    "task",
                    "started",
                    None,
                    None,
                    "pending_review",
                    None,
                )
                .await
                .unwrap();
        }
    }
    // Child B's own run is live in the supervisor.
    state
        .runtime
        .runs()
        .register(shared::supervisor::RunTicket {
            run_id: "child-b-run".to_string(),
            session_id: Some("child-b".to_string()),
            kind: shared::supervisor::RunKind::SwarmChild,
            parent_run_id: Some("run-ghost".to_string()),
            generation_id: state.runtime.generation().id,
            created_at: chrono::Utc::now(),
        })
        .await
        .unwrap();

    let app = build_rest_router(state);
    let response = send_request(
        app,
        auth_request("GET", "/api/v1/sessions/big-1/swarm/runs/run-ghost"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let children = json["children"].as_array().expect("children array");
    assert_eq!(children.len(), 3, "every seat is still reported");
    for child in children {
        let index = child["child_index"].as_i64().unwrap();
        let status = child["status"].as_str().unwrap();
        if index == 2 {
            assert_eq!(status, "started", "a live child keeps its card: {child}");
        } else {
            assert_eq!(status, "failed", "an orphaned seat settles: {child}");
        }
    }
}

/// The other direction, and the reason the reconcile is gated: while the RUN is
/// live, a `started` seat with no ticket yet is a child mid-launch, not a ghost.
/// Settling it there would wipe a real card (and its approval with it).
#[tokio::test]
async fn test_get_swarm_run_never_settles_a_seat_of_a_live_run() {
    use axum::http::StatusCode;

    let (state, _, _workspace) = make_persistent_test_state_with_responses(Vec::new()).await;
    {
        let memory = state.runtime.store().as_ref();
        memory
            .create_session(
                "big-live".to_string(),
                shared::types::SessionMetadata::new(),
            )
            .await
            .unwrap();
        memory
            .upsert_swarm_run(
                "run-live",
                "big-live",
                "goal",
                "running",
                1,
                "workspace",
                &chrono::Utc::now(),
                None,
                None,
                None,
            )
            .await
            .unwrap();
        memory
            .upsert_swarm_child(
                "run-live",
                "child-launching",
                1,
                1,
                "grug",
                "task",
                "started",
                None,
                None,
                "pending_review",
                None,
            )
            .await
            .unwrap();
    }
    let app = build_rest_router(state);
    let response = send_request(
        app,
        auth_request("GET", "/api/v1/sessions/big-live/swarm/runs/run-live"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let child = &json["children"][0];
    assert_eq!(
        child["status"], "started",
        "a live run's seat is never settled out from under it: {child}"
    );
}

/// `POST /api/v1/sessions` with `approval_policy` stamps the per-session
/// override. The value is validated to deserialize as a
/// `config::ApprovalPolicy`; a valid value round-trips back in the
/// response and is readable via the GET route.
#[tokio::test]
async fn test_create_session_with_approval_policy_stamps_override() {
    use axum::body::Body;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let project = tempfile::tempdir().unwrap();
    let project_root = project.path().to_string_lossy().to_string();

    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "POST",
            "/api/v1/sessions",
            Body::from(
                serde_json::json!({
                    "title": "Project",
                    "project_root": project_root,
                    "approval_policy": "workspace",
                })
                .to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["created"], true);
    assert_eq!(json["approval_policy"], "workspace");
    let session_id = json["session_id"].as_str().unwrap().to_string();

    // The GET route reads it back.
    let app = build_rest_router(state);
    let response = send_request(
        app,
        auth_request(
            "GET",
            format!("/api/v1/sessions/{session_id}/approval-policy"),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["approval_policy"], "workspace");
    // configured_approval_policy is the fallback (Prompt is the default).
    assert_eq!(json["configured_approval_policy"], "prompt");
}

/// `POST /api/v1/sessions` with an unrecognized `approval_policy` is
/// rejected at the gateway so the agent never silently falls back at run
/// time. The error message names the valid values.
#[tokio::test]
async fn test_create_session_rejects_invalid_approval_policy() {
    use axum::body::Body;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let project = tempfile::tempdir().unwrap();
    let project_root = project.path().to_string_lossy().to_string();

    let response = send_request(
        build_rest_router(state),
        json_request(
            "POST",
            "/api/v1/sessions",
            Body::from(
                serde_json::json!({
                    "title": "Bad policy",
                    "project_root": project_root,
                    "approval_policy": "yolo",
                })
                .to_string(),
            ),
        ),
    )
    .await;
    // json_value infers 400 from the "error" field in the body (same as
    // resolve_create_project_root's relative-path rejection).
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let error = json["error"].as_str().unwrap();
    assert!(
        error.contains("approval_policy"),
        "error should name approval_policy: {error}"
    );
}

/// GET /api/v1/provider-config projects the resolved thinking control per
/// profile (`none` | `toggle` | `model_pair` | `effort`) so the desktop
/// adapts its thinking picker without JS-side host/model detection.
#[tokio::test]
async fn test_provider_config_payload_projects_thinking_control() {
    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let response = send_request(app, auth_request("GET", "/api/v1/provider-config")).await;
    assert!(response.status().is_success());
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let providers = json["providers"].as_array().expect("providers array");
    assert!(
        !providers.is_empty(),
        "test config has at least one profile"
    );
    for provider in providers {
        let control = provider["thinking_control"]
            .as_str()
            .expect("thinking_control present");
        assert!(
            ["none", "toggle", "model_pair", "effort"].contains(&control),
            "unexpected control shape {control}"
        );
        assert!(
            provider["thinking_style"].is_null() || provider["thinking_style"].is_string(),
            "thinking_style is null or a style string"
        );
        // The endpoint's own default level, so a control surface can name the
        // effective level: null where no vendor documents one, else a level
        // this profile's own picker can display.
        let default = &provider["thinking_default"];
        assert!(
            default.is_null() || default.is_string(),
            "thinking_default is null or a level string"
        );
        if let Some(level) = default.as_str() {
            // Toggle/pair shapes collapse every level to On/Off and offer no
            // level list, so only the effort shape's rows are checkable here.
            if control == "effort" {
                let levels = provider["thinking_levels"]
                    .as_array()
                    .expect("thinking_levels present for an effort shape");
                assert!(
                    levels.iter().any(|offered| offered.as_str() == Some(level)),
                    "thinking_default {level} is outside the offered levels {levels:?}"
                );
            }
        }
    }
}

/// `PATCH /api/v1/sessions/:id/reasoning-effort` sets, reads, and clears the
/// per-session thinking-level override. `off` is a real level (it pins the
/// style's off-shape); `null` clears to the profile default.
#[tokio::test]
async fn test_reasoning_effort_patch_sets_reads_and_clears() {
    use axum::body::Body;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let project = tempfile::tempdir().unwrap();
    let project_root = project.path().to_string_lossy().to_string();

    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "POST",
            "/api/v1/sessions",
            Body::from(
                serde_json::json!({ "title": "T", "project_root": project_root }).to_string(),
            ),
        ),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let session_id = json["session_id"].as_str().unwrap().to_string();

    // No override yet: GET returns null.
    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        auth_request(
            "GET",
            format!("/api/v1/sessions/{session_id}/reasoning-effort"),
        ),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json["reasoning_effort"].is_null());
    assert_eq!(json["metadata_key"], "oxagent.reasoning_effort");

    // PATCH sets `off` — a real level, not a clear.
    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "PATCH",
            format!("/api/v1/sessions/{session_id}/reasoning-effort"),
            Body::from(serde_json::json!({ "reasoning_effort": "off" }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["reasoning_effort"], "off");

    // PATCH raises it to high.
    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "PATCH",
            format!("/api/v1/sessions/{session_id}/reasoning-effort"),
            Body::from(serde_json::json!({ "reasoning_effort": "high" }).to_string()),
        ),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["reasoning_effort"], "high");
    assert_eq!(json["previous"], "off");

    // PATCH with null clears it back to the profile default.
    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "PATCH",
            format!("/api/v1/sessions/{session_id}/reasoning-effort"),
            Body::from(serde_json::json!({ "reasoning_effort": null }).to_string()),
        ),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json["reasoning_effort"].is_null(), "current cleared");
    assert_eq!(json["previous"], "high", "the cleared override reported");
    assert_eq!(json["updated"], true);

    // An unknown level string is rejected by the DTO deserializer (400).
    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "PATCH",
            format!("/api/v1/sessions/{session_id}/reasoning-effort"),
            Body::from(serde_json::json!({ "reasoning_effort": "maximum" }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

/// Switching a session's model re-expresses the thinking pin on the new
/// profile's dialect: `high` (the OpenAI-style ladder's ceiling) promotes to
/// `max` on a GLM-5.3 profile, `max` re-stores as `high` in the other
/// direction, and a below-ceiling pin rides untouched. The PATCH response
/// carries the post-switch pin so clients mirror it without a second round
/// trip.
#[tokio::test]
async fn test_agent_switch_remaps_the_reasoning_effort_pin() {
    use axum::body::Body;

    let (state, _, _workspace) = make_test_state_with_config(
        Vec::new(),
        "http://127.0.0.1:9/v1".to_string(),
        "upstream-secret".to_string(),
        false,
        |config| {
            // Both switch sides ride connection-scoped model pins: the test
            // pool registers one saved profile, while pins validate against
            // the config's connections — all the remap needs. `gpt-5-mini`
            // resolves to the OpenAI-style ladder (ceiling `high`);
            // `glm-5.3-flash` on the Z.AI host resolves to GLM's effort
            // ladder (ceiling `max`).
            let connection = |base_url: &str| runtime::llm_providers::ConnectionConfig {
                name: None,
                base_url: base_url.to_string(),
                api_key_ref: None,
                auth_mode: runtime::llm_providers::AuthMode::default(),
                reasoning_effort: None,
                thinking_style: None,
                provider_type: None,
                api_mode: runtime::llm_providers::ApiMode::default(),
                timeout_seconds: 30,
                max_retries: 1,
                request_options: Default::default(),
                headers: Default::default(),
                secret_configured: false,
            };
            config.multi_agent.connections.insert(
                "openai5".to_string(),
                connection("https://api.openai.com/v1"),
            );
            config.multi_agent.connections.insert(
                "zai".to_string(),
                connection("https://api.z.ai/api/paas/v4"),
            );
        },
    )
    .await;
    let project = tempfile::tempdir().unwrap();
    let project_root = project.path().to_string_lossy().to_string();

    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "POST",
            "/api/v1/sessions",
            Body::from(
                serde_json::json!({ "title": "T", "project_root": project_root }).to_string(),
            ),
        ),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let session_id = json["session_id"].as_str().unwrap().to_string();

    // Land on the OpenAI-style side first. Nothing is pinned yet, so the
    // switch reports no pin and remaps nothing.
    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "PATCH",
            format!("/api/v1/sessions/{session_id}/agent"),
            Body::from(serde_json::json!({ "agent_id": "openai5::gpt-5-mini" }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json["reasoning_effort"].is_null());

    // Pin `high` — the ceiling of the OpenAI-style ladder.
    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "PATCH",
            format!("/api/v1/sessions/{session_id}/reasoning-effort"),
            Body::from(serde_json::json!({ "reasoning_effort": "high" }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    // Switch to the GLM-5.3 endpoint: the pin follows the new ceiling.
    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "PATCH",
            format!("/api/v1/sessions/{session_id}/agent"),
            Body::from(serde_json::json!({ "agent_id": "zai::glm-5.3-flash" }).to_string()),
        ),
    )
    .await;
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "agent switch failed: {}",
        String::from_utf8_lossy(&body)
    );
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["reasoning_effort"], "max");
    assert_eq!(json["selected_agent"], "zai::glm-5.3-flash");

    // Stored state agrees with the response, not just the mirror.
    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        auth_request(
            "GET",
            format!("/api/v1/sessions/{session_id}/reasoning-effort"),
        ),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["reasoning_effort"], "max");

    // The reverse direction: `max` re-stores as `high` — the ceiling the
    // OpenAI-style dialect offers — so the pill names what will actually run.
    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "PATCH",
            format!("/api/v1/sessions/{session_id}/agent"),
            Body::from(serde_json::json!({ "agent_id": "openai5::gpt-5-mini" }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["reasoning_effort"], "high");

    // A below-ceiling pin rides verbatim: `medium` is neither ladder's top.
    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "PATCH",
            format!("/api/v1/sessions/{session_id}/reasoning-effort"),
            Body::from(serde_json::json!({ "reasoning_effort": "medium" }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "PATCH",
            format!("/api/v1/sessions/{session_id}/agent"),
            Body::from(serde_json::json!({ "agent_id": "zai::glm-5.3-flash" }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["reasoning_effort"], "medium");
}

/// `PATCH /api/v1/sessions/:id/approval-policy` sets, reads, and clears the
/// per-session override. Clearing (null/empty) returns the session to the
/// configured-policy fallback.
#[tokio::test]
async fn test_approval_policy_patch_sets_reads_and_clears() {
    use axum::body::Body;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let project = tempfile::tempdir().unwrap();
    let project_root = project.path().to_string_lossy().to_string();

    // Create a session first.
    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "POST",
            "/api/v1/sessions",
            Body::from(
                serde_json::json!({ "title": "T", "project_root": project_root }).to_string(),
            ),
        ),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let session_id = json["session_id"].as_str().unwrap().to_string();

    // No override yet: GET returns null.
    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        auth_request(
            "GET",
            format!("/api/v1/sessions/{session_id}/approval-policy"),
        ),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json["approval_policy"].is_null());

    // PATCH sets it to unattended.
    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "PATCH",
            format!("/api/v1/sessions/{session_id}/approval-policy"),
            Body::from(serde_json::json!({ "approval_policy": "unattended" }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["approval_policy"], "unattended");
    assert_eq!(json["updated"], true);

    // GET confirms the override persisted.
    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        auth_request(
            "GET",
            format!("/api/v1/sessions/{session_id}/approval-policy"),
        ),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["approval_policy"], "unattended");

    // PATCH with null clears it back to the fallback.
    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "PATCH",
            format!("/api/v1/sessions/{session_id}/approval-policy"),
            Body::from(serde_json::json!({ "approval_policy": null }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json["approval_policy"].is_null());

    // GET confirms the override is gone.
    let app = build_rest_router(state);
    let response = send_request(
        app,
        auth_request(
            "GET",
            format!("/api/v1/sessions/{session_id}/approval-policy"),
        ),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json["approval_policy"].is_null());
}

/// Create a session through the REST surface and return its id. `project_root`
/// is owned by the caller so its tempdir outlives the call.
async fn create_override_route_session(state: TransportState, project_root: &str) -> String {
    let response = send_request(
        build_rest_router(state),
        json_request(
            "POST",
            "/api/v1/sessions",
            Body::from(
                serde_json::json!({ "title": "T", "project_root": project_root }).to_string(),
            ),
        ),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    json["session_id"].as_str().unwrap().to_string()
}

/// `PATCH /api/v1/sessions/:id/loop-posture` sets, reads, and clears the
/// per-session override; clearing returns the session to the configured
/// posture. Shares the approval-policy route's protocol — one value, the
/// `previous_<field>` it replaced, and the configured fallback on the read.
#[tokio::test]
async fn test_loop_posture_patch_sets_reads_and_clears() {
    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let project = tempfile::tempdir().unwrap();
    let project_root = project.path().to_string_lossy().to_string();
    let session_id = create_override_route_session(state.clone(), &project_root).await;
    let uri = format!("/api/v1/sessions/{session_id}/loop-posture");

    // No override yet: null value, the key it lives under, the configured fallback.
    let app = build_rest_router(state.clone());
    let response = send_request(app, auth_request("GET", uri.as_str())).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json["loop_posture"].is_null());
    assert_eq!(
        json["loop_posture_metadata_key"],
        shared::types::LOOP_POSTURE_OVERRIDE_KEY
    );
    assert!(json["configured_loop_posture"].is_string());

    // PATCH sets it, echoing the new value and the null it replaced.
    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "PATCH",
            uri.as_str(),
            Body::from(serde_json::json!({ "loop_posture": "trusted" }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["loop_posture"], "trusted");
    assert_eq!(json["updated"], true);
    assert!(json["previous_loop_posture"].is_null());

    // GET confirms it persisted.
    let app = build_rest_router(state.clone());
    let response = send_request(app, auth_request("GET", uri.as_str())).await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["loop_posture"], "trusted");
    assert_eq!(json["configured_loop_posture"], "balanced");

    // PATCH with null clears it back to the fallback.
    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "PATCH",
            uri.as_str(),
            Body::from(serde_json::json!({ "loop_posture": null }).to_string()),
        ),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json["loop_posture"].is_null());
    assert_eq!(json["previous_loop_posture"], "trusted");
}

/// `PATCH /api/v1/sessions/:id/sandbox-mode` sets, reads, and clears the
/// per-session override. The configured fallback here is the security rung,
/// so the read reports a string rather than an enum.
#[tokio::test]
async fn test_sandbox_mode_patch_sets_reads_and_clears() {
    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let project = tempfile::tempdir().unwrap();
    let project_root = project.path().to_string_lossy().to_string();
    let session_id = create_override_route_session(state.clone(), &project_root).await;
    let uri = format!("/api/v1/sessions/{session_id}/sandbox");

    let app = build_rest_router(state.clone());
    let response = send_request(app, auth_request("GET", uri.as_str())).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json["sandbox_mode"].is_null());
    assert_eq!(
        json["sandbox_mode_metadata_key"],
        shared::types::SANDBOX_MODE_KEY
    );
    assert!(json["configured_sandbox_mode"].is_string());

    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "PATCH",
            uri.as_str(),
            Body::from(serde_json::json!({ "sandbox_mode": "all" }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["sandbox_mode"], "all");
    assert_eq!(json["updated"], true);
    assert!(json["previous_sandbox_mode"].is_null());

    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "PATCH",
            uri.as_str(),
            Body::from(serde_json::json!({ "sandbox_mode": " " }).to_string()),
        ),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(
        json["sandbox_mode"].is_null(),
        "a blank value clears the override"
    );
    assert_eq!(json["previous_sandbox_mode"], "all");
}

/// All three enum-override routes reject an unknown value the same way: the
/// write is refused with a 400 whose body names the ladder (the status is
/// inferred from the `error` text by `json_value`). An unknown session is a
/// 404 instead of a silent no-op.
#[tokio::test]
async fn test_override_routes_reject_unknown_values_and_sessions() {
    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let project = tempfile::tempdir().unwrap();
    let project_root = project.path().to_string_lossy().to_string();
    let session_id = create_override_route_session(state.clone(), &project_root).await;

    let routes = [
        (
            "approval-policy",
            "approval_policy",
            "prompt|workspace|unattended",
        ),
        (
            "loop-posture",
            "loop_posture",
            "handholding|balanced|trusted",
        ),
        ("sandbox", "sandbox_mode", "off|non-main|all|full-access"),
    ];

    for (route, field, ladder) in routes {
        let app = build_rest_router(state.clone());
        let response = send_request(
            app,
            json_request(
                "PATCH",
                format!("/api/v1/sessions/{session_id}/{route}"),
                Body::from(format!(r#"{{"{field}": "bogus"}}"#)),
            ),
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::BAD_REQUEST,
            "{route}: refused"
        );
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let error = json["error"].as_str().unwrap_or_default();
        assert!(
            error.starts_with(&format!("{field} must be one of {ladder}:")),
            "{route}: named its ladder, got {error}"
        );
    }

    let app = build_rest_router(state);
    let response = send_request(
        app,
        json_request(
            "PATCH",
            "/api/v1/sessions/no-such-session/loop-posture",
            Body::from(serde_json::json!({ "loop_posture": "trusted" }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_child_grug_agent_approval_surfaces_on_the_parent_and_resolves() {
    // P0 item 5 (the launch-blocking hole): a `grug_agent` write child under
    // the `prompt` policy stops for approval under the CHILD's session id.
    // If the operator could only see (and resolve) the parent's own rows,
    // the child would hang to its 30-minute timeout. The parent's approvals
    // surface must fold in the children's pending rows (tagged `child`), and
    // a parent-scoped resolve must land on the child's row.
    use axum::body::Body;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let project = tempfile::tempdir().unwrap();
    let project_root = project.path().to_string_lossy().to_string();

    let app = build_rest_router(state.clone());
    let response = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/sessions",
            Body::from(
                serde_json::json!({ "title": "Parent", "project_root": project_root }).to_string(),
            ),
        ),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let parent_id = json["session_id"].as_str().unwrap().to_string();

    // A delegation child (`grug_agent` / swarm child shape: parent stamped,
    // channel swarm-task) with its own run row + a pending write approval.
    let child_id = format!("{parent_id}-child-1");
    let mut child_meta = runtime::memory::SessionMetadata::new();
    child_meta.parent_session_id = Some(parent_id.clone());
    child_meta.channel = Some("swarm-task".to_string());
    let child_sid = runtime::memory::SessionId::from(child_id.clone());
    state
        .runtime
        .store()
        .create_session(child_sid.clone(), child_meta)
        .await
        .unwrap();
    let child_run = "child-run-1".to_string();
    state
        .runtime
        .store()
        .record_agent_run(runtime::memory::AgentRunRecord {
            final_message_id: None,
            harness_snapshot_id: None,
            thinking_style: None,
            reasoning_effort: None,
            run_id: child_run.clone(),
            session_id: child_id.clone(),
            channel: "swarm-task".to_string(),
            user_id: None,
            model: "gpt-4".to_string(),
            thread_id: child_id.clone(),
            route_mode: None,
            requested_agent: None,
            selected_agent: Some("gpt-4".to_string()),
            status: "running".to_string(),
            started_at: Utc::now(),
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
        child_id.clone(),
        child_run.clone(),
        "call-1",
        "workspace_patch",
        "patch src/lib.rs",
        "edit src/lib.rs",
    );
    state
        .runtime
        .approvals()
        .store()
        .upsert_agent_command_approval(approval.clone())
        .await
        .unwrap();

    // The PARENT's listing carries the child's row, tagged.
    let list = send_request(
        app.clone(),
        auth_request("GET", format!("/api/v1/sessions/{parent_id}/approvals")),
    )
    .await;
    assert_eq!(list.status(), StatusCode::OK);
    let body = to_bytes(list.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        json["count"], 1,
        "the child's pending row rides the parent: {json}"
    );
    let row = &json["approvals"][0];
    assert_eq!(row["id"], approval.id.as_str());
    assert_eq!(
        row["session_id"],
        child_id.as_str(),
        "the owning session is named"
    );
    assert_eq!(row["child"], true, "the row is marked child-originated");

    // A parent-scoped resolve (the URL the desktop floater already uses)
    // finds the owner and unblocks the child.
    let resolved = send_request(
        app,
        json_request(
            "POST",
            format!(
                "/api/v1/sessions/{parent_id}/oxloop/approvals/{}",
                approval.id
            ),
            Body::from(r#"{"approved": true}"#),
        ),
    )
    .await;
    assert_eq!(resolved.status(), StatusCode::OK);
    let stored = state
        .runtime
        .approvals()
        .store()
        .read_agent_command_approval(&child_sid, &approval.id)
        .await
        .unwrap()
        .expect("the row lives under the child session");
    assert!(matches!(
        stored.status,
        shared::types::AgentCommandApprovalStatus::Approved
    ));
}

#[tokio::test]
async fn approval_resolve_escalation_widens_session_policy() {
    use axum::body::Body;

    // Ask-card escalation: one resolve carries `approved` AND `escalate`, the
    // gateway writes the session approval-policy override, and the pill's own
    // GET read reports the widened policy.
    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let project = tempfile::tempdir().unwrap();
    let project_root = project.path().to_string_lossy().to_string();

    let app = build_rest_router(state.clone());
    let response = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/sessions",
            Body::from(
                serde_json::json!({ "title": "T", "project_root": project_root }).to_string(),
            ),
        ),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let session_id = json["session_id"].as_str().unwrap().to_string();

    // A pending shell approval parks the run (the row's run_id FK requires
    // an agent_runs row).
    state
        .runtime
        .approvals()
        .store()
        .record_agent_run(test_run_row(
            "run-esc-1",
            &session_id,
            "running",
            Utc::now(),
        ))
        .await
        .unwrap();
    let approval = shared::types::AgentCommandApproval::pending(
        session_id.clone(),
        "run-esc-1".to_string(),
        "call-esc-1",
        "process_exec",
        "cargo test",
        "run the tests",
    );
    state
        .runtime
        .approvals()
        .store()
        .upsert_agent_command_approval(approval.clone())
        .await
        .unwrap();

    let app = build_rest_router(state.clone());
    let response = send_request(
        app.clone(),
        json_request(
            "POST",
            format!(
                "/api/v1/sessions/{session_id}/oxloop/approvals/{}",
                approval.id
            ),
            Body::from(
                serde_json::json!({ "approved": true, "escalate": "unattended" }).to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["escalated_to"], "unattended");

    // Server truth — the same GET the permission pill hydrates from — must
    // report the widened override.
    let response = send_request(
        app.clone(),
        auth_request(
            "GET",
            format!("/api/v1/sessions/{session_id}/approval-policy"),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["approval_policy"], "unattended");

    // And the row itself resolved approved.
    let row = state
        .runtime
        .approvals()
        .store()
        .read_agent_command_approval(&session_id, &approval.id)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        row.status,
        shared::types::AgentCommandApprovalStatus::Approved
    ));
}

#[tokio::test]
async fn approval_escalation_only_widens_and_requires_approval() {
    use axum::body::Body;

    // Escalation may never narrow a session mid-run, ride a denial, or carry
    // a value outside the policy vocabulary — and a refused escalation must
    // leave the row pending, not consume it.
    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let project = tempfile::tempdir().unwrap();
    let project_root = project.path().to_string_lossy().to_string();

    let app = build_rest_router(state.clone());
    let response = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/sessions",
            Body::from(
                serde_json::json!({ "title": "T", "project_root": project_root }).to_string(),
            ),
        ),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let session_id = json["session_id"].as_str().unwrap().to_string();

    // Pin the session to unattended through the pill's own route.
    let response = send_request(
        app.clone(),
        json_request(
            "PATCH",
            format!("/api/v1/sessions/{session_id}/approval-policy"),
            Body::from(r#"{"approval_policy":"unattended"}"#.to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    // A pending shell approval parks the run.
    state
        .runtime
        .approvals()
        .store()
        .record_agent_run(test_run_row(
            "run-esc-2",
            &session_id,
            "running",
            Utc::now(),
        ))
        .await
        .unwrap();
    let approval = shared::types::AgentCommandApproval::pending(
        session_id.clone(),
        "run-esc-2".to_string(),
        "call-esc-2",
        "process_exec",
        "cargo test",
        "run the tests",
    );
    state
        .runtime
        .approvals()
        .store()
        .upsert_agent_command_approval(approval.clone())
        .await
        .unwrap();

    let app = build_rest_router(state.clone());
    let resolve = |escalate: &'static str, approved: bool| {
        let app = app.clone();
        let path = format!(
            "/api/v1/sessions/{session_id}/oxloop/approvals/{}",
            approval.id
        );
        async move {
            send_request(
                app,
                json_request(
                    "POST",
                    path,
                    Body::from(
                        serde_json::json!({ "approved": approved, "escalate": escalate })
                            .to_string(),
                    ),
                ),
            )
            .await
        }
    };

    // workspace below unattended → refused, row still pending.
    let response = resolve("workspace", true).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let row = state
        .runtime
        .approvals()
        .store()
        .read_agent_command_approval(&session_id, &approval.id)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        row.status,
        shared::types::AgentCommandApprovalStatus::Pending
    ));

    // Escalate on a denial → refused.
    let response = resolve("unattended", false).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    // Out-of-vocabulary target → refused.
    let response = resolve("yolo", true).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    // The row survived every refusal — the operator can still plain-approve.
    let row = state
        .runtime
        .approvals()
        .store()
        .read_agent_command_approval(&session_id, &approval.id)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        row.status,
        shared::types::AgentCommandApprovalStatus::Pending
    ));
}

#[tokio::test]
async fn test_approval_always_records_session_scope_grant() {
    use axum::body::Body;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let project = tempfile::tempdir().unwrap();
    let project_root = project.path().to_string_lossy().to_string();

    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "POST",
            "/api/v1/sessions",
            Body::from(
                serde_json::json!({ "title": "T", "project_root": project_root }).to_string(),
            ),
        ),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let session_id = json["session_id"].as_str().unwrap().to_string();

    // A pending shell approval exists (as the agent broker would have
    // written it before blocking). The row's `run_id` FK requires an
    // `agent_runs` row (schema v37 FK constraints).
    let run_id = "run-1".to_string();
    state
        .runtime
        .approvals()
        .store()
        .record_agent_run(runtime::memory::AgentRunRecord {
            final_message_id: None,
            harness_snapshot_id: None,
            thinking_style: None,
            reasoning_effort: None,
            run_id: run_id.clone(),
            session_id: session_id.clone(),
            channel: "test".to_string(),
            user_id: None,
            model: "gpt-4".to_string(),
            thread_id: session_id.clone(),
            route_mode: None,
            requested_agent: None,
            selected_agent: Some("gpt-4".to_string()),
            status: "running".to_string(),
            started_at: Utc::now(),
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
        run_id.clone(),
        "call-1",
        "process_exec",
        "npm test",
        "npm test",
    );
    state
        .runtime
        .approvals()
        .store()
        .upsert_agent_command_approval(approval.clone())
        .await
        .unwrap();

    // Resolve with `always`: the server derives the arity prefix
    // ("npm test *") from the row's command — never trusting a client to
    // compute it — records the session grant, and resolves the row.
    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "POST",
            format!(
                "/api/v1/sessions/{session_id}/oxloop/approvals/{}",
                approval.id
            ),
            Body::from(serde_json::json!({ "approved": true, "always": true }).to_string()),
        ),
    )
    .await;
    if response.status() != StatusCode::OK {
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        panic!("resolve failed: {}", String::from_utf8_lossy(&body));
    }
    assert_eq!(response.status(), StatusCode::OK);

    let grants = state.runtime.approvals().session_grants(&session_id);
    assert_eq!(grants, vec!["npm test *".to_string()]);

    // The row is resolved approved.
    let row = state
        .runtime
        .approvals()
        .store()
        .read_agent_command_approval(&session_id, &approval.id)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        row.status,
        shared::types::AgentCommandApprovalStatus::Approved
    ));

    // `always` on a denial must not mint a grant.
    state
        .runtime
        .approvals()
        .store()
        .record_agent_run(runtime::memory::AgentRunRecord {
            final_message_id: None,
            harness_snapshot_id: None,
            thinking_style: None,
            reasoning_effort: None,
            run_id: "run-2".to_string(),
            session_id: session_id.clone(),
            channel: "test".to_string(),
            user_id: None,
            model: "gpt-4".to_string(),
            thread_id: session_id.clone(),
            route_mode: None,
            requested_agent: None,
            selected_agent: Some("gpt-4".to_string()),
            status: "running".to_string(),
            started_at: Utc::now(),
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
    let denied = shared::types::AgentCommandApproval::pending(
        session_id.clone(),
        "run-2",
        "call-2",
        "process_exec",
        "git push",
        "git push",
    );
    state
        .runtime
        .approvals()
        .store()
        .upsert_agent_command_approval(denied.clone())
        .await
        .unwrap();
    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "POST",
            format!(
                "/api/v1/sessions/{session_id}/oxloop/approvals/{}",
                denied.id
            ),
            Body::from(serde_json::json!({ "approved": false, "always": true }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let grants = state.runtime.approvals().session_grants(&session_id);
    assert_eq!(grants, vec!["npm test *".to_string()]);
}

#[tokio::test]
async fn list_approvals_endpoint_returns_pending_rows_with_expiry() {
    // Seed a session + run + pending approval row (the same shape the
    // broker writes before blocking). The GET route must surface the row
    // with age/expiry derived from the broker's own 30-minute constant —
    // the CLI's only way to discover an approval id to resolve.
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let session_id = "approvals-list-test";
    let memory = state.runtime.store().as_ref();
    memory
        .create_session(
            session_id.to_string(),
            shared::types::SessionMetadata::new(),
        )
        .await
        .unwrap();
    let run_id = "run-approvals".to_string();
    state
        .runtime
        .approvals()
        .store()
        .record_agent_run(runtime::memory::AgentRunRecord {
            final_message_id: None,
            harness_snapshot_id: None,
            thinking_style: None,
            reasoning_effort: None,
            run_id: run_id.clone(),
            session_id: session_id.to_string(),
            channel: "test".to_string(),
            user_id: None,
            model: "gpt-4".to_string(),
            thread_id: session_id.to_string(),
            route_mode: None,
            requested_agent: None,
            selected_agent: Some("gpt-4".to_string()),
            status: "running".to_string(),
            started_at: Utc::now(),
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
        session_id.to_string(),
        run_id,
        "call-1",
        "process_exec",
        "npm test",
        "npm test",
    );
    state
        .runtime
        .approvals()
        .store()
        .upsert_agent_command_approval(approval.clone())
        .await
        .unwrap();

    let app = build_rest_router(state);
    let response = send_request(
        app,
        auth_request("GET", format!("/api/v1/sessions/{session_id}/approvals")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["count"], 1);
    let row = &json["approvals"][0];
    assert_eq!(row["id"], approval.id);
    assert_eq!(row["tool_name"], "process_exec");
    assert_eq!(row["command"], "npm test");
    // Age ≈ 0, so expiry ≈ the broker's own 30-minute ceiling — computed
    // from the same constant, never a hardcoded duplicate.
    let expires = row["expires_in_seconds"].as_u64().unwrap();
    assert!(
        expires > 1700 && expires <= 1800,
        "expiry should sit just under the 30-minute ceiling, got {expires}"
    );
    assert_eq!(row["age_seconds"].as_u64().unwrap(), 0);
}

#[tokio::test]
async fn oxloop_approvals_alias_lists_pending_rows() {
    // F8 regression (e2e audit): while approvals were pending,
    // GET /api/v1/sessions/:id/oxloop/approvals answered an empty-body 404
    // — an axum unmatched route, because only the resolve action was
    // registered under the oxloop prefix. Monitoring clients that probe
    // the oxloop-namespaced listing (the natural companion of
    // POST …/oxloop/approvals/:id) must see the same pending rows the
    // canonical GET /approvals listing serves.
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let session_id = "oxloop-approvals-alias-test";
    let memory = state.runtime.store().as_ref();
    memory
        .create_session(
            session_id.to_string(),
            shared::types::SessionMetadata::new(),
        )
        .await
        .unwrap();
    let run_id = "run-oxloop-alias".to_string();
    state
        .runtime
        .approvals()
        .store()
        .record_agent_run(runtime::memory::AgentRunRecord {
            final_message_id: None,
            harness_snapshot_id: None,
            thinking_style: None,
            reasoning_effort: None,
            run_id: run_id.clone(),
            session_id: session_id.to_string(),
            channel: "test".to_string(),
            user_id: None,
            model: "gpt-4".to_string(),
            thread_id: session_id.to_string(),
            route_mode: None,
            requested_agent: None,
            selected_agent: Some("gpt-4".to_string()),
            status: "running".to_string(),
            started_at: Utc::now(),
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
        session_id.to_string(),
        run_id,
        "call-1",
        "process_exec",
        "git status --short --branch",
        "git status",
    );
    state
        .runtime
        .approvals()
        .store()
        .upsert_agent_command_approval(approval.clone())
        .await
        .unwrap();

    let app = build_rest_router(state);
    let response = send_request(
        app,
        auth_request(
            "GET",
            format!("/api/v1/sessions/{session_id}/oxloop/approvals"),
        ),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "the oxloop-namespaced listing must serve pending rows, not 404"
    );
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["count"], 1);
    assert_eq!(json["approvals"][0]["id"], approval.id);
}

#[tokio::test]
async fn session_todos_endpoint_returns_persisted_list() {
    // Seed a session and write a todo list through the same metadata write
    // path the `todo` tool uses (apply_todos). The GET endpoint must return
    // that list, exactly as a desktop cold-load would see it.
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let session_id = "todos-endpoint-test";
    {
        let memory = state.runtime.store().as_ref();
        memory
            .create_session(
                session_id.to_string(),
                shared::types::SessionMetadata::new(),
            )
            .await
            .unwrap();
        memory
            .update_session_metadata(&session_id.to_string(), |meta| {
                shared::types::apply_todos(
                    meta,
                    &[
                        shared::types::TodoItem {
                            title: "Add retry logic".into(),
                            status: "in_progress".into(),
                            note: None,
                        },
                        shared::types::TodoItem {
                            title: "Write tests".into(),
                            status: "pending".into(),
                            note: None,
                        },
                    ],
                );
            })
            .await
            .unwrap();
    }
    let app = build_rest_router(state);
    let response = send_request(
        app,
        auth_request("GET", format!("/api/v1/sessions/{session_id}/todos")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["session_id"], session_id);
    assert_eq!(json["metadata_key"], "oxagent.todos");
    let todos = json["todos"].as_array().unwrap();
    assert_eq!(todos.len(), 2);
    assert_eq!(todos[0]["title"], "Add retry logic");
    assert_eq!(todos[0]["status"], "in_progress");
}

#[tokio::test]
async fn session_todos_endpoint_returns_empty_list_when_unset() {
    // A session with metadata but no todos returns an empty array, not 404
    // — mirroring session_todos()'s graceful-empty contract.
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let session_id = "todos-empty-test";
    {
        let memory = state.runtime.store().as_ref();
        memory
            .create_session(
                session_id.to_string(),
                shared::types::SessionMetadata::new(),
            )
            .await
            .unwrap();
    }
    let app = build_rest_router(state);
    let response = send_request(
        app,
        auth_request("GET", format!("/api/v1/sessions/{session_id}/todos")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["todos"].as_array().unwrap().len(), 0);
}

// ---- Phase 0: wire-shape contract tests ---------------------------------
//
// These pin the response shapes the desktop app consumes so any
// rearchitecture that changes them fails loudly here, not in the UI.
// They assert STATUS + top-level structure (presence of key fields the
// frontend destructures), NOT exact values that may legitimately evolve.
// Keep these assertions structural; do not over-specify.
//
// If a contract here genuinely must change, update it AND the frontend
// client in the same change.

/// Helper: fire one request at the router, return (status, body json).
async fn contract_request(
    app: axum::Router,
    method: &str,
    uri: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("Authorization", TEST_AUTH_HEADER);
    let request = if let Some(json) = body {
        builder = builder.header("content-type", "application/json");
        builder.body(Body::from(json.to_string())).unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    };
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, json)
}

#[tokio::test]
async fn contract_session_crud_shapes() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state);

    // POST /sessions -> {session_id, project_root}  (201 or 200; desktop reads session_id)
    let (status, json) = contract_request(
        app.clone(),
        "POST",
        "/api/v1/sessions",
        Some(serde_json::json!({
            "session_id": "contract-1",
            "title": "contract-test"
        })),
    )
    .await;
    assert!(status.is_success(), "create session: {status}");
    assert_eq!(json["session_id"], "contract-1");
    assert!(
        json["project_root"].is_string(),
        "create session returns project_root"
    );

    // GET /sessions/:id -> {session: {title, project_root, ...}}
    let (status, json) =
        contract_request(app.clone(), "GET", "/api/v1/sessions/contract-1", None).await;
    assert!(status.is_success(), "get session: {status}");
    assert_eq!(json["session"]["title"], "contract-test");
    assert!(
        json["session"]["project_root"].is_string(),
        "get session returns session.project_root"
    );

    // GET /sessions -> {sessions: [...]}
    let (status, json) = contract_request(app.clone(), "GET", "/api/v1/sessions", None).await;
    assert!(status.is_success(), "list sessions: {status}");
    assert!(
        json["sessions"].is_array(),
        "list sessions returns sessions[]"
    );
    assert!(
        json["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| { s.get("session_id").and_then(|v| v.as_str()) == Some("contract-1") }),
        "created session appears in list"
    );

    // DELETE /sessions/:id -> success (desktop removes the thread)
    let (status, _json) =
        contract_request(app, "DELETE", "/api/v1/sessions/contract-1", None).await;
    assert!(status.is_success(), "delete session: {status}");
}

#[tokio::test]
async fn contract_session_context_shape() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state);

    // Create a session to operate on.
    let (status, _) = contract_request(
        app.clone(),
        "POST",
        "/api/v1/sessions",
        Some(serde_json::json!({"session_id": "contract-ctx", "title": "ctx"})),
    )
    .await;
    assert!(status.is_success());

    // GET /sessions/:id/context -> object with the category slices the
    // desktop's donut breakdown consumes. Exact counts vary; assert it is
    // a non-null object the frontend can read.
    let (status, json) = contract_request(
        app.clone(),
        "GET",
        "/api/v1/sessions/contract-ctx/context",
        None,
    )
    .await;
    assert!(status.is_success(), "get context: {status}");
    assert!(json.is_object(), "context report is an object: {json}");
}

#[tokio::test]
async fn contract_swarm_launch_shape_requires_session() {
    // The swarm POST must reject an unknown session with 404 and a stable
    // error envelope — the desktop's banner reads the error body.
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state);
    let (status, json) = contract_request(
        app,
        "POST",
        "/api/v1/sessions/no-such-session/swarm",
        Some(serde_json::json!({"goal": "do something"})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "swarm 404: {status}");
    assert!(
        json.get("error").is_some() || json.get("message").is_some(),
        "swarm error envelope has an error/message field: {json}"
    );
}

#[tokio::test]
async fn contract_router_launch_shape_requires_session() {
    // The Auto/router POST must reject an unknown session with 404, like
    // swarm, so the desktop badge can render the error.
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state);
    let (status, _json) = contract_request(
        app,
        "POST",
        "/api/v1/sessions/no-such-session/router",
        Some(serde_json::json!({"message": "hello"})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "router 404: {status}");
}

#[tokio::test]
async fn contract_router_launch_pins_the_chosen_agent() {
    // Pick-and-pin: a manual-override launch (no engine call) must pin
    // the winner to `oxagent.agent` — the same key `/model`
    // writes — and surface `pinned` + `previous_agent` in the 202 body.
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let session_id = "router-pin-contract-session".to_string();
    state
        .runtime
        .sessions()
        .create(&session_id, None, "test")
        .await
        .unwrap();
    let (status, json) = contract_request(
        app,
        "POST",
        &format!("/api/v1/sessions/{session_id}/router"),
        Some(serde_json::json!({"message": "hello", "agent": "local"})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "launch: {status} {json}");
    assert_eq!(json["pinned"], serde_json::json!(true), "{json}");
    assert_eq!(json["decision"]["chosen_agent"], "local", "{json}");
    assert_eq!(json["previous_agent"], serde_json::Value::Null, "{json}");
    let meta = state.runtime.sessions().metadata(&session_id).await;
    assert_eq!(
        runtime::agent::selected_agent(meta.as_ref()).as_deref(),
        Some("local"),
        "the launch must pin the chosen agent to the session"
    );
}

#[tokio::test]
async fn contract_auth_is_enforced() {
    // Every protected route must reject a missing/invalid token with 401.
    // This is the application boundary; the rearchitecture must preserve it.
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state);
    let response = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/sessions")
                // No Authorization header.
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_sessions_search_route_finds_message_content() {
    // GET /api/v1/sessions/search — the title/metadata sidebar filter
    // can't find what was *said*; the route must return one hit per
    // session with a snippet, and reject an empty `q`.
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let session_id = "search-route-session".to_string();
    state
        .runtime
        .store()
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    state
        .runtime
        .store()
        .append_message(
            &session_id,
            shared::types::Message::user("How do I fix the 401 deadlock?"),
        )
        .await;
    // A routing decision with the query term in its rationale — the
    // `router_runs` row the recall path searches (#766), which must ride
    // the same response as the message hits.
    state
        .runtime
        .store()
        .upsert_router_run(
            "search-route-run",
            &session_id,
            "should the big brain own the deadlock fix",
            "completed",
            Some("big-1"),
            Some("big"),
            Some("prompt"),
            Some(0.87),
            Some("deadlock is a concurrency failure — needs the big brain"),
            None,
            None,
            &chrono::Utc::now(),
            None,
        )
        .await
        .unwrap();

    let response = send_request(
        app.clone(),
        auth_request("GET", "/api/v1/sessions/search?q=deadlock"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let hits = json["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 1, "one hit per session: {json}");
    assert_eq!(hits[0]["session_id"], session_id);
    assert!(hits[0]["snippet"].as_str().unwrap().contains("deadlock"));
    // Routing decisions ride the same response (the additive `decisions`
    // DTO — the #766 labeled shape): a rationale/excerpt match surfaces
    // the `[Auto → <brain>]` row without a second round trip.
    let decisions = json["decisions"].as_array().unwrap();
    assert_eq!(decisions.len(), 1, "decision hit expected: {json}");
    assert_eq!(decisions[0]["session_id"], session_id);
    assert_eq!(decisions[0]["chosen_agent"], "big-1");
    assert_eq!(decisions[0]["chosen_role"], "big");
    assert!(decisions[0]["rationale"]
        .as_str()
        .unwrap()
        .contains("deadlock"));
    assert_eq!(json["decision_count"], 1);

    // Empty `q` is a client error, not an empty result set.
    let empty = send_request(
        app.clone(),
        auth_request("GET", "/api/v1/sessions/search?q="),
    )
    .await;
    assert_eq!(empty.status(), StatusCode::BAD_REQUEST);

    // Static segment wins over `:id`: /sessions/search is not a session.
    let missing = send_request(app.clone(), auth_request("GET", "/api/v1/sessions/search")).await;
    assert_eq!(missing.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn message_feedback_put_list_delete_roundtrip() {
    // The message-feedback lifecycle over HTTP: rate an assistant
    // message, re-rate (created_at preserved, note cleared when omitted),
    // list oldest-first, delete, and confirm the absent delete is a
    // no-op success.
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let session_id = "feedback-route-session".to_string();
    state
        .runtime
        .store()
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    state
        .runtime
        .store()
        .append_message(&session_id, shared::types::Message::user("first user turn"))
        .await;
    state
        .runtime
        .store()
        .append_message(
            &session_id,
            shared::types::Message::assistant("first answer"),
        )
        .await;
    state
        .runtime
        .store()
        .append_message(
            &session_id,
            shared::types::Message::assistant("second answer"),
        )
        .await;
    let history = state.runtime.store().get_history(&session_id).await;
    let first_assistant = history[1].id.expect("persisted message carries its id");
    let second_assistant = history[2].id.expect("persisted message carries its id");

    let put = |app: &axum::Router, message_id: i64, body: serde_json::Value| {
        app.clone().oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!(
                    "/api/v1/sessions/{session_id}/messages/{message_id}/feedback"
                ))
                .header("Authorization", TEST_AUTH_HEADER)
                .header("Content-Type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
    };

    let response = put(
        &app,
        first_assistant,
        serde_json::json!({ "rating": "positive", "note": "clear and fast" }),
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["feedback"]["rating"], "positive");
    assert_eq!(json["feedback"]["note"], "clear and fast");
    let first_created = json["feedback"]["created_at"].as_str().unwrap().to_string();

    // Re-rate the same message: note omitted => cleared, created_at kept.
    let response = put(
        &app,
        first_assistant,
        serde_json::json!({ "rating": "negative" }),
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["feedback"]["rating"], "negative");
    assert!(
        json["feedback"]["note"].is_null(),
        "omitted note clears: {json}"
    );
    assert_eq!(
        json["feedback"]["created_at"].as_str().unwrap(),
        first_created,
        "created_at survives re-rating"
    );

    // Rate the second assistant message too; list is oldest-first.
    let response = put(
        &app,
        second_assistant,
        serde_json::json!({ "rating": "positive" }),
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = send_request(
        app.clone(),
        auth_request("GET", format!("/api/v1/sessions/{session_id}/feedback")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let items = json["feedback"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["message_id"].as_i64().unwrap(), first_assistant);

    // Delete one; deleting an absent row is still a success.
    let response = send_request(
        app.clone(),
        auth_request(
            "DELETE",
            format!("/api/v1/sessions/{session_id}/messages/{first_assistant}/feedback"),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["deleted"], true);
    let response = send_request(
        app.clone(),
        auth_request(
            "DELETE",
            format!("/api/v1/sessions/{session_id}/messages/{first_assistant}/feedback"),
        ),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "absent delete is a no-op"
    );
}

#[tokio::test]
async fn message_feedback_rejects_missing_sessions_and_non_assistant_targets() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let session_id = "feedback-route-session".to_string();
    state
        .runtime
        .store()
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    state
        .runtime
        .store()
        .append_message(&session_id, shared::types::Message::user("first user turn"))
        .await;
    state
        .runtime
        .store()
        .append_message(
            &session_id,
            shared::types::Message::assistant("first answer"),
        )
        .await;
    let history = state.runtime.store().get_history(&session_id).await;
    let user_message = history[0].id.unwrap();

    let put = |app: &axum::Router, session: &str, message_id: i64| {
        app.clone().oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!(
                    "/api/v1/sessions/{session}/messages/{message_id}/feedback"
                ))
                .header("Authorization", TEST_AUTH_HEADER)
                .header("Content-Type", "application/json")
                .body(Body::from(r#"{"rating": "positive"}"#.to_string()))
                .unwrap(),
        )
    };

    // Unknown session -> 404 (the canonical session_not_found shape).
    let response = put(&app, "no-such-session", user_message).await.unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    // Non-assistant target -> 404 target-not-found.
    let response = put(&app, &session_id, user_message).await.unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    // Unknown message id in a real session -> 404 target-not-found.
    let response = put(&app, &session_id, 999_999).await.unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    // An invalid rating value is a 422 (serde rejection), not a 500.
    let response = send_request(
        app.clone(),
        json_request(
            "PUT",
            format!("/api/v1/sessions/{session_id}/messages/{user_message}/feedback"),
            Body::from(r#"{"rating": "meh"}"#.to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn message_feedback_rejects_oversized_notes() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let session_id = "feedback-route-session".to_string();
    state
        .runtime
        .store()
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    state
        .runtime
        .store()
        .append_message(
            &session_id,
            shared::types::Message::assistant("first answer"),
        )
        .await;
    let history = state.runtime.store().get_history(&session_id).await;
    let assistant_message = history[0].id.unwrap();

    let oversized = serde_json::json!({ "rating": "positive", "note": "x".repeat(8193) });
    let response = send_request(
        app.clone(),
        json_request(
            "PUT",
            format!("/api/v1/sessions/{session_id}/messages/{assistant_message}/feedback"),
            Body::from(oversized.to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    // The same session must not have a row after the rejected put.
    let response = send_request(
        app.clone(),
        auth_request("GET", format!("/api/v1/sessions/{session_id}/feedback")),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["feedback"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn session_feedback_list_and_delete_routes() {
    // GET /api/v1/sessions/:id/session-feedback (the `/feedback <text>`
    // slash's read side) + DELETE /:feedback_id. The slash command itself
    // writes; the route test seeds via the store to prove the read + the
    // absent-delete no-op.
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let session_id = "session-feedback-route-session".to_string();
    state
        .runtime
        .store()
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    let first = state
        .runtime
        .store()
        .add_session_feedback(&session_id, "the planner felt slow")
        .await
        .unwrap();
    state
        .runtime
        .store()
        .add_session_feedback(&session_id, "/plan felt slow")
        .await
        .unwrap();

    let response = send_request(
        app.clone(),
        auth_request(
            "GET",
            format!("/api/v1/sessions/{session_id}/session-feedback"),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let items = json["feedback"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["text"], "/plan felt slow", "newest first");
    assert_eq!(items[1]["id"].as_str().unwrap(), first.id);

    // DELETE one entry; the second delete of the same id is a no-op 200.
    let response = send_request(
        app.clone(),
        auth_request(
            "DELETE",
            format!(
                "/api/v1/sessions/{session_id}/session-feedback/{}",
                first.id
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["deleted"], true);
    let response = send_request(
        app.clone(),
        auth_request(
            "DELETE",
            format!(
                "/api/v1/sessions/{session_id}/session-feedback/{}",
                first.id
            ),
        ),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "absent delete is a no-op"
    );

    // Unknown session -> 404 for both surfaces.
    let response = send_request(
        app.clone(),
        auth_request("GET", "/api/v1/sessions/no-such-session/session-feedback"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn session_system_prompt_override_roundtrip() {
    // GET/PATCH /api/v1/sessions/:id/system-prompt — the per-session
    // system-prompt override: set, read back, clear
    // with null, and 404 for an unknown session.
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let session_id = "system-prompt-route-session".to_string();
    state
        .runtime
        .store()
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();

    // Unset: null system_prompt, the metadata key advertised.
    let response = send_request(
        app.clone(),
        auth_request(
            "GET",
            format!("/api/v1/sessions/{session_id}/system-prompt"),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json["system_prompt"].is_null());
    assert_eq!(json["metadata_key"], "oxagent.system_prompt");

    // Set an override.
    let response = send_request(
        app.clone(),
        json_request(
            "PATCH",
            format!("/api/v1/sessions/{session_id}/system-prompt"),
            Body::from(r#"{"system_prompt": "You are a focused reviewer. Be terse."}"#.to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        json["system_prompt"],
        "You are a focused reviewer. Be terse."
    );

    // Read back; null clears.
    let response = send_request(
        app.clone(),
        auth_request(
            "GET",
            format!("/api/v1/sessions/{session_id}/system-prompt"),
        ),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        json["system_prompt"].as_str().unwrap(),
        "You are a focused reviewer. Be terse."
    );

    let response = send_request(
        app.clone(),
        json_request(
            "PATCH",
            format!("/api/v1/sessions/{session_id}/system-prompt"),
            Body::from(r#"{"system_prompt": null}"#.to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let response = send_request(
        app.clone(),
        auth_request(
            "GET",
            format!("/api/v1/sessions/{session_id}/system-prompt"),
        ),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(
        json["system_prompt"].is_null(),
        "null clears the override: {json}"
    );

    // Unknown session -> 404 on both surfaces.
    let response = send_request(
        app.clone(),
        auth_request("GET", "/api/v1/sessions/no-such/system-prompt"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn export_carries_the_session_feedback_annotations() {
    // The export payload now includes the operator's feedback (message
    // ratings + /feedback entries) so a shared transcript keeps its
    // annotations (card 53).
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let session_id = "export-feedback-session".to_string();
    state
        .runtime
        .store()
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    state
        .runtime
        .store()
        .append_message(
            &session_id,
            shared::types::Message::user("how do I fix the 401?"),
        )
        .await;
    state
        .runtime
        .store()
        .append_message(
            &session_id,
            shared::types::Message::assistant("check the proxy"),
        )
        .await;
    let history = state.runtime.store().get_history(&session_id).await;
    let assistant_id = history[1].id.unwrap();
    state
        .runtime
        .store()
        .put_message_feedback(
            &session_id,
            assistant_id,
            shared::types::FeedbackRating::Positive,
            Some("clear".into()),
        )
        .await
        .unwrap();
    state
        .runtime
        .store()
        .add_session_feedback(&session_id, "the planner felt slow")
        .await
        .unwrap();

    let response = send_request(
        app.clone(),
        auth_request("GET", format!("/api/v1/sessions/{session_id}/export")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let ratings = json["message_feedback"].as_array().unwrap();
    assert_eq!(ratings.len(), 1, "{json}");
    assert_eq!(ratings[0]["rating"], "positive");
    assert_eq!(ratings[0]["note"], "clear");
    let entries = json["session_feedback"].as_array().unwrap();
    assert_eq!(entries.len(), 1, "{json}");
    assert_eq!(entries[0]["text"], "the planner felt slow");
}

#[tokio::test]
async fn approved_prefixes_list_and_clear_roundtrip() {
    // GET/DELETE /api/v1/sessions/:id/approved-prefixes — the "always
    // allow" grant read + clear surface (card 55).
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let session_id = "approved-prefixes-session".to_string();
    state
        .runtime
        .store()
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    state
        .runtime
        .approvals()
        .grant_prefix(&session_id, "npm test *".to_string());
    state
        .runtime
        .approvals()
        .grant_prefix(&session_id, "cargo check *".to_string());

    let response = send_request(
        app.clone(),
        auth_request(
            "GET",
            format!("/api/v1/sessions/{session_id}/approved-prefixes"),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let prefixes = json["prefixes"].as_array().unwrap();
    assert_eq!(prefixes.len(), 2, "{json}");
    assert!(prefixes.iter().any(|p| p == "npm test *"));

    let response = send_request(
        app.clone(),
        auth_request(
            "DELETE",
            format!("/api/v1/sessions/{session_id}/approved-prefixes"),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["cleared"], 2);
    assert!(state
        .runtime
        .approvals()
        .session_grants(&session_id)
        .is_empty());

    // Unknown session -> 404.
    let response = send_request(
        app.clone(),
        auth_request("GET", "/api/v1/sessions/no-such/approved-prefixes"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

/// A benchmark cell's artifact opens in the Canvas panel: the push reads it
/// through the artifact store (it lives outside the session workspace), wraps a
/// voxel model in the fixture's viewer page, and lands as an ordinary html tab —
/// so the panel, its ticket-gated document route and its chrome are the existing
/// ones, with nothing new to learn.
#[tokio::test]
async fn test_canvas_push_opens_a_benchmark_artifact_as_an_html_tab() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let workspace = tempfile::tempdir().unwrap();
    let session_id = "canvas-artifact-session".to_string();
    state
        .runtime
        .store()
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    state
        .runtime
        .store()
        .update_session_metadata(&session_id, |meta| {
            shared::types::apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
        })
        .await
        .unwrap();

    // Capture a cell the way the runner does.
    let produced = tempfile::tempdir().unwrap();
    std::fs::write(
        produced.path().join("pagoda.vox.json"),
        r##"{"version":1,"size":{"x":4,"y":6,"z":4},"palette":{"wall":"#ffffff"},"blocks":[{"x":1,"y":0,"z":1,"c":"wall"}]}"##,
    )
    .unwrap();
    runtime::benchmarks::artifacts::capture_cell_artifacts(
        state.benchmark_artifacts_root.as_ref(),
        "run-canvas",
        "cell-canvas",
        Some(produced.path()),
        &["pagoda.vox.json".to_string()],
        &[],
    )
    .unwrap();
    let response = send_request(
        app.clone(),
        json_request(
            "POST",
            format!("/api/v1/sessions/{session_id}/canvas"),
            Body::from(
                serde_json::json!({
                    "action": "show_benchmark_artifact",
                    "benchmark_artifact": {
                        "run_id": "run-canvas",
                        "task_run_id": "cell-canvas",
                        "path": "pagoda.vox.json"
                    }
                })
                .to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let pushed: serde_json::Value = serde_json::from_slice(&body).unwrap();
    // A voxel model opens as the fixture's viewer page, not an opaque file.
    assert_eq!(pushed["tab"]["kind"], "html");
    assert_eq!(pushed["tab"]["title"], "pagoda.vox.json");
    assert_eq!(pushed["tab"]["source"], "operator");
    let content_path = pushed["tab"]["content_path"].as_str().unwrap().to_string();
    let document = std::fs::read_to_string(workspace.path().join(&content_path)).unwrap();
    assert!(document.contains("window.__VOXEL_MODEL__"));
    assert!(document.contains("\"blocks\""));

    // A page artifact opens as a page: `text/html` maps to the html tab kind, so
    // the panel renders what the model wrote instead of listing it as a file.
    std::fs::write(
        produced.path().join("scene.html"),
        "<html><body><canvas id=scene></canvas></body></html>",
    )
    .unwrap();
    runtime::benchmarks::artifacts::capture_cell_artifacts(
        state.benchmark_artifacts_root.as_ref(),
        "run-canvas",
        "cell-canvas",
        Some(produced.path()),
        &["scene.html".to_string()],
        &[],
    )
    .unwrap();
    let response = send_request(
        build_rest_router(state.clone()),
        json_request(
            "POST",
            format!("/api/v1/sessions/{session_id}/canvas"),
            Body::from(
                serde_json::json!({
                    "action": "show_benchmark_artifact",
                    "benchmark_artifact": {
                        "run_id": "run-canvas",
                        "task_run_id": "cell-canvas",
                        "path": "scene.html"
                    }
                })
                .to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let page: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(page["tab"]["kind"], "html");
    let page_path = page["tab"]["content_path"].as_str().unwrap().to_string();
    let page_document = std::fs::read_to_string(workspace.path().join(&page_path)).unwrap();
    assert!(
        page_document.contains("<canvas id=scene>"),
        "the page's own bytes are stored verbatim"
    );

    // A path that escapes the cell never reaches the panel.
    let response = send_request(
        app,
        json_request(
            "POST",
            format!("/api/v1/sessions/{session_id}/canvas"),
            Body::from(
                serde_json::json!({
                    "action": "show_benchmark_artifact",
                    "benchmark_artifact": {
                        "run_id": "run-canvas",
                        "task_run_id": "cell-canvas",
                        "path": "../escape.json"
                    }
                })
                .to_string(),
            ),
        ),
    )
    .await;
    assert!(!response.status().is_success(), "{response:?}");
}

/// A benchmark page that imports its vendored library: the ticket's scope is
/// the captured cell directory, so the page's own relative imports resolve and
/// the browser can render it — while every path stays inside that one cell.
#[tokio::test]
async fn canvas_artifact_document_serves_a_cell_pages_own_imports() {
    use axum::http::header;

    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = assembled_app(&state);
    let workspace = tempfile::tempdir().unwrap();
    let session_id = "canvas-cell-session".to_string();
    state
        .runtime
        .store()
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    state
        .runtime
        .store()
        .update_session_metadata(&session_id, |meta| {
            shared::types::apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
        })
        .await
        .unwrap();

    let produced = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(produced.path().join("fixtures/jade-pagoda-garden/vendor")).unwrap();
    std::fs::write(
        produced.path().join("pagoda.html"),
        "<html><script type=\"importmap\">{\"imports\":{\"three\":\"./fixtures/jade-pagoda-garden/vendor/three.module.js\"}}</script><script type=\"module\">import * as THREE from 'three';</script></html>",
    )
    .unwrap();
    std::fs::write(
        produced
            .path()
            .join("fixtures/jade-pagoda-garden/vendor/three.module.js"),
        "export const REVISION = '169';",
    )
    .unwrap();
    runtime::benchmarks::artifacts::capture_cell_artifacts(
        state.benchmark_artifacts_root.as_ref(),
        "run-cell",
        "cell-page",
        Some(produced.path()),
        &["pagoda.html".to_string()],
        &["fixtures/jade-pagoda-garden/vendor/three.module.js".to_string()],
    )
    .unwrap();

    let response = send_request(
        app.clone(),
        json_request(
            "POST",
            format!("/api/v1/sessions/{session_id}/canvas"),
            Body::from(
                serde_json::json!({
                    "action": "show_benchmark_artifact",
                    "benchmark_artifact": {
                        "run_id": "run-cell",
                        "task_run_id": "cell-page",
                        "path": "pagoda.html"
                    }
                })
                .to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let pushed: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(pushed["tab"]["artifact_path"], "pagoda.html");
    let tab_id = pushed["tab"]["id"].as_str().unwrap().to_string();
    let token = pushed["tab"]["artifact_token"]
        .as_str()
        .unwrap()
        .to_string();

    // A snapshot re-mints the ticket — the panel reloads constantly, and the
    // app restarts. The cell scope has to survive that minting, or the page's
    // own imports stop resolving the moment the tab is re-read, which is the
    // blank pane with no explanation.
    let response = send_request(
        app.clone(),
        auth_request("GET", format!("/api/v1/sessions/{session_id}/canvas")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let snapshot: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(snapshot["tabs"][0]["artifact_path"], "pagoda.html");
    let snapshot_token = snapshot["tabs"][0]["artifact_token"]
        .as_str()
        .expect("a snapshot re-mints the artifact ticket")
        .to_string();
    let response = send_request(
        app.clone(),
        Request::builder()
            .method("GET")
            .header(header::ORIGIN, "null")
            .uri(format!(
                "/api/v1/canvas/artifacts/{session_id}/{tab_id}/{snapshot_token}\
                 /fixtures/jade-pagoda-garden/vendor/three.module.js"
            ))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "the snapshot's ticket must still serve the cell's own files"
    );

    let document = |path: &str, origin: Option<&str>| {
        let mut request = Request::builder().method("GET");
        if let Some(origin) = origin {
            request = request.header(header::ORIGIN, origin);
        }
        request
            .uri(format!(
                "/api/v1/canvas/artifacts/{session_id}/{tab_id}/{token}/{path}"
            ))
            .body(Body::empty())
            .unwrap()
    };
    let content_type = |response: &axum::response::Response| {
        response
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string()
    };

    // The page itself, addressed by its own path inside the cell scope.
    let response = send_request(app.clone(), document("pagoda.html", None)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let mime = content_type(&response);
    assert!(mime.starts_with("text/html"), "{mime}");
    assert!(!response
        .headers()
        .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));
    let page = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert!(String::from_utf8_lossy(&page).contains("importmap"));

    // Its import resolves through the same ticket — this is what makes a
    // vendored-library page renderable in the panel at all.
    let response = send_request(
        app.clone(),
        document(
            "fixtures/jade-pagoda-garden/vendor/three.module.js",
            Some("null"),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let mime = content_type(&response);
    assert!(mime.starts_with("text/javascript"), "{mime}");
    assert_eq!(
        response
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .unwrap(),
        "null"
    );
    let library = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert!(String::from_utf8_lossy(&library).contains("REVISION"));

    const MODULE: &str = "fixtures/jade-pagoda-garden/vendor/three.module.js";
    let response = send_request(app.clone(), document(MODULE, Some("https://example.com"))).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let response = send_request(app.clone(), document("pagoda.html", Some("null"))).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let mut bad_host = document(MODULE, Some("null"));
    bad_host
        .headers_mut()
        .insert(header::HOST, "example.com".parse().unwrap());
    let response = send_request(app.clone(), bad_host).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let mut invalid = document(MODULE, Some("null"));
    *invalid.uri_mut() =
        format!("/api/v1/canvas/artifacts/{session_id}/{tab_id}/invalid-ticket/{MODULE}")
            .parse()
            .unwrap();
    let response = send_request(app.clone(), invalid).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(!response
        .headers()
        .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));

    // Nothing outside the captured cell is reachable through the ticket.
    let response = send_request(app, document("../../../etc/passwd", Some("null"))).await;
    assert!(!response.status().is_success());
}

#[tokio::test]
async fn test_canvas_routes_snapshot_push_close_and_raw_bytes() {
    // The operator surface for the desktop Canvas panel: push (URL + file),
    // snapshot, artifact bytes (JSON base64 — auth stays in the header),
    // close, and clear.
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let workspace = tempfile::tempdir().unwrap();
    let session_id = "canvas-route-session".to_string();
    state
        .runtime
        .store()
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    state
        .runtime
        .store()
        .update_session_metadata(&session_id, |meta| {
            shared::types::apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
        })
        .await
        .unwrap();
    std::fs::write(workspace.path().join("report.md"), "# Report").unwrap();

    // Snapshot starts empty.
    let response = send_request(
        app.clone(),
        auth_request("GET", format!("/api/v1/sessions/{session_id}/canvas")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["tab_count"], 0);

    // Push a browser tab (loopback) — ok.
    let response = send_request(
        app.clone(),
        json_request(
            "POST",
            format!("/api/v1/sessions/{session_id}/canvas"),
            Body::from(
                serde_json::json!({
                    "action": "show_url",
                    "url": "http://localhost:5173",
                    "title": "Vite"
                })
                .to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["tab"]["kind"], "browser");
    assert_eq!(json["tab"]["source"], "operator");
    let browser_id = json["tab"]["id"].as_str().unwrap().to_string();

    // Push a non-loopback URL — the shared policy rejects it.
    let response = send_request(
        app.clone(),
        json_request(
            "POST",
            format!("/api/v1/sessions/{session_id}/canvas"),
            Body::from(
                serde_json::json!({"action": "show_url", "url": "http://example.com"}).to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    // Push a workspace file — copied into the canvas dir.
    let response = send_request(
        app.clone(),
        json_request(
            "POST",
            format!("/api/v1/sessions/{session_id}/canvas"),
            Body::from(serde_json::json!({"action": "show_file", "path": "report.md"}).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["tab"]["kind"], "markdown");
    let artifact_id = json["tab"]["id"].as_str().unwrap().to_string();
    let content_path = json["tab"]["content_path"].as_str().unwrap().to_string();
    assert!(
        content_path.starts_with(".oxagent/canvas/"),
        "{content_path}"
    );

    // Snapshot carries both tabs, oldest-first.
    let response = send_request(
        app.clone(),
        auth_request("GET", format!("/api/v1/sessions/{session_id}/canvas")),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["tab_count"], 2);
    assert_eq!(json["tabs"][0]["id"], browser_id, "oldest first");
    assert_eq!(json["tabs"][1]["id"], artifact_id);

    // Raw bytes: base64 round-trip of the copied artifact.
    let response = send_request(
        app.clone(),
        auth_request(
            "GET",
            format!("/api/v1/sessions/{session_id}/canvas/{artifact_id}/raw"),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["mime"], "text/markdown");
    assert_eq!(json["size"], "# Report".len());
    use base64::Engine as _;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(json["data_base64"].as_str().unwrap())
        .unwrap();
    assert_eq!(decoded, b"# Report");

    // Raw bytes on a browser tab — a client-shaped 400.
    let response = send_request(
        app.clone(),
        auth_request(
            "GET",
            format!("/api/v1/sessions/{session_id}/canvas/{browser_id}/raw"),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    // Unknown tab raw + close → 404.
    for uri in [
        format!("/api/v1/sessions/{session_id}/canvas/missing/raw"),
        format!("/api/v1/sessions/{session_id}/canvas/missing"),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(if uri.ends_with("/raw") {
                        "GET"
                    } else {
                        "DELETE"
                    })
                    .uri(uri)
                    .header("Authorization", TEST_AUTH_HEADER)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    // Close the browser tab; the artifact tab survives.
    let response = send_request(
        app.clone(),
        auth_request(
            "DELETE",
            format!("/api/v1/sessions/{session_id}/canvas/{browser_id}"),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let response = send_request(
        app.clone(),
        auth_request("GET", format!("/api/v1/sessions/{session_id}/canvas")),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["tab_count"], 1);

    // Clear-all; the canvas artifact dir is emptied too.
    let response = send_request(
        app.clone(),
        auth_request("DELETE", format!("/api/v1/sessions/{session_id}/canvas")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["cleared"], 1);
    let canvas_dir = workspace.path().join(".oxagent/canvas").join(&session_id);
    assert!(
        !canvas_dir.exists() || std::fs::read_dir(&canvas_dir).unwrap().count() == 0,
        "clear unlinks the artifacts"
    );
}

#[tokio::test]
async fn test_canvas_route_navigates_an_existing_browser_tab() {
    // The desktop URL bar: POST show_url with `tab_id` repoints the tab in
    // place — same policy, same session scope, no forked row.
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let session_id = "canvas-navigate-session".to_string();
    state
        .runtime
        .store()
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();

    let push = |app: &axum::Router, body: serde_json::Value| {
        let app = app.clone();
        let uri = format!("/api/v1/sessions/{session_id}/canvas");
        async move { send_request(app, json_request("POST", uri, Body::from(body.to_string()))).await }
    };

    let response = push(
        &app,
        serde_json::json!({"action": "show_url", "url": "http://localhost:5173"}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let browser_id = json["tab"]["id"].as_str().unwrap().to_string();

    // Navigate the same tab.
    let response = push(
        &app,
        serde_json::json!({
            "action": "show_url",
            "url": "http://127.0.0.1:8080/app",
            "tab_id": browser_id
        }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["tab"]["id"], browser_id.as_str());
    assert_eq!(json["tab"]["url"], "http://127.0.0.1:8080/app");

    // Snapshot still holds exactly one tab.
    let response = send_request(
        app.clone(),
        auth_request("GET", format!("/api/v1/sessions/{session_id}/canvas")),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["tab_count"], 1);

    // The policy still binds the navigate path.
    let response = push(
        &app,
        serde_json::json!({
            "action": "show_url",
            "url": "http://example.com",
            "tab_id": browser_id
        }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn canvas_routes_require_auth() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    for (method, uri) in [
        ("GET", "/api/v1/sessions/s/canvas"),
        ("POST", "/api/v1/sessions/s/canvas"),
        ("DELETE", "/api/v1/sessions/s/canvas"),
        ("DELETE", "/api/v1/sessions/s/canvas/t"),
        ("GET", "/api/v1/sessions/s/canvas/t/raw"),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::UNAUTHORIZED,
            "{method} {uri}"
        );
    }
}

#[tokio::test]
async fn test_persona_authoring_create_read_update_delete() {
    let user_root = tempfile::tempdir().unwrap();
    let (state, _provider, _artifact) = make_test_state_with_config(
        Vec::new(),
        "http://127.0.0.1:9/v1".to_string(),
        "upstream-secret".to_string(),
        false,
        |config| {
            config.agent.loop_config.persona_user_root = Some(user_root.path().to_path_buf());
        },
    )
    .await;
    let app = build_rest_router(state.clone());

    // CREATE: 201, and the file lands in the user scope with trimmed content.
    let response = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/personas",
            Body::from(serde_json::json!({ "name": "mine", "content": "sass rules" }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let written = user_root.path().join("mine.md");
    assert_eq!(std::fs::read_to_string(&written).unwrap(), "sass rules\n");

    // LIST: the authored persona appears in the user scope. Bundled voices
    // legitimately ride along (generation materialization populates the
    // bundled root), so this is containment, not deep-equality.
    let response = send_request(app.clone(), auth_request("GET", "/api/v1/personas")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let listed = json["personas"].as_array().cloned().unwrap_or_default();
    assert!(
        listed
            .iter()
            .any(|p| p["name"] == "mine" && p["source"] == "user"),
        "{listed:?}"
    );

    // READ: content comes back with its scope attached.
    let response = send_request(app.clone(), auth_request("GET", "/api/v1/personas/mine")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["source"], "user");
    assert_eq!(json["content"], "sass rules\n");

    // UPDATE: the same name overwrites in place — no duplicate file.
    let response = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/personas",
            Body::from(serde_json::json!({ "name": "mine", "content": "new sass" }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(std::fs::read_to_string(&written).unwrap(), "new sass\n");

    // A hostile name is a 400, never a traversal write.
    let response = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/personas",
            Body::from(serde_json::json!({ "name": "../escape", "content": "x" }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    // Empty (whitespace-only) content is a 400 too.
    let response = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/personas",
            Body::from(serde_json::json!({ "name": "blank", "content": "   " }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    // DELETE removes the user-scope file; a second delete is a 404.
    let response = send_request(app.clone(), auth_request("DELETE", "/api/v1/personas/mine")).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(!written.exists());
    let response = send_request(app.clone(), auth_request("DELETE", "/api/v1/personas/mine")).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_personas_listing_lists_all_three_scopes_precedence_major() {
    let own_workspace = tempfile::tempdir().unwrap();
    let personas = own_workspace.path().join(".oxagent").join("personas");
    std::fs::create_dir_all(&personas).unwrap();
    std::fs::write(personas.join("voice.md"), "ws").unwrap();
    let user_root = tempfile::tempdir().unwrap();
    std::fs::write(user_root.path().join("voice.md"), "user").unwrap();
    std::fs::write(user_root.path().join("calm.md"), "user").unwrap();
    let bundled_root = tempfile::tempdir().unwrap();
    std::fs::write(bundled_root.path().join("calm.md"), "bundled").unwrap();
    std::fs::write(bundled_root.path().join("hype.md"), "bundled").unwrap();

    let (state, _provider, _artifact) = make_test_state_with_config(
        Vec::new(),
        "http://127.0.0.1:9/v1".to_string(),
        "upstream-secret".to_string(),
        false,
        |config| {
            config.agent.workspace = own_workspace.path().to_path_buf();
            config.agent.loop_config.persona_user_root = Some(user_root.path().to_path_buf());
            config.agent.loop_config.persona_bundled_root = Some(bundled_root.path().to_path_buf());
        },
    )
    .await;
    let app = build_rest_router(state.clone());

    let response = send_request(app.clone(), auth_request("GET", "/api/v1/personas")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        json["personas"],
        serde_json::json!([
            {"name": "voice", "source": "workspace"},
            {"name": "calm", "source": "user"},
            {"name": "hype", "source": "bundled"},
        ]),
        "precedence-major order; workspace voice shadows user voice, user calm shadows bundled calm"
    );
}

#[tokio::test]
async fn test_agent_loop_settings_parallel_width_round_trips_and_rejects_out_of_range() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());

    // The wave width is a real dial: 1 (one at a time) .. 4 (the ceiling).
    let response = send_request(
        app.clone(),
        json_request(
            "PATCH",
            "/api/v1/agent-loop-settings",
            Body::from(serde_json::json!({ "parallel_tool_call_width": 2 }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["parallel_tool_call_width"], 2);
    assert_eq!(
        state
            .config_snapshot()
            .unwrap()
            .agent
            .loop_config
            .parallel_tool_call_width,
        2
    );

    // Out of range is a 400, never a silently clamped surprise.
    for bad in [0, 5] {
        let response = send_request(
            app.clone(),
            json_request(
                "PATCH",
                "/api/v1/agent-loop-settings",
                Body::from(serde_json::json!({ "parallel_tool_call_width": bad }).to_string()),
            ),
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::BAD_REQUEST,
            "{bad} must be refused"
        );
    }
}

#[tokio::test]
async fn test_agent_loop_settings_persona_set_clear_and_reject_traversal() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());

    // GET surfaces persona as null while unset.
    let response = send_request(
        app.clone(),
        auth_request("GET", "/api/v1/agent-loop-settings"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json["persona"].is_null());

    // PATCH selects a persona by NAME and persists it into the live snapshot.
    let response = send_request(
        app.clone(),
        json_request(
            "PATCH",
            "/api/v1/agent-loop-settings",
            Body::from(serde_json::json!({ "persona": "hype" }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["persona"], "hype");
    let loop_config = state.config_snapshot().unwrap().agent.loop_config;
    assert_eq!(loop_config.persona.as_deref(), Some("hype"));

    // PATCH null clears it — the nested option distinguishes "absent key =
    // leave alone" from an explicit clear.
    let response = send_request(
        app.clone(),
        json_request(
            "PATCH",
            "/api/v1/agent-loop-settings",
            Body::from(serde_json::json!({ "persona": null }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["persona"], serde_json::Value::Null);
    assert!(state
        .config_snapshot()
        .unwrap()
        .agent
        .loop_config
        .persona
        .is_none());

    // A name that could traverse the personas directories is a 400, never a
    // silent set: `Config::validate` runs inside `apply_config`.
    let response = send_request(
        app.clone(),
        json_request(
            "PATCH",
            "/api/v1/agent-loop-settings",
            Body::from(serde_json::json!({ "persona": "../escape" }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(state
        .config_snapshot()
        .unwrap()
        .agent
        .loop_config
        .persona
        .is_none());
}

#[tokio::test]
async fn test_agent_loop_settings_read_write_brief_budget_knobs() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());

    // GET surfaces the brief-budget knobs with their shipped defaults.
    let response = send_request(
        app.clone(),
        auth_request("GET", "/api/v1/agent-loop-settings"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["project_memory"], true);
    assert_eq!(json["repo_map"], true);
    // No per-file cap by default: instruction files are injected whole. The
    // combined budget ships ON, as a backstop sized well above an ordinary
    // repo's tiers.
    assert!(json["max_instruction_file_chars"].is_null());
    assert_eq!(json["instruction_budget_chars"], 32 * 1024);
    // Commit attribution ships ON: the platform owns the attribution line.
    assert_eq!(json["commit_attribution"], "oxagent");

    // PATCH flips the two switches and sets both caps, persisting into
    // the live config snapshot the next run reads.
    let response = send_request(
        app.clone(),
        json_request(
            "PATCH",
            "/api/v1/agent-loop-settings",
            Body::from(
                serde_json::json!({
                    "project_memory": false,
                    "repo_map": false,
                    "max_instruction_file_chars": 4000,
                    "instruction_budget_chars": 20000
                })
                .to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["project_memory"], false);
    assert_eq!(json["repo_map"], false);
    assert_eq!(json["max_instruction_file_chars"], 4000);
    assert_eq!(json["instruction_budget_chars"], 20000);
    let loop_config = state.config_snapshot().unwrap().agent.loop_config;
    assert!(!loop_config.project_memory);
    assert!(!loop_config.repo_map);
    assert_eq!(loop_config.max_instruction_file_chars, Some(4000));
    assert_eq!(loop_config.instruction_budget_chars, Some(20000));

    // `0` is the explicit "unbounded" value for both caps, and it round-trips as
    // null rather than as a zero-length bound that would amputate every file.
    let response = send_request(
        app.clone(),
        json_request(
            "PATCH",
            "/api/v1/agent-loop-settings",
            Body::from(
                serde_json::json!({
                    "max_instruction_file_chars": 0,
                    "instruction_budget_chars": 0
                })
                .to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json["max_instruction_file_chars"].is_null());
    assert!(json["instruction_budget_chars"].is_null());
    let loop_config = state.config_snapshot().unwrap().agent.loop_config;
    assert_eq!(loop_config.max_instruction_file_chars, None);
    assert_eq!(loop_config.instruction_budget_chars, None);
    // The omitted fields keep the values the PATCH before them set: a partial
    // body must not silently re-enable the knobs it does not mention.
    assert_eq!(json["project_memory"], false);
    assert_eq!(json["repo_map"], false);
}

#[tokio::test]
async fn test_agent_loop_settings_commit_attribution_round_trips_and_rejects_unknown() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());

    let patch = |app: axum::Router, value: &str| {
        let uri = "/api/v1/agent-loop-settings";
        let body = serde_json::json!({ "commit_attribution": value }).to_string();
        async move { send_request(app, json_request("PATCH", uri, Body::from(body))).await }
    };

    // Every mode round-trips into the live config snapshot.
    for (wire, expected) in [
        ("strip", config::CommitAttribution::Strip),
        ("off", config::CommitAttribution::Off),
        ("oxagent", config::CommitAttribution::OxAgent),
    ] {
        let response = patch(app.clone(), wire).await;
        assert_eq!(response.status(), StatusCode::OK, "mode {wire}");
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["commit_attribution"], wire);
        assert_eq!(
            state
                .config_snapshot()
                .unwrap()
                .agent
                .loop_config
                .commit_attribution,
            expected,
            "mode {wire}"
        );
    }

    // An unknown mode is a named 400, not a silent default.
    let response = patch(app, "coauthored").await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(
        json["error"]
            .as_str()
            .unwrap()
            .contains("commit_attribution"),
        "{json}"
    );
}

#[tokio::test]
async fn test_agent_loop_settings_expose_the_nudge_dials() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());

    // GET surfaces the shipped defaults: the verification hold is on, both
    // repeat tripwires follow posture (null pins).
    let response = send_request(
        app.clone(),
        auth_request("GET", "/api/v1/agent-loop-settings"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["verification_nudge"], true);
    assert!(json["repeated_thrash_success"].is_null());
    assert!(json["repeated_thrash_failure"].is_null());

    let patch = |app: axum::Router, body: serde_json::Value| {
        let uri = "/api/v1/agent-loop-settings";
        async move {
            send_request(
                app,
                json_request("PATCH", uri, Body::from(body.to_string())),
            )
            .await
        }
    };

    // The hold is disarmed and both tripwires pinned: every value lands in
    // the live config snapshot.
    let response = patch(
        app.clone(),
        serde_json::json!({
            "verification_nudge": false,
            "repeated_thrash_success": false,
            "repeated_thrash_failure": true,
        }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["verification_nudge"], false);
    assert_eq!(json["repeated_thrash_success"], false);
    assert_eq!(json["repeated_thrash_failure"], true);
    let loop_config = state.config_snapshot().unwrap().agent.loop_config;
    assert!(!loop_config.verification_nudge);
    assert_eq!(loop_config.repeated_thrash_success, Some(false));
    assert_eq!(loop_config.repeated_thrash_failure, Some(true));

    // An explicit null returns a tripwire to its posture default; the hold is
    // a plain bool, so an absent key leaves its stored value alone.
    let response = patch(
        app,
        serde_json::json!({"repeated_thrash_success": null, "verification_nudge": null}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let loop_config = state.config_snapshot().unwrap().agent.loop_config;
    assert_eq!(loop_config.repeated_thrash_success, None);
    assert!(
        !loop_config.verification_nudge,
        "an absent verification_nudge leaves the value alone"
    );
}

#[tokio::test]
async fn test_agent_loop_settings_compaction_strategy_round_trips_and_rejects_unknown() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());

    // GET surfaces the shipped defaults: the LLM recap and retention 5.
    let response = send_request(
        app.clone(),
        auth_request("GET", "/api/v1/agent-loop-settings"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["compaction_strategy"], "llm");
    assert_eq!(json["compaction_archive_retention"], 5);

    let patch = |app: axum::Router, body: serde_json::Value| {
        let uri = "/api/v1/agent-loop-settings";
        async move {
            send_request(
                app,
                json_request("PATCH", uri, Body::from(body.to_string())),
            )
            .await
        }
    };

    // Every strategy round-trips into the live config snapshot, retention
    // riding along.
    for (wire, expected) in [
        ("preview", config::CompactionStrategy::Preview),
        ("archive", config::CompactionStrategy::Archive),
        ("llm", config::CompactionStrategy::Llm),
    ] {
        let response = patch(
            app.clone(),
            serde_json::json!({
                "compaction_strategy": wire,
                "compaction_archive_retention": 9
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK, "strategy {wire}");
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["compaction_strategy"], wire);
        assert_eq!(json["compaction_archive_retention"], 9);
        let loop_config = state.config_snapshot().unwrap().agent.loop_config;
        assert_eq!(loop_config.compaction_strategy, expected, "strategy {wire}");
        assert_eq!(loop_config.compaction_archive_retention, 9);
    }

    // An unknown strategy is a named 400, not a silent default.
    let response = patch(
        app,
        serde_json::json!({ "compaction_strategy": "semantic" }),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(
        json["error"]
            .as_str()
            .unwrap()
            .contains("compaction_strategy"),
        "{json}"
    );
}

#[tokio::test]
async fn test_memory_settings_read_write_and_on_demand_purge() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());

    // GET surfaces the retention knobs and a live database profile.
    let response = send_request(app.clone(), auth_request("GET", "/api/v1/memory-settings")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["retention"]["run_diagnostics_days"], 30);
    assert_eq!(json["retention"]["benchmark_runs_days"], 0);
    assert_eq!(json["retention"]["archived_session_days"], 0);
    assert!(json["database"]["db_bytes"].as_u64().unwrap() > 0);
    assert!(json["last_sweep"].is_null() || json["last_sweep"].is_object());

    // PATCH re-scopes the knobs (0 = keep forever is a valid explicit value)
    // and persists into the live config snapshot.
    let response = send_request(
        app.clone(),
        json_request(
            "PATCH",
            "/api/v1/memory-settings",
            Body::from(
                serde_json::json!({
                    "run_diagnostics_days": 7,
                    "archived_session_days": 0,
                    "sweep_interval_hours": 6
                })
                .to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["retention"]["run_diagnostics_days"], 7);
    assert_eq!(json["retention"]["sweep_interval_hours"], 6);
    assert_eq!(
        state
            .config_snapshot()
            .unwrap()
            .memory
            .retention
            .run_diagnostics_days,
        7
    );

    // POST purge runs the sweep on demand and reports what it did.
    let response = send_request(
        app,
        json_request(
            "POST",
            "/api/v1/memory/purge",
            Body::from(serde_json::json!({ "vacuum": true }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["purged"]["vacuumed"], true);
    assert!(json["purged"]["finished_at"].is_string());
    assert!(state.runtime.last_retention_sweep().await.is_some());
}

// ── swarm-presets CRUD (Swarm Crews) ────────────────────────────────────

#[tokio::test]
async fn test_swarm_presets_crud_round_trip() {
    use axum::body::Body;
    use axum::http::StatusCode;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state);
    let crew_body = serde_json::json!({
        "name": "research crew",
        "workers": ["grug"],
        "worker_reasoning": {"grug": "high"},
        "worker_count": 3,
        "approval_policy": "prompt",
        "apply_policy": "agent",
        "child_channel": true,
    });

    // Create → the stored Crew with a minted id.
    let response = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/swarm-presets",
            Body::from(crew_body.to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let created: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let id = created["crew"]["id"].as_str().unwrap().to_string();
    assert_eq!(created["crew"]["name"], "research crew");
    assert_eq!(created["crew"]["payload"]["worker_count"], 3);

    // Upsert by name: same name, same id, updated payload.
    let mut replace = crew_body.clone();
    replace["worker_count"] = serde_json::json!(4);
    let response = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/swarm-presets",
            Body::from(replace.to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let upserted: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(upserted["crew"]["id"].as_str().unwrap(), id);
    assert_eq!(upserted["crew"]["payload"]["worker_count"], 4);

    // List shows exactly one crew (no duplicate per name).
    let response = send_request(app.clone(), auth_request("GET", "/api/v1/swarm-presets")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let list: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(list["crew_count"], 1);
    assert_eq!(list["crews"].as_array().unwrap().len(), 1);

    // PATCH forbids renames — the id in the path is authoritative.
    let response = send_request(app.clone(), json_request("PATCH", format!("/api/v1/swarm-presets/{id}"), Body::from(
                    serde_json::json!({"name": "other name", "worker_count": 2, "approval_policy": "prompt"}).to_string(),
                ))).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    // Unknown id → 404.
    let response = send_request(
        app.clone(),
        auth_request("GET", "/api/v1/swarm-presets/no-such-id"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    // Delete is idempotent: both calls succeed, the second finds nothing.
    for _ in 0..2 {
        let response = send_request(
            app.clone(),
            auth_request("DELETE", format!("/api/v1/swarm-presets/{id}")),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
    }
    let response = send_request(
        app,
        auth_request("GET", format!("/api/v1/swarm-presets/{id}")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_swarm_presets_save_time_validation_mirrors_the_launch_rules() {
    use axum::body::Body;
    use axum::http::StatusCode;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state);

    // A Crew that saves full-access children without YOLO approval mode is
    // rejected at SAVE time with the launch route's rule, not at launch.
    let response = send_request(
        app,
        json_request(
            "POST",
            "/api/v1/swarm-presets",
            Body::from(
                serde_json::json!({
                    "name": "too hot",
                    "worker_count": 2,
                    "approval_policy": "workspace",
                    "child_sandbox": "full-access",
                })
                .to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(
        json["error"].as_str().unwrap().contains("unattended"),
        "expected the full-access pairing rule in the error, got: {json}"
    );

    // A thinking level naming a worker outside the roster is rejected too.
    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let response = send_request(
        build_rest_router(state),
        json_request(
            "POST",
            "/api/v1/swarm-presets",
            Body::from(
                serde_json::json!({
                    "name": "stranger levels",
                    "workers": ["grug"],
                    "worker_reasoning": {"ghost": "high"},
                    "approval_policy": "prompt",
                })
                .to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    // A missing name is a 400, not a silent empty-name row.
    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let response = send_request(
        build_rest_router(state),
        json_request(
            "POST",
            "/api/v1/swarm-presets",
            Body::from(
                serde_json::json!({"worker_count": 2, "approval_policy": "prompt"}).to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

/// The goal lifecycle over the REST surface: PATCH sets (and mirrors the
/// objective), GET returns the row + events, pause/resume drive the status,
/// DELETE clears, and the compat objective PATCH still reports the same
/// shape it always did.
#[tokio::test]
async fn goal_routes_drive_the_lifecycle() {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::util::ServiceExt;

    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());

    // Create a session to work on.
    let create = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/sessions",
            Body::from(serde_json::json!({"title": "goal-routes"}).to_string()),
        ),
    )
    .await;
    assert_eq!(create.status(), StatusCode::OK);
    let create_json: serde_json::Value =
        serde_json::from_slice(&to_bytes(create.into_body(), usize::MAX).await.unwrap()).unwrap();
    let session_id = create_json["session_id"].as_str().unwrap().to_string();

    async fn patch_goal(
        app: &axum::Router,
        session_id: &str,
        body: serde_json::Value,
    ) -> (axum::http::StatusCode, serde_json::Value) {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PATCH")
                    .uri(format!("/api/v1/sessions/{session_id}/goal"))
                    .header("Authorization", TEST_AUTH_HEADER)
                    .header("Content-Type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let value: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        (status, value)
    }

    // Set: status active, budget from the config default (none here).
    let (status, body) = patch_goal(
        &app,
        &session_id,
        serde_json::json!({"objective": "ship goal mode"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "active");
    assert_eq!(body["objective"], "ship goal mode");

    // GET: row + empty verification/event history tail.
    let response = send_request(
        app.clone(),
        auth_request("GET", format!("/api/v1/sessions/{session_id}/goal")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let goal_json: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(goal_json["goal"]["objective"], "ship goal mode");
    assert_eq!(goal_json["goal"]["status"], "active");
    assert!(goal_json["latest_verification"].is_null());
    assert_eq!(goal_json["events"].as_array().map(Vec::len), Some(1));

    // Pause → resume drives the status machine, and the response carries the
    // patch's effect contract: the pause changed something, an identity
    // resume changed nothing (the silent 200 was half of the parked-goal
    // report — the client must not toast "Goal resumed" for a no-op).
    let (status, body) =
        patch_goal(&app, &session_id, serde_json::json!({"status": "paused"})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "paused");
    assert_eq!(body["changed"], true);
    assert_eq!(body["paused_reason"], "operator");
    let (status, body) =
        patch_goal(&app, &session_id, serde_json::json!({"status": "active"})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "active");
    assert_eq!(body["changed"], true);
    assert_eq!(body["paused_reason"], serde_json::Value::Null);
    let (status, body) =
        patch_goal(&app, &session_id, serde_json::json!({"status": "active"})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["changed"], false, "an identity patch changes nothing");

    // A resume of a cap-parked goal grants another window, and the response
    // says how much: the operator bought iterations, not a status flip.
    let cap = state.runtime.generation().config.goal.max_iterations as i64;
    let mut goal = runtime::goal::get_or_seed_goal(&state.runtime, &session_id)
        .await
        .unwrap()
        .unwrap();
    goal.iteration = cap;
    state
        .runtime
        .store()
        .save_session_goal(&goal)
        .await
        .unwrap();
    let (status, body) =
        patch_goal(&app, &session_id, serde_json::json!({"status": "paused"})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["paused_reason"], "operator");
    let (status, body) =
        patch_goal(&app, &session_id, serde_json::json!({"status": "active"})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["granted_iterations"], cap);
    assert_eq!(body["iteration_ceiling"], cap * 2);

    // An exhausted budget cannot be resumed: 409 + the machine-readable code,
    // never the 500 it used to read as.
    let (status, _) = patch_goal(&app, &session_id, serde_json::json!({"token_budget": 10})).await;
    assert_eq!(status, StatusCode::OK);
    let mut goal = runtime::goal::get_or_seed_goal(&state.runtime, &session_id)
        .await
        .unwrap()
        .unwrap();
    goal.tokens_used = 10;
    goal.status = shared::goal::GoalStatus::BudgetLimited;
    state
        .runtime
        .store()
        .save_session_goal(&goal)
        .await
        .unwrap();
    let (status, body) =
        patch_goal(&app, &session_id, serde_json::json!({"status": "active"})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], shared::goal::GOAL_BUDGET_EXHAUSTED, "{body}");
    assert!(
        body["error"]
            .as_str()
            .is_some_and(|message| message.contains("raise `token_budget`")),
        "{body}"
    );

    // The operator's Mark complete: legal from a parked state, recorded as an
    // acceptance (never a machine verification), and terminal.
    let (status, body) = patch_goal(
        &app,
        &session_id,
        serde_json::json!({"status": "complete", "note": "checked by hand"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "complete");
    let response = send_request(
        app.clone(),
        auth_request("GET", format!("/api/v1/sessions/{session_id}/goal")),
    )
    .await;
    let goal_json: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(goal_json["latest_verification"]["source"], "operator");
    assert_eq!(goal_json["latest_verification"]["passed"], true);
    assert!(goal_json["latest_verification"]["run_id"].is_null());
    assert_eq!(
        goal_json["latest_verification"]["reason"],
        "checked by hand"
    );

    // `complete` is terminal: reviving it is an illegal edge → 409.
    let (status, body) =
        patch_goal(&app, &session_id, serde_json::json!({"status": "active"})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        body["error"]
            .as_str()
            .is_some_and(|message| message.contains("illegal goal transition")),
        "{body}"
    );
    assert!(
        body.get("code").is_none(),
        "only coded refusals carry a code"
    );

    // A live goal's read explains a stall: the computed `blocked_by` names the
    // guard the next drain pass will stop on.
    let (status, _) = patch_goal(
        &app,
        &session_id,
        serde_json::json!({"objective": "blocked read"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let response = send_request(
        app.clone(),
        auth_request("GET", format!("/api/v1/sessions/{session_id}/goal")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert!(
        body.get("blocked_by").is_none(),
        "nothing is in the way of a fresh goal: {body}"
    );
    let cap = state.runtime.generation().config.goal.max_iterations as i64;
    let mut goal = runtime::goal::get_or_seed_goal(&state.runtime, &session_id)
        .await
        .unwrap()
        .unwrap();
    goal.iteration = cap;
    state
        .runtime
        .store()
        .save_session_goal(&goal)
        .await
        .unwrap();
    let response = send_request(
        app.clone(),
        auth_request("GET", format!("/api/v1/sessions/{session_id}/goal")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(body["blocked_by"], "iteration_ceiling", "{body}");

    // A fresh objective is the revival, and it resets the row.
    let (status, _) = patch_goal(
        &app,
        &session_id,
        serde_json::json!({"objective": "fresh objective"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let revived = runtime::goal::get_or_seed_goal(&state.runtime, &session_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(revived.status, shared::goal::GoalStatus::Active);
    assert_eq!(revived.objective, "fresh objective");

    // Budget raise applies and is reflected.
    let (status, body) = patch_goal(
        &app,
        &session_id,
        serde_json::json!({"token_budget": 100_000}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["token_budget"], 100_000);

    // The compat objective PATCH still works and keeps its JSON shape — and
    // routes through the goal service (the mirror + row both move).
    let response = send_request(
        app.clone(),
        json_request(
            "PATCH",
            format!("/api/v1/sessions/{session_id}/objective"),
            Body::from(serde_json::json!({"objective": "compat objective"}).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let compat: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(compat["objective"], "compat objective");
    assert_eq!(compat["updated"], true);
    let goal = runtime::goal::get_or_seed_goal(&state.runtime, &session_id)
        .await
        .unwrap()
        .expect("compat write creates a goal row");
    assert_eq!(goal.objective, "compat objective");
    assert_eq!(goal.tokens_used, 0, "a compat set replaces (resets usage)");

    // DELETE clears.
    let response = send_request(
        app.clone(),
        auth_request("DELETE", format!("/api/v1/sessions/{session_id}/goal")),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let cleared = runtime::goal::get_or_seed_goal(&state.runtime, &session_id)
        .await
        .unwrap();
    assert!(cleared.is_none(), "the goal row must be gone");
    let meta = state
        .runtime
        .sessions()
        .metadata(&session_id)
        .await
        .unwrap();
    assert!(
        shared::types::session_objective(&meta).is_none(),
        "the objective mirror must be unpinned"
    );
}

/// The ESC-pauses-goal contract, server side (the desktop's esc hint and the
/// Stop button both land on `POST /sessions/:id/oxloop/cancel`): cancelling a
/// live run on a session with an active goal pauses the goal and reports
/// `goal_paused: true`; a stop with nothing running leaves the goal alone.
#[tokio::test]
async fn stop_pauses_an_active_goal_only_when_a_run_was_cancelled() {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::util::ServiceExt;

    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());

    // Session + active goal.
    let create = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/sessions",
            Body::from(serde_json::json!({"title": "goal-stop"}).to_string()),
        ),
    )
    .await;
    let create_json: serde_json::Value =
        serde_json::from_slice(&to_bytes(create.into_body(), usize::MAX).await.unwrap()).unwrap();
    let session_id = create_json["session_id"].as_str().unwrap().to_string();

    let patch = send_request(
        app.clone(),
        json_request(
            "PATCH",
            format!("/api/v1/sessions/{session_id}/goal"),
            Body::from(serde_json::json!({"objective": "keep working"}).to_string()),
        ),
    )
    .await;
    assert_eq!(patch.status(), StatusCode::OK);

    async fn cancel(app: &axum::Router, session_id: &str) -> serde_json::Value {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/v1/sessions/{session_id}/oxloop/cancel"))
                    .header("Authorization", TEST_AUTH_HEADER)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap()
    }

    // Stop with nothing running: nothing is cancelled, the goal survives.
    let body = cancel(&app, &session_id).await;
    assert_eq!(body["cancelled"], false);
    assert_eq!(body["goal_paused"], false);
    let goal = runtime::goal::get_or_seed_goal(&state.runtime, &session_id)
        .await
        .unwrap()
        .expect("goal row exists");
    assert_eq!(goal.status, shared::goal::GoalStatus::Active);

    // A goal-driven run is live (supervisor ticket): stop cancels the run
    // AND pauses the goal.
    let ticket = shared::supervisor::RunTicket {
        run_id: "goal-run-1".to_string(),
        session_id: Some(session_id.clone()),
        kind: shared::supervisor::RunKind::Chat,
        parent_run_id: None,
        generation_id: state.runtime.generation().id,
        created_at: chrono::Utc::now(),
    };
    state.runtime.runs().register(ticket).await.unwrap();
    let body = cancel(&app, &session_id).await;
    assert_eq!(body["cancelled"], true);
    assert_eq!(body["goal_paused"], true);
    let goal = runtime::goal::get_or_seed_goal(&state.runtime, &session_id)
        .await
        .unwrap()
        .expect("goal row exists");
    assert_eq!(
        goal.status,
        shared::goal::GoalStatus::Paused,
        "stop means stop working on it"
    );
    let events = state
        .runtime
        .store()
        .goal_events(&session_id, 50)
        .await
        .unwrap();
    assert!(
        events
            .iter()
            .any(|e| e.kind == "status_updated"
                && e.payload_json.contains("operator stopped the run")),
        "{events:?}"
    );
}

/// The same stop contract for scheduled session work: a stop on a session
/// whose work worker is armed parks the worker (`worker_parked: true`,
/// auto-run off, no queued demand) so the next pending checklist item and the
/// schedule cadence hold until an explicit arm — a stop must not be undone by
/// the next tick. A stop with nothing running leaves the worker alone.
#[tokio::test]
async fn stop_parks_an_armed_session_worker_only_when_a_run_was_cancelled() {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::util::ServiceExt;

    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());

    let create = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/sessions",
            Body::from(serde_json::json!({"title": "worker-stop"}).to_string()),
        ),
    )
    .await;
    let create_json: serde_json::Value =
        serde_json::from_slice(&to_bytes(create.into_body(), usize::MAX).await.unwrap()).unwrap();
    let session_id = create_json["session_id"].as_str().unwrap().to_string();

    // Armed worker with queued demand — what a goal-loop's driver looks like
    // while an item is in flight.
    state
        .runtime
        .store()
        .as_ref()
        .update_work_state(&session_id, |work| {
            work.worker.auto_run = true;
            work.worker.run_requested = true;
            work.worker.status = runtime::memory::WorkerStatus::Running;
        })
        .await
        .unwrap();

    async fn cancel(app: &axum::Router, session_id: &str) -> serde_json::Value {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/v1/sessions/{session_id}/oxloop/cancel"))
                    .header("Authorization", TEST_AUTH_HEADER)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap()
    }

    // Stop with nothing running: the worker keeps its state.
    let body = cancel(&app, &session_id).await;
    assert_eq!(body["cancelled"], false);
    assert_eq!(body["worker_parked"], false);
    let work = state
        .runtime
        .store()
        .as_ref()
        .get_work_state(&session_id)
        .await
        .expect("work state exists");
    assert!(work.worker.auto_run);

    // A scheduled-work run is live (the umbrella ticket the driver registers
    // per item): stop cancels it AND parks the worker.
    let ticket = shared::supervisor::RunTicket {
        run_id: format!("scheduled-work:{session_id}"),
        session_id: Some(session_id.clone()),
        kind: shared::supervisor::RunKind::ScheduledWork,
        parent_run_id: None,
        generation_id: state.runtime.generation().id,
        created_at: chrono::Utc::now(),
    };
    state.runtime.runs().register(ticket).await.unwrap();
    let body = cancel(&app, &session_id).await;
    assert_eq!(body["cancelled"], true);
    assert_eq!(body["worker_parked"], true, "stop means stop working on it");
    let work = state
        .runtime
        .store()
        .as_ref()
        .get_work_state(&session_id)
        .await
        .unwrap();
    assert!(!work.worker.auto_run);
    assert!(!work.worker.run_requested);
    assert!(work.worker.paused, "the stop parks the worker");
    assert_eq!(work.worker.status, runtime::memory::WorkerStatus::Blocked);

    // An explicit arm resumes: the autonomous toggle clears the park.
    let arm = send_request(
        app.clone(),
        json_request(
            "PATCH",
            format!("/api/v1/sessions/{session_id}/autonomous"),
            Body::from(serde_json::json!({"autonomous": true}).to_string()),
        ),
    )
    .await;
    assert_eq!(arm.status(), StatusCode::OK);
    let work = state
        .runtime
        .store()
        .as_ref()
        .get_work_state(&session_id)
        .await
        .unwrap();
    assert!(!work.worker.paused, "arming the driver clears the park");
}

/// The board's cancel on scheduled work parks the worker with the run, and
/// the board itself never renders the per-item umbrella as a second thread:
/// the child row speaks for the work (it carries the live cancellation and
/// pause signal), while the umbrella row — whose Cancel/Pause bind to
/// nothing — is dropped.
#[tokio::test]
async fn command_center_cancel_parks_scheduled_work_and_drops_the_umbrella_row() {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};

    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());

    let create = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/sessions",
            Body::from(serde_json::json!({"title": "bench rigor loop"}).to_string()),
        ),
    )
    .await;
    let create_json: serde_json::Value =
        serde_json::from_slice(&to_bytes(create.into_body(), usize::MAX).await.unwrap()).unwrap();
    let session_id = create_json["session_id"].as_str().unwrap().to_string();
    state
        .runtime
        .store()
        .as_ref()
        .update_work_state(&session_id, |work| {
            work.worker.auto_run = true;
            work.worker.run_requested = true;
            work.worker.status = runtime::memory::WorkerStatus::Running;
        })
        .await
        .unwrap();

    // The live umbrella + child pair, exactly what execute registers per item.
    let parent_id = format!("scheduled-work:{session_id}");
    let child_id = format!("{parent_id}:item-1:11111111-1111-4111-8111-111111111111");
    for (run_id, parent) in [
        (parent_id.clone(), None),
        (child_id.clone(), Some(parent_id.clone())),
    ] {
        state
            .runtime
            .runs()
            .register(shared::supervisor::RunTicket {
                run_id,
                session_id: Some(session_id.clone()),
                kind: shared::supervisor::RunKind::ScheduledWork,
                parent_run_id: parent,
                generation_id: state.runtime.generation().id,
                created_at: chrono::Utc::now(),
            })
            .await
            .unwrap();
    }

    let board = send_request(
        app.clone(),
        Request::builder()
            .method("GET")
            .uri("/api/v1/command-center")
            .header("Authorization", TEST_AUTH_HEADER)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(board.status(), StatusCode::OK);
    let board_json: serde_json::Value =
        serde_json::from_slice(&to_bytes(board.into_body(), usize::MAX).await.unwrap()).unwrap();
    let rows = board_json["runs"].as_array().expect("runs array");
    assert!(
        rows.iter()
            .all(|row| row["run_id"] != serde_json::json!(parent_id)),
        "the umbrella row must not render as a second thread: {rows:?}"
    );
    let child_rows: Vec<&serde_json::Value> = rows
        .iter()
        .filter(|row| row["run_id"] == serde_json::json!(child_id))
        .collect();
    assert_eq!(
        child_rows.len(),
        1,
        "the item run speaks for the work: {rows:?}"
    );
    assert_eq!(child_rows[0]["kind"], "scheduled_work");

    let cancel = send_request(
        app.clone(),
        Request::builder()
            .method("POST")
            .uri(format!("/api/v1/runs/{parent_id}/cancel"))
            .header("Authorization", TEST_AUTH_HEADER)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(cancel.status(), StatusCode::OK);
    let cancel_json: serde_json::Value =
        serde_json::from_slice(&to_bytes(cancel.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(cancel_json["worker_parked"], true);
    let work = state
        .runtime
        .store()
        .as_ref()
        .get_work_state(&session_id)
        .await
        .unwrap();
    assert!(!work.worker.auto_run);
    assert!(!work.worker.run_requested);
}

#[tokio::test]
async fn get_session_reads_metadata_without_loading_history() {
    // Perf plan W2.3: GET /sessions/:id backs the desktop's post-send title
    // poll (10 requests in 15s), so the existence probe is the metadata row
    // alone (messages FK the sessions row) and work_state is read once. This
    // pins the wire shape: a session with metadata answers 200 even with ZERO
    // messages, and an unknown id keeps the error shape.
    let workspace = new_temp_test_workspace("oxagent-http-test");
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config.agent.model = "scripted-model".to_string();
    config.gateway.auth.token = Some("test-gateway-token".to_string());
    let provider = Arc::new(recording_provider(&config.agent.model));
    let llm: Arc<dyn LLMProvider> = provider;
    let memory = persistent_store(&workspace).await;
    let mut meta = runtime::memory::SessionMetadata::new();
    meta.title = Some("Titled thread".to_string());
    memory
        .create_session("meta-probe-sess".to_string(), meta)
        .await
        .unwrap();
    // Zero messages on purpose: the old existence probe (history.is_empty()
    // && meta.is_none()) passed here too, so this pins the wire shape for the
    // metadata-only path.
    let agents = Arc::new(
        AgentPool::from_test_provider(Arc::new(config.clone()), Arc::clone(&memory), llm)
            .await
            .unwrap(),
    );
    let state = state_from_test_parts(
        Arc::new(config),
        new_temp_test_config_path("oxagent-http-test-config"),
        memory,
        agents,
        Vec::new(),
        None,
    )
    .await;

    let app = build_rest_router(state);
    let response = send_request(
        app.clone(),
        auth_request("GET", "/api/v1/sessions/meta-probe-sess"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["session"]["session_id"], "meta-probe-sess");
    assert_eq!(json["session"]["title"], "Titled thread");
    assert_eq!(json["session"]["message_count"], 0);
    assert!(json.get("work").is_some(), "work key stays in the body");

    // Unknown id: same error body + status the old probe produced.
    let response = send_request(app, auth_request("GET", "/api/v1/sessions/no-such-session")).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json["error"].as_str().unwrap().contains("not found"));
}

/// Perf plan W2.1: `GET /sessions/:id/oxloop` takes `?detail=` (default
/// `true` — the historical wire shape, per-run children loaded). The desktop
/// open path reads only `active_run` + `runs[0]`'s summary fields, so it opts
/// into `detail=false`, which skips the three child-table queries for the
/// listed runs and returns empty children arrays.
#[tokio::test]
async fn get_session_runs_detail_param_controls_child_loading() {
    let (state, _provider, _workspace) =
        make_persistent_test_state_with_responses(Vec::new()).await;
    let store = state.runtime.store();
    store
        .create_session(
            "oxloop-detail-s".to_string(),
            shared::types::SessionMetadata::new(),
        )
        .await
        .unwrap();
    let now: shared::types::Timestamp = "2026-09-12T10:00:00Z".parse().unwrap();
    store
        .record_agent_run(runtime::memory::AgentRunRecord {
            final_message_id: None,
            harness_snapshot_id: None,
            thinking_style: None,
            reasoning_effort: None,
            run_id: "oxloop-detail-run-1".to_string(),
            session_id: "oxloop-detail-s".to_string(),
            channel: "chat".to_string(),
            user_id: None,
            model: "model-a".to_string(),
            thread_id: "oxloop-detail-s".to_string(),
            route_mode: None,
            requested_agent: None,
            selected_agent: None,
            status: "completed".to_string(),
            started_at: now,
            finished_at: Some(now),
            final_response: Some("done".to_string()),
            final_reasoning: None,
            error: None,
            total_tool_calls: 1,
            steps: vec![runtime::memory::AgentRunStepRecord {
                iteration: 0,
                llm_content: "checking".to_string(),
                llm_reasoning: None,
                finish_reason: Some("tool_calls".to_string()),
                tool_calls: vec![shared::types::ToolCall {
                    id: "call-1".to_string(),
                    name: "workspace_read".to_string(),
                    arguments: serde_json::json!({"path": "README.md"}),
                }],
                tool_results: vec![shared::types::ToolResult {
                    tool_name: "workspace_read".to_string(),
                    output: "contents".to_string(),
                    error: None,
                    data: None,
                }],
                started_at: now,
                finished_at: Some(now),
                prompt_tokens: 0,
                completion_tokens: 0,
                total_tokens: 0,
                reasoning_tokens: None,
                reasoning_tokens_estimate: None,
                usage_source: "unknown".to_string(),
                provider_attempts: None,
                stream_open_ms: Some(90),
                first_token_ms: Some(340),
                stream_decode_ms: Some(2_100),
                reasoning_decode_ms: Some(1_400),
                content_decode_ms: Some(650),
            }],
            events: vec![runtime::memory::AgentRunEventRecord {
                event_id: "evt-1".to_string(),
                run_id: "oxloop-detail-run-1".to_string(),
                session_id: "oxloop-detail-s".to_string(),
                name: "oxloop.compaction.auto".to_string(),
                iteration: Some(0),
                message: "compacted".to_string(),
                payload: serde_json::json!({}),
                created_at: now,
            }],
            command_approvals: Vec::new(),
            prompt_tokens: 10,
            completion_tokens: 5,
            total_tokens: 15,
            reported_reasoning_tokens: 0,
            reasoning_tokens_complete: true,
            estimated_reasoning_tokens: 0,
            usage_source: "unknown".to_string(),
            provider_attempts: None,
            provider_retry_count: None,
            provider_attempts_complete: true,
            cached_input_tokens: 0,
            cache_write_tokens: 0,
            cache_miss_tokens: 0,
            cache_breakdown_calls: 0,

            prompt_section_sizes: Vec::new(),
            tool_surface_bytes: None,
        })
        .await
        .unwrap();

    let app = build_rest_router(state);
    let fetch = |uri: &'static str| {
        let app = app.clone();
        async move {
            let response = send_request(app, auth_request("GET", uri)).await;
            assert_eq!(response.status(), StatusCode::OK);
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
            json
        }
    };

    // Default (no param): detail stays on — the historical wire shape. Steps
    // is the discriminator (always serialized); events/command_approvals
    // skip-serialize when empty, so absence is their empty shape.
    let json = fetch("/api/v1/sessions/oxloop-detail-s/oxloop").await;
    let run = &json["runs"][0];
    assert_eq!(run["run_id"], "oxloop-detail-run-1");
    assert_eq!(run["steps"].as_array().unwrap().len(), 1);
    assert_eq!(run["steps"][0]["tool_calls"][0]["name"], "workspace_read");
    assert!(run["events"].is_null());
    assert!(run["command_approvals"].is_null());

    // detail=false: children skipped, summary fields intact.
    let json = fetch("/api/v1/sessions/oxloop-detail-s/oxloop?detail=false").await;
    let run = &json["runs"][0];
    assert_eq!(run["run_id"], "oxloop-detail-run-1");
    assert_eq!(run["status"], "completed");
    assert_eq!(run["final_response"], "done");
    assert_eq!(run["steps"].as_array().unwrap().len(), 0);
    assert!(run["events"].is_null());
    assert!(run["command_approvals"].is_null());
    assert_eq!(json["active_run"], serde_json::Value::Null);
}

/// The run-cost line's rate reads ONE cohort: the wire must carry the
/// numerator of the calls the window measured, not the run's whole
/// completion total. A whole-turn call measured no window, so its tokens
/// join no rate — the line's speed describes the calls it actually timed.
#[tokio::test]
async fn the_oxloop_run_cost_line_carries_the_cohorted_numerator() {
    let (state, _provider, _workspace) =
        make_persistent_test_state_with_responses(Vec::new()).await;
    let store = state.runtime.store();
    store
        .create_session(
            "oxloop-cohort-s".to_string(),
            shared::types::SessionMetadata::new(),
        )
        .await
        .unwrap();
    let now: shared::types::Timestamp = "2026-10-20T10:00:00Z".parse().unwrap();
    let step = |iteration: usize,
                completion: usize,
                decode_ms: Option<u64>,
                reasoning_ms: Option<u64>,
                content_ms: Option<u64>,
                reasoning: Option<u64>| runtime::memory::AgentRunStepRecord {
        iteration,
        llm_content: "answer".to_string(),
        llm_reasoning: None,
        finish_reason: Some("stop".to_string()),
        tool_calls: Vec::new(),
        tool_results: Vec::new(),
        started_at: now,
        finished_at: Some(now),
        prompt_tokens: 10,
        completion_tokens: completion,
        total_tokens: 10 + completion,
        reasoning_tokens: reasoning,
        reasoning_tokens_estimate: None,
        usage_source: "provider_reported".to_string(),
        provider_attempts: None,
        stream_open_ms: decode_ms.map(|_| 30),
        first_token_ms: decode_ms.map(|_| 250),
        stream_decode_ms: decode_ms,
        reasoning_decode_ms: reasoning_ms,
        content_decode_ms: content_ms,
    };
    store
        .record_agent_run(runtime::memory::AgentRunRecord {
            final_message_id: None,
            harness_snapshot_id: None,
            thinking_style: None,
            reasoning_effort: None,
            run_id: "oxloop-cohort-run-1".to_string(),
            session_id: "oxloop-cohort-s".to_string(),
            channel: "chat".to_string(),
            user_id: None,
            model: "model-a".to_string(),
            thread_id: "oxloop-cohort-s".to_string(),
            route_mode: None,
            requested_agent: None,
            selected_agent: None,
            status: "completed".to_string(),
            started_at: now,
            finished_at: Some(now),
            final_response: Some("done".to_string()),
            final_reasoning: None,
            error: None,
            total_tool_calls: 0,
            // A streamed call (220 completion tokens, 120 of them reasoning,
            // over a 1s decode window) beside a whole-turn call that measured
            // no window but still reported 500 completion tokens.
            steps: vec![
                step(0, 220, Some(1_000), Some(500), Some(500), Some(120)),
                step(1, 500, None, None, None, None),
            ],
            events: Vec::new(),
            command_approvals: Vec::new(),
            prompt_tokens: 20,
            completion_tokens: 720,
            total_tokens: 740,
            reported_reasoning_tokens: 120,
            reasoning_tokens_complete: true,
            estimated_reasoning_tokens: 0,
            usage_source: "provider_reported".to_string(),
            provider_attempts: None,
            provider_retry_count: None,
            provider_attempts_complete: true,
            cached_input_tokens: 0,
            cache_write_tokens: 0,
            cache_miss_tokens: 0,
            cache_breakdown_calls: 0,

            prompt_section_sizes: Vec::new(),
            tool_surface_bytes: None,
        })
        .await
        .unwrap();

    // The run's usage frames — the per-call ground truth the live line
    // folded while the run streamed, and the frames the durable line now
    // folds. The step rows above are a different set; the frames are what
    // the line's rate is measured over.
    for (iteration, (completion, decode_ms, reasoning_ms, content_ms, reasoning)) in [
        (
            220usize,
            Some(1_000u64),
            Some(500u64),
            Some(500u64),
            Some(120u64),
        ),
        (500, None, None, None, None),
    ]
    .into_iter()
    .enumerate()
    {
        store
            .record_agent_run_event(runtime::memory::AgentRunEventRecord {
                event_id: format!("oxloop-cohort-usage-{iteration}"),
                run_id: "oxloop-cohort-run-1".to_string(),
                session_id: "oxloop-cohort-s".to_string(),
                name: "oxloop.usage.captured".to_string(),
                iteration: Some(iteration),
                message: "Captured provider usage for this model turn".to_string(),
                payload: serde_json::json!({
                    "prompt_tokens": 10,
                    "completion_tokens": completion,
                    "total_tokens": 10 + completion,
                    "total_tokens_source": "provider_reported",
                    "reasoning_tokens": reasoning,
                    "stream_open_ms": decode_ms.map(|_| 30),
                    "first_token_ms": decode_ms.map(|_| 250),
                    "stream_decode_ms": decode_ms,
                    "reasoning_decode_ms": reasoning_ms,
                    "content_decode_ms": content_ms,
                }),
                created_at: now,
            })
            .await
            .unwrap();
    }

    let app = build_rest_router(state);
    let response = send_request(
        app,
        auth_request("GET", "/api/v1/sessions/oxloop-cohort-s/oxloop"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let usage = &json["run_usage"][0]["usage"];
    // The rate's numerator: the streamed call's 220 tokens over its 1s
    // window — 220 tok/s, not the run's 720 tokens over the same window.
    assert_eq!(usage["decodeTokens"], 220);
    assert_eq!(usage["decodeMs"], 1_000);
    // The cohort the rate covers: the one call that measured a decode
    // window, of the two the run made. The line names it beside the speed.
    assert_eq!(usage["decodeCalls"], 1);
    assert_eq!(usage["calls"], 2);
    // The phase cohorts ride their own windows.
    assert_eq!(usage["phaseReasoningTokens"], 120);
    assert_eq!(usage["reasoningMs"], 500);
    assert_eq!(usage["phaseContentTokens"], 100);
    assert_eq!(usage["contentMs"], 500);
    // The line's totals ride the frames — the calls it counts: those tokens
    // were really produced.
    assert_eq!(usage["completion"], 720);
}

/// Perf plan W2.2: `GET /sessions/:id/history` takes an additive
/// `?limit=&before_id=` window. No parameters is the historical full-history
/// response (the desktop's fallback path); `limit` takes the newest N and
/// `before_id` walks backwards, which is how the desktop backfills a long
/// thread after painting its tail. `message_count` keeps its historical
/// meaning — the number of messages in THIS response — so a client pages
/// until it sees a short page.
#[tokio::test]
async fn get_session_history_window_is_additive_and_pages_backwards() {
    let (state, _provider, _workspace) =
        make_persistent_test_state_with_responses(Vec::new()).await;
    let store = state.runtime.store();
    let session = "history-window-s".to_string();
    store
        .create_session(session.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    for index in 0..5 {
        store
            .append_message(
                &session,
                runtime::memory::Message::user(format!("m{index}")),
            )
            .await;
    }
    let ids: Vec<i64> = store
        .get_history(&session)
        .await
        .iter()
        .filter_map(|message| message.id)
        .collect();
    assert_eq!(ids.len(), 5);

    let app = build_rest_router(state);
    let fetch = |uri: String| {
        let app = app.clone();
        async move {
            let response = send_request(app, auth_request("GET", uri.clone())).await;
            let status = response.status();
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let json: serde_json::Value = serde_json::from_slice(&body).unwrap_or_else(|error| {
                panic!(
                    "GET {uri} -> {status}: non-JSON body ({error}): {}",
                    String::from_utf8_lossy(&body)
                )
            });
            (status, json)
        }
    };
    let contents = |json: &serde_json::Value| -> Vec<String> {
        json["history"]
            .as_array()
            .unwrap()
            .iter()
            .map(|message| message["content"].as_str().unwrap().to_string())
            .collect()
    };

    // No parameters: the full history, oldest first — unchanged, and with no
    // offset key (the unwindowed body is byte-identical to the historical one).
    let (status, json) = fetch(format!("/api/v1/sessions/{session}/history")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(contents(&json), vec!["m0", "m1", "m2", "m3", "m4"]);
    assert_eq!(json["message_count"], 5);
    assert!(json.get("history_offset").is_none());

    // Tail window: the newest two, still oldest-first inside the window, with
    // the count of messages the client would still have to backfill.
    let (status, json) = fetch(format!("/api/v1/sessions/{session}/history?limit=2")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(contents(&json), vec!["m3", "m4"]);
    assert_eq!(json["message_count"], 2);
    assert_eq!(json["history_offset"], 3);

    // Backward page: older than the window's first row.
    let (status, json) = fetch(format!(
        "/api/v1/sessions/{session}/history?limit=2&before_id={}",
        ids[3]
    ))
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(contents(&json), vec!["m1", "m2"]);
    assert_eq!(json["history_offset"], 1);

    // The oldest page is short — the client's stop condition — and reports
    // nothing left behind it.
    let (status, json) = fetch(format!(
        "/api/v1/sessions/{session}/history?limit=2&before_id={}",
        ids[1]
    ))
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(contents(&json), vec!["m0"]);
    assert_eq!(json["message_count"], 1);
    assert_eq!(json["history_offset"], 0);

    // Past the oldest row: an empty window, not a 404 — the session exists.
    let (status, json) = fetch(format!(
        "/api/v1/sessions/{session}/history?limit=2&before_id={}",
        ids[0]
    ))
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(contents(&json), Vec::<String>::new());
    assert_eq!(json["history_offset"], 0);

    // before_id without limit: everything older than the cursor.
    let (status, json) = fetch(format!(
        "/api/v1/sessions/{session}/history?before_id={}",
        ids[3]
    ))
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(contents(&json), vec!["m0", "m1", "m2"]);
    assert_eq!(json["history_offset"], 0);

    // An unknown session answers the historical not-found body: `infer_error_status`
    // maps the "not found" wording to 404, windowed or not.
    let (status, json) =
        fetch("/api/v1/sessions/no-such-history/history?limit=2".to_string()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(json["error"].as_str().unwrap().contains("not found"));
}

// ---------------------------------------------------------------------------
// Embedded web UI (`/` + `/assets/*path`) — the QR-paired browser surface.
// The shell is unauthenticated by design; these tests pin the serving
// contract and the kill switches (missing embed, `[gateway] web_ui = false`,
// traversal-shaped asset paths).
// ---------------------------------------------------------------------------

#[cfg(web_ui_embedded)]
#[tokio::test]
async fn web_ui_defaults_to_closed_until_armed() {
    let (state, _workspace) = make_test_state_with_gateway_token("rest-secret", Vec::new()).await;
    let app = build_rest_router(state.clone());
    for path in ["/", "/sw.js"] {
        let response = send_request(app.clone(), auth_request("GET", path)).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
    let (id, _) = state.claim_codes.issue();
    let response = send_request(app.clone(), auth_request("GET", "/")).await;
    assert_eq!(response.status(), StatusCode::OK);
    state.claim_codes.cancel(id);
    let response = send_request(app, auth_request("GET", "/")).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn web_ui_index_serves_the_shell_when_embedded() {
    let (state, _workspace) = make_test_state_with_gateway_token("rest-secret", Vec::new()).await;
    state.claim_codes.issue();
    let app = build_rest_router(state);

    let response = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    #[cfg(web_ui_embedded)]
    {
        use axum::http::header;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("text/html")));
        // The shell must never be cached — a stale index references asset
        // hashes the serving binary does not carry.
        assert_eq!(
            response
                .headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
        // The shell renders text the agent read elsewhere, and this origin
        // holds the gateway token: inline script and inline event handlers
        // must be refused even if one survives the transcript sanitizer.
        let csp = response
            .headers()
            .get(header::CONTENT_SECURITY_POLICY)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        assert!(
            csp.contains("script-src 'self'"),
            "the shell must forbid inline script: {csp}"
        );
        assert!(
            response
                .headers()
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.eq_ignore_ascii_case("nosniff")),
            "the shell must refuse MIME sniffing"
        );
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let html = std::str::from_utf8(&body).unwrap();
        assert!(html.to_ascii_lowercase().contains("<!doctype html"));
    }
    #[cfg(not(web_ui_embedded))]
    {
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
}

#[cfg(web_ui_embedded)]
#[tokio::test]
async fn web_ui_assets_serve_immutable_and_unknown_404() {
    use axum::http::header;
    let (state, _workspace) = make_test_state_with_gateway_token("rest-secret", Vec::new()).await;
    state.claim_codes.issue();
    let app = build_rest_router(state);

    // Asset names are content-hashed, so discover one from the embed instead
    // of guessing. `files()` is non-recursive — the assets live in the
    // `assets/` subdirectory of the embed.
    let asset = web_ui::WEB_UI
        .get_dir("assets")
        .expect("embedded dist carries an assets/ dir")
        .files()
        .find(|f| f.path().to_str().is_some_and(|p| p.ends_with(".js")))
        .expect("embedded assets/ carries a hashed js bundle");
    let asset_path = asset.path().to_str().unwrap();

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/{asset_path}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/javascript")));
    assert!(response
        .headers()
        .get(header::CACHE_CONTROL)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("immutable")));

    let response = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/assets/does-not-exist.js")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn web_ui_config_flag_kills_the_surface() {
    let (state, _provider, _workspace) = make_test_state_with_config(
        Vec::new(),
        "http://127.0.0.1:1".to_string(),
        "unused".to_string(),
        false,
        |config| {
            config.gateway.web_ui = Some(false);
        },
    )
    .await;
    let app = build_rest_router(state);

    for uri in ["/", "/assets/index-anything.js"] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "GET {uri}");
    }
}

#[tokio::test]
async fn web_ui_rejects_traversal_shaped_asset_paths() {
    let (state, _workspace) = make_test_state_with_gateway_token("rest-secret", Vec::new()).await;
    let app = build_rest_router(state);

    // %2e%2e decodes to `..` in the wildcard capture; the lookup guard must
    // reject it (a lookup can't actually escape the embedded dir, but the
    // rejection keeps the contract explicit).
    let response = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/assets/%2e%2e/index.html")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn pairing_activity_reports_authenticated_remote_peers_only() {
    // The desktop's pairing modal reads this route to learn a scanned QR
    // became a live device. The signal is the auth gate itself: a
    // non-loopback peer that authenticates is a paired device, while the
    // desktop's own loopback traffic (and its polling of this very route)
    // must never show up as one.
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());

    let with_peer = |uri: &str, peer: &str| {
        let mut request = Request::builder()
            .uri(uri)
            .header("Authorization", TEST_AUTH_HEADER)
            .body(Body::empty())
            .unwrap();
        request.extensions_mut().insert(axum::extract::ConnectInfo(
            peer.parse::<std::net::SocketAddr>().unwrap(),
        ));
        request
    };

    // A phone's authenticated call is recorded...
    let response = app
        .clone()
        .oneshot(with_peer("/api/v1/info", "192.168.1.20:51000"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    // ...the Mac's own loopback calls are not...
    let response = app
        .clone()
        .oneshot(with_peer("/api/v1/info", "127.0.0.1:52000"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    // ...and an unauthenticated peer records nothing either.
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/info")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    let response = app
        .clone()
        .oneshot(with_peer("/api/v1/pairing/activity", "192.168.1.20:51001"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let events = json["events"].as_array().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["ip"], "192.168.1.20");
    let seen_at = events[0]["at"].as_i64().unwrap();

    // `since` narrows to what a waiting modal has not seen yet: the same
    // instant filters the event out, one millisecond earlier keeps it.
    let response = app
        .clone()
        .oneshot(with_peer(
            &format!("/api/v1/pairing/activity?since={seen_at}"),
            "127.0.0.1:52001",
        ))
        .await
        .unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json["events"].as_array().unwrap().is_empty());

    let response = app
        .oneshot(with_peer(
            &format!("/api/v1/pairing/activity?since={}", seen_at - 1),
            "127.0.0.1:52002",
        ))
        .await
        .unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["events"].as_array().unwrap().len(), 1);
}

/// Resolving a pending approval mirrors the decision onto the gateway event
/// bus (`approval.resolved`): the resolver holds the HTTP response, so the
/// mirror is the only live signal every OTHER client watching the session —
/// the phone on its own connection — gets to drop its approval banner
/// without a poll.
#[tokio::test]
async fn resolving_an_approval_publishes_the_bus_mirror() {
    use axum::body::Body;
    use axum::http::StatusCode;
    use runtime::memory::SessionMetadata;

    let (event_tx, _event_rx) =
        tokio::sync::broadcast::channel::<std::sync::Arc<crate::event_bus::BusEvent>>(16);
    let mut bus_rx = event_tx.subscribe();
    let (state, _workspace) = make_test_state_with_event_bus(event_tx).await;

    let session = "s-approval-mirror".to_string();
    {
        let memory = state.runtime.store().as_ref();
        memory
            .create_session(session.clone(), SessionMetadata::new())
            .await
            .unwrap();
        // The approval row FK-references agent_runs, so record the run first.
        let now = chrono::Utc::now();
        state
            .runtime
            .approvals()
            .store()
            .record_agent_run(runtime::memory::AgentRunRecord {
                final_message_id: None,
                harness_snapshot_id: None,
                thinking_style: None,
                reasoning_effort: None,
                run_id: "run-approval-mirror".to_string(),
                session_id: session.clone(),
                channel: "chat".to_string(),
                user_id: None,
                model: "scripted-model".to_string(),
                thread_id: session.clone(),
                route_mode: None,
                requested_agent: None,
                selected_agent: None,
                status: "running".to_string(),
                started_at: now,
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
            session.clone(),
            "run-approval-mirror",
            "call-mirror",
            "process_exec",
            "cargo test -p gateway",
            "run the suite",
        );
        state
            .runtime
            .approvals()
            .store()
            .upsert_agent_command_approval(approval)
            .await
            .unwrap();
    }

    let app = build_rest_router(state.clone());
    let approval_id = state
        .runtime
        .approvals()
        .pending_command_approvals(&session)
        .await
        .first()
        .expect("pending approval row")
        .id
        .clone();
    let response = send_request(
        app.clone(),
        json_request(
            "POST",
            format!("/api/v1/sessions/{session}/oxloop/approvals/{approval_id}"),
            Body::from(r#"{"approved": true, "resolved_by": "phone"}"#),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    let mirror = tokio::time::timeout(std::time::Duration::from_secs(2), bus_rx.recv())
        .await
        .expect("mirror within timeout")
        .expect("bus open");
    let event = mirror.event();
    assert_eq!(event.name, crate::protocol::events::APPROVAL_RESOLVED);
    let data = &event.data;
    assert_eq!(data["session_id"], session.as_str());
    assert_eq!(data["approval_id"], approval_id.as_str());
    assert_eq!(data["status"], "approved");
    assert_eq!(data["resolved_by"], "phone");
    assert_eq!(data["tool_name"], "process_exec");

    // Exactly one mirror: a second resolve on the now-terminal row is a 404
    // and must not publish.
    let replay = send_request(
        app,
        json_request(
            "POST",
            format!("/api/v1/sessions/{session}/oxloop/approvals/{approval_id}"),
            Body::from(r#"{"approved": true}"#),
        ),
    )
    .await;
    assert_eq!(replay.status(), StatusCode::NOT_FOUND);
    let extra = tokio::time::timeout(std::time::Duration::from_millis(200), bus_rx.recv())
        .await
        .is_ok();
    assert!(!extra, "a failed resolve must not publish a mirror");
}

/// The viewer-presence surface: a heartbeat registers the client as watching
/// the session, GET lists live viewers, junk labels are 400 and unknown
/// sessions 404. Presence is gateway-memory only — the heartbeat response
/// carries the list so a refresh doubles as the read.
#[tokio::test]
async fn view_state_heartbeats_and_listings() {
    use axum::body::Body;
    use axum::http::StatusCode;
    use runtime::memory::SessionMetadata;

    let (state, _workspace) = make_test_state_with_event_bus(crate::event_bus::event_bus()).await;
    state
        .runtime
        .store()
        .as_ref()
        .create_session("s-view-state".to_string(), SessionMetadata::new())
        .await
        .unwrap();
    let app = build_rest_router(state);

    let post = |app: axum::Router, body: &str| {
        app.oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/sessions/s-view-state/view-state")
                .header("Authorization", TEST_AUTH_HEADER)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
    };
    let get = |app: axum::Router| {
        app.oneshot(
            Request::builder()
                .uri("/api/v1/sessions/s-view-state/view-state")
                .header("Authorization", TEST_AUTH_HEADER)
                .body(Body::empty())
                .unwrap(),
        )
    };

    let response = post(app.clone(), r#"{"viewer": "phone", "view": "run"}"#)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["ttl_seconds"], 30);
    assert_eq!(json["viewers"][0]["viewer"], "phone");
    assert_eq!(json["viewers"][0]["view"], "run");

    // A second client heartbeats; GET sees both, sorted by label.
    let response = post(app.clone(), r#"{"viewer": "desktop"}"#).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response = get(app.clone()).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let names: Vec<&str> = json["viewers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["viewer"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["desktop", "phone"]);
    // The desktop heartbeat sent no view tag — the key is absent, not null.
    let desktop = json["viewers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["viewer"] == "desktop")
        .unwrap();
    assert!(desktop.get("view").is_none());

    // Junk labels are 400.
    let response = post(app.clone(), r#"{"viewer": "   "#).await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let response = post(app.clone(), r#"{"viewer": "phone", "view": ""}"#)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    // Unknown session is 404 on both verbs.
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/sessions/s-nowhere/view-state")
                .header("Authorization", TEST_AUTH_HEADER)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

// ── global events surface (/api/v1/events + /replay) ──

/// The JSON replay read: channel-level events past a cursor, the per-run
/// activity envelope excluded, overflow flagged, malformed cursors 400.
#[tokio::test]
async fn global_events_replay_serves_the_channel_ring() {
    use axum::http::StatusCode;

    let (event_tx, _event_rx) =
        tokio::sync::broadcast::channel::<std::sync::Arc<crate::event_bus::BusEvent>>(16);
    let (state, _workspace) = make_test_state_with_event_bus(event_tx).await;
    let app = build_rest_router(state.clone());

    state.publish_bus(crate::protocol::GatewayMessage::event(
        crate::protocol::events::RUN_COMPLETED,
        serde_json::json!({"session_id": "s1", "run_id": "r1", "status": "completed"}),
    ));
    state.publish_bus(crate::protocol::GatewayMessage::event(
        crate::protocol::events::APPROVAL_RESOLVED,
        serde_json::json!({"session_id": "s1", "approval_id": "ap-1", "status": "approved"}),
    ));

    // Full read: both channel events, in seq order, with their payloads.
    let response = send_request(app.clone(), auth_request("GET", "/api/v1/events/replay")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let names: Vec<&str> = json["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["run.completed", "approval.resolved"]);
    assert_eq!(json["events"][0]["data"]["run_id"], "r1");
    assert_eq!(json["last_seq"], 2);
    assert_eq!(json["overflow"], false);

    // Cursor at the first event: only the later one comes back.
    let response = send_request(
        app.clone(),
        auth_request("GET", "/api/v1/events/replay?since_seq=1"),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["events"].as_array().unwrap().len(), 1);
    assert_eq!(json["events"][0]["name"], "approval.resolved");

    // limit below the backlog: overflow, no events.
    let response = send_request(
        app.clone(),
        auth_request("GET", "/api/v1/events/replay?since_seq=0&limit=1"),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["overflow"], true);
    assert_eq!(json["events"].as_array().unwrap().len(), 0);

    // Malformed cursor: 400 with the shared dialect.
    let response = send_request(
        app,
        auth_request("GET", "/api/v1/events/replay?since_seq=banana"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

/// The SSE stream: replay frames carry the seq as their `id:` so a client can
/// resume; the per-run activity envelope never rides this surface; the live
/// tail skips anything at or below the frontier — replay and live never
/// duplicate. The state is dropped before reading so the broadcast channel
/// closes and the otherwise-unbounded stream ends.
#[tokio::test]
async fn global_events_stream_replays_with_seq_ids_and_no_duplicates() {
    let (event_tx, _event_rx) =
        tokio::sync::broadcast::channel::<std::sync::Arc<crate::event_bus::BusEvent>>(16);
    let (state, _workspace) = make_test_state_with_event_bus(event_tx).await;
    state.publish_bus(crate::protocol::GatewayMessage::event(
        crate::protocol::events::RUN_COMPLETED,
        serde_json::json!({"session_id": "s1", "run_id": "r1", "status": "completed"}),
    ));
    state.publish_bus(crate::protocol::GatewayMessage::event(
        crate::protocol::events::APPROVAL_RESOLVED,
        serde_json::json!({"session_id": "s1", "approval_id": "ap-1", "status": "approved"}),
    ));
    // A per-run activity envelope rides the live bus with no channel seq —
    // exactly what the oxloop-only sinks publish. It must not surface here.
    let _ = state
        .event_tx
        .send(std::sync::Arc::new(crate::event_bus::BusEvent::new(
            crate::protocol::GatewayMessage::event(
                crate::protocol::events::OXLOOP_EVENT,
                serde_json::json!({"activity": {"type": "content_delta"}, "delta": "x"}),
            ),
        )));
    state.publish_bus(crate::protocol::GatewayMessage::event(
        crate::protocol::events::APPROVAL_RESOLVED,
        serde_json::json!({"session_id": "s1", "approval_id": "ap-2", "status": "denied"}),
    ));
    let app = build_rest_router(state.clone());
    drop(state);

    // A client reconnecting with since_seq=1: seq 2 replays, seq 3 arrives
    // live, and each is framed exactly once with its seq as the id.
    let response = send_request(app, auth_request("GET", "/api/v1/events?since_seq=1")).await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(
        text.contains("event: approval.resolved"),
        "the mirror is the payload: {text}"
    );
    assert!(
        !text.contains("run.completed"),
        "events at or below the cursor are not replayed: {text}"
    );
    assert!(
        !text.contains("oxloop.event"),
        "the per-run envelope is excluded from the channel surface: {text}"
    );
    assert_eq!(
        text.matches("id: 2").count(),
        1,
        "exactly one frame carries seq 2: {text}"
    );
    assert_eq!(
        text.matches("id: 3").count(),
        1,
        "the post-connect publish rides the live tail exactly once: {text}"
    );
}

/// The phone profile: a device token marks its client as a restricted
/// surface — pairing minting, pairing activity, and device kick are operator
/// surfaces that answer 403 — and `/api/v1/info` names the caller's profile
/// so clients can shape their own UI (`phone` vs `operator`).
#[tokio::test]
async fn phone_profile_rejects_device_tokens_on_operator_surfaces() {
    use axum::body::Body;
    use axum::http::StatusCode;

    let (event_tx, _event_rx) =
        tokio::sync::broadcast::channel::<std::sync::Arc<crate::event_bus::BusEvent>>(16);
    let (state, _workspace) = make_test_state_with_event_bus(event_tx).await;
    let app = build_rest_router(state.clone());

    // Mint + claim exactly as the Pair sheet flow does.
    let response = send_request(app.clone(), auth_request("POST", "/api/v1/pairing/code")).await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let code: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/pairing/claim")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "code": code["code"], "name": "Phone" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let claim: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let device_token = claim["token"].as_str().unwrap().to_string();
    let device_id = claim["device_id"].as_str().unwrap().to_string();
    let device_header = format!("Bearer {device_token}");

    // The phone cannot mint pairing codes…
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/pairing/code")
                .header("Authorization", device_header.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    // …cannot watch pairing activity…
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/pairing/activity")
                .header("Authorization", format!("Bearer {device_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    // …cannot kick devices (including itself)…
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v1/devices/{device_id}"))
                .header("Authorization", format!("Bearer {device_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    // …and /info names its restricted profile, while the operator reads
    // "operator" and keeps full power.
    for (auth, expected) in [
        (device_header.clone(), "phone"),
        (
            TEST_AUTH_HEADER
                .trim_start_matches("Authorization: ")
                .to_string(),
            "operator",
        ),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/info")
                    .header("Authorization", auth)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["profile"], expected);
    }

    // Sanity: the master token still mints codes after all of the above.
    let response = send_request(app.clone(), auth_request("POST", "/api/v1/pairing/code")).await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn mcp_servers_route_lists_the_configured_catalog() {
    // GET /api/v1/mcp/servers — the [mcp] config section merged with the
    // generation's build-time state. The bogus command fails fast at spawn,
    // so the entry reads "failed" with its cause — best-effort by contract:
    // the state builds, the route answers, and the failure is data.
    let (state, _provider, _workspace) = make_test_state_with_config(
        Vec::new(),
        "http://127.0.0.1:9/v1".to_string(),
        "upstream-secret".to_string(),
        false,
        |config| {
            config.mcp.enabled = true;
            config.mcp.servers.insert(
                "broken".to_string(),
                config::schema::McpServerConfig {
                    command: Some("no-such-mcp-binary-xyz".to_string()),
                    ..Default::default()
                },
            );
            config.mcp.servers.insert(
                "off".to_string(),
                config::schema::McpServerConfig {
                    command: Some("no-such-mcp-binary-xyz".to_string()),
                    enabled: false,
                    ..Default::default()
                },
            );
        },
    )
    .await;
    let app = build_rest_router(state.clone());

    let response = send_request(app.clone(), auth_request("GET", "/api/v1/mcp/servers")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["enabled"], true, "{json}");
    assert_eq!(json["count"], 2, "{json}");
    let servers = json["servers"].as_array().unwrap();
    let broken = servers
        .iter()
        .find(|server| server["name"] == "broken")
        .expect("broken entry present");
    assert_eq!(broken["state"], "failed");
    assert!(
        broken["error"]
            .as_str()
            .is_some_and(|error| error.contains("no-such-mcp-binary-xyz")),
        "the failure must name the cause: {broken}"
    );
    let off = servers
        .iter()
        .find(|server| server["name"] == "off")
        .expect("off entry present");
    assert_eq!(off["state"], "disabled", "{off}");

    // PATCH the per-server kill switch: enabling the disabled server lands
    // through a config reload and is visible on the next read.
    let response = send_request(
        app.clone(),
        json_request(
            "PATCH",
            "/api/v1/mcp/servers/off/enabled",
            Body::from(r#"{"enabled": true}"#),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK, "{response:?}");
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["name"], "off");
    assert_eq!(json["enabled"], true);

    // Unknown names 404 with the name in the message.
    let response = send_request(
        app.clone(),
        json_request(
            "PATCH",
            "/api/v1/mcp/servers/ghost/enabled",
            Body::from(r#"{"enabled": true}"#),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn mcp_master_toggle_reloads_the_generation() {
    // PATCH /api/v1/mcp/enabled — the master switch lands through
    // ConfigEdit::Replace and is visible on the next read.
    let (state, _provider, _workspace) = make_test_state_with_config(
        Vec::new(),
        "http://127.0.0.1:9/v1".to_string(),
        "upstream-secret".to_string(),
        false,
        |_| {},
    )
    .await;
    let app = build_rest_router(state.clone());

    let response = send_request(
        app.clone(),
        json_request(
            "PATCH",
            "/api/v1/mcp/enabled",
            Body::from(r#"{"enabled": true}"#),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    let response = send_request(app, auth_request("GET", "/api/v1/mcp/servers")).await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["enabled"], true, "{json}");
}

#[tokio::test]
async fn consult_master_toggle_reloads_the_generation() {
    // PATCH /api/v1/consult-settings — the `[consult] enabled` switch lands
    // through a config reload and is visible on the settings read and the
    // live generation. Consult is off by default and opt-in, and the read
    // stays answerable while off so the operator can reverse it.
    let (state, _provider, _workspace) = make_test_state_with_config(
        Vec::new(),
        "http://127.0.0.1:9/v1".to_string(),
        "upstream-secret".to_string(),
        false,
        |_| {},
    )
    .await;
    let app = build_rest_router(state.clone());
    assert!(
        !state.config_snapshot().unwrap().consult.enabled,
        "consult defaults to off"
    );

    let response = send_request(app.clone(), auth_request("GET", "/api/v1/consult-settings")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["enabled"], false, "{json}");

    let response = send_request(
        app.clone(),
        json_request(
            "PATCH",
            "/api/v1/consult-settings",
            Body::from(r#"{"enabled": true}"#),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["enabled"], true, "{json}");
    assert!(state.config_snapshot().unwrap().consult.enabled);

    let response = send_request(
        app,
        json_request(
            "PATCH",
            "/api/v1/consult-settings",
            Body::from(r#"{"enabled": false}"#),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(!state.config_snapshot().unwrap().consult.enabled);
}

/// Phone profile × approvals (D1): a paired device MAY one-shot respond —
/// this is the route an approve-from-phone push deep-links to — with its
/// identity DERIVED SERVER-SIDE (a body claiming "operator" is overridden to
/// `device:<id>`), while grant-widening (`always`) stays operator-only.
/// Pairing/device-mgmt rejection for the same token is covered by
/// `phone_profile_rejects_device_tokens_on_operator_surfaces`.
#[tokio::test]
async fn phone_may_one_shot_respond_to_an_approval_with_derived_identity() {
    use axum::body::Body;
    use axum::http::StatusCode;
    use runtime::memory::SessionMetadata;

    let (event_tx, _event_rx) =
        tokio::sync::broadcast::channel::<std::sync::Arc<crate::event_bus::BusEvent>>(16);
    let (state, _workspace) = make_test_state_with_event_bus(event_tx).await;

    // Pending approval fixture (the mirror test's shape: session -> run -> row).
    let session = "s-approval-phone".to_string();
    {
        let memory = state.runtime.store().as_ref();
        memory
            .create_session(session.clone(), SessionMetadata::new())
            .await
            .unwrap();
        let now = chrono::Utc::now();
        state
            .runtime
            .approvals()
            .store()
            .record_agent_run(runtime::memory::AgentRunRecord {
                final_message_id: None,
                harness_snapshot_id: None,
                thinking_style: None,
                reasoning_effort: None,
                run_id: "run-approval-phone".to_string(),
                session_id: session.clone(),
                channel: "chat".to_string(),
                user_id: None,
                model: "scripted-model".to_string(),
                thread_id: session.clone(),
                route_mode: None,
                requested_agent: None,
                selected_agent: None,
                status: "running".to_string(),
                started_at: now,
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
            session.clone(),
            "run-approval-phone",
            "call-phone",
            "process_exec",
            "cargo test -p gateway",
            "run the suite",
        );
        state
            .runtime
            .approvals()
            .store()
            .upsert_agent_command_approval(approval)
            .await
            .unwrap();
    }

    let app = build_rest_router(state.clone());
    let approval_id = state
        .runtime
        .approvals()
        .pending_command_approvals(&session)
        .await
        .first()
        .expect("pending approval row")
        .id
        .clone();

    // Mint + claim a device exactly as the Pair sheet flow does.
    let response = send_request(app.clone(), auth_request("POST", "/api/v1/pairing/code")).await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let code: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/pairing/claim")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "code": code["code"], "name": "Phone" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let claim: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let device_token = claim["token"].as_str().unwrap().to_string();
    let device_id = claim["device_id"].as_str().unwrap().to_string();
    let device_header = format!("Bearer {device_token}");
    let resolve_uri = format!("/api/v1/sessions/{session}/oxloop/approvals/{approval_id}");

    // Grant-widening stays operator-only: `always` from the phone is 403.
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(&resolve_uri)
                .header("Authorization", device_header.clone())
                .header("Content-Type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "approved": true, "always": true }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(
        !state
            .runtime
            .approvals()
            .pending_command_approvals(&session)
            .await
            .is_empty(),
        "the 403 must not consume the pending approval"
    );

    // One-shot approve from the phone works, and the body's spoofed
    // `resolved_by: "operator"` is overridden by the server-derived identity.
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(&resolve_uri)
                .header("Authorization", device_header)
                .header("Content-Type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "approved": true, "resolved_by": "operator" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let stamped = json["approval"]["resolved_by"].as_str().unwrap_or("");
    assert_eq!(
        stamped,
        format!("device:{device_id}"),
        "a device caller's identity is derived server-side, never trusted from the body"
    );
}
/// The web-push surface: the VAPID public key is served to authenticated
/// clients, a subscription registers endpoint-keyed rows (https + keys
/// validated), and unsubscribing retires the endpoint — unknown endpoints
/// are a no-op success.
#[tokio::test]
async fn push_subscribe_unsubscribe_and_vapid_key_routes() {
    use axum::body::Body;
    use axum::http::StatusCode;

    let (state, _workspace) = make_test_state_with_event_bus(crate::event_bus::event_bus()).await;
    let app = build_rest_router(state.clone());

    // Unauthenticated reads are rejected like every other route.
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/push/vapid-key")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/push/vapid-key")
                .header("Authorization", TEST_AUTH_HEADER)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let public_key = json["public_key"].as_str().unwrap().to_string();
    assert!(!public_key.is_empty());

    let subscribe = |app: axum::Router, body: String| {
        app.clone().oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/push/subscribe")
                .header("Authorization", TEST_AUTH_HEADER)
                .header("content-type", "application/json")
                .body(Body::from(body))
                .unwrap(),
        )
    };

    // Non-https endpoints are rejected before touching the store.
    let response = subscribe(
        app.clone(),
        r#"{"endpoint": "http://push.example/send", "keys": {"p256dh": "k", "auth": "a"}}"#
            .to_string(),
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    // Empty keys are rejected too.
    let response = subscribe(
        app.clone(),
        r#"{"endpoint": "https://push.example/send", "keys": {"p256dh": "", "auth": "a"}}"#
            .to_string(),
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    // A valid subscription lands in the store, master-token device NULL.
    let response = subscribe(
        app.clone(),
        r#"{"endpoint": "https://push.example/send", "keys": {"p256dh": "client-key", "auth": "client-auth"}}"#
            .to_string(),
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let listed = state
        .runtime
        .store()
        .list_push_subscriptions()
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].endpoint, "https://push.example/send");
    assert!(listed[0].device_id.is_none());
    assert_eq!(listed[0].p256dh, "client-key");

    // Unsubscribing retires the endpoint; an unknown endpoint is a no-op.
    for endpoint in [
        "https://push.example/send",
        "https://push.example/never-existed",
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/push/unsubscribe")
                    .header("Authorization", TEST_AUTH_HEADER)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({ "endpoint": endpoint }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
    assert!(state
        .runtime
        .store()
        .list_push_subscriptions()
        .await
        .unwrap()
        .is_empty());
}

/// A pushed artifact tab must carry its ticket in the PUSH response, not only
/// in the snapshot. The compare stage pushes N tabs quietly and mounts every
/// panel from that response alone (it never re-reads the snapshot), so a
/// ticket-less push silently renders zero panels.
#[tokio::test]
async fn a_pushed_artifact_tab_carries_its_ticket_in_the_push_response() {
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let workspace = tempfile::tempdir().unwrap();
    let session_id = "canvas-push-ticket-session".to_string();
    state
        .runtime
        .store()
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    state
        .runtime
        .store()
        .update_session_metadata(&session_id, |meta| {
            shared::types::apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
        })
        .await
        .unwrap();
    std::fs::write(
        workspace.path().join("pagoda.html"),
        "<html><body>pagoda</body></html>",
    )
    .unwrap();

    let response = send_request(
        app.clone(),
        json_request(
            "POST",
            format!("/api/v1/sessions/{session_id}/canvas"),
            Body::from(
                serde_json::json!({"action": "show_file", "path": "pagoda.html"}).to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let pushed: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(pushed["tab"]["kind"], "html");
    let token = pushed["tab"]["artifact_token"]
        .as_str()
        .expect("the push response carries the ticket the panel loads its document with");
    assert!(!token.is_empty());

    // The ticket from the PUSH is itself loadable — that is the whole point.
    let tab_id = pushed["tab"]["id"].as_str().unwrap();
    let response = send_request(
        app.clone(),
        Request::builder()
            .method("GET")
            .uri(format!(
                "/api/v1/canvas/artifacts/{session_id}/{tab_id}/{token}"
            ))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    // A browser tab has no artifact bytes, so it mints no ticket.
    let response = send_request(
        app,
        json_request(
            "POST",
            format!("/api/v1/sessions/{session_id}/canvas"),
            Body::from(
                serde_json::json!({"action": "show_url", "url": "http://127.0.0.1:4173/"})
                    .to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let pushed: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(pushed["tab"]["kind"], "browser");
    assert!(
        pushed["tab"]["artifact_token"].is_null(),
        "a browser tab mints no artifact ticket: {pushed}"
    );
}

#[tokio::test]
async fn canvas_artifact_document_is_ticket_gated_and_carries_its_own_policy() {
    // The artifact document route sits outside the API-key gate — a framed
    // document cannot send an `Authorization` header — so the per-tab ticket
    // is the whole credential, and the response carries the artifact's own
    // policy rather than the app's (see `http::canvas`).
    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let workspace = tempfile::tempdir().unwrap();
    let session_id = "canvas-artifact-session".to_string();
    state
        .runtime
        .store()
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    state
        .runtime
        .store()
        .update_session_metadata(&session_id, |meta| {
            shared::types::apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
        })
        .await
        .unwrap();
    std::fs::write(
        workspace.path().join("scene.html"),
        "<html><body><script src=\"https://cdn.example/three.js\"></script></body></html>",
    )
    .unwrap();

    let response = send_request(
        app.clone(),
        json_request(
            "POST",
            format!("/api/v1/sessions/{session_id}/canvas"),
            Body::from(
                serde_json::json!({"action": "show_file", "path": "scene.html"}).to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let pushed: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(pushed["tab"]["kind"], "html");
    let tab_id = pushed["tab"]["id"].as_str().unwrap().to_string();

    // The snapshot read is where the desktop gets the ticket it loads with.
    let response = send_request(
        app.clone(),
        auth_request("GET", format!("/api/v1/sessions/{session_id}/canvas")),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let snapshot: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let token = snapshot["tabs"][0]["artifact_token"]
        .as_str()
        .expect("an artifact tab carries the ticket its document is loaded with")
        .to_string();

    // No Authorization header: the ticket in the path is the credential.
    let response = send_request(
        app.clone(),
        Request::builder()
            .method("GET")
            .uri(format!(
                "/api/v1/canvas/artifacts/{session_id}/{tab_id}/{token}"
            ))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let policy = response
        .headers()
        .get("content-security-policy")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    assert!(
        policy.contains("https:"),
        "the artifact's own policy must admit remote libraries, or a generated \
         page cannot load one it references: {policy}"
    );
    assert!(
        policy.contains("script-src 'self'"),
        "the artifact document must admit its own origin: a page's relative \
         imports and sibling files are served by this gateway under the \
         ticket's scope, so a policy naming only https: refuses the vendored \
         library, the module never evaluates, and the panel shows an empty \
         page with the page's HTML chrome around it: {policy}"
    );
    assert!(
        policy.contains("frame-ancestors 'self' tauri://localhost"),
        "the artifact document must pin who may frame it — a page elsewhere \
         embedding a leaked URL must be refused, not used as a live-ticket \
         oracle: {policy}"
    );
    assert_eq!(
        response.headers().get("x-content-type-options").unwrap(),
        "nosniff"
    );
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert!(String::from_utf8_lossy(&body).contains("cdn.example/three.js"));

    // A forged ticket, and a valid ticket pointed at other ids, are all 404:
    // a ticket names exactly one tab, so these are different requests rather
    // than near-misses.
    for uri in [
        format!("/api/v1/canvas/artifacts/{session_id}/{tab_id}/not-a-ticket"),
        format!("/api/v1/canvas/artifacts/{session_id}/other-tab/{token}"),
        format!("/api/v1/canvas/artifacts/other-session/{tab_id}/{token}"),
    ] {
        let response = send_request(
            app.clone(),
            Request::builder()
                .method("GET")
                .uri(uri)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::NOT_FOUND,
            "a ticket that does not name this tab must not serve it"
        );
    }

    // Closing the tab revokes its ticket.
    let response = send_request(
        app.clone(),
        auth_request(
            "DELETE",
            format!("/api/v1/sessions/{session_id}/canvas/{tab_id}"),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let response = send_request(
        app.clone(),
        Request::builder()
            .method("GET")
            .uri(format!(
                "/api/v1/canvas/artifacts/{session_id}/{tab_id}/{token}"
            ))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn canvas_artifact_ticket_expires_after_its_idle_window() {
    // The ticket is a bearer capability riding the artifact URL: past the
    // idle window it must stop serving (a leaked URL is worthless), and the
    // snapshot path must hand out a fresh one instead of the dead token.
    let (mut state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    state.canvas_tickets = Arc::new(crate::canvas_tickets::CanvasTickets::with_ttl(
        std::time::Duration::from_millis(120),
    ));
    let app = build_rest_router(state.clone());
    let workspace = tempfile::tempdir().unwrap();
    let session_id = "canvas-ticket-ttl-session".to_string();
    state
        .runtime
        .store()
        .create_session(session_id.clone(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    state
        .runtime
        .store()
        .update_session_metadata(&session_id, |meta| {
            shared::types::apply_project_root(meta, Some(workspace.path().to_str().unwrap()));
        })
        .await
        .unwrap();
    std::fs::write(
        workspace.path().join("page.html"),
        "<html><body>ttl</body></html>",
    )
    .unwrap();

    let response = send_request(
        app.clone(),
        json_request(
            "POST",
            format!("/api/v1/sessions/{session_id}/canvas"),
            Body::from(serde_json::json!({"action": "show_file", "path": "page.html"}).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let pushed: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let tab_id = pushed["tab"]["id"].as_str().unwrap().to_string();

    async fn snapshot_token(app: axum::Router, session_id: &str) -> String {
        let response = send_request(
            app,
            auth_request("GET", format!("/api/v1/sessions/{session_id}/canvas")),
        )
        .await;
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice::<serde_json::Value>(&body).unwrap()["tabs"][0]["artifact_token"]
            .as_str()
            .unwrap()
            .to_string()
    }
    async fn load_status(
        app: axum::Router,
        session_id: &str,
        tab_id: &str,
        token: &str,
    ) -> StatusCode {
        let response = send_request(
            app,
            Request::builder()
                .method("GET")
                .uri(format!(
                    "/api/v1/canvas/artifacts/{session_id}/{tab_id}/{token}"
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        response.status()
    }

    let token = snapshot_token(app.clone(), &session_id).await;
    assert_eq!(
        load_status(app.clone(), &session_id, &tab_id, &token).await,
        StatusCode::OK
    );

    // Past the window the same URL is dead — and the snapshot re-mints, so a
    // re-rendered panel carries a live credential rather than the stale one.
    // The clock has to advance with NO load: every load refreshes the sliding
    // window, so polling here would keep the ticket alive forever.
    // ttl-wait: the idle window is the assertion's subject, not a signal.
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert_eq!(
        load_status(app.clone(), &session_id, &tab_id, &token).await,
        StatusCode::NOT_FOUND
    );
    let fresh = snapshot_token(app.clone(), &session_id).await;
    assert_ne!(
        fresh, token,
        "an expired ticket must not be handed out again"
    );
    assert_eq!(
        load_status(app, &session_id, &tab_id, &fresh).await,
        StatusCode::OK
    );
}

#[tokio::test]
async fn test_chatgpt_auth_start_binds_loopback_and_status_reports_the_flow() {
    use axum::body::Body;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());

    // Start: the URL family and the loopback redirect are the contract the
    // desktop (or any client) drives; no network is touched until a callback
    // actually arrives.
    let response = send_request(
        app,
        json_request(
            "POST",
            "/api/v1/provider-config/chatgpt/auth/start",
            Body::empty(),
        ),
    )
    .await;
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    let started: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(started["authorize_url"]
        .as_str()
        .unwrap()
        .contains("ext_agent_host_id=urn%3Auuid%3A"));
    assert!(started["authorize_url"]
        .as_str()
        .unwrap()
        .starts_with("https://auth.openai.com/"));
    let redirect_uri = started["redirect_uri"].as_str().unwrap();
    assert!(redirect_uri.starts_with("http://127.0.0.1:"));
    assert!(redirect_uri.ends_with("/auth/callback"));
    assert_eq!(started["wait_seconds"], 300);

    // Status while parked: pending, and the account block agrees with the
    // store (the test machine may or may not carry a real credential).
    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "GET",
            "/api/v1/provider-config/chatgpt/auth/status",
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(response.status(), 200);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let status: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(status["pending"], true);
    // The state carries a scratch credential store, so a fresh state is never
    // signed in — whatever the machine running the suite has stored.
    assert_eq!(status["signed_in"], false);
    assert!(status["account"].is_null());

    // A drive-by callback carrying a wrong state completes the listener's
    // wait but fails the exchange's state validation — before any network —
    // so the flow ends in a visible error and never in a stored credential.
    let port = redirect_uri
        .trim_start_matches("http://127.0.0.1:")
        .trim_end_matches("/auth/callback");
    let probe = tokio::net::TcpStream::connect(format!("127.0.0.1:{port}"))
        .await
        .unwrap();
    use tokio::io::AsyncWriteExt;
    let mut probe = probe;
    probe
        .write_all(
            b"GET /auth/callback?code=driveby&state=wrong HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        )
        .await
        .unwrap();

    // Poll until the parked task records the outcome (bounded).
    let mut last_error = None;
    for _ in 0..100 {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let app = build_rest_router(state.clone());
        let response = send_request(
            app,
            json_request(
                "GET",
                "/api/v1/provider-config/chatgpt/auth/status",
                Body::empty(),
            ),
        )
        .await;
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let status: serde_json::Value = serde_json::from_slice(&body).unwrap();
        if status["pending"] == false {
            last_error = status["last_error"].as_str().map(str::to_string);
            break;
        }
    }
    let last_error = last_error.expect("flow should have finished");
    assert!(
        last_error.to_lowercase().contains("state"),
        "expected a state-mismatch error, got: {last_error}"
    );

    // A re-start supersedes the finished flow and parks a fresh one.
    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "POST",
            "/api/v1/provider-config/chatgpt/auth/start",
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(response.status(), 200);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let restarted: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_ne!(restarted["redirect_uri"], redirect_uri, "a fresh port");
}

#[tokio::test]
async fn test_chatgpt_auth_logout_supersedes_a_parked_flow() {
    use axum::body::Body;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "POST",
            "/api/v1/provider-config/chatgpt/auth/start",
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(response.status(), 200);

    // Seed the state's own store: logout deletes exactly the file a completed
    // sign-in leaves where the routes look for one.
    let store = state
        .chatgpt_auth
        .store()
        .expect("the test state pins a scratch store");
    std::fs::create_dir_all(store.dir()).unwrap();
    std::fs::write(
        store.credentials_path(),
        r#"{"client_id":"oaiapp_test","ext_agent_host_id":"urn:uuid:test",
            "access_token":"a.b.c","saved_at":"2026-10-16T00:00:00Z"}"#,
    )
    .unwrap();

    // Logout supersedes the parked flow (its listener closes) and deletes the
    // stored credential.
    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "POST",
            "/api/v1/provider-config/chatgpt/auth/logout",
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(response.status(), 200);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let logged_out: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(logged_out["removed"], true);
    assert!(
        !store.credentials_path().exists(),
        "the seeded credential is deleted"
    );

    // The parked flow is gone: status reports nothing pending.
    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "GET",
            "/api/v1/provider-config/chatgpt/auth/status",
            Body::empty(),
        ),
    )
    .await;
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let status: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(status["pending"], false);
}

// ── External (pier:) run targets ─────────────────────────────────────────────
//
// The desktop run wizard can only offer an external benchmark an external
// target, so a target must be creatable from the app: hand-editing
// `[benchmark.pier.targets]` + restarting the gateway was the only path before
// `/api/v1/benchmarks/pier-targets`. These tests pin the write path — the save
// is a settings reload, so it validates, persists, and refreshes the roster that
// the next launch resolves against.

fn pier_test_target(model: &str) -> config::PierTargetConfig {
    config::PierTargetConfig {
        model: model.to_string(),
        args: vec![
            "-m".to_string(),
            model.to_string(),
            "--ak".to_string(),
            "temperature=0.0".to_string(),
        ],
        env: Default::default(),
    }
}

/// A state carrying a `[benchmark.pier]` section with machine paths set and one
/// target per name — the shape of a host that already runs external benchmarks.
async fn pier_target_state(
    enabled: bool,
    names: &[&str],
) -> (TransportState, Arc<RecordingProvider>, TempArtifact) {
    let names: Vec<String> = names.iter().map(|name| (*name).to_string()).collect();
    make_test_state_with_config(
        Vec::new(),
        "http://127.0.0.1:9/v1".to_string(),
        "upstream-secret".to_string(),
        false,
        move |config| {
            let pier = &mut config.benchmark.pier;
            pier.enabled = enabled;
            pier.project = std::path::PathBuf::from("/pier");
            pier.dataset = std::path::PathBuf::from("/harbor");
            pier.runs_dir = std::path::PathBuf::from("/runs");
            for name in names {
                pier.targets
                    .insert(name.clone(), pier_test_target(&format!("{name}-model")));
            }
        },
    )
    .await
}

fn pier_target_names(json: &serde_json::Value) -> Vec<String> {
    json["targets"]
        .as_array()
        .expect("targets array")
        .iter()
        .map(|target| target["name"].as_str().unwrap_or_default().to_string())
        .collect()
}

#[tokio::test]
async fn pier_target_crud_persists_and_lands_in_the_live_generation() {
    use axum::body::Body;

    let (state, _provider, _workspace) = pier_target_state(true, &["oxagent"]).await;
    let app = build_rest_router(state.clone());

    // The roster the wizard reads: the harness is armed and its one target
    // carries the roster id a launch uses.
    let response = send_request(
        app.clone(),
        auth_request("GET", "/api/v1/benchmarks/pier-targets"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["harness"]["enabled"], true, "{json}");
    assert_eq!(json["harness"]["configured"], true, "{json}");
    assert_eq!(pier_target_names(&json), vec!["oxagent".to_string()]);
    assert_eq!(json["targets"][0]["id"], "pier:oxagent");

    // Create: the deepseek-flash target that motivated the surface. Its args are
    // what actually select the model inside the harness, so they ride the body.
    let generation_before = state.runtime.generation().id;
    let response = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/benchmarks/pier-targets",
            Body::from(
                serde_json::json!({
                    "name": "deepseek-flash",
                    "model": "deepseek-flash",
                    "args": ["-m", "deepseek-flash", "--ak", "base_url=https://api.deepseek.com/v1"],
                })
                .to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        pier_target_names(&json),
        vec!["deepseek-flash".to_string(), "oxagent".to_string()],
        "a new target joins the roster, sorted"
    );
    assert_eq!(json["count"], 2);
    // The save is a reload: the live generation moves, so a queued run resolves
    // the new target without a gateway restart.
    assert!(
        state.runtime.generation().id > generation_before,
        "apply_config must swap the generation"
    );
    assert_eq!(
        state
            .runtime
            .generation()
            .config
            .benchmark
            .pier
            .targets
            .len(),
        2
    );

    // …and it is on disk, so a restart keeps it.
    let saved = config::Config::load_from_path(state.config_path.as_ref().as_path()).unwrap();
    assert_eq!(
        saved
            .benchmark
            .pier
            .targets
            .get("deepseek-flash")
            .map(|target| target.model.as_str()),
        Some("deepseek-flash")
    );

    // Update with a rename: the old key is gone, the new one carries the edit.
    let response = send_request(
        app.clone(),
        json_request(
            "PUT",
            "/api/v1/benchmarks/pier-targets/deepseek-flash",
            Body::from(
                serde_json::json!({
                    "name": "deepseek-flash-v2",
                    "model": "deepseek-flash",
                    "args": ["-m", "deepseek-flash", "--ak", "reasoning_effort=high"],
                })
                .to_string(),
            ),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        pier_target_names(&json),
        vec!["deepseek-flash-v2".to_string(), "oxagent".to_string()]
    );
    // The rename surfaces the effort pin the wizard's Reasoning select writes.
    assert_eq!(json["targets"][0]["reasoning_effort"], "high");

    // Delete: the roster returns to the configured target.
    let response = send_request(
        app,
        json_request(
            "DELETE",
            "/api/v1/benchmarks/pier-targets/deepseek-flash-v2",
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(pier_target_names(&json), vec!["oxagent".to_string()]);
    assert_eq!(json["count"], 1);
}

#[tokio::test]
async fn pier_target_writes_reject_what_the_config_validator_rejects() {
    use axum::body::Body;

    let (state, _provider, _workspace) = pier_target_state(true, &["oxagent"]).await;
    let app = build_rest_router(state);

    // A duplicate key would silently rewrite how an existing run reproduces.
    let response = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/benchmarks/pier-targets",
            Body::from(r#"{"name":"oxagent","model":"m","args":["-m","m"]}"#),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);

    // The same rules `[benchmark.pier]` validation enforces: key shape, model,
    // args. A target that runs nothing is a misconfiguration, not a target.
    for body in [
        r#"{"name":"has spaces","model":"m","args":["-m","m"]}"#,
        r#"{"name":"ok","model":"","args":["-m","m"]}"#,
        r#"{"name":"ok","model":"m","args":[]}"#,
    ] {
        let response = send_request(
            app.clone(),
            json_request("POST", "/api/v1/benchmarks/pier-targets", Body::from(body)),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{body}");
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert!(
            json["error"]
                .as_str()
                .unwrap_or_default()
                .contains("benchmark.pier.targets"),
            "the rejection names the config key: {json}"
        );
    }

    // An unknown id on update/delete is a 404, never a create or a silent no-op.
    let response = send_request(
        app.clone(),
        json_request(
            "PUT",
            "/api/v1/benchmarks/pier-targets/typo",
            Body::from(r#"{"name":"typo","model":"m","args":["-m","m"]}"#),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let response = send_request(
        app,
        json_request(
            "DELETE",
            "/api/v1/benchmarks/pier-targets/typo",
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

/// The last target cannot be deleted while the section is enabled: `validate()`
/// requires at least one, so the reload would reject a config the operator just
/// saved. The refusal names the way out, and turning the section off unlocks it.
#[tokio::test]
async fn pier_target_last_delete_is_refused_only_while_enabled() {
    use axum::body::Body;

    let (state, _provider, _workspace) = pier_target_state(true, &["only"]).await;
    let app = build_rest_router(state.clone());
    let response = send_request(
        app.clone(),
        json_request(
            "DELETE",
            "/api/v1/benchmarks/pier-targets/only",
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(
        json["error"]
            .as_str()
            .unwrap_or_default()
            .contains("last external target"),
        "{json}"
    );
    assert_eq!(
        state
            .runtime
            .generation()
            .config
            .benchmark
            .pier
            .targets
            .len(),
        1,
        "a refused delete leaves the roster untouched"
    );

    // Disarmed section: the same delete is allowed (nothing can run it anyway).
    let (unarmed, _provider, _workspace) = pier_target_state(false, &["only"]).await;
    let app = build_rest_router(unarmed.clone());
    let response = send_request(
        app,
        json_request(
            "DELETE",
            "/api/v1/benchmarks/pier-targets/only",
            Body::empty(),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(unarmed
        .runtime
        .generation()
        .config
        .benchmark
        .pier
        .targets
        .is_empty());
}

/// An update that omits `env` keeps the stored map: a hand-edited config's
/// per-target environment must not be dropped by a UI edit of its args.
#[tokio::test]
async fn pier_target_update_keeps_env_it_does_not_edit() {
    use axum::body::Body;

    let (state, _provider, _workspace) = pier_target_state(true, &["oxagent"]).await;
    let mut config = state.config_snapshot().unwrap();
    let target = config
        .benchmark
        .pier
        .targets
        .get_mut("oxagent")
        .expect("seeded target");
    target
        .env
        .insert("HARBOR_TRIAL_TIMEOUT".to_string(), "900".to_string());
    state.apply_config(config).await.unwrap();
    let app = build_rest_router(state.clone());

    let response = send_request(
        app,
        json_request(
            "PUT",
            "/api/v1/benchmarks/pier-targets/oxagent",
            Body::from(r#"{"name":"oxagent","model":"m2","args":["-m","m2"]}"#),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["targets"][0]["model"], "m2");
    assert_eq!(json["targets"][0]["env"]["HARBOR_TRIAL_TIMEOUT"], "900");
}

/// The human-review route: a person's verdict is the only way a pending cell
/// gets scored, a machine-scored cell refuses one, and the run's pass-rate
/// re-derives in the same response.
#[tokio::test]
async fn test_benchmark_task_review_route_decides_a_pending_cell_only() {
    let (state, _provider, _workspace) =
        make_persistent_test_state_with_responses(Vec::new()).await;
    seed_finished_run(state.runtime.store(), "run-review", "qwen", 1.0, None).await;
    let app = build_rest_router(state.clone());

    // Park the first cell in the pending-review state an actual human-review
    // task produces: completed, unscored, `review_state = pending`.
    let run = state
        .runtime
        .store()
        .get_benchmark_run("run-review")
        .await
        .unwrap()
        .expect("seeded run");
    let pending_id = run.task_runs[0].task_run_id.clone();
    let machine_id = run.task_runs[1].task_run_id.clone();
    state
        .runtime
        .store()
        .record_benchmark_task_review(
            "run-review",
            &pending_id,
            "pending",
            None,
            "2026-01-01T00:00:00Z",
            "completed",
            0.0,
            false,
            None,
        )
        .await
        .unwrap();

    // A verdict on a machine-scored cell is refused: the machine's outcome is
    // not negotiable after the fact.
    let refused = send_request(
        app.clone(),
        json_request(
            "POST",
            format!("/api/v1/benchmark-runs/run-review/tasks/{machine_id}/review"),
            Body::from(r#"{"verdict":"fail"}"#),
        ),
    )
    .await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);

    let accepted = send_request(
        app.clone(),
        json_request(
            "POST",
            format!("/api/v1/benchmark-runs/run-review/tasks/{pending_id}/review"),
            Body::from(r#"{"verdict":"pass","note":"reads as a pagoda"}"#),
        ),
    )
    .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let body = to_bytes(accepted.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["pending_review"], 0);
    let cell = &json["run"]["task_runs"][0];
    assert_eq!(cell["review_state"], "pass");
    assert_eq!(cell["review_note"], "reads as a pagoda");
    assert_eq!(cell["passed"], true);

    // The verdict persists and the run's score reflects both decided cells.
    let reloaded = state
        .runtime
        .store()
        .get_benchmark_run("run-review")
        .await
        .unwrap()
        .expect("run survives the review");
    assert_eq!(reloaded.task_runs[0].review_state.as_deref(), Some("pass"));
    assert!((reloaded.score - 1.0).abs() < f64::EPSILON);

    // An invalid verdict is a 400, never a silently-ignored write.
    let bogus = send_request(
        app,
        json_request(
            "POST",
            format!("/api/v1/benchmark-runs/run-review/tasks/{pending_id}/review"),
            Body::from(r#"{"verdict":"maybe"}"#),
        ),
    )
    .await;
    assert_eq!(bogus.status(), StatusCode::BAD_REQUEST);
}

/// The per-cell retry route: one failed cell is dropped and its run requeued so
/// the runner's resume path executes exactly that cell. This is the operator's
/// recovery from a provider that was down — without re-measuring (and paying
/// for) the other columns of the matrix.
#[tokio::test]
async fn test_benchmark_cell_retry_requeues_the_run_and_refuses_the_rest() {
    use axum::body::Body;

    let (state, _provider, _workspace) =
        make_persistent_test_state_with_responses(Vec::new()).await;
    // `task-a` passed, `task-b` died of a provider error — the shape a cell
    // killed by an absent provider leaves behind.
    seed_finished_run(
        state.runtime.store(),
        "run-retry",
        "qwen",
        0.5,
        Some("error"),
    )
    .await;
    let app = build_rest_router(state.clone());

    // A passed cell is a verdict, not a fault: not retryable.
    let passed = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/benchmark-runs/run-retry/tasks/run-retry:task-a/retry",
            Body::from("{}"),
        ),
    )
    .await;
    assert_eq!(passed.status(), StatusCode::BAD_REQUEST);

    // The failed cell requeues, and the response carries the run so the client
    // repaints from server truth.
    let accepted = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/benchmark-runs/run-retry/tasks/run-retry:task-b/retry",
            Body::from("{}"),
        ),
    )
    .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let body = to_bytes(accepted.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["requeued"], true);
    assert_eq!(json["run"]["status"], "queued");
    assert!(json["run"]["finished_at"].is_null(), "{json}");
    let cells = json["run"]["task_runs"].as_array().expect("cells");
    assert_eq!(cells.len(), 1, "the retried cell leaves the run: {json}");
    assert_eq!(cells[0]["task_run_id"], "run-retry:task-a");

    // The row is gone from the store as well — that absence is what the resume
    // path keys on, so the retried cell is the only one left to execute.
    let stored = state
        .runtime
        .store()
        .get_benchmark_run("run-retry")
        .await
        .unwrap()
        .expect("seeded run");
    assert!(stored
        .task_runs
        .iter()
        .all(|cell| cell.task_run_id != "run-retry:task-b"));

    // A retry of a run the worker now owns is refused rather than raced.
    let again = send_request(
        app.clone(),
        json_request(
            "POST",
            "/api/v1/benchmark-runs/run-retry/tasks/run-retry:task-b/retry",
            Body::from("{}"),
        ),
    )
    .await;
    assert_eq!(again.status(), StatusCode::BAD_REQUEST);

    // An unknown run is a 404, never a silent success.
    let missing = send_request(
        app,
        json_request(
            "POST",
            "/api/v1/benchmark-runs/no-such-run/tasks/whatever/retry",
            Body::from("{}"),
        ),
    )
    .await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
}

/// The same route accepts a fractional human score: 7.2 rides through as the
/// cell's 0.72, and a finer grain (7.25) or an out-of-range value is a 400
/// before any write.
#[tokio::test]
async fn test_benchmark_task_review_route_accepts_one_decimal_place_only() {
    let (state, _provider, _workspace) =
        make_persistent_test_state_with_responses(Vec::new()).await;
    seed_finished_run(
        state.runtime.store(),
        "run-review-fractional",
        "qwen",
        1.0,
        None,
    )
    .await;
    let app = build_rest_router(state.clone());

    let run = state
        .runtime
        .store()
        .get_benchmark_run("run-review-fractional")
        .await
        .unwrap()
        .expect("seeded run");
    let pending_id = run.task_runs[0].task_run_id.clone();
    state
        .runtime
        .store()
        .record_benchmark_task_review(
            "run-review-fractional",
            &pending_id,
            "pending",
            None,
            "2026-01-01T00:00:00Z",
            "completed",
            0.0,
            false,
            None,
        )
        .await
        .unwrap();

    let too_fine = send_request(
        app.clone(),
        json_request(
            "POST",
            format!("/api/v1/benchmark-runs/run-review-fractional/tasks/{pending_id}/review"),
            Body::from(r#"{"score":7.25}"#),
        ),
    )
    .await;
    assert_eq!(too_fine.status(), StatusCode::BAD_REQUEST);

    let accepted = send_request(
        app.clone(),
        json_request(
            "POST",
            format!("/api/v1/benchmark-runs/run-review-fractional/tasks/{pending_id}/review"),
            Body::from(r#"{"score":7.2}"#),
        ),
    )
    .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let body = to_bytes(accepted.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["pending_review"], 0);
    let cell = &json["run"]["task_runs"][0];
    assert_eq!(cell["passed"], true, "7.2 clears the ≥6 threshold");
    assert!(
        (cell["score"].as_f64().unwrap() - 0.72).abs() < 1e-9,
        "cell scores the fraction, got {}",
        cell["score"]
    );

    // The fraction survives the round trip to storage.
    let reloaded = state
        .runtime
        .store()
        .get_benchmark_run("run-review-fractional")
        .await
        .unwrap()
        .expect("run survives the review");
    assert!((reloaded.task_runs[0].score - 0.72).abs() < 1e-9);
}

/// The artifact routes: a captured cell lists its text artifacts inline, the
/// raw route serves the bytes with their content type, and a cell that never
/// captured says so instead of pretending it produced nothing.
#[tokio::test]
async fn test_benchmark_task_artifacts_route_serves_captured_cell() {
    let (state, _provider, _workspace) =
        make_persistent_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());

    // Capture into this test state's own artifact root — the same call the
    // runner makes, so the route is exercised against the real layout.
    let produced = tempfile::tempdir().unwrap();
    std::fs::write(
        produced.path().join("pagoda.vox.json"),
        r#"{"version":1,"size":{"x":8,"y":8,"z":8}}"#,
    )
    .unwrap();
    runtime::benchmarks::artifacts::capture_cell_artifacts(
        state.benchmark_artifacts_root.as_ref(),
        "run-art",
        "cell-a",
        Some(produced.path()),
        &["pagoda.vox.json".to_string()],
        &[],
    )
    .unwrap();

    let listed = send_request(
        app.clone(),
        auth_request(
            "GET",
            "/api/v1/benchmark-runs/run-art/tasks/cell-a/artifacts",
        ),
    )
    .await;
    assert_eq!(listed.status(), StatusCode::OK);
    let body = to_bytes(listed.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["captured"], true);
    assert_eq!(json["artifacts"][0]["path"], "pagoda.vox.json");
    assert_eq!(json["artifacts"][0]["mime"], "application/json");
    assert!(json["artifacts"][0]["content"]
        .as_str()
        .unwrap()
        .contains("\"version\":1"));

    let raw = send_request(
        app.clone(),
        auth_request(
            "GET",
            "/api/v1/benchmark-runs/run-art/tasks/cell-a/artifacts/pagoda.vox.json",
        ),
    )
    .await;
    assert_eq!(raw.status(), StatusCode::OK);
    assert_eq!(
        raw.headers()
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("application/json")
    );

    // The manifest is bookkeeping, not an artifact; unknown paths are errors.
    for denied in ["manifest.json", "missing.json"] {
        let response = send_request(
            app.clone(),
            auth_request(
                "GET",
                format!("/api/v1/benchmark-runs/run-art/tasks/cell-a/artifacts/{denied}"),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{denied}");
    }

    // A cell with no capture reports `captured: false` — never an empty list
    // that reads as "the model produced nothing".
    let response = send_request(
        build_rest_router(state.clone()),
        auth_request(
            "GET",
            "/api/v1/benchmark-runs/run-art/tasks/cell-never/artifacts",
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["captured"], false);
    assert_eq!(json["artifacts"].as_array().unwrap().len(), 0);
}

// ─── The Host wall (`host_pin`) ──────────────────────────────────────────────

/// The full served assembly — the protected router over the open `/health`
/// router with the cross-cutting layers, Host wall outermost. The same
/// `build_app` the live server runs.
fn assembled_app(state: &TransportState) -> axum::Router {
    crate::build_app(
        build_rest_router(state.clone()),
        crate::build_router(state.clone()),
        state,
    )
}

/// `/health` with a Host header — returns (status, body text). No auth
/// header: a refusal here is the wall, not the token gate.
async fn health_with_host(
    app: axum::Router,
    host: Option<&str>,
    origin: Option<&str>,
) -> (StatusCode, String) {
    let mut builder = Request::builder().uri("/health");
    if let Some(host) = host {
        builder = builder.header("Host", host);
    }
    if let Some(origin) = origin {
        builder = builder.header("Origin", origin);
    }
    let response = send_request(app, builder.body(Body::empty()).unwrap()).await;
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8_lossy(&body).into_owned())
}

#[tokio::test]
async fn host_wall_refuses_a_foreign_host_before_auth() {
    let (state, _provider, _workspace) = make_test_state_with_config(
        Vec::new(),
        "http://127.0.0.1:9/v1".into(),
        "upstream-secret".into(),
        false,
        |_| {},
    )
    .await;
    let app = assembled_app(&state);

    let (status, body) = health_with_host(app.clone(), Some("evil.example"), None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    // The denial names the lever: an operator hitting this from a real
    // hostname must find the config key without reading the source.
    assert!(body.contains("[gateway] allowed_hosts"), "{body}");
    // A rebinding subdomain that merely contains loopback text is still a
    // foreign name.
    let (status, _) = health_with_host(app, Some("127.0.0.1.evil.example"), None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn host_wall_passes_every_real_client_shape() {
    let (state, _provider, _workspace) = make_test_state_with_config(
        Vec::new(),
        "http://127.0.0.1:9/v1".into(),
        "upstream-secret".into(),
        false,
        |_| {},
    )
    .await;
    let app = assembled_app(&state);

    for host in [
        "127.0.0.1:18789",    // local CLI/reqwest clients
        "localhost",          // browser on this machine
        "[::1]:5000",         // bracketed IPv6, as hyper normalizes it
        "192.168.1.24:18789", // the pairing QR's LAN literal
        "100.64.0.7",         // tailnet literal
    ] {
        let (status, body) = health_with_host(app.clone(), Some(host), None).await;
        assert_eq!(status, StatusCode::OK, "{host}: {body}");
    }
    // No Host header at all (harness/HTTP-1.0 shape): not the rebinding
    // shape — no browser sends one — so the wall does not guess.
    let (status, _) = health_with_host(app, None, None).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn host_wall_origin_follows_the_same_rule_as_host() {
    let (state, _provider, _workspace) = make_test_state_with_config(
        Vec::new(),
        "http://127.0.0.1:9/v1".into(),
        "upstream-secret".into(),
        false,
        |config| config.gateway.allowed_hosts = vec!["box.local".into()],
    )
    .await;
    let app = assembled_app(&state);

    // A matching origin rides along; a foreign one is refused even with an
    // allowed Host (the browser attests the page that sent the request).
    let (status, _) = health_with_host(
        app.clone(),
        Some("127.0.0.1:18789"),
        Some("http://127.0.0.1:18789"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) =
        health_with_host(app.clone(), Some("box.local"), Some("http://box.local")).await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = health_with_host(
        app.clone(),
        Some("127.0.0.1:18789"),
        Some("http://evil.example"),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    // `null` (sandboxed frames) carries no dialable host.
    let (status, _) = health_with_host(app.clone(), Some("127.0.0.1:18789"), Some("null")).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // The allowlisted name is exact: a subdomain of it is a different host.
    let (status, _) = health_with_host(app, Some("sub.box.local"), None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// A title pool over one live agent named `default`, the shape
/// [`AgentPool::from_test_provider`] builds: the same single-profile pool the
/// title-resolution tests below reason about.
async fn title_resolution_pool(workspace: &TempArtifact) -> (AgentPool, Arc<RecordingProvider>) {
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    let memory = persistent_store(&config.agent.workspace).await;
    let provider = Arc::new(RecordingProvider {
        model: "scripted-model".to_string(),
        captured_messages: Arc::new(Mutex::new(Vec::new())),
        responses: Arc::new(Mutex::new(VecDeque::from(Vec::new()))),
        health_checks: AtomicUsize::new(0),
    });
    let llm: Arc<dyn LLMProvider> = provider.clone();
    let agents = AgentPool::from_test_provider(Arc::new(config), memory, llm)
        .await
        .unwrap();
    (agents, provider)
}

#[tokio::test]
async fn session_title_stale_pin_falls_back_to_the_pool_default() {
    // A stale pin — 'openai', a profile absent from the pool — leaves the
    // thread unrecoverable: resolution fails, the skip is only a log line,
    // and nothing refires for the thread. The title is cosmetic, so the
    // pool default must name the thread.
    let workspace = new_temp_test_workspace("oxagent-title-stale-pin");
    let (agents, _provider) = title_resolution_pool(&workspace).await;

    let resolved = super::session_title::resolve_title_provider(&agents, Some("openai"))
        .expect("a stale pin must fall back to the pool default, not strand the thread");
    assert!(
        resolved.is_some(),
        "the fallback must hand back a provider the generation can run on"
    );
}

#[tokio::test]
async fn session_title_live_pin_is_used_directly() {
    // The fallback exists for dead pins only; a live pin is never traded for
    // the pool default.
    let workspace = new_temp_test_workspace("oxagent-title-live-pin");
    let (agents, _provider) = title_resolution_pool(&workspace).await;

    let resolved = super::session_title::resolve_title_provider(&agents, Some("default"))
        .expect("a live pin resolves");
    assert!(resolved.is_some());
}

#[tokio::test]
async fn session_title_no_pin_uses_the_pool_default() {
    // The un-pinned path the sweep rides: whatever default the pool offers
    // names the thread. (A pool with no live default at all is not
    // constructible through the test constructors, so the skip arms that
    // guard it are covered by the warn wiring, not a unit test.)
    let workspace = new_temp_test_workspace("oxagent-title-no-pin");
    let (agents, _provider) = title_resolution_pool(&workspace).await;

    let resolved = super::session_title::resolve_title_provider(&agents, None)
        .expect("the pool default resolves");
    assert!(resolved.is_some());
}

const TITLE_QUOTA_PROFILE: &str = "title-quota-test";

/// A pool over [`QuotaErrorProvider`] plus a runtime to drive a generation
/// against — the minimal live shape the sweep rides.
async fn quota_title_state() -> (TransportState, TempArtifact) {
    let workspace = new_temp_test_workspace("oxagent-title-quota");
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config.agent.model = "scripted-model".to_string();
    config.gateway.auth.token = Some(TEST_GATEWAY_TOKEN.to_string());
    let memory = persistent_store(&config.agent.workspace).await;
    let llm: Arc<dyn LLMProvider> = Arc::new(QuotaErrorProvider {
        inner: recording_provider("scripted-model"),
    });
    let agents = Arc::new(
        AgentPool::from_named_test_provider(
            Arc::new(config.clone()),
            Arc::clone(&memory),
            TITLE_QUOTA_PROFILE,
            llm,
        )
        .await
        .unwrap(),
    );
    let state = state_from_test_parts(
        Arc::new(config),
        new_temp_test_config_path("oxagent-title-quota-config"),
        memory,
        agents,
        Vec::new(),
        None,
    )
    .await;
    (state, workspace)
}

#[tokio::test]
async fn session_title_quota_error_defers_the_agent() {
    // A windowed usage cap makes every retry a guaranteed 429: the mined GLM
    // bodies burned 612 title generations this way. The generation must
    // classify the cap, defer the agent, and carry the reset note verbatim
    // so the sweep can hold the line instead of re-offering.
    let (state, _workspace) = quota_title_state().await;
    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "POST",
            "/api/v1/sessions",
            Body::from("{\"title\":\"New Thread · 09:00\"}"),
        ),
    )
    .await;
    let created: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    let sid = created["session_id"].as_str().unwrap().to_string();

    // The generation reads the transcript: a user ask on the record (the
    // run itself dies to the quota error, which is fine — the ask persists).
    let _run = send_request(
        build_rest_router(state.clone()),
        json_request(
            "POST",
            format!("/api/v1/sessions/{sid}/message"),
            Body::from(
                serde_json::json!({"message": "Fix the login bug.", "agent": TITLE_QUOTA_PROFILE})
                    .to_string(),
            ),
        ),
    )
    .await;

    let outcome =
        super::session_title::run_title_generation(&state.runtime, &sid, Some(TITLE_QUOTA_PROFILE))
            .await;
    assert!(
        matches!(
            outcome,
            super::session_title::TitleGenerationOutcome::QuotaCapped
        ),
        "a quota body must defer the agent, got {outcome:?}"
    );

    let now = chrono::Utc::now();
    assert!(
        super::session_title::quota_capped(Some(TITLE_QUOTA_PROFILE), now),
        "the breaker must hold the agent"
    );
    assert!(
        !super::session_title::quota_capped(
            Some(TITLE_QUOTA_PROFILE),
            now + chrono::Duration::minutes(16)
        ),
        "the hold expires after the cooldown window"
    );
    assert!(
        !super::session_title::quota_capped(Some("another-agent"), now),
        "the hold is per agent, not global"
    );
}

#[tokio::test]
async fn session_title_transient_error_defers_nothing() {
    // An exhausted scripted queue is an ordinary failure: no cap may land,
    // or one unlucky provider hiccup would silence naming for 15 minutes.
    let workspace = new_temp_test_workspace("oxagent-title-transient");
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config.agent.model = "scripted-model".to_string();
    config.gateway.auth.token = Some(TEST_GATEWAY_TOKEN.to_string());
    let memory = persistent_store(&config.agent.workspace).await;
    let llm: Arc<dyn LLMProvider> = Arc::new(recording_provider("scripted-model"));
    let agents = Arc::new(
        AgentPool::from_test_provider(Arc::new(config.clone()), Arc::clone(&memory), llm)
            .await
            .unwrap(),
    );
    let state = state_from_test_parts(
        Arc::new(config),
        new_temp_test_config_path("oxagent-title-transient-config"),
        memory,
        agents,
        Vec::new(),
        None,
    )
    .await;
    let app = build_rest_router(state.clone());
    let response = send_request(
        app,
        json_request(
            "POST",
            "/api/v1/sessions",
            Body::from("{\"title\":\"New Thread · 09:00\"}"),
        ),
    )
    .await;
    let created: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    let sid = created["session_id"].as_str().unwrap().to_string();

    // A user ask on the record, so the generation reaches the provider call
    // (the run itself dies to the scripted failure — the ask persists).
    let _run = send_request(
        build_rest_router(state.clone()),
        json_request(
            "POST",
            format!("/api/v1/sessions/{sid}/message"),
            Body::from("{\"message\":\"Fix the login bug.\",\"agent\":\"default\"}"),
        ),
    )
    .await;

    let outcome =
        super::session_title::run_title_generation(&state.runtime, &sid, Some("default")).await;
    assert!(
        !matches!(
            outcome,
            super::session_title::TitleGenerationOutcome::QuotaCapped
        ),
        "a transient failure must not defer the agent: {outcome:?}"
    );
}

#[tokio::test]
async fn paired_session_registers_a_local_model_without_editing_its_boot_file() {
    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", upstream.local_addr().unwrap());
    let tool_args = serde_json::json!({"op":"add", "id":"paired-model", "base_url":endpoint, "model":"paired-model"}).to_string();
    let catalog = tokio::spawn(async move {
        let app = axum::Router::new()
            .route("/v1/models", axum::routing::get(|| async {
                axum::Json(serde_json::json!({"data": [{"id": "paired-model"}]}))
            }))
            .route("/v1/chat/completions", axum::routing::post(move |axum::Json(request): axum::Json<serde_json::Value>| {
                let arguments = tool_args.clone();
                async move {
                    let registered = request["messages"].as_array().unwrap().iter().any(|m| m["role"] == "tool");
                    let delta = if registered {
                        serde_json::json!({"role":"assistant", "content":"Done"})
                    } else {
                        serde_json::json!({"role":"assistant", "tool_calls":[{"index":0,"id":"register-provider","type":"function","function":{"name":"provider_setup","arguments":arguments}}]})
                    };
                    let finish = if registered { "stop" } else { "tool_calls" };
                    let chunk = serde_json::json!({"choices": [{"index":0,"delta":delta,"finish_reason":finish}]});
                    ([("content-type", "text/event-stream")], format!("data: {chunk}\n\ndata: [DONE]\n\n"))
                }
            }));
        axum::serve(upstream, app).await.unwrap();
    });
    let workspace = tempfile::tempdir().unwrap();
    let path = workspace.path().join("config.toml");
    let mut config = config::Config::default();
    config.agent.workspace = workspace.path().into();
    config.agent.memory_path = workspace.path().join("memory.db");
    config.security.approval_policy = config::ApprovalPolicy::Unattended;
    config
        .multi_agent
        .agents
        .get_mut("local")
        .unwrap()
        .provider
        .base_url = endpoint;
    let runtime = runtime::RuntimeBuilder::new(config)
        .await
        .unwrap()
        .with_config_path(path.clone())
        .build()
        .await
        .unwrap();
    let state =
        TransportState::from_runtime(runtime, path, vec![TEST_GATEWAY_TOKEN.into()], None, None);
    let generation = state.runtime.generation();
    let path = state.config_path.as_ref();
    let original = generation.config.save_to_path_with_bytes(path).unwrap();
    let app = build_rest_router(state.clone());
    let (_, code) = state.claim_codes.issue();
    let claim = json_request(
        "POST",
        "/api/v1/pairing/claim",
        serde_json::json!({"code":code}).to_string(),
    );
    let response = send_request(app.clone(), claim).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    let auth =
        axum::http::HeaderValue::from_str(&format!("Bearer {}", body["token"].as_str().unwrap()))
            .unwrap();
    let session = "paired-provider-test";
    state
        .runtime
        .store()
        .create_session(session.into(), shared::types::SessionMetadata::new())
        .await
        .unwrap();
    let mut send = json_request(
        "POST",
        format!("/api/v1/sessions/{session}/message"),
        serde_json::json!({"message":"Add this local provider", "origin":"mobile"}).to_string(),
    );
    send.headers_mut().insert("authorization", auth.clone());
    let response = send_request(app.clone(), send).await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut picker = auth_request("GET", "/api/v1/provider-config");
    picker.headers_mut().insert("authorization", auth);
    let response = send_request(app, picker).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert!(body["providers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["agent_id"] == "paired-model"));
    assert_eq!(std::fs::read(path).unwrap(), original);
    catalog.abort();
}

#[tokio::test]
async fn config_file_route_reads_saves_and_applies_the_live_file() {
    // Settings → Advanced → Config file: the raw editor reads the file the
    // gateway is actually using, and a save lands in the running generation —
    // no restart, and the operator's own text is what stays on disk.
    use axum::body::Body;
    use axum::http::StatusCode;

    let (state, _provider, _workspace) = make_test_state_with_responses(Vec::new()).await;
    let app = build_rest_router(state.clone());
    let on_disk = state.config_path.as_ref().as_path().to_path_buf();
    // Tests build the runtime before anything writes this path; persist the
    // live config so the route has the file a real gateway would have.
    state
        .runtime
        .generation()
        .config
        .save_to_path(&on_disk)
        .unwrap();

    let response = send_request(app.clone(), auth_request("GET", "/api/v1/config-file")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["path"], on_disk.display().to_string());
    let contents = json["contents"].as_str().expect("the file reads as text");
    assert!(contents.contains("[agent]"), "{contents}");

    // A save that is valid applies, and keeps the operator's own comment.
    let mut edited = (*state.runtime.generation().config).clone();
    edited.gateway.runtime.benchmark_max_concurrency = 2;
    let text = format!(
        "# my own note\n{}",
        toml::to_string_pretty(&edited).unwrap()
    );
    let response = send_request(
        app.clone(),
        json_request(
            "PUT",
            "/api/v1/config-file",
            Body::from(serde_json::json!({ "contents": text }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(std::fs::read_to_string(&on_disk).unwrap(), text);
    assert_eq!(
        state
            .runtime
            .generation()
            .config
            .gateway
            .runtime
            .benchmark_max_concurrency,
        2,
        "the save reaches the live generation"
    );

    // A save the config refuses is rejected AND the previous file is restored:
    // a broken file left behind would fail the next gateway boot.
    let response = send_request(
        app.clone(),
        json_request(
            "PUT",
            "/api/v1/config-file",
            Body::from(serde_json::json!({ "contents": "[agent\nmodel =\n" }).to_string()),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        std::fs::read_to_string(&on_disk).unwrap(),
        text,
        "a refused save must not leave its text on disk"
    );
    assert_eq!(
        state
            .runtime
            .generation()
            .config
            .gateway
            .runtime
            .benchmark_max_concurrency,
        2,
        "a refused save leaves the running config alone"
    );
}

#[tokio::test]
async fn test_delegations_read_serves_child_rows_and_404s_unknown_session() {
    // The delegation read is the durable half of the desktop's Delegation
    // window: a reloaded thread (or a window reopened after the run) must
    // still name its child seats — specialist, task preview, access tier,
    // terminal status — instead of rendering an empty overview.
    use axum::body::Body;
    use axum::http::StatusCode;

    let (state, _, _workspace) = make_test_state_with_responses(Vec::new()).await;
    {
        let memory = state.runtime.store().as_ref();
        memory
            .create_session(
                "parent-1".to_string(),
                shared::types::SessionMetadata::new(),
            )
            .await
            .unwrap();
        for (id, task, access, status) in [
            (
                "child-1",
                "draft the opening checklist",
                "workspace_write",
                Some("completed"),
            ),
            ("child-2", "review the trail page", "read_only", None),
        ] {
            let mut meta = shared::types::SessionMetadata::new();
            meta.title = Some("swarm child: Bolt · grug".to_string());
            meta.channel = Some("swarm-task".to_string());
            meta.parent_session_id = Some("parent-1".to_string());
            meta.wave_index = Some(1);
            meta.metadata.insert(
                shared::swarm::SWARM_SPECIALIST_KEY.to_string(),
                serde_json::json!("grug"),
            );
            meta.metadata.insert(
                shared::swarm::SWARM_CHILD_TASK_KEY.to_string(),
                serde_json::json!(task),
            );
            meta.metadata.insert(
                shared::swarm::SWARM_CHILD_ACCESS_KEY.to_string(),
                serde_json::json!(access),
            );
            if let Some(status) = status {
                shared::types::apply_last_run_status(&mut meta, Some(status));
            }
            memory.create_session(id.to_string(), meta).await.unwrap();
        }
    }
    let app = build_rest_router(state);
    let response = send_request(
        app,
        auth_request("GET", "/api/v1/sessions/parent-1/delegations"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["session_id"], "parent-1");
    let children = json["children"].as_array().expect("children array");
    assert_eq!(children.len(), 2, "both child seats are served");
    let by_id = |id: &str| {
        children
            .iter()
            .find(|child| child["session_id"] == id)
            .cloned()
            .unwrap_or_else(|| panic!("child {id} missing"))
    };
    let settled = by_id("child-1");
    assert_eq!(settled["specialist"], "grug");
    assert_eq!(settled["task_preview"], "draft the opening checklist");
    assert_eq!(settled["access"], "workspace_write");
    assert_eq!(settled["status"], "completed");
    assert_eq!(settled["wave_index"], 1);
    assert_eq!(settled["channel"], "swarm-task");
    assert!(settled["title"]
        .as_str()
        .unwrap_or_default()
        .contains("Bolt"));
    // A child that never settled carries null, never a guessed status.
    assert!(by_id("child-2")["status"].is_null());

    // A session with no children is a valid empty read (the window renders
    // its empty state), and an unknown session 404s like its siblings.
    let (state2, _, _workspace2) = make_test_state_with_responses(Vec::new()).await;
    {
        let memory = state2.runtime.store().as_ref();
        memory
            .create_session("solo-1".to_string(), shared::types::SessionMetadata::new())
            .await
            .unwrap();
    }
    let app2 = build_rest_router(state2);
    let empty = send_request(
        app2,
        auth_request("GET", "/api/v1/sessions/solo-1/delegations"),
    )
    .await;
    assert_eq!(empty.status(), StatusCode::OK);
    let body = to_bytes(empty.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["children"].as_array().map(Vec::len), Some(0));

    let (state3, _, _workspace3) = make_test_state_with_responses(Vec::new()).await;
    let app3 = build_rest_router(state3);
    let missing = app3
        .oneshot(
            Request::builder()
                .uri("/api/v1/sessions/never-made/delegations")
                .header("Authorization", TEST_AUTH_HEADER)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
}

/// The device list carries each credential's deadline. Expiry is policy the
/// operator cannot otherwise see, and a phone that stops authenticating with no
/// warning reads as a fault rather than a lifetime.
#[tokio::test]
async fn device_list_reports_the_credential_expiry() {
    let (state, _workspace) =
        make_test_state_with_gateway_token("test-gateway-token", Vec::new()).await;
    let created_at = chrono::Utc::now();
    state
        .runtime
        .devices()
        .record(runtime::memory::DeviceRecord {
            device_id: "dev-exp".to_string(),
            name: "Phone".to_string(),
            token_hash: "hash-exp".to_string(),
            created_at,
            last_seen_at: None,
            last_ip: None,
            revoked_at: None,
        })
        .await
        .unwrap();

    let app = build_rest_router(state);
    let response = send_request(app, auth_request("GET", "/api/v1/devices")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let expires_at = json["devices"][0]["expires_at"]
        .as_str()
        .expect("the list must name the deadline");
    let expiry = chrono::DateTime::parse_from_rfc3339(expires_at).unwrap();
    assert_eq!(
        (expiry.with_timezone(&chrono::Utc) - created_at).num_days(),
        crate::devices::DEVICE_TOKEN_TTL_DAYS
    );
}

#[test]
fn chatgpt_effort_preview_matches_model() {
    use runtime::llm_providers::{thinking_preview, ApiMode};
    use shared::types::ReasoningEffort;
    let preview = thinking_preview(
        "https://api.openai.com/v1",
        "gpt-6.1-sol",
        ApiMode::Responses,
        None,
        Some(ReasoningEffort::Max),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(
        preview["thinking_levels"],
        serde_json::json!(["low", "medium", "high", "max"])
    );

    assert_eq!(preview["request_body"]["reasoning"]["effort"], "max");
    for (model, effort, expected) in [
        ("gpt-5.4", ReasoningEffort::Max, "xhigh"),
        ("gpt-5.5", ReasoningEffort::Off, "none"),
        ("gpt-6.1-sol", ReasoningEffort::Minimal, "low"),
        ("gpt-6.1-sol", ReasoningEffort::High, "high"),
        ("unknown", ReasoningEffort::Max, "high"),
    ] {
        let preview = thinking_preview(
            "https://api.openai.com/v1",
            model,
            ApiMode::Responses,
            None,
            Some(effort),
            &Default::default(),
        )
        .unwrap();
        assert_eq!(
            preview["request_body"]["reasoning"]["effort"], expected,
            "{model}"
        );
    }
}

#[test]
fn chatgpt_retry_keeps_registration_but_rotates_attempt() {
    use runtime::llm_providers::subscription::begin;
    let host = "urn:uuid:host";
    let redirect = "http://127.0.0.1:1455/auth/callback";
    let first = begin(host, redirect, None, None).unwrap();
    let retry = begin(host, redirect, Some("oaiapp_issued"), None).unwrap();
    for req in [&first, &retry] {
        assert!(req.url.contains("ext_agent_host_id=urn%3Auuid%3Ahost"));
    }
    assert!(retry.url.contains("client_id=oaiapp_issued"));
    assert!(!retry.url.contains("dynamic_agent_client"));
    assert_ne!(first.pending.state(), retry.pending.state());
    assert_ne!(first.pending.nonce(), retry.pending.nonce());
}
