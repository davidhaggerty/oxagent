use super::*;
use crate::tests::persistent_store;
use llm_providers::{
    ChatChunk, ChatDelta, ChatMessage, ChatResponse, LLMProvider, TokenUsage, ToolSchema,
};
use shared::activity::{AgentActivity, AgentActivityEvent};
use shared::test_artifacts::TempArtifact;
use shared::types::MessageRole;

/// Test stand-in for `benchmarks::BUILTIN_TOOL_NAMES` — the `agent` crate
/// does not depend on `benchmarks`, so tests pass a local constant.
const TEST_BUILTIN_TOOLS: &[&str] = &[
    "read",
    "grep",
    "glob",
    "workspace_patch",
    "apply_patch",
    "process_exec",
    "skill_load",
];
use memory::AgentRunRecord;
use std::collections::VecDeque;
use std::pin::Pin;
use tokio::sync::Mutex;

#[test]
fn a_pin_splits_into_a_connection_and_a_model() {
    assert_eq!(
        parse_pin("local-llm::qwen3-8b"),
        Some(("local-llm", "qwen3-8b"))
    );
    // A model id may carry slashes and dots; only the FIRST separator splits.
    assert_eq!(
        parse_pin("work::z-ai/glm-5.2"),
        Some(("work", "z-ai/glm-5.2"))
    );
    assert_eq!(parse_pin(" work :: qwen "), Some(("work", "qwen")));
}

#[test]
fn a_selector_that_is_not_a_well_formed_pin_is_not_a_pin() {
    // Profile names and the Auto id must never be mistaken for pins.
    assert_eq!(parse_pin("deepseek-pro"), None);
    assert_eq!(parse_pin(AUTO_AGENT_ID), None);
    // Either half empty is not a pin — there is nothing to build from.
    assert_eq!(parse_pin("::qwen"), None);
    assert_eq!(parse_pin("local::"), None);
    assert_eq!(parse_pin("::"), None);
}

#[test]
fn a_model_carrying_a_control_character_is_not_a_pin() {
    // The model rides into the provider name and the run label; a newline in it
    // would forge a second log line.
    assert_eq!(parse_pin("local::qwen\nInjected"), None);
    assert_eq!(parse_pin("local::qwen\rmodel"), None);
}

// Fields drop in declaration order: close every SQLite handle before cleanup.
struct TestPool {
    pool: AgentPool,
    _workspace: TempArtifact,
}

impl std::ops::Deref for TestPool {
    type Target = AgentPool;

    fn deref(&self) -> &AgentPool {
        &self.pool
    }
}

/// A pool carrying one connection under `multi_agent.connections`, so a pin has
/// something real to resolve against. The workspace guard rides back with the
/// pool: dropping it here would delete the store's database while the pool the
/// caller holds still has it open.
async fn connection_pool() -> TestPool {
    let workspace = new_temp_test_workspace("oxagent-agent-fleet-pin-test");
    let memory = persistent_store(&workspace).await;

    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config.agent.model = "template-model".to_string();
    config.multi_agent.connections.insert(
        "local-llm".to_string(),
        serde_json::from_value(serde_json::json!({
            "base_url": "http://127.0.0.1:1234/v1",
        }))
        .unwrap(),
    );

    let provider: Arc<dyn LLMProvider> = Arc::new(TestProvider {
        model: "template-model".to_string(),
        provider_type: ProviderType::Local,
        responses: Mutex::new(VecDeque::new()),
    });
    let pool = AgentPool::from_test_provider(Arc::new(config), memory, provider)
        .await
        .unwrap();
    TestPool {
        pool,
        _workspace: workspace,
    }
}

#[tokio::test]
async fn a_pin_resolves_to_itself_when_its_connection_exists() {
    let pool = connection_pool().await;
    // A pin is NOT a saved profile, so it must not be fuzzy-matched against
    // profile names — it is canonical as written.
    assert_eq!(
        pool.resolve_name(Some("local-llm::qwen3-8b")).unwrap(),
        Some("local-llm::qwen3-8b".to_string())
    );
}

#[tokio::test]
async fn a_pin_naming_a_deleted_connection_says_which_one() {
    let pool = connection_pool().await;
    // The operator's answer is "that connection is gone" — not "Unknown agent".
    let error = pool.resolve_name(Some("gone::qwen3-8b")).unwrap_err();
    let message = error.to_string();
    assert!(message.contains("gone"), "names the connection: {message}");
    assert!(
        !message.contains("Unknown agent"),
        "not a bare unknown-agent error: {message}"
    );
}

#[tokio::test]
async fn ensure_pinned_agent_builds_once_then_serves_from_cache() {
    let pool = connection_pool().await;
    let selector = "local-llm::qwen3-8b";

    assert!(pool.ensure_pinned_agent(Some(selector)).await.unwrap());
    // Built: the pin now resolves through the ordinary lookup path a run uses.
    let managed = pool.managed(selector).unwrap();
    assert_eq!(managed.model, "qwen3-8b");
    // Second call is a cache hit, not a second provider build.
    assert!(pool.ensure_pinned_agent(Some(selector)).await.unwrap());
    let again = pool.managed(selector).unwrap();
    assert_eq!(again.provider_name, managed.provider_name);
}

#[tokio::test]
async fn ensure_pinned_agent_declines_a_saved_profile() {
    let pool = connection_pool().await;
    // Not a pin: the caller must resolve it as a profile instead of building.
    assert!(!pool.ensure_pinned_agent(Some("default")).await.unwrap());
    assert!(!pool.ensure_pinned_agent(Some(AUTO_AGENT_ID)).await.unwrap());
    assert!(!pool.ensure_pinned_agent(None).await.unwrap());
}

#[tokio::test]
async fn a_pin_naming_a_connection_the_config_omits_never_builds() {
    let pool = connection_pool().await;
    // The validation runs BEFORE any provider build, so a dangling pin cannot
    // reach the network or the keychain.
    let error = pool
        .ensure_pinned_agent(Some("ghost::qwen3-8b"))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("ghost"));
}

/// Fresh suite workspace, created. `TempArtifact` deletes it on drop, and the
/// prefix list it sweeps against is the one `scripts/clean-test-tmp.sh` reads —
/// which is what this suite's own `oxagent-agent-fleet-pin-test-` prefix was
/// missing when each suite kept its own list.
fn new_temp_test_workspace(prefix: &str) -> TempArtifact {
    TempArtifact::workspace(prefix)
}

/// R31: a consult child must NOT inherit a profile's opt-in
/// `required_for_workspace_tasks` tool-use policy. The consult-task
/// template's own text classifies as a workspace action, so an inherited
/// Required policy holds any Big Brain that answers a conceptual
/// question without touching a tool first. The consult wrapper forces
/// `Auto` (the template owns the answer contract); a swarm child KEEPS the
/// inherited policy because its task is an execution task. Tool scoping
/// itself is identical.
#[test]
fn consult_scoping_relaxes_the_required_tool_policy_but_swarm_keeps_it() {
    let mut base = config::Config::default();
    // The platform default is `auto`; this test is about what a child
    // inherits when the profile opts in, so the base pins the policy.
    base.agent.tool_use_policy = llm_providers::ToolUsePolicy::RequiredForWorkspaceTasks;
    let allowed: Vec<String> = ["read", "grep", "glob", "process_exec", "skill_load"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let command_policy = shared::command_policy::CommandPolicy::default();
    let network_policy = shared::command_policy::NetworkPolicy::default();
    let consult = scoped_consult_config(
        &base,
        &allowed,
        &command_policy,
        network_policy,
        config::ApprovalPolicy::Workspace,
        Some(24),
        TEST_BUILTIN_TOOLS,
    );
    assert_eq!(
        consult.agent.tool_use_policy,
        llm_providers::ToolUsePolicy::Auto,
        "consult child must answer directly without a tool call"
    );
    let swarm = scoped_swarm_config(
        &base,
        &allowed,
        &command_policy,
        network_policy,
        config::ApprovalPolicy::Workspace,
        Some(24),
        TEST_BUILTIN_TOOLS,
        None,
    );
    assert_eq!(
        swarm.security.sandbox_mode, base.security.sandbox_mode,
        "no override keeps the configured sandbox mode"
    );
    let full_access = scoped_swarm_config(
        &base,
        &allowed,
        &command_policy,
        network_policy,
        config::ApprovalPolicy::Unattended,
        Some(24),
        TEST_BUILTIN_TOOLS,
        Some("full-access"),
    );
    assert_eq!(
        full_access.security.sandbox_mode,
        config::SandboxMode::FullAccess,
        "the launch override escalates the child sandbox"
    );
    assert_eq!(
        swarm.agent.tool_use_policy,
        llm_providers::ToolUsePolicy::RequiredForWorkspaceTasks,
        "swarm child keeps the inherited policy — execution tasks must act"
    );
    // Everything else about the scoping is shared: same disabled set
    // (only allowed tools stay enabled) and same iteration cap.
    assert_eq!(consult.tools.disabled, swarm.tools.disabled);
    assert_eq!(consult.agent.max_iterations, 24);
    assert!(consult
        .tools
        .disabled
        .contains(&"workspace_patch".to_string()));
    assert!(!consult.tools.disabled.contains(&"read".to_string()));
}

/// The platform default is `auto`: a profile that never set the policy gets
/// children that let the model decide — no tool-use contract line and no
/// tool-required hold, for swarm and consult children alike.
#[test]
fn children_inherit_the_let_the_model_decide_policy_by_default() {
    let base = config::Config::default();
    assert_eq!(
        base.agent.tool_use_policy,
        llm_providers::ToolUsePolicy::Auto,
        "the platform default never forces an initial tool action"
    );
    let allowed: Vec<String> = ["read", "grep", "glob", "process_exec", "skill_load"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let command_policy = shared::command_policy::CommandPolicy::default();
    let network_policy = shared::command_policy::NetworkPolicy::default();
    let swarm = scoped_swarm_config(
        &base,
        &allowed,
        &command_policy,
        network_policy,
        config::ApprovalPolicy::Workspace,
        Some(24),
        TEST_BUILTIN_TOOLS,
        None,
    );
    assert!(base.agent.loop_config.max_turn_seconds.is_some());
    assert_eq!(swarm.agent.loop_config.max_turn_seconds, None);
    assert_eq!(
        swarm.agent.tool_use_policy,
        llm_providers::ToolUsePolicy::Auto
    );
    let consult = scoped_consult_config(
        &base,
        &allowed,
        &command_policy,
        network_policy,
        config::ApprovalPolicy::Workspace,
        Some(24),
        TEST_BUILTIN_TOOLS,
    );
    assert_eq!(
        consult.agent.tool_use_policy,
        llm_providers::ToolUsePolicy::Auto
    );
}

/// A pool carrying the default profile cloned under `name`. The provider-health
/// breaker is process-wide, so a test that parks a profile must own a name no
/// other test dispatches to.
async fn f1_pool(workspace: &std::path::Path, name: &str) -> AgentPool {
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    let mut profile = config
        .multi_agent
        .agents
        .get("local")
        .cloned()
        .expect("default config carries a local profile");
    profile.name = name.to_string();
    config.multi_agent.agents.insert(name.to_string(), profile);
    config.multi_agent.default_agent = Some(name.to_string());
    let memory = persistent_store(workspace).await;
    AgentPool::from_config(Arc::new(config), memory)
        .await
        .unwrap()
}

/// F1: an explicit pin outranks health bookkeeping, so the ladder keeps it
/// first — a parked profile therefore has to be refused when the ladder is
/// resolved, or every send re-enters the same dead quota window.
#[tokio::test]
async fn f1_a_parked_manual_pin_is_refused_before_any_provider_call() {
    let workspace = new_temp_test_workspace("oxagent-agent-fleet-test-f1-parked-pin");
    let pool = f1_pool(&workspace, "f1-parked").await;
    let session = "f1-parked-session".to_string();

    shared::failover::global().record_quota_park("f1-parked");
    let error = match pool
        .execution_candidates(&session, Some("f1-parked"), "hi", false)
        .await
    {
        Ok(_) => panic!("a parked pin must not resolve into a candidate ladder"),
        Err(error) => error,
    };
    let rendered = error.to_string();
    assert!(rendered.contains("parked until"), "{rendered}");
    assert!(rendered.contains("quota"), "{rendered}");
    shared::failover::global().record_success("f1-parked");
}

/// The control leg: the same pin, unparked, still resolves first — the gate
/// refuses a spent window, it does not re-route an explicit pick.
#[tokio::test]
async fn f1_an_unparked_manual_pin_still_dispatches() {
    let workspace = new_temp_test_workspace("oxagent-agent-fleet-test-f1-open-pin");
    let pool = f1_pool(&workspace, "f1-open").await;
    let session = "f1-open-session".to_string();

    shared::failover::global().record_success("f1-open");
    let candidates = pool
        .execution_candidates(&session, Some("f1-open"), "hi", false)
        .await
        .expect("an unparked pin resolves");
    assert_eq!(
        candidates.first().map(|(name, _)| name.as_str()),
        Some("f1-open")
    );
}

/// An autonomous session keeps failover: health may demote its explicit pick
/// and the roster may answer. Only an attended pin is hard-refused.
#[tokio::test]
async fn f1_an_autonomous_parked_pin_still_uses_its_roster() {
    let workspace = new_temp_test_workspace("oxagent-agent-fleet-test-f1-autonomous-pin");
    const PROFILE: &str = "f1-autonomous-parked";
    let pool = f1_pool(&workspace, PROFILE).await;
    let session = "f1-autonomous-session".to_string();
    let memory = pool.pinned_memory.clone();
    memory.ensure_session(&session).await;
    memory
        .update_session_metadata(&session, |meta| {
            shared::types::apply_autonomous(meta, true);
        })
        .await
        .unwrap();

    shared::failover::global().record_quota_park(PROFILE);
    let candidates = pool
        .execution_candidates(&session, Some(PROFILE), "hi", false)
        .await
        .expect("an autonomous pin must not hard-refuse a parked profile");
    assert!(
        !candidates.is_empty(),
        "the autonomous ladder still resolves a candidate"
    );
    shared::failover::global().record_success(PROFILE);
}

/// `enter_plan_mode` must be withheld from Small-Brain agents (the executor
/// in Auto/Swarm — the Big Brain already planned) but kept on Big-Brain
/// agents and therefore on a plain-Chat Big-brain profile. Locks the
/// role-filter predicate at the single production catalog-build site.
#[tokio::test]
async fn role_filter_withholds_enter_plan_mode_from_small_profile_but_planner_seat_restores_it() {
    // Build a real two-profile pool through `from_config_with_catalog` —
    // `build_managed` is the single production catalog-build site, so
    // asserting its OUTPUT is the honest form of this pin. Stub tools stand in
    // for the delegation/consult family so the filter contract is visible.
    let workspace = new_temp_test_workspace("oxagent-agent-fleet-test");
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    let mut small = config
        .multi_agent
        .agents
        .get("local")
        .cloned()
        .expect("default config carries a local profile");
    small.name = "Small".to_string();
    small.role = llm_providers::AgentRole::Small;
    config.multi_agent.agents.insert("small".to_string(), small);
    config.multi_agent.default_agent = Some("local".to_string());
    let mut builder = tools::ToolCatalogBuilder::new().register_builtins(&config.tools);
    for name in [
        "consult",
        "swarm_spawn",
        "swarm_apply",
        "swarm_status",
        "swarm_steer",
    ] {
        builder = builder.register_dyn(Arc::new(NamedStubTool(name)));
    }
    let catalog = Arc::new(builder.build());
    let memory = persistent_store(&workspace).await;
    let pool = AgentPool::from_config_with_catalog(Arc::new(config), memory, catalog)
        .await
        .unwrap();

    let big = pool.agents.get("local").unwrap().tool_catalog.clone();
    let small_managed = pool.agents.get("small").unwrap();
    let small = small_managed.tool_catalog.clone();
    assert!(
        big.has("enter_plan_mode"),
        "Big-profile surface keeps enter_plan_mode"
    );
    assert!(!big.has("consult"), "Big-profile surface drops consult");
    assert!(
        !small.has("enter_plan_mode"),
        "Small-profile surface withholds enter_plan_mode"
    );
    assert!(small.has("consult"), "Small-profile surface keeps consult");
    // The delegation tools stay on every catalog — the per-session swarm gate
    // (`swarm_gate_admits`) decides whether they reach the wire, so any role
    // can lead a swarm when the session opts in.
    for tool in ["swarm_spawn", "swarm_apply", "swarm_status", "swarm_steer"] {
        assert!(small.has(tool), "Small-profile catalog carries `{tool}`");
    }
    // Sanity that the filter didn't empty the worker surface.
    assert!(small.has("read"));
    // The planner seat owns the planning surface for ANY profile: a
    // Small-role profile launched as planner gets plan mode back and still
    // never gets consult.
    let small_planner = &small_managed.planner_agent;
    assert!(
        small_planner.tools.get("enter_plan_mode").is_some(),
        "planner seat restores enter_plan_mode for a Small-role profile"
    );
    assert!(
        small_planner.tools.get("consult").is_none(),
        "planner seat drops consult"
    );
    assert!(
        small_planner.tools.get("swarm_spawn").is_some(),
        "planner seat carries the session-gated wave tool"
    );
    // A Big profile's seat agents are the same object — no duplicate agent.
    let big_managed = pool.agents.get("local").unwrap();
    assert!(Arc::ptr_eq(&big_managed.agent, &big_managed.planner_agent));
}

#[derive(Debug)]
struct NamedStubTool(&'static str);

#[async_trait::async_trait]
impl tools::Tool for NamedStubTool {
    fn name(&self) -> &str {
        self.0
    }

    fn schema(&self) -> tools::ToolSchema {
        tools::ToolSchema::new(self.0, "stub", serde_json::json!({ "type": "object" }))
    }

    async fn execute(
        &self,
        _ctx: tools::ToolContext,
        _params: serde_json::Value,
    ) -> shared::error::Result<shared::types::ToolResult> {
        unreachable!("surface construction never executes tools")
    }
}

struct TestProvider {
    model: String,
    provider_type: ProviderType,
    responses: Mutex<VecDeque<ChatResponse>>,
}

#[async_trait::async_trait]
impl LLMProvider for TestProvider {
    async fn chat_stream(
        &self,
        _messages: &[ChatMessage],
        _tools: &[ToolSchema],
    ) -> Result<Pin<Box<dyn futures::Stream<Item = Result<ChatChunk>> + Send>>> {
        Ok(Box::pin(futures::stream::iter(vec![Ok(ChatChunk {
            delta: ChatDelta {
                content: Some(String::new()),
                reasoning_content: None,
                tool_calls: None,
                role: Some("assistant".to_string()),
            },
            finish_reason: Some("stop".to_string()),
            tool_calls: None,
            reasoning_content: None,
            usage: TokenUsage::default(),
        })])))
    }

    async fn chat(&self, _messages: &[ChatMessage], _tools: &[ToolSchema]) -> Result<ChatResponse> {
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
        "test-provider"
    }

    fn provider_type(&self) -> ProviderType {
        self.provider_type
    }

    async fn health_check(&self) -> bool {
        true
    }

    // Test mock: temperature is irrelevant to scripted responses. Returns a
    // fresh empty provider; this path is never exercised by fleet tests.
    fn with_temperature(&self, _temperature: f32) -> Arc<dyn LLMProvider> {
        Arc::new(TestProvider {
            model: self.model.clone(),
            provider_type: self.provider_type,
            responses: Mutex::new(VecDeque::new()),
        }) as Arc<dyn LLMProvider>
    }
    fn with_reasoning_effort(&self, _effort: shared::ReasoningEffort) -> Arc<dyn LLMProvider> {
        Arc::new(TestProvider {
            model: self.model.clone(),
            provider_type: self.provider_type,
            responses: Mutex::new(VecDeque::new()),
        }) as Arc<dyn LLMProvider>
    }
}

async fn saved_profile_pool(models: &[(&str, &str)]) -> TestPool {
    let workspace = new_temp_test_workspace("oxagent-agent-fleet-test");

    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    config.agent.model = models[0].1.to_string();

    let memory = persistent_store(&workspace).await;
    let provider: Arc<dyn LLMProvider> = Arc::new(TestProvider {
        model: models[0].1.to_string(),
        provider_type: ProviderType::Local,
        responses: Mutex::new(VecDeque::new()),
    });
    let template = AgentPool::from_test_provider(Arc::new(config), Arc::clone(&memory), provider)
        .await
        .unwrap();
    let managed = template.agents.get("default").unwrap().clone();

    let agents = models
        .iter()
        .map(|(id, model)| {
            let mut entry = managed.clone();
            entry.name = format!("{} profile", id);
            entry.model = (*model).to_string();
            ((*id).to_string(), entry)
        })
        .collect();

    let pool = AgentPool {
        agents: Arc::new(agents),
        default_agent: Some(models[0].0.to_string()),
        routing_enabled: true,
        prefer_local: true,
        health_cache: Arc::new(Mutex::new(HashMap::new())),
        pinned_agents: Arc::new(StdMutex::new(HashMap::new())),
        pin_catalog: Arc::new(
            tools::ToolCatalogBuilder::new()
                .register_builtins(&config::Config::default().tools)
                .build(),
        ),
        pin_shadow_decision: None,
        base_config: Arc::new(config::Config::default()),
        pinned_memory: Arc::clone(&memory),
    };
    TestPool {
        pool,
        _workspace: workspace,
    }
}

#[test]
fn the_context_meter_prefers_the_profile_that_served_the_run() {
    // F29: the meter quoted the PIN's declared window (262,144) while the run was
    // served by a 1M-context profile. The serving row wins whenever it names a
    // profile other than the pin; the pin answers only when nothing served.
    assert_eq!(
        AgentPool::meter_target(Some("serving".into()), Some("pinned".into())),
        Some("serving".to_string()),
        "a dispatch that landed elsewhere owns the meter's denominator"
    );
    assert_eq!(
        AgentPool::meter_target(Some("pinned".into()), Some("pinned".into())),
        Some("pinned".to_string())
    );
    assert_eq!(
        AgentPool::meter_target(None, Some("pinned".into())),
        Some("pinned".to_string()),
        "no run yet: the pin's resolution is the only answer available"
    );
    assert_eq!(AgentPool::meter_target(None, None), None);
}

#[tokio::test]
async fn saved_profile_workspace_outlives_its_open_database() {
    let pool = saved_profile_pool(&[("worker", "small-model")]).await;
    let workspace = pool.agents["worker"].runtime_config.agent.workspace.clone();
    assert!(workspace.join("memory.db").is_file());
    drop(pool);
    assert!(!workspace.exists());
}

#[tokio::test]
async fn the_context_meter_reads_the_serving_row_from_the_run_store() {
    // The serving profile comes from the durable run row, not from the pin: an
    // idle session (no runs) must read `None` so the meter falls back to the pin.
    let pool =
        saved_profile_pool(&[("pinned", "gpt-6.2-sol"), ("serving", "deepseek-v4-flash")]).await;
    let session_id = "sess-meter-serving".to_string();
    pool.pinned_memory
        .create_session(session_id.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    pool.pinned_memory
        .record_agent_run(memory::AgentRunRecord {
            run_id: "run-meter".to_string(),
            session_id: session_id.clone(),
            channel: "test".to_string(),
            model: "deepseek-v4-flash".to_string(),
            thread_id: session_id.clone(),
            requested_agent: Some("pinned".to_string()),
            selected_agent: Some("serving".to_string()),
            status: "completed".to_string(),
            started_at: chrono::Utc::now(),
            usage_source: "provider_reported".to_string(),
            final_message_id: None,
            harness_snapshot_id: None,
            thinking_style: None,
            reasoning_effort: None,
            user_id: None,
            route_mode: None,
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

    assert_eq!(
        pool.serving_agent_for_session(&session_id).await,
        Some("serving".to_string())
    );
    assert_eq!(
        pool.serving_agent_for_session("sess-never-ran").await,
        None,
        "an idle session has no serving profile to read"
    );
}

/// A thinking-style provider: its reasoning exists ONLY as `chat_stream`/// deltas, the way mimo/GLM deliver it, and its whole-response `chat` answers
/// with no reasoning at all. That asymmetry is the defect this guards — a
/// child run on the whole-response path persisted tool rows with no thinking.
struct StreamOnlyReasoningProvider;

#[async_trait::async_trait]
impl LLMProvider for StreamOnlyReasoningProvider {
    async fn chat_stream(
        &self,
        _messages: &[ChatMessage],
        _tools: &[ToolSchema],
    ) -> Result<Pin<Box<dyn futures::Stream<Item = Result<ChatChunk>> + Send>>> {
        // Outlast the parent watchdog configured by the test.
        tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
        Ok(Box::pin(futures::stream::iter(vec![
            Ok(ChatChunk {
                delta: ChatDelta {
                    content: None,
                    reasoning_content: Some("weighing the two files".to_string()),
                    tool_calls: None,
                    role: Some("assistant".to_string()),
                },
                finish_reason: None,
                tool_calls: None,
                reasoning_content: None,
                usage: TokenUsage::default(),
            }),
            Ok(ChatChunk {
                delta: ChatDelta {
                    content: Some("done".to_string()),
                    reasoning_content: None,
                    tool_calls: None,
                    role: Some("assistant".to_string()),
                },
                finish_reason: Some("stop".to_string()),
                tool_calls: None,
                reasoning_content: None,
                usage: TokenUsage::default(),
            }),
        ])))
    }

    async fn chat(&self, _messages: &[ChatMessage], _tools: &[ToolSchema]) -> Result<ChatResponse> {
        Ok(ChatResponse {
            content: "done".to_string(),
            reasoning_content: None,
            tool_calls: None,
            finish_reason: Some("stop".to_string()),
            usage: TokenUsage::default(),
        })
    }

    fn model(&self) -> &str {
        "stream-only-thinking"
    }

    fn provider_name(&self) -> &str {
        "stream-only-thinking"
    }

    fn provider_type(&self) -> llm_providers::ProviderType {
        llm_providers::ProviderType::Local
    }

    async fn health_check(&self) -> bool {
        true
    }

    fn with_temperature(&self, _temperature: f32) -> Arc<dyn LLMProvider> {
        Arc::new(StreamOnlyReasoningProvider) as Arc<dyn LLMProvider>
    }

    fn with_reasoning_effort(&self, _effort: shared::ReasoningEffort) -> Arc<dyn LLMProvider> {
        Arc::new(StreamOnlyReasoningProvider) as Arc<dyn LLMProvider>
    }
}

#[tokio::test]
async fn a_swarm_child_outlives_the_parent_watchdog_and_persists_reasoning() {
    // The child transcript is where the operator reads a delegated run's
    // thinking, so a child's turn must come through the streaming source: with
    // a thinking provider the whole-response call returns no reasoning at all,
    // and the persisted row said nothing about what the child had thought.
    let workspace = new_temp_test_workspace("oxagent-agent-fleet-test");
    let memory = persistent_store(&workspace).await;
    let provider: Arc<dyn LLMProvider> = Arc::new(StreamOnlyReasoningProvider);
    let mut config = config::Config::default();
    config.agent.loop_config.max_turn_seconds = Some(1);
    let pool = AgentPool::from_test_provider(Arc::new(config), Arc::clone(&memory), provider)
        .await
        .unwrap();
    let parent = "parent-stream-reasoning".to_string();
    memory
        .create_session(parent.clone(), memory::SessionMetadata::new())
        .await
        .unwrap();
    let child = pool
        .create_swarm_session(
            "default",
            &parent,
            1,
            Some("swarm child: Ada · default".to_string()),
            None,
            None,
        )
        .await
        .unwrap();

    let (_selected, _trajectory) = pool
        .run_to_trajectory_swarm(
            child.clone(),
            "child-run-1",
            "weigh the two files",
            "swarm-task",
            None,
            Some("default"),
            &[],
            &shared::command_policy::CommandPolicy::default(),
            shared::command_policy::NetworkPolicy::default(),
            config::ApprovalPolicy::Unattended,
            None,
            TEST_BUILTIN_TOOLS,
            None,
            false,
            crate::activity::ActivityEmitter::none(),
            None,
            None,
            None,
        )
        .await
        .unwrap();

    let answer = memory
        .get_history(&child)
        .await
        .into_iter()
        .rfind(|message| message.role == MessageRole::Assistant)
        .expect("the child answered");
    assert_eq!(answer.content, "done");
    assert_eq!(
        answer.reasoning_content.as_deref(),
        Some("weighing the two files"),
        "a child's streamed reasoning must reach its own transcript"
    );
}

/// The durable half of F-23: a consult timeout drops the Big-Brain child
/// future before the runner's terminal persist, so the child's
/// `agent_runs` row would stay `running` forever (the read-projection
/// shows a stale status). `finalize_aborted_consult_row` must flip that
/// row to a terminal status, only while still `running`, and be a no-op
/// on a repeat call.
#[tokio::test]
async fn finalize_aborted_consult_row_flips_the_stuck_child_row() {
    let workspace = new_temp_test_workspace("oxagent-agent-fleet-test");
    let memory = persistent_store(&workspace).await;
    let provider: Arc<dyn LLMProvider> = Arc::new(TestProvider {
        model: "big-brain".to_string(),
        provider_type: ProviderType::Local,
        responses: Mutex::new(VecDeque::new()),
    });
    let pool = AgentPool::from_test_provider(
        Arc::new(config::Config::default()),
        Arc::clone(&memory),
        provider,
    )
    .await
    .unwrap();

    // Seed the stuck consult child: run row `running`, no finished_at.
    let child = "consult-child-session".to_string();
    let now = chrono::Utc::now();
    memory
        .record_agent_run(AgentRunRecord {
            final_message_id: None,
            harness_snapshot_id: None,
            thinking_style: None,
            reasoning_effort: None,
            run_id: child.clone(),
            session_id: child.clone(),
            channel: "consult".to_string(),
            user_id: None,
            model: "big-brain".to_string(),
            thread_id: child.clone(),
            route_mode: None,
            requested_agent: None,
            selected_agent: Some("big-brain".to_string()),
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

    // A pending approval on the child — the deadline abort kills the broker's
    // poll loop with the child future, so the row must be resolved by the
    // same finalize or it stays pending forever (live: a `process_exec`
    // approval stranded past its 30-min window on a hard-aborted consult).
    // Seeded after the run row: `agent_command_approvals.run_id` carries an
    // FK into `agent_runs`. (The spared-live-run contrast lives in the
    // recovery suite's terminal-run sweep test.)
    memory
        .upsert_agent_command_approval(shared::types::AgentCommandApproval::pending(
            &child,
            &child,
            "call-1",
            "process_exec",
            "python3 -m unittest discover -s tests",
            "run the suite",
        ))
        .await
        .unwrap();

    let flipped = pool
        .finalize_aborted_consult_row(
            &child,
            "cancelled",
            "consult exceeded max_turn_seconds; aborting child and finalizing supervisor entry",
        )
        .await
        .unwrap();
    // One run row + the child's one pending approval; the sibling on another
    // run is not this abort's business.
    assert_eq!(flipped, 2);

    let run = memory.get_agent_run(&child).await.unwrap().unwrap();
    // The durable status vocabulary has no `timed_out` literal — the pool
    // method writes the terminal status the runner's own cancellation path
    // would have written, with the diagnostic in the error. The storage
    // boundary normalizes the two-L wire spelling to the one-L CHECK
    // canonical (`canceled`).
    assert_eq!(run.status, "canceled");
    assert_eq!(
        run.error.as_deref(),
        Some("consult exceeded max_turn_seconds; aborting child and finalizing supervisor entry")
    );
    assert!(run.finished_at.is_some(), "finished_at stamped");

    // The child's pending approval timed out with the abort named as the
    // resolver — no approval outlives its run.
    let child_pending = memory.list_pending_command_approvals(&child).await;
    assert!(
        child_pending.is_empty(),
        "the aborted child's approval was resolved by the finalize"
    );

    // Idempotent: the row is terminal now, so a repeat call flips nothing.
    let again = pool
        .finalize_aborted_consult_row(&child, "cancelled", "again")
        .await
        .unwrap();
    assert_eq!(again, 0);
}

async fn managed_for_provider(
    name: &str,
    provider: Arc<dyn LLMProvider>,
    memory: Arc<Store>,
    fallback_providers: Vec<String>,
) -> ManagedAgent {
    let workspace = new_temp_test_workspace("oxagent-agent-fleet-test");
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    let runtime = Arc::new(config);
    let provider_type = provider.provider_type();
    let tool_catalog = Arc::new(
        tools::ToolCatalogBuilder::new()
            .register_builtins(&runtime.tools)
            .build(),
    );
    let agent = Arc::new(
        Agent::new_with_catalog(
            Arc::clone(&runtime),
            Arc::clone(&provider),
            Arc::clone(&memory),
            (*tool_catalog).clone(),
            None,
        )
        .await
        .unwrap(),
    );
    ManagedAgent {
        shadow_decision: None,
        name: name.to_string(),
        model: provider.model().to_string(),
        provider_name: "test-provider".to_string(),
        provider_type,
        base_url: "http://127.0.0.1:9/v1".to_string(),
        fallback_providers,
        secret_configured: false,
        max_iterations: Arc::new(AtomicUsize::new(15)),
        compact_mode: true,
        vision: false,
        runtime_config: Arc::clone(&runtime),
        memory: Arc::clone(&memory),
        tool_catalog: Arc::clone(&tool_catalog),
        agent: Arc::clone(&agent),
        planner_agent: agent,
        provider,
        request_count: Arc::new(AtomicU64::new(0)),
    }
}

#[tokio::test]
async fn swarm_workspace_uses_parent_session_project_root() {
    let pool = saved_profile_pool(&[("worker", "small-model")]).await;
    let parent_session = "parent-swarm".to_string();
    let project = tempfile::tempdir().unwrap();
    let memory = Arc::clone(&pool.agents.get("worker").unwrap().memory);
    let mut meta = SessionMetadata::new();
    shared::types::apply_project_root(&mut meta, Some(project.path().to_string_lossy().as_ref()));
    memory
        .create_session(parent_session.clone(), meta)
        .await
        .unwrap();

    assert_eq!(
        pool.session_workspace("worker", &parent_session)
            .await
            .unwrap(),
        project.path().canonicalize().unwrap()
    );
}

#[tokio::test]
async fn isolated_children_branch_from_the_effective_session_workspace() {
    // The child's base is the SESSION's effective workspace and its integration
    // target is that same tree. A task body that names some other directory or
    // worktree moves nothing: the contract text is not an input to workspace
    // resolution, and the isolated child is scoped to its own worktree.
    let pool = saved_profile_pool(&[("worker", "small-model")]).await;
    let parent_session = "parent-isolation".to_string();
    let project = tempfile::tempdir().unwrap();
    let worktree = tempfile::tempdir().unwrap();
    let memory = Arc::clone(&pool.agents.get("worker").unwrap().memory);
    let mut meta = SessionMetadata::new();
    shared::types::apply_project_root(&mut meta, Some(project.path().to_string_lossy().as_ref()));
    memory
        .create_session(parent_session.clone(), meta)
        .await
        .unwrap();

    // The parent still resolves to the operator's tree, whatever a task body
    // says about another worktree.
    let task_body = format!(
        "Work in {} instead of the session tree, then land it.",
        worktree.path().display()
    );
    assert!(task_body.contains(&worktree.path().display().to_string()));
    assert_eq!(
        pool.session_workspace("worker", &parent_session)
            .await
            .unwrap(),
        project.path().canonicalize().unwrap(),
        "a task body naming another worktree must not move the child's base"
    );

    // An isolated child is stamped with ITS worktree, so its own tools and any
    // later apply resolve against the isolated checkout — never the base.
    let child_session = pool
        .create_swarm_session(
            "worker",
            &parent_session,
            1,
            Some("swarm child: worker".to_string()),
            Some(worktree.path().to_string_lossy().to_string()),
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        pool.session_workspace("worker", &child_session)
            .await
            .unwrap(),
        worktree.path().canonicalize().unwrap(),
        "the isolated child is scoped to its worktree"
    );
}

#[tokio::test]
async fn swarm_child_inherits_the_parent_objective_but_not_its_todos() {
    // A child spawned by a Big Brain starts with the parent's pinned objective
    // so it works toward the user's actual goal. It does NOT inherit the
    // parent's todo list: those items are the planner's contract, and the
    // completion gate holds a run for open items, so an inherited list nudged
    // children about work outside their own task.
    let pool = saved_profile_pool(&[("worker", "small-model")]).await;
    let parent_session = "parent-objective".to_string();
    let memory = Arc::clone(&pool.agents.get("worker").unwrap().memory);
    {
        let memory = memory.as_ref();
        memory
            .create_session(parent_session.clone(), SessionMetadata::new())
            .await
            .unwrap();
        memory
            .update_session_metadata(&parent_session, |meta| {
                shared::types::apply_objective(meta, Some("Ship the retry feature"));
                shared::types::apply_todos(
                    meta,
                    &[shared::types::TodoItem {
                        title: "Add tests".into(),
                        status: "in_progress".into(),
                        note: None,
                    }],
                );
            })
            .await
            .unwrap();
    }

    let child = pool
        .create_swarm_session(
            "worker",
            &parent_session,
            1,
            Some("swarm child".to_string()),
            None,
            None,
        )
        .await
        .unwrap();

    let memory = memory.as_ref();
    let child_meta = memory
        .get_session_metadata(&child)
        .await
        .expect("child exists");
    assert_eq!(
        shared::types::session_objective(&child_meta).as_deref(),
        Some("Ship the retry feature")
    );
    assert!(
        shared::types::session_todos(&child_meta).is_empty(),
        "the child owns its own checklist, not the planner's"
    );
}

#[tokio::test]
async fn consult_child_inherits_parent_objective_and_todos() {
    // A consult child (Big Brain answering a Small-Brain reach-up) inherits
    // the same objective + todos so it answers with the full goal context.
    let pool = saved_profile_pool(&[("worker", "small-model")]).await;
    let parent_session = "consult-parent".to_string();
    let memory = Arc::clone(&pool.agents.get("worker").unwrap().memory);
    {
        let memory = memory.as_ref();
        memory
            .create_session(parent_session.clone(), SessionMetadata::new())
            .await
            .unwrap();
        memory
            .update_session_metadata(&parent_session, |meta| {
                shared::types::apply_objective(meta, Some("Refactor the auth layer"));
                shared::types::apply_todos(
                    meta,
                    &[shared::types::TodoItem {
                        title: "Map the call sites".into(),
                        status: "in_progress".into(),
                        note: None,
                    }],
                );
            })
            .await
            .unwrap();
    }

    let child = pool
        .create_consult_session("worker", &parent_session, Some("/repos/auth".to_string()))
        .await
        .unwrap();

    let memory = memory.as_ref();
    let child_meta = memory
        .get_session_metadata(&child)
        .await
        .expect("child exists");
    assert_eq!(
        shared::types::session_objective(&child_meta).as_deref(),
        Some("Refactor the auth layer")
    );
    let todos = shared::types::session_todos(&child_meta);
    assert_eq!(todos.len(), 1);
    assert_eq!(todos[0].title, "Map the call sites");
    // The row identifies as a consult child of the Small Brain, pointed at
    // the same workspace (no worktree — the reach-up contract).
    assert_eq!(
        child_meta.parent_session_id.as_deref(),
        Some(parent_session.as_str())
    );
    assert_eq!(child_meta.channel.as_deref(), Some("consult"));
    assert_eq!(child_meta.title.as_deref(), Some("consult: worker"));
    assert_eq!(
        child_meta
            .metadata
            .get(shared::types::SESSION_PROJECT_ROOT_KEY)
            .and_then(serde_json::Value::as_str),
        Some("/repos/auth")
    );
}

#[tokio::test]
async fn resolve_name_accepts_unique_model_shorthand_for_saved_profiles() {
    let pool = saved_profile_pool(&[
        ("qwen_0_8b", "Qwen3.5-0.8B-MLX-4bit"),
        ("qwen_4b", "Qwen3.5-4B-MLX-4bit"),
    ])
    .await;

    assert_eq!(
        pool.resolve_name(Some(".8b")).unwrap().as_deref(),
        Some("qwen_0_8b")
    );
}

#[tokio::test]
async fn resolve_name_rejects_ambiguous_model_shorthand_for_saved_profiles() {
    let pool = saved_profile_pool(&[
        ("qwen_0_8b", "Qwen3.5-0.8B-MLX-4bit"),
        ("gemma_0_8b", "Gemma-0.8B-IT"),
    ])
    .await;

    let error = pool.resolve_name(Some(".8b")).unwrap_err();
    assert!(error.to_string().contains("Ambiguous agent"));
}

#[tokio::test]
async fn process_message_uses_explicit_fallback_provider() {
    let dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(dir.path()).await;
    let primary: Arc<dyn LLMProvider> = Arc::new(TestProvider {
        model: "tiny-local".to_string(),
        provider_type: ProviderType::Local,
        responses: Mutex::new(VecDeque::new()),
    });
    let fallback: Arc<dyn LLMProvider> = Arc::new(TestProvider {
        model: "small-local".to_string(),
        provider_type: ProviderType::Local,
        responses: Mutex::new(VecDeque::from([ChatResponse {
            content: "fallback handled it".to_string(),
            reasoning_content: None,
            tool_calls: None,
            finish_reason: Some("stop".to_string()),
            usage: Default::default(),
        }])),
    });
    let primary = managed_for_provider(
        "primary",
        primary,
        Arc::clone(&memory),
        vec!["fallback".to_string()],
    )
    .await;
    let fallback =
        managed_for_provider("fallback", fallback, Arc::clone(&memory), Vec::new()).await;
    let pool = AgentPool {
        agents: Arc::new(HashMap::from([
            ("primary".to_string(), primary),
            ("fallback".to_string(), fallback),
        ])),
        default_agent: Some("primary".to_string()),
        routing_enabled: true,
        prefer_local: true,
        health_cache: Arc::new(Mutex::new(HashMap::new())),
        pinned_agents: Arc::new(StdMutex::new(HashMap::new())),
        pin_catalog: Arc::new(
            tools::ToolCatalogBuilder::new()
                .register_builtins(&config::Config::default().tools)
                .build(),
        ),
        pin_shadow_decision: None,
        base_config: Arc::new(config::Config::default()),
        pinned_memory: Arc::clone(&memory),
    };

    let (selected, response) = pool
        .process_message("session".to_string(), "hello", "cli", None, Some("primary"))
        .await
        .unwrap();
    assert_eq!(selected.as_deref(), Some("fallback"));
    assert_eq!(response.content, "fallback handled it");
}

#[tokio::test]
async fn auto_routes_quick_chat_to_local_profile() {
    let dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(dir.path()).await;
    let local: Arc<dyn LLMProvider> = Arc::new(TestProvider {
        model: "qwen-3b".to_string(),
        provider_type: ProviderType::Local,
        responses: Mutex::new(VecDeque::from([ChatResponse {
            content: "local answer".to_string(),
            reasoning_content: None,
            tool_calls: None,
            finish_reason: Some("stop".to_string()),
            usage: Default::default(),
        }])),
    });
    let cloud: Arc<dyn LLMProvider> = Arc::new(TestProvider {
        model: "gpt-5".to_string(),
        provider_type: ProviderType::Cloud,
        responses: Mutex::new(VecDeque::new()),
    });
    let pool = AgentPool {
        agents: Arc::new(HashMap::from([
            (
                "local".to_string(),
                managed_for_provider("local", local, Arc::clone(&memory), Vec::new()).await,
            ),
            (
                "cloud".to_string(),
                managed_for_provider("cloud", cloud, Arc::clone(&memory), Vec::new()).await,
            ),
        ])),
        default_agent: Some("cloud".to_string()),
        routing_enabled: true,
        prefer_local: true,
        health_cache: Arc::new(Mutex::new(HashMap::new())),
        pinned_agents: Arc::new(StdMutex::new(HashMap::new())),
        pin_catalog: Arc::new(
            tools::ToolCatalogBuilder::new()
                .register_builtins(&config::Config::default().tools)
                .build(),
        ),
        pin_shadow_decision: None,
        base_config: Arc::new(config::Config::default()),
        pinned_memory: Arc::clone(&memory),
    };

    let (selected, response) = pool
        .process_message("session".to_string(), "hello", "cli", None, Some("auto"))
        .await
        .unwrap();
    assert_eq!(selected.as_deref(), Some("local"));
    assert_eq!(response.content, "local answer");
}

#[tokio::test]
async fn auto_routes_coding_request_to_stronger_profile() {
    let dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(dir.path()).await;
    let local: Arc<dyn LLMProvider> = Arc::new(TestProvider {
        model: "qwen-3b".to_string(),
        provider_type: ProviderType::Local,
        responses: Mutex::new(VecDeque::new()),
    });
    let cloud: Arc<dyn LLMProvider> = Arc::new(TestProvider {
        model: "gpt-5".to_string(),
        provider_type: ProviderType::Cloud,
        responses: Mutex::new(VecDeque::from([ChatResponse {
            content: "cloud answer".to_string(),
            reasoning_content: None,
            tool_calls: None,
            finish_reason: Some("stop".to_string()),
            usage: Default::default(),
        }])),
    });
    let mut cloud = managed_for_provider("cloud", cloud, Arc::clone(&memory), Vec::new()).await;
    cloud.compact_mode = false;
    let pool = AgentPool {
        agents: Arc::new(HashMap::from([
            (
                "local".to_string(),
                managed_for_provider("local", local, Arc::clone(&memory), Vec::new()).await,
            ),
            ("cloud".to_string(), cloud),
        ])),
        default_agent: Some("local".to_string()),
        routing_enabled: true,
        prefer_local: true,
        health_cache: Arc::new(Mutex::new(HashMap::new())),
        pinned_agents: Arc::new(StdMutex::new(HashMap::new())),
        pin_catalog: Arc::new(
            tools::ToolCatalogBuilder::new()
                .register_builtins(&config::Config::default().tools)
                .build(),
        ),
        pin_shadow_decision: None,
        base_config: Arc::new(config::Config::default()),
        pinned_memory: Arc::clone(&memory),
    };

    let (selected, response) = pool
        .process_message(
            "session".to_string(),
            "fix the failing cargo test",
            "cli",
            None,
            Some("auto"),
        )
        .await
        .unwrap();
    assert_eq!(selected.as_deref(), Some("cloud"));
    assert_eq!(response.content, "cloud answer");
}

#[tokio::test]
async fn agentless_send_resolves_default_over_adaptive_scorer() {
    // Adaptive scoring is explicit opt-in (`agent: "auto"`). An agentless send
    // — a goal continuation or queue drain that carries no agent — must ride
    // the default chain even when routing is enabled and the scorer would pick
    // a different profile; otherwise a feature flag silently overrides the
    // operator's configured default (a scored run otherwise picks
    // ds_pro_big_brain_ocg over the configured mimo default via the +1 bonus).
    let dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(dir.path()).await;
    let local: Arc<dyn LLMProvider> = Arc::new(TestProvider {
        model: "qwen-3b".to_string(),
        provider_type: ProviderType::Local,
        responses: Mutex::new(VecDeque::from([ChatResponse {
            content: "local answer".to_string(),
            reasoning_content: None,
            tool_calls: None,
            finish_reason: Some("stop".to_string()),
            usage: Default::default(),
        }])),
    });
    let cloud: Arc<dyn LLMProvider> = Arc::new(TestProvider {
        model: "gpt-5".to_string(),
        provider_type: ProviderType::Cloud,
        responses: Mutex::new(VecDeque::from([ChatResponse {
            content: "cloud answer".to_string(),
            reasoning_content: None,
            tool_calls: None,
            finish_reason: Some("stop".to_string()),
            usage: Default::default(),
        }])),
    });
    let pool = AgentPool {
        agents: Arc::new(HashMap::from([
            (
                "local".to_string(),
                managed_for_provider("local", local, Arc::clone(&memory), Vec::new()).await,
            ),
            (
                "cloud".to_string(),
                managed_for_provider("cloud", cloud, Arc::clone(&memory), Vec::new()).await,
            ),
        ])),
        default_agent: Some("cloud".to_string()),
        routing_enabled: true,
        prefer_local: true,
        health_cache: Arc::new(Mutex::new(HashMap::new())),
        pinned_agents: Arc::new(StdMutex::new(HashMap::new())),
        pin_catalog: Arc::new(
            tools::ToolCatalogBuilder::new()
                .register_builtins(&config::Config::default().tools)
                .build(),
        ),
        pin_shadow_decision: None,
        base_config: Arc::new(config::Config::default()),
        pinned_memory: Arc::clone(&memory),
    };

    let (selected, response) = pool
        .process_message("session".to_string(), "hello", "cli", None, None)
        .await
        .unwrap();
    assert_eq!(selected.as_deref(), Some("cloud"));
    assert_eq!(response.content, "cloud answer");
}

#[tokio::test]
async fn route_score_prefers_vision_capable_agent_for_image_turns() {
    // Vision selection is now driven by the declared `ManagedAgent.vision`
    // capability, not the model-name substring heuristic. A vision-capable
    // agent must out-score a non-vision agent on a Vision task even when
    // both are otherwise identical (and even if the non-vision agent's
    // model name happens to contain a vision-y substring).
    let dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(dir.path()).await;
    async fn make_agent(model: &'static str, vision: bool, memory: Arc<Store>) -> ManagedAgent {
        let provider: Arc<dyn LLMProvider> = Arc::new(TestProvider {
            model: model.to_string(),
            provider_type: ProviderType::Cloud,
            responses: Mutex::new(VecDeque::new()),
        });
        let runtime = Arc::new(config::Config::default());
        let tool_catalog = Arc::new(
            tools::ToolCatalogBuilder::new()
                .register_builtins(&runtime.tools)
                .build(),
        );
        let agent = Arc::new(
            Agent::new_with_catalog(
                Arc::clone(&runtime),
                Arc::clone(&provider),
                Arc::clone(&memory),
                (*tool_catalog).clone(),
                None,
            )
            .await
            .unwrap(),
        );
        ManagedAgent {
            shadow_decision: None,
            name: model.to_string(),
            model: model.to_string(),
            provider_name: "test".to_string(),
            provider_type: ProviderType::Cloud,
            base_url: "http://127.0.0.1:9/v1".to_string(),
            fallback_providers: Vec::new(),
            secret_configured: false,
            max_iterations: Arc::new(AtomicUsize::new(15)),
            compact_mode: false,
            vision,
            runtime_config: Arc::clone(&runtime),
            memory: Arc::clone(&memory),
            tool_catalog: Arc::clone(&tool_catalog),
            provider: Arc::clone(&provider),
            agent: Arc::clone(&agent),
            planner_agent: agent,
            request_count: Arc::new(AtomicU64::new(0)),
        }
    }
    let pool = AgentPool {
        agents: Arc::new(HashMap::from([
            // Name contains "4o" (the old heuristic match) but is NOT
            // vision-capable — must not win on a Vision task anymore.
            (
                "pretend-4o".to_string(),
                make_agent("gpt-4o-mini", false, Arc::clone(&memory)).await,
            ),
            // Vision-capable, unremarkable name.
            (
                "vision-agent".to_string(),
                make_agent("qwen-vision", true, Arc::clone(&memory)).await,
            ),
        ])),
        default_agent: Some("vision-agent".to_string()),
        routing_enabled: true,
        prefer_local: true,
        health_cache: Arc::new(Mutex::new(HashMap::new())),
        pinned_agents: Arc::new(StdMutex::new(HashMap::new())),
        pin_catalog: Arc::new(
            tools::ToolCatalogBuilder::new()
                .register_builtins(&config::Config::default().tools)
                .build(),
        ),
        pin_shadow_decision: None,
        base_config: Arc::new(config::Config::default()),
        pinned_memory: Arc::clone(&memory),
    };

    let pretend = pool
        .agents
        .get("pretend-4o")
        .expect("pretend-4o agent present");
    let capable = pool
        .agents
        .get("vision-agent")
        .expect("vision-agent present");
    let pretend_score = pool.route_score("pretend-4o", pretend, RouteTask::Vision);
    let capable_score = pool.route_score("vision-agent", capable, RouteTask::Vision);
    assert!(
        capable_score > pretend_score,
        "vision-capable agent ({capable_score}) must out-score a non-vision \
         agent ({pretend_score}) on a Vision task, even if the non-vision \
         model name contains a vision-y substring"
    );
}

#[tokio::test]
async fn explicit_provider_overrides_auto_routing() {
    let dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(dir.path()).await;
    let local: Arc<dyn LLMProvider> = Arc::new(TestProvider {
        model: "qwen-3b".to_string(),
        provider_type: ProviderType::Local,
        responses: Mutex::new(VecDeque::new()),
    });
    let cloud: Arc<dyn LLMProvider> = Arc::new(TestProvider {
        model: "gpt-5".to_string(),
        provider_type: ProviderType::Cloud,
        responses: Mutex::new(VecDeque::from([ChatResponse {
            content: "manual cloud".to_string(),
            reasoning_content: None,
            tool_calls: None,
            finish_reason: Some("stop".to_string()),
            usage: Default::default(),
        }])),
    });
    let pool = AgentPool {
        agents: Arc::new(HashMap::from([
            (
                "local".to_string(),
                managed_for_provider("local", local, Arc::clone(&memory), Vec::new()).await,
            ),
            (
                "cloud".to_string(),
                managed_for_provider("cloud", cloud, Arc::clone(&memory), Vec::new()).await,
            ),
        ])),
        default_agent: Some("local".to_string()),
        routing_enabled: true,
        prefer_local: true,
        health_cache: Arc::new(Mutex::new(HashMap::new())),
        pinned_agents: Arc::new(StdMutex::new(HashMap::new())),
        pin_catalog: Arc::new(
            tools::ToolCatalogBuilder::new()
                .register_builtins(&config::Config::default().tools)
                .build(),
        ),
        pin_shadow_decision: None,
        base_config: Arc::new(config::Config::default()),
        pinned_memory: Arc::clone(&memory),
    };

    let (selected, response) = pool
        .process_message("session".to_string(), "hello", "cli", None, Some("cloud"))
        .await
        .unwrap();
    assert_eq!(selected.as_deref(), Some("cloud"));
    assert_eq!(response.content, "manual cloud");
}

#[test]
fn scoped_config_injects_skill_load_allowlist() {
    let base = config::Config::default();
    let scoped = scoped_benchmark_config(
        &base,
        &["skill_load".to_string()],
        &["code-review".to_string()],
        &[],
        false,
        &shared::command_policy::CommandPolicy::default(),
        shared::command_policy::NetworkPolicy::default(),
        None,
        TEST_BUILTIN_TOOLS,
        false,
        false,
    );
    let override_entry = scoped
        .tools
        .overrides
        .get("skill_load")
        .expect("skill_load override present");
    let allowed = override_entry
        .get("allowed_skills")
        .and_then(|v| v.as_array())
        .expect("allowed_skills is an array");
    let names: Vec<&str> = allowed.iter().filter_map(|v| v.as_str()).collect();
    assert_eq!(names, vec!["code-review"]);
}

#[test]
fn scoped_config_clears_the_user_instruction_tier() {
    // agents.md user-tier hermeticity: a scored benchmark run must never
    // inherit the operator's ~/.agents/AGENTS.md conventions (the same
    // isolation skills_user_root gets), so a run's workspace brief is fully
    // derived from the isolated fixture.
    let mut base = config::Config::default();
    base.agent.loop_config.user_instructions_file =
        Some(std::path::PathBuf::from("/home/op/.agents/AGENTS.md"));
    base.agent.loop_config.persona = Some("operator-voice".to_string());
    base.agent.loop_config.persona_user_root =
        Some(std::path::PathBuf::from("/home/op/.oxagent/personas"));
    base.agent.loop_config.persona_bundled_root = Some(std::path::PathBuf::from(
        "/home/op/.config/oxagent/personas-bundled",
    ));
    let scoped = scoped_benchmark_config(
        &base,
        &["read".to_string()],
        &[],
        &[],
        false,
        &shared::command_policy::CommandPolicy::default(),
        shared::command_policy::NetworkPolicy::default(),
        None,
        TEST_BUILTIN_TOOLS,
        false,
        false,
    );
    assert_eq!(scoped.agent.loop_config.user_instructions_file, None);
    assert_eq!(scoped.agent.loop_config.persona, None);
    assert_eq!(scoped.agent.loop_config.persona_user_root, None);
    assert_eq!(scoped.agent.loop_config.persona_bundled_root, None);
    assert_eq!(
        scoped.agent.loop_config.skills_user_root, None,
        "the sibling skills isolation must survive this refactor"
    );
}

#[test]
fn scoped_config_pins_compaction_to_the_digest() {
    // Compaction hermeticity: the archive strategy writes context dumps into
    // the session workspace, and a scored cell's workspace is an isolated
    // fixture — archive files would surface in the reconciliation diff and
    // any file-state verification. An operator's `archive` pick (or a
    // default that ever changes) must not leak into a scored cell.
    let mut base = config::Config::default();
    base.agent.loop_config.compaction_strategy = config::CompactionStrategy::Archive;
    let scoped = scoped_benchmark_config(
        &base,
        &["read".to_string()],
        &[],
        &[],
        false,
        &shared::command_policy::CommandPolicy::default(),
        shared::command_policy::NetworkPolicy::default(),
        None,
        TEST_BUILTIN_TOOLS,
        false,
        false,
    );
    assert_eq!(
        scoped.agent.loop_config.compaction_strategy,
        config::CompactionStrategy::Preview
    );
}

#[test]
fn scoped_config_strips_workspace_instruction_tiers_only_for_inline_cells() {
    // Inline-cell hermeticity: a cell whose fixture is the configured
    // workspace itself must not measure the operator's repo conventions, so
    // the workspace-derived instruction tiers (brief + on-demand mid-run
    // injection) go off. A fixture_ref-backed cell keeps every tier — an
    // AGENTS.md inside the fixture directory is fixture content.
    let base = config::Config::default();
    let hermetic = scoped_benchmark_config(
        &base,
        &["read".to_string()],
        &[],
        &[],
        true,
        &shared::command_policy::CommandPolicy::default(),
        shared::command_policy::NetworkPolicy::default(),
        None,
        TEST_BUILTIN_TOOLS,
        false,
        false,
    );
    assert!(
        !hermetic.agent.loop_config.workspace_instruction_files,
        "inline cells must not inject workspace instruction tiers"
    );
    assert!(
        !hermetic.agent.loop_config.nested_instruction_injection,
        "inline cells must not inject instruction files mid-run either"
    );

    let fixture = scoped_benchmark_config(
        &base,
        &["read".to_string()],
        &[],
        &[],
        false,
        &shared::command_policy::CommandPolicy::default(),
        shared::command_policy::NetworkPolicy::default(),
        None,
        TEST_BUILTIN_TOOLS,
        false,
        false,
    );
    assert!(
        fixture.agent.loop_config.workspace_instruction_files,
        "fixture cells keep their fixture's instruction files"
    );
    assert!(
        fixture.agent.loop_config.nested_instruction_injection,
        "fixture cells keep the on-demand proximity rule"
    );
}

#[test]
fn scoped_config_skill_load_empty_allowlist_when_no_skills_named() {
    // skill_load hard-errors on the benchmark channel without an override,
    // so even a task that enables the tool but names no skills must get one.
    let base = config::Config::default();
    let scoped = scoped_benchmark_config(
        &base,
        &["skill_load".to_string()],
        &[],
        &[],
        false,
        &shared::command_policy::CommandPolicy::default(),
        shared::command_policy::NetworkPolicy::default(),
        None,
        TEST_BUILTIN_TOOLS,
        false,
        false,
    );
    assert!(scoped.tools.overrides.contains_key("skill_load"));
}

#[test]
fn scoped_config_omits_skill_load_override_when_tool_disabled() {
    let base = config::Config::default();
    let scoped = scoped_benchmark_config(
        &base,
        &["read".to_string()],
        &["code-review".to_string()],
        &[],
        false,
        &shared::command_policy::CommandPolicy::default(),
        shared::command_policy::NetworkPolicy::default(),
        None,
        TEST_BUILTIN_TOOLS,
        false,
        false,
    );
    assert!(!scoped.tools.overrides.contains_key("skill_load"));
    // skill_load is not in the allowlist, so it lands in disabled.
    assert!(scoped.tools.disabled.iter().any(|t| t == "skill_load"));
}

#[test]
fn scoped_config_applies_task_max_iterations_override() {
    // A benchmark task's max_iterations must override the provider's
    // behavior.max_iterations so the task — not the provider profile —
    // decides how many OxLoop turns the agent gets. Both the loop budget
    // (max_turns) and the agent-level field move together.
    let mut base = config::Config::default();
    base.agent.loop_config.max_turns = 15;
    base.agent.max_iterations = 15;
    let scoped = scoped_benchmark_config(
        &base,
        &["read".to_string()],
        &[],
        &[],
        false,
        &shared::command_policy::CommandPolicy::default(),
        shared::command_policy::NetworkPolicy::default(),
        Some(2),
        TEST_BUILTIN_TOOLS,
        false,
        false,
    );
    assert_eq!(scoped.agent.loop_config.max_turns, 2);
    assert_eq!(scoped.agent.max_iterations, 2);
}

#[test]
fn scoped_config_keeps_provider_default_when_max_iterations_unset() {
    // None means "use the provider's configured budget" — the task didn't
    // declare one, so nothing should be overridden.
    let mut base = config::Config::default();
    base.agent.loop_config.max_turns = 9;
    base.agent.max_iterations = 9;
    let scoped = scoped_benchmark_config(
        &base,
        &["read".to_string()],
        &[],
        &[],
        false,
        &shared::command_policy::CommandPolicy::default(),
        shared::command_policy::NetworkPolicy::default(),
        None,
        TEST_BUILTIN_TOOLS,
        false,
        false,
    );
    assert_eq!(scoped.agent.loop_config.max_turns, 9);
    assert_eq!(scoped.agent.max_iterations, 9);
}

#[test]
fn scoped_config_ignores_non_positive_max_iterations() {
    // A zero or negative value is treated as "not set" so a malformed task
    // can't collapse the loop budget to zero (which would prevent any turn).
    let mut base = config::Config::default();
    base.agent.loop_config.max_turns = 7;
    let scoped = scoped_benchmark_config(
        &base,
        &["read".to_string()],
        &[],
        &[],
        false,
        &shared::command_policy::CommandPolicy::default(),
        shared::command_policy::NetworkPolicy::default(),
        Some(0),
        TEST_BUILTIN_TOOLS,
        false,
        false,
    );
    assert_eq!(scoped.agent.loop_config.max_turns, 7);
}

#[test]
fn scoped_config_forces_inline_images_for_attachment_tasks() {
    // A benchmark task that carries image attachments must reach a
    // vision-capable model. `process_message_with_attachments_*` rejects
    // image attachments unless `agent.inline_images` is true, so the scoped
    // config flips it on for any task with attachments — even when the base
    // config has it off (a text-only default).
    let mut base = config::Config::default();
    base.agent.inline_images = false;
    let scoped = scoped_benchmark_config(
        &base,
        &[],
        &[],
        &[],
        false,
        &shared::command_policy::CommandPolicy::default(),
        shared::command_policy::NetworkPolicy::default(),
        None,
        TEST_BUILTIN_TOOLS,
        true,
        false,
    );
    assert!(
        scoped.agent.inline_images,
        "vision benchmark task must force inline_images on"
    );

    // A text-only task leaves the base value untouched.
    let scoped_text = scoped_benchmark_config(
        &base,
        &[],
        &[],
        &[],
        false,
        &shared::command_policy::CommandPolicy::default(),
        shared::command_policy::NetworkPolicy::default(),
        None,
        TEST_BUILTIN_TOOLS,
        false,
        false,
    );
    assert!(!scoped_text.agent.inline_images);
}

/// A provider that yields token-by-token deltas from a scripted list,
/// exercising the real streaming path (chat_stream → sink).
struct StreamingTestProvider {
    model: String,
    deltas: Mutex<VecDeque<String>>,
}

#[async_trait::async_trait]
impl LLMProvider for StreamingTestProvider {
    async fn chat_stream(
        &self,
        _messages: &[ChatMessage],
        _tools: &[ToolSchema],
    ) -> Result<Pin<Box<dyn futures::Stream<Item = Result<ChatChunk>> + Send>>> {
        let deltas = self.deltas.lock().await.clone();
        let chunks: Vec<Result<ChatChunk>> = deltas
            .into_iter()
            .map(|d| {
                Ok(ChatChunk {
                    delta: ChatDelta {
                        content: Some(d),
                        tool_calls: None,
                        role: Some("assistant".to_string()),
                        reasoning_content: None,
                    },
                    finish_reason: None,
                    tool_calls: None,
                    reasoning_content: None,
                    usage: TokenUsage::default(),
                })
            })
            .chain(std::iter::once(Ok(ChatChunk {
                delta: ChatDelta {
                    content: None,
                    tool_calls: None,
                    role: None,
                    reasoning_content: None,
                },
                finish_reason: Some("stop".to_string()),
                tool_calls: None,
                reasoning_content: None,
                usage: TokenUsage::default(),
            })))
            .collect();
        Ok(Box::pin(futures::stream::iter(chunks)))
    }

    async fn chat(&self, _messages: &[ChatMessage], _tools: &[ToolSchema]) -> Result<ChatResponse> {
        Err(Error::Llm(
            "streaming provider does not support chat".to_string(),
        ))
    }

    fn model(&self) -> &str {
        &self.model
    }
    fn provider_name(&self) -> &str {
        "streaming-test"
    }
    fn provider_type(&self) -> ProviderType {
        ProviderType::Local
    }
    async fn health_check(&self) -> bool {
        true
    }
    fn with_temperature(&self, _: f32) -> Arc<dyn LLMProvider> {
        Arc::new(Self {
            model: self.model.clone(),
            deltas: Mutex::new(VecDeque::new()),
        })
    }
    fn with_reasoning_effort(&self, _: shared::ReasoningEffort) -> Arc<dyn LLMProvider> {
        Arc::new(Self {
            model: self.model.clone(),
            deltas: Mutex::new(VecDeque::new()),
        })
    }
}

#[tokio::test]
async fn process_message_streaming_forwards_deltas_to_sink_and_persists_final() {
    let dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(dir.path()).await;
    let provider: Arc<dyn LLMProvider> = Arc::new(StreamingTestProvider {
        model: "stream-model".to_string(),
        deltas: Mutex::new(VecDeque::from([
            "Hello".to_string(),
            ", ".to_string(),
            "world!".to_string(),
        ])),
    });
    let managed =
        managed_for_provider("streaming", provider, Arc::clone(&memory), Vec::new()).await;
    let pool = AgentPool {
        agents: Arc::new(HashMap::from([("streaming".to_string(), managed)])),
        default_agent: Some("streaming".to_string()),
        routing_enabled: true,
        prefer_local: true,
        health_cache: Arc::new(Mutex::new(HashMap::new())),
        pinned_agents: Arc::new(StdMutex::new(HashMap::new())),
        pin_catalog: Arc::new(
            tools::ToolCatalogBuilder::new()
                .register_builtins(&config::Config::default().tools)
                .build(),
        ),
        pin_shadow_decision: None,
        base_config: Arc::new(config::Config::default()),
        pinned_memory: Arc::clone(&memory),
    };

    // Capture every activity event the sink receives.
    let events: Arc<Mutex<Vec<AgentActivityEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let events_clone = Arc::clone(&events);
    let sink: crate::ActivitySink = Arc::new(move |event| {
        events_clone.try_lock().unwrap().push(event);
    });

    let session_id = "stream-session".to_string();
    let (selected, response) = pool
        .process_message_streaming(
            session_id.clone(),
            "hi",
            &[],
            "test",
            None,
            Some("streaming"),
            sink,
            None,
        )
        .await
        .unwrap();

    assert_eq!(selected.as_deref(), Some("streaming"));
    assert_eq!(response.content, "Hello, world!");

    // The sink should have received RunStarted, three ContentDelta events
    // (with monotonic sequences), and one terminal RunCompleted.
    let events = events.lock().await;
    let content_deltas: Vec<&str> = events
        .iter()
        .filter_map(|e| match &e.activity {
            AgentActivity::ContentDelta { delta, .. } => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        content_deltas,
        vec!["Hello", ", ", "world!"],
        "three content deltas in order"
    );

    // Sequences are monotonic starting from 0.
    let seqs: Vec<u64> = events.iter().map(|e| e.sequence).collect();
    let mut prev = 0;
    for &s in &seqs {
        assert!(s >= prev, "sequence not monotonic: {seqs:?}");
        prev = s;
    }

    // The terminal RunCompleted carries the full accumulated content.
    let terminal = events
        .iter()
        .find(|e| matches!(e.activity, AgentActivity::RunCompleted { .. }));
    let terminal = terminal.expect("no RunCompleted event emitted");
    match &terminal.activity {
        AgentActivity::RunCompleted {
            status, content, ..
        } => {
            assert_eq!(status, "completed");
            assert_eq!(content, "Hello, world!");
        }
        other => panic!("expected RunCompleted, got {other:?}"),
    }

    // RunStarted fires first (durable, sequence 0).
    assert!(
        matches!(events[0].activity, AgentActivity::RunStarted { .. }),
        "first event must be RunStarted"
    );
    assert!(events[0].durable);

    // The final assistant message persisted exactly once, with model attribution.
    let history = memory.get_history(&session_id).await;
    let assistant_msgs: Vec<_> = history
        .iter()
        .filter(|m| m.role == MessageRole::Assistant)
        .collect();
    assert_eq!(
        assistant_msgs.len(),
        1,
        "assistant message persisted more than once"
    );
    assert_eq!(assistant_msgs[0].content, "Hello, world!");
    assert_eq!(assistant_msgs[0].model.as_deref(), Some("stream-model"));
}

#[tokio::test]
async fn pressure_frames_price_the_full_request_including_tools() {
    // The iteration-boundary ContextPressure frames must count the wire
    // `tools` surface, not just the message surface: the run-start frame
    // and GET /context include tool schemas in their totals, so a
    // messages-only iteration estimate reads kilotokens low with the
    // built-in catalog and the meter visibly dips below its own run-start
    // frame as the turn grows (found walking popup → donut live).
    let dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(dir.path()).await;
    let provider: Arc<dyn LLMProvider> = Arc::new(StreamingTestProvider {
        model: "stream-model".to_string(),
        deltas: Mutex::new(VecDeque::from(["ok".to_string()])),
    });
    let managed = managed_for_provider("pressure", provider, Arc::clone(&memory), Vec::new()).await;
    let pool = AgentPool {
        agents: Arc::new(HashMap::from([("pressure".to_string(), managed)])),
        default_agent: Some("pressure".to_string()),
        routing_enabled: true,
        prefer_local: true,
        health_cache: Arc::new(Mutex::new(HashMap::new())),
        pinned_agents: Arc::new(StdMutex::new(HashMap::new())),
        pin_catalog: Arc::new(
            tools::ToolCatalogBuilder::new()
                .register_builtins(&config::Config::default().tools)
                .build(),
        ),
        pin_shadow_decision: None,
        base_config: Arc::new(config::Config::default()),
        pinned_memory: Arc::clone(&memory),
    };

    let events: Arc<Mutex<Vec<AgentActivityEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let events_clone = Arc::clone(&events);
    let sink: crate::ActivitySink = Arc::new(move |event| {
        events_clone.try_lock().unwrap().push(event);
    });

    let session_id = "pressure-frame-session".to_string();
    let (_, response) = pool
        .process_message_streaming(
            session_id.clone(),
            "hi",
            &[],
            "test",
            None,
            Some("pressure"),
            sink,
            None,
        )
        .await
        .unwrap();
    assert_eq!(response.content, "ok");

    let events = events.lock().await;
    let frames: Vec<(f32, usize, usize)> = events
        .iter()
        .filter_map(|e| match &e.activity {
            AgentActivity::ContextPressure {
                pressure,
                estimated_tokens,
                budget_tokens,
                ..
            } => Some((*pressure, *estimated_tokens, *budget_tokens)),
            _ => None,
        })
        .collect();
    assert!(
        frames.len() >= 2,
        "run-start frame + at least one iteration frame, got {frames:?}"
    );
    // The built-in wire surface is ~20 KB of serialized schemas (a couple of
    // thousand estimated tokens); "hi" + "ok" is a few dozen tokens. An
    // iteration frame below this floor means the tool surface went missing
    // from the meter again.
    assert!(
        frames[1].1 >= 1_800,
        "iteration frame must price the tool surface: {frames:?}"
    );
    // No dip: the turn only grows and the tool surface is constant, so an
    // iteration frame must never fall below the run-start frame.
    assert!(
        frames[1].1 >= frames[0].1,
        "meter dipped below its run-start frame: {frames:?}"
    );
    // Both frames share the budget denominator the donut uses.
    assert!(frames[0].2 > 0 && frames[1].2 == frames[0].2, "{frames:?}");
}
#[test]
fn runtime_config_resolves_context_window_profile_over_catalog_over_global() {
    fn agent_config(model: &str, window: Option<usize>) -> ProviderAgentConfig {
        ProviderAgentConfig {
            name: "test-agent".to_string(),
            name_is_custom: true,
            archived: false,
            connection: None,
            provider: llm_providers::ProviderConfig {
                stream_output_char_cap: None,
                stream_stall_seconds: None,
                reasoning_effort: None,
                thinking_style: None,
                base_url: "https://api.deepseek.com/v1".to_string(),
                api_key_ref: None,
                model: model.to_string(),
                temperature: 0.0,
                timeout_seconds: 60,
                max_retries: 3,
                provider_type: None,
                api_mode: llm_providers::ApiMode::ChatCompletions,
                auth_mode: llm_providers::AuthMode::ApiKey,
                experimental_text_tool_protocol: false,
                recover_leaked_tool_calls: false,
                vision: false,
                fallback_providers: Vec::new(),
                request_options: Default::default(),
                headers: Default::default(),
                secret_configured: false,
            },
            behavior: llm_providers::AgentBehaviorConfig {
                context_window_tokens: window,
                ..llm_providers::AgentBehaviorConfig::default()
            },
            role: llm_providers::AgentRole::Small,
        }
    }
    fn resolved_provider(model: &str) -> llm_providers::ProviderConfig {
        agent_config(model, None).provider
    }

    let base = config::Config::default();

    // Unknown model: the global default passes through untouched.
    let runtime = AgentPool::runtime_config(
        &base,
        &resolved_provider("llama-3.3-70b"),
        &agent_config("llama-3.3-70b", None),
    );
    assert_eq!(
        runtime.agent.loop_config.context_window_tokens,
        base.agent.loop_config.context_window_tokens
    );

    // Catalog match: deepseek-v4-flash resolves to its real 1M window
    // instead of the flat global default.
    let runtime = AgentPool::runtime_config(
        &base,
        &resolved_provider("deepseek-v4-flash"),
        &agent_config("deepseek-v4-flash", None),
    );
    assert_eq!(runtime.agent.loop_config.context_window_tokens, 1_000_000);

    // Explicit per-profile override beats the catalog.
    let runtime = AgentPool::runtime_config(
        &base,
        &resolved_provider("deepseek-v4-flash"),
        &agent_config("deepseek-v4-flash", Some(64_000)),
    );
    assert_eq!(runtime.agent.loop_config.context_window_tokens, 64_000);
}

#[test]
fn runtime_config_takes_the_turn_ceiling_from_the_profile_not_the_loop_default() {
    // `[agent.loop] max_turns` and `[agent] max_iterations` are the global
    // defaults a bare Agent reads. Selecting a profile replaces BOTH with that
    // profile's `behavior.max_iterations`, and every desktop/CLI session runs a
    // profile — so a global ceiling is the fallback for unprofiled runs, never
    // the cap a profile-driven session obeys.
    fn agent_config(turns: usize) -> ProviderAgentConfig {
        ProviderAgentConfig {
            name: "test-agent".to_string(),
            name_is_custom: true,
            archived: false,
            connection: None,
            provider: llm_providers::ProviderConfig {
                stream_output_char_cap: None,
                stream_stall_seconds: None,
                reasoning_effort: None,
                thinking_style: None,
                base_url: "https://api.deepseek.com/v1".to_string(),
                api_key_ref: None,
                model: "deepseek-v4-flash".to_string(),
                temperature: 0.0,
                timeout_seconds: 60,
                max_retries: 3,
                provider_type: None,
                api_mode: llm_providers::ApiMode::ChatCompletions,
                auth_mode: llm_providers::AuthMode::ApiKey,
                experimental_text_tool_protocol: false,
                recover_leaked_tool_calls: false,
                vision: false,
                fallback_providers: Vec::new(),
                request_options: Default::default(),
                headers: Default::default(),
                secret_configured: false,
            },
            behavior: llm_providers::AgentBehaviorConfig {
                max_iterations: turns,
                ..llm_providers::AgentBehaviorConfig::default()
            },
            role: llm_providers::AgentRole::Big,
        }
    }

    let mut base = config::Config::default();
    base.agent.max_iterations = 1234;
    base.agent.loop_config.max_turns = 200;

    let profile = agent_config(7);
    let runtime = AgentPool::runtime_config(&base, &profile.provider, &profile);
    assert_eq!(
        runtime.agent.loop_config.max_turns, 7,
        "the loop budget a run is built with must follow the profile"
    );
    assert_eq!(
        runtime.agent.max_iterations, 7,
        "the agent-level ceiling must move with it, never keep the global value"
    );
}

#[tokio::test]
async fn swarm_child_session_stamps_the_per_worker_reasoning_level() {
    // The Crew per-worker level rides the launch into the child session's
    // metadata, where `run_to_trajectory_swarm` reads it live to scope the
    // provider copy; an absent level must leave the metadata unset so the
    // child keeps its profile default.
    let pool = saved_profile_pool(&[("worker", "small-model")]).await;
    let parent_session = "parent-reasoning".to_string();
    let memory = Arc::clone(&pool.agents.get("worker").unwrap().memory);
    memory
        .as_ref()
        .create_session(parent_session.clone(), SessionMetadata::new())
        .await
        .unwrap();

    let stamped = pool
        .create_swarm_session(
            "worker",
            &parent_session,
            1,
            Some("swarm child".to_string()),
            None,
            Some(shared::types::ReasoningEffort::High),
        )
        .await
        .unwrap();
    let meta = memory
        .as_ref()
        .get_session_metadata(&stamped)
        .await
        .expect("child exists");
    assert_eq!(
        shared::types::reasoning_effort_override(&meta),
        Some(shared::types::ReasoningEffort::High),
        "the child carries the launch's thinking level from its first turn"
    );

    let unstamped = pool
        .create_swarm_session(
            "worker",
            &parent_session,
            2,
            Some("swarm child two".to_string()),
            None,
            None,
        )
        .await
        .unwrap();
    let meta = memory
        .as_ref()
        .get_session_metadata(&unstamped)
        .await
        .expect("child exists");
    assert_eq!(
        shared::types::reasoning_effort_override(&meta),
        None,
        "no level in the launch means profile defaults, never a stray override"
    );
}

/// A provider that streams one short answer, so a benchmark cell finishes its
/// turn in a single iteration and the assertions measure the sink rather than
/// the empty-response retry ladder.
struct StreamingCellProvider;

#[async_trait::async_trait]
impl LLMProvider for StreamingCellProvider {
    async fn chat_stream(
        &self,
        _messages: &[ChatMessage],
        _tools: &[ToolSchema],
    ) -> Result<Pin<Box<dyn futures::Stream<Item = Result<ChatChunk>> + Send>>> {
        Ok(Box::pin(futures::stream::iter(vec![
            Ok(ChatChunk {
                delta: ChatDelta {
                    content: Some("done".to_string()),
                    tool_calls: None,
                    role: Some("assistant".to_string()),
                    reasoning_content: None,
                },
                finish_reason: None,
                tool_calls: None,
                reasoning_content: None,
                usage: TokenUsage::default(),
            }),
            Ok(ChatChunk {
                delta: ChatDelta {
                    content: None,
                    tool_calls: None,
                    role: None,
                    reasoning_content: None,
                },
                finish_reason: Some("stop".to_string()),
                tool_calls: None,
                reasoning_content: None,
                usage: TokenUsage::default(),
            }),
        ])))
    }

    async fn chat(&self, _messages: &[ChatMessage], _tools: &[ToolSchema]) -> Result<ChatResponse> {
        Err(Error::Llm(
            "benchmark must consume the streaming provider like chat".to_string(),
        ))
    }

    fn model(&self) -> &str {
        "cell-model"
    }

    fn provider_name(&self) -> &str {
        "streaming-cell"
    }

    fn provider_type(&self) -> ProviderType {
        ProviderType::Local
    }

    async fn health_check(&self) -> bool {
        true
    }

    fn with_temperature(&self, _temperature: f32) -> Arc<dyn LLMProvider> {
        Arc::new(StreamingCellProvider)
    }

    fn with_reasoning_effort(&self, _effort: shared::ReasoningEffort) -> Arc<dyn LLMProvider> {
        Arc::new(StreamingCellProvider)
    }
}

/// A live benchmark cell publishes its frames on the fleet's own sink.
///
/// The cell runs on a scoped agent built per turn, and the fleet binds its sink
/// on the long-lived agents alone — so a cell that does not share the slot still
/// persists every frame to `agent_run_events` while publishing none of them.
/// Nothing looks broken server-side; the Bench pane's watcher, which reads the
/// live bus, gets the opening replay and then silence — a transcript frozen
/// mid-run with no thoughts and no tool rows.
#[tokio::test]
async fn a_benchmark_cell_publishes_its_frames_on_the_fleet_sink() {
    let workspace = new_temp_test_workspace("oxagent-agent-fleet-test");
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    let memory = persistent_store(&workspace).await;
    let pool = AgentPool::from_test_provider(
        Arc::new(config),
        Arc::clone(&memory),
        Arc::new(StreamingCellProvider),
    )
    .await
    .unwrap();

    let observed: Arc<StdMutex<Vec<String>>> = Arc::new(StdMutex::new(Vec::new()));
    let sink = Arc::clone(&observed);
    pool.set_oxloop_event_sink(Some(Arc::new(move |_run, event, _seq| {
        sink.lock().unwrap().push(event.name.clone());
    })))
    .await;

    let allowed: Vec<String> = TEST_BUILTIN_TOOLS
        .iter()
        .map(|name| (*name).to_string())
        .collect();
    pool.process_benchmark_message(
        "benchmark-task:cell-sink-run:0:0".to_string(),
        "build the page",
        "benchmark",
        None,
        None,
        &allowed,
        &[],
        &[],
        true,
        &CommandPolicy::default(),
        NetworkPolicy::default(),
        None,
        None,
        None,
        TEST_BUILTIN_TOOLS,
        &[],
        false,
        None,
    )
    .await
    .expect("the cell runs");

    let names = observed.lock().unwrap().clone();
    assert!(
        names.iter().any(|name| name == "oxloop.iteration.started"),
        "a watched cell must stream its iterations, got {names:?}"
    );
    assert!(
        names.iter().any(|name| name == "oxloop.usage.captured"),
        "the cell's provider turn reaches the sink too, got {names:?}"
    );
}

/// The activity rail is the other half of a watched cell. Its provider turn is
/// consumed exactly like chat, but a cell has no request-scoped sink — chat
/// mints one per send. Without a pool fallback, every activity frame is
/// dropped: no streamed text, and no "waiting for the provider's first byte"
/// announcement while a slow model is still working, so the pane reads a
/// healthy cell as a dead one.
#[tokio::test]
async fn a_benchmark_cell_publishes_its_activity_on_the_fleet_sink() {
    let workspace = new_temp_test_workspace("oxagent-agent-fleet-activity");
    let mut config = config::Config::default();
    config.agent.workspace = workspace.to_path_buf();
    let memory = persistent_store(&workspace).await;
    let pool = AgentPool::from_test_provider(
        Arc::new(config),
        Arc::clone(&memory),
        Arc::new(StreamingCellProvider),
    )
    .await
    .unwrap();

    let observed: Arc<StdMutex<Vec<shared::activity::AgentActivityEvent>>> =
        Arc::new(StdMutex::new(Vec::new()));
    let sink = Arc::clone(&observed);
    pool.set_activity_sink(Some(Arc::new(move |event| {
        sink.lock().unwrap().push(event);
    })))
    .await;

    let allowed: Vec<String> = TEST_BUILTIN_TOOLS
        .iter()
        .map(|name| (*name).to_string())
        .collect();
    pool.process_benchmark_message(
        "benchmark-task:cell-activity-run:0:0".to_string(),
        "build the page",
        "benchmark",
        None,
        None,
        &allowed,
        &[],
        &[],
        true,
        &CommandPolicy::default(),
        NetworkPolicy::default(),
        None,
        None,
        None,
        TEST_BUILTIN_TOOLS,
        &[],
        false,
        None,
    )
    .await
    .expect("the cell runs");

    let frames = observed.lock().unwrap().clone();
    let delta = frames
        .iter()
        .find(|event| matches!(event.activity, AgentActivity::ContentDelta { .. }))
        .expect("cell publishes streamed text");
    let (committed, message_id) = frames
        .iter()
        .find_map(|event| match event.activity {
            AgentActivity::TranscriptCommitted {
                message_id,
                tool_call_id: None,
            } => Some((event, message_id)),
            _ => None,
        })
        .expect("cell publishes committed transcript identity");
    assert!(delta.transcript_attempt.is_some());
    assert_eq!(delta.transcript_attempt, committed.transcript_attempt);
    assert!(delta.sequence < committed.sequence);
    let history = memory
        .read_messages(&"benchmark-task:cell-activity-run:0:0".to_string())
        .await
        .unwrap();
    assert!(history
        .iter()
        .any(|message| message.id == Some(message_id) && message.role == MessageRole::Assistant));
}

#[test]
fn eligible_dispatch_trips_only_the_selected_profile() {
    let selected = uuid::Uuid::new_v4().to_string();
    let breaker = shared::failover::global();
    let error = shared::Error::Llm("HTTP error: 429: usage_limit_exceeded".into());
    record_dispatch_failure(&error, &selected, fallback_eligible(&error));
    let now = chrono::Utc::now();
    assert!(breaker.is_tripped(&selected, now));
    assert!(breaker.is_quota_parked(&selected, now));
}

struct FailingTestProvider {
    model: String,
    message: String,
}

#[async_trait::async_trait]
impl LLMProvider for FailingTestProvider {
    async fn chat_stream(
        &self,
        _messages: &[ChatMessage],
        _tools: &[ToolSchema],
    ) -> Result<Pin<Box<dyn futures::Stream<Item = Result<ChatChunk>> + Send>>> {
        Err(Error::Llm(self.message.clone()))
    }

    async fn chat(&self, _messages: &[ChatMessage], _tools: &[ToolSchema]) -> Result<ChatResponse> {
        Err(Error::Llm(self.message.clone()))
    }

    fn model(&self) -> &str {
        &self.model
    }

    fn provider_name(&self) -> &str {
        "failing-test-provider"
    }

    fn provider_type(&self) -> ProviderType {
        ProviderType::Local
    }

    async fn health_check(&self) -> bool {
        true
    }

    fn with_temperature(&self, _temperature: f32) -> Arc<dyn LLMProvider> {
        Arc::new(FailingTestProvider {
            model: self.model.clone(),
            message: self.message.clone(),
        }) as Arc<dyn LLMProvider>
    }

    fn with_reasoning_effort(&self, _effort: shared::ReasoningEffort) -> Arc<dyn LLMProvider> {
        Arc::new(FailingTestProvider {
            model: self.model.clone(),
            message: self.message.clone(),
        }) as Arc<dyn LLMProvider>
    }
}

fn successful_test_response(content: &str) -> ChatResponse {
    ChatResponse {
        content: content.to_string(),
        reasoning_content: None,
        tool_calls: None,
        finish_reason: Some("stop".to_string()),
        usage: Default::default(),
    }
}

fn consult_test_pool(
    memory: Arc<Store>,
    agents: HashMap<String, ManagedAgent>,
    default_agent: String,
) -> AgentPool {
    AgentPool {
        agents: Arc::new(agents),
        default_agent: Some(default_agent),
        routing_enabled: true,
        prefer_local: true,
        health_cache: Arc::new(Mutex::new(HashMap::new())),
        pinned_agents: Arc::new(StdMutex::new(HashMap::new())),
        pin_catalog: Arc::new(
            tools::ToolCatalogBuilder::new()
                .register_builtins(&config::Config::default().tools)
                .build(),
        ),
        pin_shadow_decision: None,
        base_config: Arc::new(config::Config::default()),
        pinned_memory: memory,
    }
}

#[tokio::test]
async fn consult_failure_uses_only_requested_target_and_never_walks_configured_fallbacks() {
    let dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(dir.path()).await;
    let suffix = Uuid::new_v4().simple().to_string();
    let requested_name = format!("consult-requested-{suffix}");
    let inside_name = format!("consult-inside-{suffix}");
    let outside_name = format!("consult-outside-{suffix}");

    let requested_provider: Arc<dyn LLMProvider> = Arc::new(FailingTestProvider {
        model: "requested-model".to_string(),
        message: "HTTP error: 503 service unavailable".to_string(),
    });
    let requested = managed_for_provider(
        &requested_name,
        requested_provider,
        Arc::clone(&memory),
        vec![inside_name.clone(), outside_name.clone()],
    )
    .await;
    let requested_requests = Arc::clone(&requested.request_count);

    let inside_provider: Arc<dyn LLMProvider> = Arc::new(TestProvider {
        model: "inside-model".to_string(),
        provider_type: ProviderType::Local,
        responses: Mutex::new(VecDeque::from([successful_test_response("inside answer")])),
    });
    let inside = managed_for_provider(
        &inside_name,
        inside_provider,
        Arc::clone(&memory),
        Vec::new(),
    )
    .await;
    let inside_requests = Arc::clone(&inside.request_count);

    let outside_provider: Arc<dyn LLMProvider> = Arc::new(TestProvider {
        model: "outside-model".to_string(),
        provider_type: ProviderType::Local,
        responses: Mutex::new(VecDeque::from([successful_test_response("outside answer")])),
    });
    let outside = managed_for_provider(
        &outside_name,
        outside_provider,
        Arc::clone(&memory),
        Vec::new(),
    )
    .await;
    let outside_requests = Arc::clone(&outside.request_count);

    let pool = consult_test_pool(
        Arc::clone(&memory),
        HashMap::from([
            (requested_name.clone(), requested),
            (inside_name.clone(), inside),
            (outside_name.clone(), outside),
        ]),
        requested_name.clone(),
    );
    let session = format!("consult-session-{suffix}");
    memory
        .create_session(session.clone(), SessionMetadata::new())
        .await
        .unwrap();

    let outcome = pool
        .run_to_trajectory_consult(
            session,
            "should I retry?",
            "consult",
            None,
            Some(&requested_name),
            &[],
            &shared::command_policy::CommandPolicy::default(),
            shared::command_policy::NetworkPolicy::default(),
            config::ApprovalPolicy::Unattended,
            None,
            TEST_BUILTIN_TOOLS,
            crate::activity::ActivityEmitter::none(),
            None,
            None,
        )
        .await;

    let error = outcome.expect_err("the requested provider fails");
    assert!(error.to_string().contains("503"), "{error}");
    assert_eq!(requested_requests.load(Ordering::Relaxed), 1);
    assert_eq!(
        inside_requests.load(Ordering::Relaxed),
        0,
        "an approved fallback is walked by the consult broker, not this dispatch"
    );
    assert_eq!(
        outside_requests.load(Ordering::Relaxed),
        0,
        "a configured fallback outside the approved roster must never be called"
    );
    let breaker = shared::failover::global();
    let now = chrono::Utc::now();
    let (_, demoted) = breaker.order(&[
        requested_name.clone(),
        inside_name.clone(),
        outside_name.clone(),
    ]);
    assert_eq!(demoted, vec![requested_name.clone()]);
    assert!(breaker.is_tripped(&requested_name, now));
    assert!(!breaker.is_tripped(&inside_name, now));
    assert!(!breaker.is_tripped(&outside_name, now));
}

#[tokio::test]
async fn consult_success_returns_the_actual_profile_without_stamping_health() {
    let dir = tempfile::tempdir().unwrap();
    let memory = persistent_store(dir.path()).await;
    let suffix = Uuid::new_v4().simple().to_string();
    let requested_name = format!("consult-success-{suffix}");
    let inside_name = format!("consult-success-inside-{suffix}");
    let outside_name = format!("consult-success-outside-{suffix}");

    let requested_provider: Arc<dyn LLMProvider> = Arc::new(TestProvider {
        model: "requested-success-model".to_string(),
        provider_type: ProviderType::Local,
        responses: Mutex::new(VecDeque::from([successful_test_response(
            "requested answer",
        )])),
    });
    let requested = managed_for_provider(
        &requested_name,
        requested_provider,
        Arc::clone(&memory),
        vec![inside_name.clone(), outside_name.clone()],
    )
    .await;
    let requested_requests = Arc::clone(&requested.request_count);

    let inside_provider: Arc<dyn LLMProvider> = Arc::new(TestProvider {
        model: "inside-success-model".to_string(),
        provider_type: ProviderType::Local,
        responses: Mutex::new(VecDeque::from([successful_test_response("inside answer")])),
    });
    let inside = managed_for_provider(
        &inside_name,
        inside_provider,
        Arc::clone(&memory),
        Vec::new(),
    )
    .await;
    let inside_requests = Arc::clone(&inside.request_count);

    let outside_provider: Arc<dyn LLMProvider> = Arc::new(TestProvider {
        model: "outside-success-model".to_string(),
        provider_type: ProviderType::Local,
        responses: Mutex::new(VecDeque::from([successful_test_response("outside answer")])),
    });
    let outside = managed_for_provider(
        &outside_name,
        outside_provider,
        Arc::clone(&memory),
        Vec::new(),
    )
    .await;
    let outside_requests = Arc::clone(&outside.request_count);

    let pool = consult_test_pool(
        Arc::clone(&memory),
        HashMap::from([
            (requested_name.clone(), requested),
            (inside_name.clone(), inside),
            (outside_name.clone(), outside),
        ]),
        requested_name.clone(),
    );
    let session = format!("consult-success-session-{suffix}");
    memory
        .create_session(session.clone(), SessionMetadata::new())
        .await
        .unwrap();

    let (selected, trajectory) = pool
        .run_to_trajectory_consult(
            session,
            "what should I do?",
            "consult",
            None,
            Some(&requested_name),
            &[],
            &shared::command_policy::CommandPolicy::default(),
            shared::command_policy::NetworkPolicy::default(),
            config::ApprovalPolicy::Unattended,
            None,
            TEST_BUILTIN_TOOLS,
            crate::activity::ActivityEmitter::none(),
            None,
            None,
        )
        .await
        .unwrap();

    assert_eq!(selected, requested_name);
    assert_eq!(trajectory.status, "completed");
    assert_eq!(
        trajectory.final_response.as_deref(),
        Some("requested answer")
    );
    assert_eq!(requested_requests.load(Ordering::Relaxed), 1);
    assert_eq!(inside_requests.load(Ordering::Relaxed), 0);
    assert_eq!(outside_requests.load(Ordering::Relaxed), 0);
    let breaker = shared::failover::global();
    let (_, promoted) = breaker.promote_recent_success(&[requested_name]);
    assert_eq!(
        promoted, None,
        "the consult broker records completed success once from the returned result"
    );
}
