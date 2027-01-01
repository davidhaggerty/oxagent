use crate::{
    ActiveRunLight, Agent, GenerationOverrides, OxLoopEventSink, RunBindings, RunState,
    TrajectoryRecord, SESSION_PROJECT_ROOT_KEY,
};
use llm_providers::{ChatMessage, LLMProvider, ProviderAgentConfig, ProviderType};
use memory::Store;
use serde::Serialize;
use shared::command_policy::{CommandPolicy, NetworkPolicy};
use shared::error::{Error, Result};
use shared::types::{
    AgentCommandApproval, AgentResponse as SharedAgentResponse, MessageAttachment, SessionId,
    SessionMetadata,
};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
// The pinned-agent registry is a std mutex, not the tokio one: its critical
// sections never straddle an `.await` (lookup, insert, nothing else), so a send
// must never fail because a concurrent send held the lock. Lock poisoning is
// recovered from rather than panicked on — a poisoned pin map is a stale cache
// and the fix is to rebuild the entry, not to fail the run.
use std::sync::Mutex as StdMutex;
use tokio::sync::Mutex;
use tools::ToolCatalog;
use uuid::Uuid;

// Adaptive-routing and name-resolution helpers live in their own modules;
// the `impl AgentPool` dispatch and resolution methods call into them.
use crate::fleet::routing::ladder_exhausted;
use crate::resolve::{normalize_agent_match_key, unique_match};
use crate::routing::{
    fallback_eligible, model_route_score, provider_label, route_context, scoped_benchmark_config,
    scoped_consult_config, scoped_swarm_config, RouteTask,
};

pub const SESSION_AGENT_KEY: &str = "oxagent.agent";
pub const AUTO_AGENT_ID: &str = "auto";

/// One dispatch failure's breaker bookkeeping: a fallback-eligible error
/// trips the profile's breaker entry, and a usage-window refusal
/// additionally parks the profile for the quota TTL — the provider's usage
/// window outlives the breaker by hours, and re-dispatching into it is the
/// overnight churn the quota-aware ladder exists to stop.
fn record_dispatch_failure(error: &shared::Error, profile: &str, fallback_eligible: bool) {
    if !fallback_eligible {
        return;
    }
    let breaker = shared::failover::global();
    breaker.record_failure(profile);
    if error.is_quota_limit() {
        breaker.record_quota_park(profile);
    } else if error.is_parked_auth() {
        // A rejected credential is as stable as a spent window: the profile
        // re-enters the same refusal until the operator fixes the key.
        breaker.record_auth_park(profile);
    }
}

/// Separates the connection id from the model name in a model pin.
const PIN_SEPARATOR: &str = "::";

/// Split a connection-scoped model pin into `(connection, model)`.
///
/// A pin is `<connection>::<model>` — the operator picked a model straight off
/// a connection's discovered catalog. It names a MODEL only: the connection
/// supplies the endpoint, the key and the transport, so a pin cannot route a
/// run at some other host or read some other secret. `None` means "not a pin",
/// and the caller resolves it as a profile instead.
pub fn parse_pin(selector: &str) -> Option<(&str, &str)> {
    let (connection, model) = selector.split_once(PIN_SEPARATOR)?;
    let connection = connection.trim();
    let model = model.trim();
    if connection.is_empty() || model.is_empty() {
        return None;
    }
    // The model rides into the provider name and the run label, so a control
    // character in it is a corrupt request, not a model name.
    if model.chars().any(char::is_control) {
        return None;
    }
    Some((connection, model))
}

/// The profile a pin is synthesised through: the connection owns the endpoint,
/// key and transport, and this profile layers on nothing but the chosen model.
///
/// Deserialized rather than field-by-field so every field an operator may omit
/// from a hand-written profile inherits the SAME default here — adding a
/// `ProviderConfig` field needs no change to this function.
fn synthesized_profile(name: &str, connection: &str, model: &str) -> Result<ProviderAgentConfig> {
    Ok(serde_json::from_value(serde_json::json!({
        "name": name,
        "connection": connection,
        "provider": { "model": model },
    }))?)
}

/// Lock the pinned-agent registry. Never held across an `.await`; poisoning is
/// recovered from rather than panicked on, since a poisoned pin map is a stale
/// cache and the fix is to rebuild the entry, not to fail the run.
fn locked_pins(
    pins: &StdMutex<HashMap<String, ManagedAgent>>,
) -> std::sync::MutexGuard<'_, HashMap<String, ManagedAgent>> {
    pins.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[derive(Clone)]
pub struct AgentPool {
    agents: Arc<HashMap<String, ManagedAgent>>,
    default_agent: Option<String>,
    /// Whether the default-chat `auto` heuristic routes at all. Folded from
    /// the removed `[multi_agent.routing] enabled` into `[brain_router]
    /// enabled` — one routing surface: disabling Auto mode disables the
    /// chat-side heuristic too (the explicit per-session agent selection is
    /// unaffected).
    routing_enabled: bool,
    /// Prefer local providers when the heuristic scores candidates
    /// (`[brain_router] prefer_local` — the single copy of the knob).
    prefer_local: bool,
    health_cache: Arc<Mutex<HashMap<String, CachedHealth>>>,
    /// Agents built ON DEMAND for a connection-scoped pin
    /// (`<connection>::<model>`): a model the operator picked straight off a
    /// connection's discovered catalog, with no saved profile behind it.
    ///
    /// Kept apart from `agents` because that map is the configured-profiles
    /// set, built once and immutable, whereas a pin arrives at run time and
    /// must still resolve on every later send of the same thread — so each
    /// distinct pin is built ONCE here and reused (see `ensure_pinned_agent`).
    pinned_agents: Arc<StdMutex<HashMap<String, ManagedAgent>>>,
    /// Retained because synthesising a pin needs the resolved config and a
    /// memory store, and neither outlives pool construction.
    base_config: Arc<config::Config>,
    /// The store handed to synthesised pins. Configured agents each hold their
    /// own; a pin needs one at synthesis time.
    pinned_memory: Arc<Store>,
    /// The unfiltered catalog pool agents were built from — the base a pin
    /// filters for its role, so a pinned run carries the same tool surface as
    /// a profile-backed one.
    pin_catalog: Arc<ToolCatalog>,
    /// Pool-built shadow-gates provider, shared by pinned agents too.
    pin_shadow_decision: Option<Arc<dyn shared::decisions::DecisionProvider>>,
}

#[derive(Debug, Clone)]
struct CachedHealth {
    checked_at: chrono::DateTime<chrono::Utc>,
    healthy: bool,
}

/// Which seat a pooled turn occupies. The profile's role (`big`/`small`) is a
/// usage-time preference; the seat is the job this run is doing. The planner
/// seat owns the delegation surface (plan mode plus the session-gated swarm
/// tools, never `consult`) regardless of the profile's role, so any profile
/// can lead a swarm. Every other run uses the profile seat.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AgentSeat {
    #[default]
    Profile,
    Planner,
}

#[derive(Clone)]
struct ManagedAgent {
    name: String,
    model: String,
    provider_name: String,
    provider_type: ProviderType,
    base_url: String,
    fallback_providers: Vec<String>,
    /// Mirrors the persisted `ProviderConfig::secret_configured` flag at build
    /// time. Surfaced in fleet status so the UI can show "auth configured"
    /// without resolving the key on the poll path (see `health_check`'s
    /// keychain-free contract).
    secret_configured: bool,
    max_iterations: Arc<AtomicUsize>,
    compact_mode: bool,
    /// Whether the backing model accepts image inputs. Auto routing uses this
    /// (instead of guessing from the model name) to pick a provider for image
    /// turns. Mirrors `ProviderConfig::vision`.
    vision: bool,
    runtime_config: Arc<config::Config>,
    memory: Arc<Store>,
    provider: Arc<dyn LLMProvider>,
    /// The profile-seat catalog: the role-filtered surface the profile's
    /// ordinary chat/Auto turns use.
    tool_catalog: Arc<ToolCatalog>,
    agent: Arc<Agent>,
    /// The planner-seat agent built on the planner surface (shares `agent`
    /// when the profile is already Big).
    planner_agent: Arc<Agent>,
    request_count: Arc<AtomicU64>,
    /// Pool-built shadow-gates provider (built once in
    /// `from_config_internal`, shared by every agent and scoped rebuild).
    shadow_decision: Option<Arc<dyn shared::decisions::DecisionProvider>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FleetAgentStatus {
    pub id: String,
    pub model: String,
    pub provider_name: String,
    pub provider_type: ProviderType,
    pub base_url: String,
    pub fallback_providers: Vec<String>,
    pub request_count: u64,
    /// Reachability of the provider endpoint (unauthenticated probe — see
    /// `LLMProvider::health_check`). `true` means the host responded; it does
    /// NOT imply authentication is set up.
    pub health: bool,
    /// Whether an API key is configured for this provider. Derived from the
    /// persisted `ProviderConfig::secret_configured` flag — never resolves the
    /// key. A cloud provider can be `health: false` (unauthenticated probe 401'd)
    /// yet `auth_configured: true`; the UI composes both into a single status.
    pub auth_configured: bool,
    pub health_checked_at: Option<chrono::DateTime<chrono::Utc>>,
    pub is_default: bool,
}

struct ExecutionTarget {
    selected: Option<String>,
    agent: Arc<Agent>,
}

impl AgentPool {
    #[cfg(any(test, feature = "test-support"))]
    pub async fn from_config(base_config: Arc<config::Config>, memory: Arc<Store>) -> Result<Self> {
        Self::from_config_internal(base_config, memory, None).await
    }

    /// Build a pool whose agents use the immutable tool catalog pinned by the
    /// current runtime generation. Role-specific tools are filtered before
    /// each agent receives its catalog.
    pub async fn from_config_with_catalog(
        base_config: Arc<config::Config>,
        memory: Arc<Store>,
        catalog: Arc<ToolCatalog>,
    ) -> Result<Self> {
        Self::from_config_internal(base_config, memory, Some(catalog)).await
    }

    /// The config snapshot this pool was built under (every managed agent
    /// carries the same one). Lets callers that already hold the pool — the
    /// benchmark runners — bind config-derived behavior without threading a
    /// config parameter through the whole spawn chain. `None` only for an
    /// empty pool.
    pub fn shared_config(&self) -> Option<Arc<config::Config>> {
        self.agents
            .values()
            .next()
            .map(|agent| Arc::clone(&agent.runtime_config))
    }

    async fn from_config_internal(
        base_config: Arc<config::Config>,
        memory: Arc<Store>,
        catalog: Option<Arc<ToolCatalog>>,
    ) -> Result<Self> {
        let catalog = catalog.unwrap_or_else(|| {
            Arc::new(
                tools::ToolCatalogBuilder::new()
                    .register_builtins(&base_config.tools)
                    .build(),
            )
        });
        // The shadow-gates decision provider: built ONCE per pool —
        // a sidecar handshake must not run per agent. Unbound slot or a
        // failed build disables shadowing; gates behave exactly as before.
        let shadow_decision = match base_config
            .decision
            .slots
            .get("shadow_gates")
            .and_then(|name| base_config.decision.providers.get(name))
        {
            Some(provider_config) => {
                match llm_providers::build_decision_provider(
                    provider_config,
                    &base_config.agent.workspace,
                )
                .await
                {
                    Ok(provider) => Some(provider),
                    Err(error) => {
                        tracing::warn!(
                            %error,
                            "shadow_gates decision provider failed to build; \
                             completion-gate shadow disabled"
                        );
                        None
                    }
                }
            }
            None => None,
        };
        let mut agents = HashMap::new();
        for (key, agent_config) in &base_config.multi_agent.agents {
            let managed = Self::build_managed(
                Arc::clone(&base_config),
                Arc::clone(&memory),
                key,
                agent_config,
                catalog.as_ref(),
                shadow_decision.clone(),
            )
            .await?;
            agents.insert(key.clone(), managed);
        }
        if agents.is_empty() {
            return Err(Error::Agent(
                "No provider profiles configured under multi_agent.agents".to_string(),
            ));
        }

        let default_agent = base_config
            .multi_agent
            .default_agent
            .clone()
            .ok_or_else(|| Error::Agent("No default agent configured".to_string()))?;

        Ok(Self {
            agents: Arc::new(agents),
            default_agent: Some(default_agent),
            routing_enabled: base_config.brain_router.enabled,
            prefer_local: base_config.brain_router.prefer_local,
            health_cache: Arc::new(Mutex::new(HashMap::new())),
            pinned_agents: Arc::new(StdMutex::new(HashMap::new())),
            pin_catalog: Arc::clone(&catalog),
            pin_shadow_decision: shadow_decision,
            base_config,
            pinned_memory: memory,
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn from_test_provider(
        base_config: Arc<config::Config>,
        memory: Arc<Store>,
        provider: Arc<dyn LLMProvider>,
    ) -> Result<Self> {
        Self::from_named_test_provider(base_config, memory, "default", provider).await
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn from_named_test_provider(
        base_config: Arc<config::Config>,
        memory: Arc<Store>,
        profile: &str,
        provider: Arc<dyn LLMProvider>,
    ) -> Result<Self> {
        let runtime_config = Arc::new(base_config.as_ref().clone());
        let provider_type = provider.provider_type();
        let tool_catalog = Arc::new(
            tools::ToolCatalogBuilder::new()
                .register_builtins(&base_config.tools)
                .build(),
        );
        let agent = Arc::new(
            Agent::new_with_catalog(
                Arc::clone(&runtime_config),
                Arc::clone(&provider),
                Arc::clone(&memory),
                (*tool_catalog).clone(),
                None,
            )
            .await?,
        );
        let managed = ManagedAgent {
            shadow_decision: None,
            name: "Default Agent".to_string(),
            model: provider.model().to_string(),
            provider_name: "test-provider".to_string(),
            provider_type,
            base_url: "http://127.0.0.1:9/v1".to_string(),
            fallback_providers: Vec::new(),
            secret_configured: false,
            max_iterations: Arc::new(AtomicUsize::new(base_config.agent.max_iterations)),
            compact_mode: base_config.agent.compact_mode,
            vision: false,
            runtime_config,
            memory: Arc::clone(&memory),
            tool_catalog: Arc::clone(&tool_catalog),
            agent: Arc::clone(&agent),
            planner_agent: agent,
            provider,
            request_count: Arc::new(AtomicU64::new(0)),
        };

        Ok(Self {
            agents: Arc::new(HashMap::from([(profile.to_string(), managed)])),
            default_agent: Some(profile.to_string()),
            routing_enabled: base_config.brain_router.enabled,
            prefer_local: base_config.brain_router.prefer_local,
            health_cache: Arc::new(Mutex::new(HashMap::new())),
            pinned_agents: Arc::new(StdMutex::new(HashMap::new())),
            pin_catalog: Arc::new(
                tools::ToolCatalogBuilder::new()
                    .register_builtins(&base_config.tools)
                    .build(),
            ),
            pin_shadow_decision: None,
            base_config,
            pinned_memory: memory,
        })
    }

    async fn build_managed(
        base_config: Arc<config::Config>,
        memory: Arc<Store>,
        _key: &str,
        agent_config: &ProviderAgentConfig,
        catalog: &ToolCatalog,
        shadow_decision: Option<Arc<dyn shared::decisions::DecisionProvider>>,
    ) -> Result<ManagedAgent> {
        // Resolve through the connection layer: a profile may reference a
        // reusable connection (endpoint + key + transport) under
        // `multi_agent.connections`, in which case the connection's fields
        // override the inline `provider` block's transport fields. A profile
        // with no `connection` resolves to its inline provider unchanged.
        let resolved_provider =
            agent_config.resolve_provider(&base_config.multi_agent.connections)?;
        let provider_type = resolved_provider
            .provider_type
            .unwrap_or_else(|| ProviderType::from_url(&resolved_provider.base_url));
        // Pass the secret *reference* — the key is resolved lazily on the
        // provider's first request. Resolving here would force every provider
        // in the pool to hit the OS keychain at startup (a prompt per keyring
        // entry), even for a single-agent benchmark run that never uses them.
        // The auth mode selects the constructor: a ChatGPT-plan profile rides
        // the subscription route with the sign-in credential store (and
        // refuses a second key source at construction), everything else
        // resolves an API-key secret per request.
        let provider = match resolved_provider.auth_mode {
            llm_providers::AuthMode::ChatGptSubscription => {
                llm_providers::create_subscription_provider(&agent_config.name, &resolved_provider)
                    .await?
            }
            llm_providers::AuthMode::ApiKey => {
                llm_providers::create_named_provider(
                    &agent_config.name,
                    provider_type,
                    &resolved_provider,
                    resolved_provider.api_key_ref.as_deref(),
                )
                .await?
            }
        };

        let runtime_config = Arc::new(Self::runtime_config(
            &base_config,
            &resolved_provider,
            agent_config,
        ));
        let tool_catalog = Arc::new(catalog.filtered(|name| match agent_config.role {
            llm_providers::AgentRole::Big => name != "consult",
            // Small Brain is Auto's executor, so it does not self-enter plan
            // mode (the planner already planned). The delegation family is
            // admitted by the per-session swarm gate for every role — a
            // Small-role profile can still lead a swarm when picked.
            llm_providers::AgentRole::Small => name != "enter_plan_mode",
        }));
        let planner_tool_catalog = match agent_config.role {
            llm_providers::AgentRole::Big => Arc::clone(&tool_catalog),
            llm_providers::AgentRole::Small => Arc::new(catalog.filtered(|name| name != "consult")),
        };
        let agent = Arc::new(
            Agent::new_with_catalog(
                Arc::clone(&runtime_config),
                Arc::clone(&provider),
                Arc::clone(&memory),
                (*tool_catalog).clone(),
                shadow_decision.clone(),
            )
            .await?,
        );
        let planner_agent = if Arc::ptr_eq(&tool_catalog, &planner_tool_catalog) {
            Arc::clone(&agent)
        } else {
            Arc::new(
                Agent::new_with_catalog(
                    Arc::clone(&runtime_config),
                    Arc::clone(&provider),
                    Arc::clone(&memory),
                    (*planner_tool_catalog).clone(),
                    shadow_decision.clone(),
                )
                .await?,
            )
        };

        Ok(ManagedAgent {
            shadow_decision,
            name: agent_config.name.clone(),
            model: provider.model().to_string(),
            provider_name: provider_label(
                &resolved_provider.base_url,
                provider_type,
                resolved_provider.api_mode,
            ),
            provider_type,
            base_url: resolved_provider.base_url.clone(),
            fallback_providers: resolved_provider.fallback_providers.clone(),
            secret_configured: resolved_provider.secret_configured,
            max_iterations: Arc::new(AtomicUsize::new(agent_config.behavior.max_iterations)),
            compact_mode: agent_config.behavior.compact_mode,
            vision: resolved_provider.vision,
            runtime_config,
            memory,
            provider,
            tool_catalog,
            agent,
            planner_agent,
            request_count: Arc::new(AtomicU64::new(0)),
        })
    }

    fn runtime_config(
        base_config: &config::Config,
        resolved_provider: &llm_providers::ProviderConfig,
        agent_config: &ProviderAgentConfig,
    ) -> config::Config {
        let mut runtime = base_config.clone();
        runtime.agent.model = resolved_provider.model.clone();
        runtime.agent.temperature = resolved_provider.temperature;
        runtime.agent.max_iterations = agent_config.behavior.max_iterations;
        runtime.agent.loop_config.max_turns = agent_config.behavior.max_iterations;
        runtime.agent.max_history_window = agent_config.behavior.max_history_window;
        runtime.agent.max_tool_output_chars = agent_config.behavior.max_tool_output_chars;
        if let Some(cap) = agent_config.behavior.turn_text_char_cap {
            runtime.agent.loop_config.turn_text_char_cap = cap;
        }
        runtime.agent.compact_mode = agent_config.behavior.compact_mode;
        runtime.agent.tool_use_policy = agent_config.behavior.tool_use_policy;
        runtime.agent.inline_images = agent_config.behavior.inline_images;
        runtime.agent.system_prompt_ids = agent_config.behavior.system_prompt_ids.clone();
        runtime.agent.resolved_system_prompt = agent_config.behavior.resolved_system_prompt.clone();
        // Context-window resolution: an explicit
        // per-profile value beats the built-in model catalog, which beats the
        // global `[agent.loop]` default. Without this every profile would
        // budget against the flat global window — a 1M-context DeepSeek flash
        // would compact as if it had 32k.
        if let Some(window) = agent_config
            .behavior
            .context_window_tokens
            .or_else(|| shared::model_catalog::context_window_tokens_for(&resolved_provider.model))
        {
            tracing::info!(
                agent = %agent_config.name,
                model = %resolved_provider.model,
                context_window_tokens = window,
                source = if agent_config.behavior.context_window_tokens.is_some() { "profile" } else { "model_catalog" },
                "resolved per-model context window"
            );
            runtime.agent.loop_config.context_window_tokens = window;
        }
        runtime
    }

    /// The single chokepoint every agent lookup goes through — configured
    /// profiles first, then pins. Returns a handle, so the caller never holds a
    /// borrow into either map while a pin is being inserted.
    /// The worker profile's own iteration budget (`0` = the profile records no
    /// preference). The swarm's child cap asks for it so a model's configured
    /// budget outranks the session ceiling it would otherwise inherit.
    pub fn profile_iteration_cap(&self, agent_name: &str) -> usize {
        self.managed(agent_name)
            .map(|managed| {
                managed
                    .max_iterations
                    .load(std::sync::atomic::Ordering::Relaxed)
            })
            .unwrap_or(0)
    }

    fn managed(&self, agent_name: &str) -> Result<ManagedAgent> {
        if let Some(agent) = self.agents.get(agent_name) {
            return Ok(agent.clone());
        }
        if let Some(agent) = locked_pins(&self.pinned_agents).get(agent_name).cloned() {
            return Ok(agent);
        }
        Err(match parse_pin(agent_name) {
        Some((connection, _)) => Error::Agent(format!(
            "Model pin '{}' names connection '{}', but that pin has not been picked in this session",
            agent_name, connection
        )),
        None => Error::Agent(format!("Unknown agent '{}'", agent_name)),
    })
    }

    pub fn provider_for(&self, agent_name: &str) -> Result<Arc<dyn LLMProvider>> {
        Ok(Arc::clone(&self.managed(agent_name)?.provider))
    }

    pub fn default_agent_name(&self) -> Option<&str> {
        self.default_agent.as_deref()
    }

    pub fn has_saved_profiles(&self) -> bool {
        !self.agents.is_empty()
    }

    pub fn agent_names(&self) -> Vec<String> {
        let mut names = self.agents.keys().cloned().collect::<Vec<_>>();
        names.sort();
        names
    }

    pub fn resolve_name(&self, requested: Option<&str>) -> Result<Option<String>> {
        let requested = requested
            .map(str::trim)
            .filter(|value| !value.is_empty() && *value != AUTO_AGENT_ID);
        match requested {
            Some(agent_name) => self.resolve_saved_agent_name(agent_name).map(Some),
            None => Ok(self.default_agent.clone()),
        }
    }

    pub fn resolve_agent_selector(&self, requested: Option<&str>) -> Result<Option<String>> {
        let Some(requested) = requested.map(str::trim).filter(|value| !value.is_empty()) else {
            return Ok(None);
        };
        if requested == AUTO_AGENT_ID {
            Ok(Some(AUTO_AGENT_ID.to_string()))
        } else {
            self.resolve_saved_agent_name(requested).map(Some)
        }
    }

    fn resolve_saved_agent_name(&self, requested: &str) -> Result<String> {
        if self.agents.contains_key(requested) {
            return Ok(requested.to_string());
        }

        let exact = self.matching_saved_agent_ids(requested, |candidate, requested| {
            candidate.eq_ignore_ascii_case(requested)
        });
        if let Some(id) = unique_match(exact, requested)? {
            return Ok(id);
        }

        let normalized_requested = normalize_agent_match_key(requested);
        let normalized = self.matching_saved_agent_ids(requested, |candidate, _| {
            normalize_agent_match_key(candidate) == normalized_requested
        });
        if let Some(id) = unique_match(normalized, requested)? {
            return Ok(id);
        }

        let fuzzy = self.matching_saved_agent_ids(requested, |candidate, _| {
            let normalized_candidate = normalize_agent_match_key(candidate);
            !normalized_requested.is_empty()
                && !normalized_candidate.is_empty()
                && (normalized_candidate.contains(&normalized_requested)
                    || normalized_requested.contains(&normalized_candidate))
        });
        if let Some(id) = unique_match(fuzzy, requested)? {
            return Ok(id);
        }

        // A pin is not a saved profile, so it never reaches profile matching:
        // it is canonical as written, and it resolves only while its connection
        // exists. A saved profile of the same name already returned above.
        if let Some(connection) = parse_pin(requested).map(|(connection, _)| connection) {
            return self.canonical_pin(requested, connection);
        }

        Err(Error::Agent(format!("Unknown agent '{}'", requested)))
    }

    /// Validate a pin and return it unchanged. The connection must exist: a pin
    /// naming a deleted connection says so in its error rather than falling
    /// through to `Unknown agent`, because "that connection is gone" is the
    /// answer the operator needs.
    fn canonical_pin(&self, requested: &str, connection: &str) -> Result<String> {
        if !self
            .base_config
            .multi_agent
            .connections
            .contains_key(connection)
        {
            return Err(Error::Agent(format!(
                "Model pin '{}' names connection '{}', which is not defined under multi_agent.connections",
                requested, connection
            )));
        }
        Ok(requested.to_string())
    }

    /// Materialise a connection-scoped pin: build the agent once and cache it
    /// for every later send of the same thread. Returns `true` when the selector
    /// was a pin (freshly built or already cached) and `false` when it is not a
    /// pin, so the caller resolves it as a profile instead.
    ///
    /// Call this on every path that accepts a selector, not only at pin time:
    /// the cache is in memory, so a restarted gateway re-encounters a thread's
    /// stored pin and must rebuild it rather than fail the send.
    pub async fn ensure_pinned_agent(&self, requested: Option<&str>) -> Result<bool> {
        let Some(selector) = requested.map(str::trim).filter(|value| !value.is_empty()) else {
            return Ok(false);
        };
        let Some((connection, model)) = parse_pin(selector) else {
            return Ok(false);
        };
        // A configured profile of the same name is a profile, not a pin.
        if self.agents.contains_key(selector) {
            return Ok(false);
        }
        if locked_pins(&self.pinned_agents).contains_key(selector) {
            return Ok(true);
        }
        self.canonical_pin(selector, connection)?;
        let profile = synthesized_profile(selector, connection, model)?;
        let managed = Self::build_managed(
            Arc::clone(&self.base_config),
            Arc::clone(&self.pinned_memory),
            selector,
            &profile,
            self.pin_catalog.as_ref(),
            self.pin_shadow_decision.clone(),
        )
        .await?;
        locked_pins(&self.pinned_agents).insert(selector.to_string(), managed);
        Ok(true)
    }

    fn matching_saved_agent_ids<F>(&self, requested: &str, matches: F) -> Vec<String>
    where
        F: Fn(&str, &str) -> bool,
    {
        let mut ids = self
            .agents
            .iter()
            .filter(|(id, agent)| {
                [id.as_str(), agent.name.as_str(), agent.model.as_str()]
                    .into_iter()
                    .any(|candidate| matches(candidate, requested))
            })
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        ids.sort();
        ids.dedup();
        ids
    }

    pub fn has_agent(&self, name: &str) -> bool {
        self.agents.contains_key(name)
    }

    pub async fn process_message(
        &self,
        session_id: SessionId,
        user_message: &str,
        channel: &str,
        user_id: Option<&str>,
        requested: Option<&str>,
    ) -> Result<(Option<String>, SharedAgentResponse)> {
        self.process_message_with_overrides(
            session_id,
            user_message,
            channel,
            user_id,
            requested,
            GenerationOverrides::default(),
        )
        .await
    }

    /// Run a turn against an immutable runtime generation binding. This is
    /// the host-facing path; extension handles are captured before dispatch
    /// and are not mutated on the shared agent pool.
    pub async fn process_message_with_bindings(
        &self,
        session_id: SessionId,
        user_message: &str,
        channel: &str,
        user_id: Option<&str>,
        requested: Option<&str>,
        bindings: RunBindings,
    ) -> Result<(Option<String>, SharedAgentResponse)> {
        self.process_message_with_bindings_and_overrides(
            session_id,
            user_message,
            channel,
            user_id,
            requested,
            bindings,
            GenerationOverrides::default(),
        )
        .await
    }

    /// Run a turn with immutable generation bindings and a scoped provider
    /// temperature override. The override never drops the run bindings, so a
    /// session-level generation setting cannot silently reintroduce pool-wide
    /// Consult or cancellation state.
    #[allow(clippy::too_many_arguments)]
    pub async fn process_message_with_bindings_and_overrides(
        &self,
        session_id: SessionId,
        user_message: &str,
        channel: &str,
        user_id: Option<&str>,
        requested: Option<&str>,
        bindings: RunBindings,
        overrides: GenerationOverrides,
    ) -> Result<(Option<String>, SharedAgentResponse)> {
        let mut walk = self.ladder_walk();
        let mut last_error = None;
        loop {
            let round_started = std::time::Instant::now();
            for (selected, managed) in self
                .execution_candidates(&session_id, requested, user_message, false)
                .await?
            {
                managed.request_count.fetch_add(1, Ordering::Relaxed);
                let route_context = route_context(&session_id, requested, &selected);
                let run_bindings = bindings.clone();
                let result = if !overrides.is_empty() {
                    let scoped = self.scoped_generation_agent(&managed, overrides).await?;
                    scoped
                        .process_message_with_bindings_and_route_context(
                            session_id.clone(),
                            user_message,
                            channel,
                            user_id,
                            Some(route_context),
                            run_bindings,
                            None,
                        )
                        .await
                } else {
                    managed
                        .agent
                        .process_message_with_bindings_and_route_context(
                            session_id.clone(),
                            user_message,
                            channel,
                            user_id,
                            Some(route_context),
                            run_bindings,
                            None,
                        )
                        .await
                };
                match result {
                    Ok(response) => {
                        shared::failover::global().record_success(&selected);
                        return Ok((Some(selected), response));
                    }
                    Err(error) => {
                        let eligible = fallback_eligible(&error);
                        // Provider-suspicion failures trip the profile's breaker
                        // entry, so the next round demotes it in the ladder;
                        // a usage-window refusal additionally parks the profile
                        // for the quota TTL — hours, not the breaker's minutes.
                        record_dispatch_failure(&error, &selected, eligible);
                        last_error = Some((selected, error));
                        if !eligible {
                            return Err(ladder_exhausted(&last_error));
                        }
                    }
                }
            }
            if !self
                .ladder_recycle(&mut walk, round_started.elapsed())
                .await
            {
                break;
            }
        }
        Err(ladder_exhausted(&last_error))
    }

    /// Run a turn to completion and return the full [`TrajectoryRecord`].
    /// Used by `oxagent run` so a container/eval
    /// driver receives the same durable record the swarm and consult paths
    /// consume; no second runtime is involved.
    #[allow(clippy::too_many_arguments)]
    pub async fn run_to_trajectory(
        &self,
        session_id: SessionId,
        user_message: &str,
        channel: &str,
        user_id: Option<&str>,
        requested: Option<&str>,
        emitter: crate::activity::ActivityEmitter,
        bindings: RunBindings,
    ) -> Result<(String, TrajectoryRecord)> {
        let mut walk = self.ladder_walk();
        let mut last_error = None;
        loop {
            let round_started = std::time::Instant::now();
            for (selected, managed) in self
                .execution_candidates(&session_id, requested, user_message, false)
                .await?
            {
                managed.request_count.fetch_add(1, Ordering::Relaxed);
                let route_context = route_context(&session_id, requested, &selected);
                let result = managed
                    .agent
                    .process_message_returning_trajectory_with_emitter_and_bindings(
                        session_id.clone(),
                        user_message,
                        &[],
                        channel,
                        user_id,
                        Some(route_context),
                        emitter.clone(),
                        Some(bindings.clone()),
                        None,
                    )
                    .await;
                match result {
                    Ok((_response, trajectory)) => {
                        shared::failover::global().record_success(&selected);
                        return Ok((selected, trajectory));
                    }
                    Err(error) => {
                        let eligible = fallback_eligible(&error);
                        // Provider-suspicion failures trip the profile's breaker
                        // entry, so the next round demotes it in the ladder;
                        // a usage-window refusal additionally parks the profile
                        // for the quota TTL — hours, not the breaker's minutes.
                        record_dispatch_failure(&error, &selected, eligible);
                        last_error = Some((selected, error));
                        if !eligible {
                            return Err(ladder_exhausted(&last_error));
                        }
                    }
                }
            }
            if !self
                .ladder_recycle(&mut walk, round_started.elapsed())
                .await
            {
                break;
            }
        }
        Err(ladder_exhausted(&last_error))
    }

    /// Run a turn with immutable generation bindings and a live activity
    /// emitter. Mirrors [`Self::process_message_with_bindings`] but threads an
    /// temperature override when `Some`. The override produces a scoped copy of
    /// the provider (via `with_temperature`) for the duration of the turn — the
    /// pooled provider is untouched. Mirrors the benchmark path's
    /// `temperature_override` handling. `None` reuses the pooled agent as-is.
    pub async fn process_message_with_overrides(
        &self,
        session_id: SessionId,
        user_message: &str,
        channel: &str,
        user_id: Option<&str>,
        requested: Option<&str>,
        overrides: GenerationOverrides,
    ) -> Result<(Option<String>, SharedAgentResponse)> {
        let mut walk = self.ladder_walk();
        let mut last_error = None;
        loop {
            let round_started = std::time::Instant::now();
            for (selected, managed) in self
                .execution_candidates(&session_id, requested, user_message, false)
                .await?
            {
                managed.request_count.fetch_add(1, Ordering::Relaxed);
                let route_context = route_context(&session_id, requested, &selected);
                let result = if !overrides.is_empty() {
                    let scoped = self.scoped_generation_agent(&managed, overrides).await?;
                    scoped
                        .process_message_with_route_context(
                            session_id.clone(),
                            user_message,
                            channel,
                            user_id,
                            Some(route_context),
                            None,
                        )
                        .await
                } else {
                    managed
                        .agent
                        .process_message_with_route_context(
                            session_id.clone(),
                            user_message,
                            channel,
                            user_id,
                            Some(route_context),
                            None,
                        )
                        .await
                };
                match result {
                    Ok(response) => {
                        shared::failover::global().record_success(&selected);
                        return Ok((Some(selected), response));
                    }
                    Err(error) => {
                        let eligible = fallback_eligible(&error);
                        // Provider-suspicion failures trip the profile's breaker
                        // entry, so the next round demotes it in the ladder;
                        // a usage-window refusal additionally parks the profile
                        // for the quota TTL — hours, not the breaker's minutes.
                        record_dispatch_failure(&error, &selected, eligible);
                        last_error = Some((selected, error));
                        if !eligible {
                            return Err(ladder_exhausted(&last_error));
                        }
                    }
                }
            }
            if !self
                .ladder_recycle(&mut walk, round_started.elapsed())
                .await
            {
                break;
            }
        }
        Err(ladder_exhausted(&last_error))
    }

    /// Build a one-turn `Agent` sharing the managed agent's config + memory but
    /// with its provider replaced by a scoped copy carrying the turn's
    /// generation overrides. Used by the per-session temperature and
    /// reasoning-effort override paths so the pooled provider is never
    /// mutated. Mirrors the scoped-agent construction in
    /// `process_benchmark_message`.
    async fn scoped_generation_agent(
        &self,
        managed: &ManagedAgent,
        overrides: GenerationOverrides,
    ) -> Result<Arc<Agent>> {
        let provider = match overrides.temperature {
            Some(temperature) => managed.provider.with_temperature(temperature),
            None => Arc::clone(&managed.provider),
        };
        let provider = match overrides.reasoning_effort {
            Some(effort) => provider.with_reasoning_effort(effort),
            None => provider,
        };
        Ok(Arc::new(
            Agent::new_with_catalog(
                Arc::clone(&managed.runtime_config),
                provider,
                Arc::clone(&managed.memory),
                (*managed.tool_catalog).clone(),
                managed.shadow_decision.clone(),
            )
            .await?,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn process_benchmark_message(
        &self,
        session_id: SessionId,
        user_message: &str,
        channel: &str,
        user_id: Option<&str>,
        requested: Option<&str>,
        allowed_tools: &[String],
        allowed_skills: &[String],
        additional_write_roots: &[String],
        hermetic_instructions: bool,
        command_policy: &shared::command_policy::CommandPolicy,
        network_policy: shared::command_policy::NetworkPolicy,
        temperature_override: Option<f32>,
        max_iterations: Option<i64>,
        turn_text_char_cap: Option<usize>,
        builtin_tool_names: &[&'static str],
        attachments: &[MessageAttachment],
        allow_tools_on_image_turns: bool,
        bindings: Option<RunBindings>,
    ) -> Result<(Option<String>, SharedAgentResponse)> {
        let mut walk = self.ladder_walk();
        let mut last_error = None;
        loop {
            let round_started = std::time::Instant::now();
            for (selected, managed) in self
                .execution_candidates(&session_id, requested, user_message, false)
                .await?
            {
                managed.request_count.fetch_add(1, Ordering::Relaxed);
                let route_context = route_context(&session_id, requested, &selected);
                // Apply the run-level temperature override by producing a scoped
                // copy of the provider. `None` reuses the provider as-is, so each
                // provider keeps its configured default temperature.
                let provider: Arc<dyn LLMProvider> = match temperature_override {
                    Some(temperature) => managed.provider.with_temperature(temperature),
                    None => Arc::clone(&managed.provider),
                };
                let catalog = managed
                    .tool_catalog
                    .filtered(|name| allowed_tools.iter().any(|allowed| allowed == name));
                let mut scoped_config = scoped_benchmark_config(
                    &managed.runtime_config,
                    allowed_tools,
                    allowed_skills,
                    additional_write_roots,
                    hermetic_instructions,
                    command_policy,
                    network_policy,
                    max_iterations.or_else(|| {
                        i64::try_from(managed.max_iterations.load(Ordering::Relaxed)).ok()
                    }),
                    builtin_tool_names,
                    !attachments.is_empty(),
                    allow_tools_on_image_turns,
                );
                if let Some(cap) = turn_text_char_cap {
                    scoped_config.agent.loop_config.turn_text_char_cap = cap;
                }
                let mut scoped = Agent::new_with_catalog(
                    Arc::new(scoped_config),
                    provider,
                    Arc::clone(&managed.memory),
                    catalog,
                    managed.shadow_decision.clone(),
                )
                .await?;
                // A cell publishes on the fleet's own sink: the transcript pane
                // watching this cell reads live `oxloop.event` frames, and a
                // scoped agent left with no sink persists its frames to
                // `agent_run_events` while streaming nothing — a live cell whose
                // transcript never moves past its opening snapshot.
                scoped.share_oxloop_event_sink(&managed.agent);
                // Same rule for the liveness rail: a cell's own turn has no
                // request-scoped activity sink, so it shares the pool's slot.
                scoped.share_activity_sink(&managed.agent);
                // The attachments path is used for both image (vision) and plain
                // text benchmark tasks: an empty slice is a no-op and routes the
                // same way the old text-only call did, while image attachments flow
                // through `prepare_multimodal_prompt` to reach a vision-capable
                // model.
                //
                // The cell runs through the streaming twin of the funnel so its
                // provider behavior matches a chat turn exactly: the model stream
                // is consumed chunk-by-chunk (a thinking provider that holds a
                // whole-response completion for minutes with no bytes flowing
                // hangs every scored cell on a profile that chats fine), the
                // bindings carry the cell's CancellationToken so a lost lease or
                // operator cancel interrupts the in-flight call mid-turn, and
                // the operator's post-run hook still fires on a terminal cell.
                let run_result = scoped
                    .process_message_with_attachments_and_route_context_and_bindings_streaming(
                        session_id.clone(),
                        user_message,
                        attachments,
                        channel,
                        user_id,
                        Some(route_context),
                        bindings.clone(),
                        None,
                    )
                    .await;
                match run_result {
                    Ok(response) => {
                        shared::failover::global().record_success(&selected);
                        return Ok((Some(selected), response));
                    }
                    Err(error) => {
                        let eligible = fallback_eligible(&error);
                        // Provider-suspicion failures trip the profile's breaker
                        // entry, so the next dispatch demotes it in the ladder;
                        // a usage-window refusal additionally parks the profile
                        // for the quota TTL — hours, not the breaker's minutes.
                        record_dispatch_failure(&error, &selected, eligible);
                        last_error = Some((selected, error));
                        if !eligible {
                            return Err(ladder_exhausted(&last_error));
                        }
                    }
                }
            }
            if !self
                .ladder_recycle(&mut walk, round_started.elapsed())
                .await
            {
                break;
            }
        }
        Err(ladder_exhausted(&last_error))
    }

    /// Run a Grug Swarm child agent to completion, returning the full
    /// trajectory. Unlike [`run_to_trajectory`], this uses
    /// [`scoped_swarm_config`] so the per-run approval policy is respected
    /// (not forced to `Unattended`). The operator's `command_policy` and
    /// `network_policy` are still passed through. The `emitter` forwards child
    /// activity (tool events, milestones) to the parent swarm UI.
    ///
    /// The turn is consumed through the streaming source, not a whole-response
    /// `chat` call: a thinking-style provider returns its reasoning only as
    /// stream deltas, so a child run on the whole-response path persisted
    /// tool rows with no thinking — the operator opening a finished child saw
    /// work in progress with its reasoning missing. Streaming also means a
    /// thinking provider that holds a whole-response completion for minutes is
    /// visibly working instead of silently parked.
    #[allow(clippy::too_many_arguments)]
    pub async fn run_to_trajectory_swarm(
        &self,
        session_id: SessionId,
        // Per-attempt run id for the child's audit rows. The orchestrator
        // mints a fresh uuid every attempt; persisting under it (instead of
        // the session id) keeps a resumed child from overwriting its first
        // attempt's `agent_runs` row — the ON CONFLICT upsert replaces
        // counters, so run_id reuse read as the run's metrics resetting
        // mid-flight. It also matches the
        // supervisor ticket the orchestrator already registered.
        child_run_id: &str,
        user_message: &str,
        channel: &str,
        user_id: Option<&str>,
        requested: Option<&str>,
        allowed_tools: &[String],
        command_policy: &shared::command_policy::CommandPolicy,
        network_policy: shared::command_policy::NetworkPolicy,
        approval_policy: config::ApprovalPolicy,
        max_iterations: Option<i64>,
        builtin_tool_names: &[&'static str],
        child_sandbox_mode: Option<&str>,
        // Whole-run read-only sandbox clamp (`RunBindings.sandbox_read_only`)
        // — `true` only for a shared-tree read-only Grug child, whose write
        // boundary is the sandbox clamp rather than an isolated worktree.
        sandbox_read_only: bool,
        emitter: crate::activity::ActivityEmitter,
        cancellation: Option<tokio_util::sync::CancellationToken>,
        pause: Option<shared::supervisor::RunPauseSignal>,
        wave_channel: Option<Arc<dyn tools::WaveChannel>>,
    ) -> Result<(String, TrajectoryRecord)> {
        let mut walk = shared::failover::RoundWalk::new(
            self.failover_round_policy(),
            std::time::Duration::MAX,
        );
        let mut last_error = None;
        loop {
            let round_started = std::time::Instant::now();
            for (selected, managed) in self
                .execution_candidates(&session_id, requested, user_message, false)
                .await?
            {
                managed.request_count.fetch_add(1, Ordering::Relaxed);
                let route_context = route_context(&session_id, requested, &selected);
                let catalog = managed
                    .tool_catalog
                    .filtered(|name| allowed_tools.iter().any(|allowed| allowed == name));
                // Crew per-worker thinking: resolve the child session's stamped
                // `oxagent.reasoning_effort` and scope it onto a provider copy —
                // the pooled provider is never mutated, and a session without the
                // stamp keeps its profile defaults.
                let reasoning_effort = managed
                    .memory
                    .get_session_metadata(&session_id)
                    .await
                    .as_ref()
                    .and_then(shared::types::reasoning_effort_override);
                let provider: Arc<dyn LLMProvider> = match reasoning_effort {
                    Some(effort) => managed.provider.with_reasoning_effort(effort),
                    None => Arc::clone(&managed.provider),
                };
                let scoped = Agent::new_with_catalog(
                    Arc::new(scoped_swarm_config(
                        &managed.runtime_config,
                        allowed_tools,
                        command_policy,
                        network_policy,
                        approval_policy,
                        max_iterations.or_else(|| {
                            i64::try_from(managed.max_iterations.load(Ordering::Relaxed)).ok()
                        }),
                        builtin_tool_names,
                        child_sandbox_mode,
                    )),
                    provider,
                    Arc::clone(&managed.memory),
                    catalog,
                    managed.shadow_decision.clone(),
                )
                .await?;
                // thread the parent swarm's CancellationToken
                // through a RunBindings so an operator cancel interrupts the
                // child's in-flight turn within one OxLoop iteration (the runner
                // polls cancel_rx every 50ms), instead of running to completion.
                // The supervisor's per-child pause signal rides the same bindings
                // so an operator pause holds the child between iterations.
                let bindings = match (cancellation.clone(), pause.clone(), wave_channel.clone()) {
                    (None, None, None) if !sandbox_read_only => None,
                    (cancellation, pause, wave_channel) => Some(RunBindings {
                        run_id: child_run_id.to_string(),
                        generation_id: 0,
                        cancellation: cancellation.unwrap_or_default(),
                        pause,
                        approval_broker: None,
                        swarm: None,
                        consult: None,
                        router_probe: None,
                        benchmark: None,
                        benchmark_control: None,
                        wave_channel,
                        approved_command_prefixes: Vec::new(),
                        // Mirror the scoped-config policy into the run bindings so
                        // no child-session metadata can outrank the orchestrator's
                        // chosen policy mid-run.
                        approval_policy_override: Some(approval_policy),
                        sandbox_read_only,
                    }),
                };
                match scoped
                    .process_message_returning_trajectory_streaming_with_emitter_and_bindings(
                        session_id.clone(),
                        user_message,
                        &[],
                        channel,
                        user_id,
                        Some(route_context),
                        emitter.clone(),
                        bindings,
                        None,
                    )
                    .await
                {
                    Ok((_response, trajectory)) => {
                        shared::failover::global().record_success(&selected);
                        return Ok((selected, trajectory));
                    }
                    Err(error) => {
                        let eligible = fallback_eligible(&error);
                        // Provider-suspicion failures trip the profile's breaker
                        // entry, so the next dispatch demotes it in the ladder;
                        // a usage-window refusal additionally parks the profile
                        // for the quota TTL — hours, not the breaker's minutes.
                        record_dispatch_failure(&error, &selected, eligible);
                        last_error = Some((selected, error));
                        if !eligible {
                            return Err(ladder_exhausted(&last_error));
                        }
                    }
                }
            }
            if !self
                .ladder_recycle(&mut walk, round_started.elapsed())
                .await
            {
                break;
            }
        }
        Err(ladder_exhausted(&last_error))
    }

    /// Run one Big-Brain consult turn for `requested` and capture its full
    /// trajectory. The inverse-direction sibling of
    /// [`run_to_trajectory_swarm`](Self::run_to_trajectory_swarm): that runs a
    /// Small-Brain child; this runs a Big-Brain child answering a Small Brain's
    /// `consult` tool call. Structurally identical — it scopes the Big Brain's
    /// builtin tools to the consult's access level (read-only or workspace-write,
    /// never `consult` itself — one level only), applies the per-run approval
    /// policy, and runs the turn to a trajectory so the Small Brain sees the Big
    /// Brain's full reasoning + tool steps, not just the final paragraph.
    ///
    /// The consult broker owns the approved Big-Brain roster and its failover
    /// walk, so this dispatch resolves exactly one target and never appends the
    /// profile's configured `fallback_providers` chain. Eligible failures are
    /// recorded once against that target; completed successes are observed by
    /// the broker from the returned result (a non-completed trajectory is not
    /// a provider-health success).
    ///
    /// Reuses [`scoped_swarm_config`] through [`scoped_consult_config`] — it
    /// is a generic scoped-config builder (allowed-tool filter + policy
    /// overlay + iteration cap), not swarm-specific despite its name; the
    /// consult wrapper additionally relaxes the tool-use policy to `Auto`
    /// (R31 — the consult-task template owns the answer contract).
    #[allow(clippy::too_many_arguments)]
    pub async fn run_to_trajectory_consult(
        &self,
        session_id: SessionId,
        user_message: &str,
        channel: &str,
        user_id: Option<&str>,
        requested: Option<&str>,
        allowed_tools: &[String],
        command_policy: &shared::command_policy::CommandPolicy,
        network_policy: shared::command_policy::NetworkPolicy,
        approval_policy: config::ApprovalPolicy,
        max_iterations: Option<i64>,
        builtin_tool_names: &[&'static str],
        emitter: crate::activity::ActivityEmitter,
        pause: Option<shared::supervisor::RunPauseSignal>,
        cancellation: Option<tokio_util::sync::CancellationToken>,
    ) -> Result<(String, TrajectoryRecord)> {
        let (selected, managed) = self
            .consult_execution_candidate(&session_id, requested, user_message)
            .await?;
        managed.request_count.fetch_add(1, Ordering::Relaxed);
        let route_context = route_context(&session_id, requested, &selected);
        let catalog = managed
            .tool_catalog
            .filtered(|name| allowed_tools.iter().any(|allowed| allowed == name));
        let scoped = Agent::new_with_catalog(
            Arc::new(scoped_consult_config(
                &managed.runtime_config,
                allowed_tools,
                command_policy,
                network_policy,
                approval_policy,
                max_iterations
                    .or_else(|| i64::try_from(managed.max_iterations.load(Ordering::Relaxed)).ok()),
                builtin_tool_names,
            )),
            Arc::clone(&managed.provider),
            Arc::clone(&managed.memory),
            catalog,
            managed.shadow_decision.clone(),
        )
        .await?;
        // An operator pause on the consult run holds the Big Brain between
        // iterations, exactly like any other supervised agent turn. The
        // cancellation token is the supervisor's, bound so a host abort
        // (consult timeout) or an operator cancel actually stops the loop
        // at its next boundary. Runs without supervisor-provided signals
        // stay unbounded (None bindings — the runner defaults them).
        let bindings = (pause.is_some() || cancellation.is_some()).then(|| RunBindings {
            run_id: session_id.clone(),
            generation_id: 0,
            cancellation: cancellation.clone().unwrap_or_default(),
            pause: pause.clone(),
            approval_broker: None,
            swarm: None,
            consult: None,
            router_probe: None,
            benchmark: None,
            benchmark_control: None,
            wave_channel: None,
            approved_command_prefixes: Vec::new(),
            // Same layering as the swarm child: the consult parent chose
            // this policy; a stale child-session override must not win.
            approval_policy_override: Some(approval_policy),
            sandbox_read_only: false,
        });
        match scoped
            .process_message_returning_trajectory_with_emitter_and_bindings(
                session_id.clone(),
                user_message,
                &[],
                channel,
                user_id,
                Some(route_context),
                emitter.clone(),
                bindings,
                None,
            )
            .await
        {
            Ok((_response, trajectory)) => Ok((selected, trajectory)),
            Err(error) => {
                let eligible = fallback_eligible(&error);
                // Provider-suspicion failures trip the profile's breaker
                // entry so the broker's next round demotes it; a usage-window
                // refusal additionally parks the profile for the quota TTL.
                record_dispatch_failure(&error, &selected, eligible);
                Err(error)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn process_message_with_attachments(
        &self,
        session_id: SessionId,
        user_message: &str,
        attachments: &[MessageAttachment],
        channel: &str,
        user_id: Option<&str>,
        requested: Option<&str>,
        origin: Option<&str>,
    ) -> Result<(Option<String>, SharedAgentResponse)> {
        self.process_message_with_attachments_and_overrides(
            session_id,
            user_message,
            attachments,
            channel,
            user_id,
            requested,
            GenerationOverrides::default(),
            origin,
        )
        .await
    }

    /// Like [`process_message_with_attachments`](Self::process_message_with_attachments)
    /// but applies a per-session temperature override when `Some`. Mirrors
    /// [`process_message_with_overrides`](Self::process_message_with_overrides).
    #[allow(clippy::too_many_arguments)]
    pub async fn process_message_with_attachments_and_overrides(
        &self,
        session_id: SessionId,
        user_message: &str,
        attachments: &[MessageAttachment],
        channel: &str,
        user_id: Option<&str>,
        requested: Option<&str>,
        overrides: GenerationOverrides,
        origin: Option<&str>,
    ) -> Result<(Option<String>, SharedAgentResponse)> {
        let mut walk = self.ladder_walk();
        let mut last_error = None;
        loop {
            let round_started = std::time::Instant::now();
            for (selected, managed) in self
                .execution_candidates(
                    &session_id,
                    requested,
                    user_message,
                    !attachments.is_empty(),
                )
                .await?
            {
                managed.request_count.fetch_add(1, Ordering::Relaxed);
                let route_context = route_context(&session_id, requested, &selected);
                let result = if !overrides.is_empty() {
                    let scoped = self.scoped_generation_agent(&managed, overrides).await?;
                    scoped
                        .process_message_with_attachments_and_route_context(
                            session_id.clone(),
                            user_message,
                            attachments,
                            channel,
                            user_id,
                            Some(route_context),
                            origin,
                        )
                        .await
                } else {
                    managed
                        .agent
                        .process_message_with_attachments_and_route_context(
                            session_id.clone(),
                            user_message,
                            attachments,
                            channel,
                            user_id,
                            Some(route_context),
                            origin,
                        )
                        .await
                };
                match result {
                    Ok(response) => {
                        shared::failover::global().record_success(&selected);
                        return Ok((Some(selected), response));
                    }
                    Err(error) => {
                        let eligible = fallback_eligible(&error);
                        // Provider-suspicion failures trip the profile's breaker
                        // entry, so the next dispatch demotes it in the ladder;
                        // a usage-window refusal additionally parks the profile
                        // for the quota TTL — hours, not the breaker's minutes.
                        record_dispatch_failure(&error, &selected, eligible);
                        last_error = Some((selected, error));
                        if !eligible {
                            return Err(ladder_exhausted(&last_error));
                        }
                    }
                }
            }
            if !self
                .ladder_recycle(&mut walk, round_started.elapsed())
                .await
            {
                break;
            }
        }
        Err(ladder_exhausted(&last_error))
    }

    /// Non-streaming attachment turn with immutable runtime bindings and an
    /// optional per-session temperature override.
    #[allow(clippy::too_many_arguments)]
    pub async fn process_message_with_attachments_and_bindings_and_overrides(
        &self,
        session_id: SessionId,
        user_message: &str,
        attachments: &[MessageAttachment],
        channel: &str,
        user_id: Option<&str>,
        requested: Option<&str>,
        bindings: RunBindings,
        overrides: GenerationOverrides,
        origin: Option<&str>,
    ) -> Result<(Option<String>, SharedAgentResponse)> {
        let mut walk = self.ladder_walk();
        let mut last_error = None;
        loop {
            let round_started = std::time::Instant::now();
            for (selected, managed) in self
                .execution_candidates(
                    &session_id,
                    requested,
                    user_message,
                    !attachments.is_empty(),
                )
                .await?
            {
                managed.request_count.fetch_add(1, Ordering::Relaxed);
                let route_context = route_context(&session_id, requested, &selected);
                let run_bindings = bindings.clone();
                let result = if !overrides.is_empty() {
                    let scoped = self.scoped_generation_agent(&managed, overrides).await?;
                    scoped
                        .process_message_with_attachments_and_bindings(
                            session_id.clone(),
                            user_message,
                            attachments,
                            channel,
                            user_id,
                            Some(route_context),
                            run_bindings,
                            origin,
                        )
                        .await
                } else {
                    managed
                        .agent
                        .process_message_with_attachments_and_bindings(
                            session_id.clone(),
                            user_message,
                            attachments,
                            channel,
                            user_id,
                            Some(route_context),
                            run_bindings,
                            origin,
                        )
                        .await
                };
                match result {
                    Ok(response) => {
                        shared::failover::global().record_success(&selected);
                        return Ok((Some(selected), response));
                    }
                    Err(error) => {
                        let eligible = fallback_eligible(&error);
                        // Provider-suspicion failures trip the profile's breaker
                        // entry, so the next dispatch demotes it in the ladder;
                        // a usage-window refusal additionally parks the profile
                        // for the quota TTL — hours, not the breaker's minutes.
                        record_dispatch_failure(&error, &selected, eligible);
                        last_error = Some((selected, error));
                        if !eligible {
                            return Err(ladder_exhausted(&last_error));
                        }
                    }
                }
            }
            if !self
                .ladder_recycle(&mut walk, round_started.elapsed())
                .await
            {
                break;
            }
        }
        Err(ladder_exhausted(&last_error))
    }

    /// Streaming variant of `process_message_with_attachments`: same fallback
    /// chain, but installs `token_sink` on each candidate agent before calling
    /// its `process_message_streaming` so content deltas flow to the caller.
    /// The sink is cleared on the managed agent after each attempt (success or
    /// fallback) so it doesn't leak into subsequent non-streaming runs.
    #[allow(clippy::too_many_arguments)]
    pub async fn process_message_streaming(
        &self,
        session_id: SessionId,
        user_message: &str,
        attachments: &[MessageAttachment],
        channel: &str,
        user_id: Option<&str>,
        requested: Option<&str>,
        activity_sink: crate::ActivitySink,
        origin: Option<&str>,
    ) -> Result<(Option<String>, SharedAgentResponse)> {
        self.process_message_streaming_with_bindings_and_overrides(
            session_id,
            user_message,
            attachments,
            channel,
            user_id,
            requested,
            activity_sink,
            None,
            GenerationOverrides::default(),
            origin,
        )
        .await
    }

    /// Streaming turn with immutable generation bindings. The activity sink
    /// and extension handles are both per-run, so concurrent sessions do not
    /// share mutable provider or Consult state.
    #[allow(clippy::too_many_arguments)]
    pub async fn process_message_streaming_with_bindings(
        &self,
        session_id: SessionId,
        user_message: &str,
        attachments: &[MessageAttachment],
        channel: &str,
        user_id: Option<&str>,
        requested: Option<&str>,
        activity_sink: crate::ActivitySink,
        bindings: RunBindings,
        origin: Option<&str>,
    ) -> Result<(Option<String>, SharedAgentResponse)> {
        self.process_message_streaming_with_bindings_and_overrides(
            session_id,
            user_message,
            attachments,
            channel,
            user_id,
            requested,
            activity_sink,
            Some(bindings),
            GenerationOverrides::default(),
            origin,
        )
        .await
    }

    /// Streaming variant of [`process_message_with_overrides`]: same scoped-
    /// provider override applied to the streaming path. `None` reuses the
    /// pooled agent as-is.
    #[allow(clippy::too_many_arguments)]
    pub async fn process_message_streaming_with_overrides(
        &self,
        session_id: SessionId,
        user_message: &str,
        attachments: &[MessageAttachment],
        channel: &str,
        user_id: Option<&str>,
        requested: Option<&str>,
        activity_sink: crate::ActivitySink,
        overrides: GenerationOverrides,
        origin: Option<&str>,
    ) -> Result<(Option<String>, SharedAgentResponse)> {
        self.process_message_streaming_with_bindings_and_overrides(
            session_id,
            user_message,
            attachments,
            channel,
            user_id,
            requested,
            activity_sink,
            None,
            overrides,
            origin,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn process_message_streaming_with_bindings_and_overrides(
        &self,
        session_id: SessionId,
        user_message: &str,
        attachments: &[MessageAttachment],
        channel: &str,
        user_id: Option<&str>,
        requested: Option<&str>,
        activity_sink: crate::ActivitySink,
        bindings: Option<RunBindings>,
        overrides: GenerationOverrides,
        origin: Option<&str>,
    ) -> Result<(Option<String>, SharedAgentResponse)> {
        self.process_message_streaming_with_bindings_with_seat(
            session_id,
            user_message,
            attachments,
            channel,
            user_id,
            requested,
            activity_sink,
            bindings,
            overrides,
            origin,
            AgentSeat::Profile,
        )
        .await
    }

    /// Streaming turn with immutable generation bindings in an explicit seat.
    /// The swarm launch runs its planner in [`AgentSeat::Planner`]; chat and
    /// Auto runs use the profile seat.
    #[allow(clippy::too_many_arguments)]
    pub async fn process_message_streaming_with_bindings_in_seat(
        &self,
        session_id: SessionId,
        user_message: &str,
        attachments: &[MessageAttachment],
        channel: &str,
        user_id: Option<&str>,
        requested: Option<&str>,
        activity_sink: crate::ActivitySink,
        bindings: RunBindings,
        origin: Option<&str>,
        seat: AgentSeat,
    ) -> Result<(Option<String>, SharedAgentResponse)> {
        self.process_message_streaming_with_bindings_with_seat(
            session_id,
            user_message,
            attachments,
            channel,
            user_id,
            requested,
            activity_sink,
            Some(bindings),
            GenerationOverrides::default(),
            origin,
            seat,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn process_message_streaming_with_bindings_with_seat(
        &self,
        session_id: SessionId,
        user_message: &str,
        attachments: &[MessageAttachment],
        channel: &str,
        user_id: Option<&str>,
        requested: Option<&str>,
        activity_sink: crate::ActivitySink,
        bindings: Option<RunBindings>,
        overrides: GenerationOverrides,
        origin: Option<&str>,
        seat: AgentSeat,
    ) -> Result<(Option<String>, SharedAgentResponse)> {
        let mut walk = self.ladder_walk();
        let mut last_error = None;
        loop {
            let round_started = std::time::Instant::now();
            for (selected, managed) in self
                .execution_candidates(
                    &session_id,
                    requested,
                    user_message,
                    !attachments.is_empty(),
                )
                .await?
            {
                managed.request_count.fetch_add(1, Ordering::Relaxed);
                let route_context = route_context(&session_id, requested, &selected);
                // The activity sink is threaded as a run parameter (not stored on
                // the shared Agent) so concurrent streaming runs on the same
                // pooled agent route to their own channels — no set/clear dance.
                let result = if !overrides.is_empty() {
                    let scoped = self.scoped_generation_agent(&managed, overrides).await?;
                    scoped
                        .process_message_streaming_with_bindings(
                            session_id.clone(),
                            user_message,
                            attachments,
                            channel,
                            user_id,
                            Some(route_context),
                            bindings.clone(),
                            Arc::clone(&activity_sink),
                            origin,
                        )
                        .await
                } else {
                    let seat_agent = match seat {
                        AgentSeat::Planner => &managed.planner_agent,
                        AgentSeat::Profile => &managed.agent,
                    };
                    seat_agent
                        .process_message_streaming_with_bindings(
                            session_id.clone(),
                            user_message,
                            attachments,
                            channel,
                            user_id,
                            Some(route_context),
                            bindings.clone(),
                            Arc::clone(&activity_sink),
                            origin,
                        )
                        .await
                };
                match result {
                    Ok(response) => {
                        shared::failover::global().record_success(&selected);
                        return Ok((Some(selected), response));
                    }
                    Err(error) => {
                        let eligible = fallback_eligible(&error);
                        // Provider-suspicion failures trip the profile's breaker
                        // entry, so the next dispatch demotes it in the ladder;
                        // a usage-window refusal additionally parks the profile
                        // for the quota TTL — hours, not the breaker's minutes.
                        record_dispatch_failure(&error, &selected, eligible);
                        last_error = Some((selected, error));
                        if !eligible {
                            return Err(ladder_exhausted(&last_error));
                        }
                    }
                }
            }
            if !self
                .ladder_recycle(&mut walk, round_started.elapsed())
                .await
            {
                break;
            }
        }
        Err(ladder_exhausted(&last_error))
    }

    pub async fn cancel_session(&self, session_id: &SessionId) -> bool {
        let mut cancelled = false;
        for agent in self.agents.values() {
            if agent.agent.cancel_session(session_id).await {
                cancelled = true;
            }
        }
        cancelled
    }

    pub async fn active_run(&self, session_id: &SessionId) -> Option<RunState> {
        for agent in self.agents.values() {
            if let Some(run) = agent.agent.active_run(session_id).await {
                return Some(run);
            }
        }
        None
    }

    /// The poll-shaped light view — same scan as `active_run`, mapping under
    /// each agent's read lock instead of cloning the run's history Vecs
    /// (F-DP-22's remaining half).
    pub async fn active_run_light(&self, session_id: &SessionId) -> Option<ActiveRunLight> {
        for agent in self.agents.values() {
            if let Some(light) = agent.agent.active_run_light(session_id).await {
                return Some(light);
            }
        }
        None
    }

    /// Boolean pool-level liveness check — short-circuits on the first agent
    /// with a live run, never cloning a `RunState` (F-DP-22).
    pub async fn has_active_run(&self, session_id: &SessionId) -> bool {
        for agent in self.agents.values() {
            if agent.agent.has_active_run(session_id).await {
                return true;
            }
        }
        false
    }

    pub async fn resolve_command_approval(
        &self,
        session_id: &SessionId,
        approval_id: &str,
        approved: bool,
        resolved_by: Option<String>,
        approved_prefix: Option<String>,
        answer: Option<String>,
    ) -> Result<Option<AgentCommandApproval>> {
        for agent in self.agents.values() {
            if let Some(approval) = agent
                .agent
                .resolve_command_approval(
                    session_id,
                    approval_id,
                    approved,
                    resolved_by.clone(),
                    approved_prefix.clone(),
                    answer.clone(),
                )
                .await?
            {
                return Ok(Some(approval));
            }
        }
        Ok(None)
    }

    /// Record an "always allow" command-prefix grant on every managed agent
    /// (see `Agent::remember_approved_prefix`). Called by the gateway resolve
    /// handler after it derives the arity prefix from the approved command.
    pub async fn remember_approved_prefix(&self, session_id: &str, prefix: String) {
        for agent in self.agents.values() {
            agent
                .agent
                .remember_approved_prefix(session_id, prefix.clone())
                .await;
        }
    }

    pub async fn clear_approved_prefixes(&self, session_id: &str) {
        for agent in self.agents.values() {
            agent.agent.clear_approved_prefixes(session_id).await;
        }
    }

    pub async fn set_oxloop_event_sink(&self, sink: Option<OxLoopEventSink>) {
        for agent in self.agents.values() {
            agent.agent.set_oxloop_event_sink(sink.clone()).await;
        }
    }

    /// Bind the fallback live-activity sink on every managed agent: the pool's
    /// cell turns route their liveness frames through it, and a chat send's
    /// request-scoped sink still wins on top.
    pub async fn set_activity_sink(&self, sink: Option<crate::activity::ActivitySink>) {
        for agent in self.agents.values() {
            agent.agent.set_activity_sink(sink.clone()).await;
        }
    }

    pub async fn inspect_context(
        &self,
        session_id: &str,
        message: &str,
        requested: Option<&str>,
    ) -> Result<(Option<String>, crate::ContextUsageReport)> {
        let target = self.execution_target(requested).await?;
        // The meter answers with the window the RUN budgets, which is not always
        // the pinned profile's own: a dispatch that landed on another provider
        // (failover, an autonomous roster, an adaptive route) ran against the
        // serving model's window, and reporting the pin's capacity made a
        // 1M-context run look as if it were compacting at 262k. The session's
        // most recent run row carries the profile that actually served, so that
        // is what the meter resolves — the pin answers only when no run exists.
        let serving = self.serving_agent_for_session(session_id).await;
        let meter = Self::meter_target(serving, target.selected.clone());
        let (name, agent) = match meter {
            Some(meter) if Some(meter.as_str()) != target.selected.as_deref() => {
                match self.managed(&meter) {
                    Ok(managed) => (Some(meter), Arc::clone(&managed.agent)),
                    Err(_) => (target.selected, target.agent),
                }
            }
            _ => (target.selected, target.agent),
        };
        Ok((
            name,
            agent
                .inspect_context(&session_id.to_string(), message)
                .await?,
        ))
    }

    /// Which profile the context meter answers with: the one that actually served
    /// the session's last run when it differs from the pin, else the pin's own
    /// resolution. Kept pure so the preference is pinned without a pool.
    fn meter_target(served: Option<String>, pinned: Option<String>) -> Option<String> {
        match served {
            Some(served) if Some(served.as_str()) != pinned.as_deref() => Some(served),
            _ => pinned,
        }
    }

    /// The profile that served this session's most recent run, from the durable
    /// `agent_runs` row. `None` when the store is not SQLite, the session has no
    /// run, or the run recorded no selection — every case where the pin's own
    /// resolution is the only answer available.
    async fn serving_agent_for_session(&self, session_id: &str) -> Option<String> {
        let runs = self
            .pinned_memory
            .list_agent_runs(&session_id.to_string(), 1, false)
            .await
            .ok()?;
        runs.first().and_then(|run| run.selected_agent.clone())
    }

    /// Produce a fresh LLM summary of a session's older (pre-window) history
    /// for the operator-triggered Compact path. Mirrors [`inspect_context`]'s
    /// single-agent (no failover) shape: compaction is best-effort and falls
    /// back to the preview digest inside [`Agent::summarize_history`], so there
    /// is no value in trying a second provider on failure. Returns
    /// `(selected_agent_name, summary)`.
    pub async fn summarize_history(
        &self,
        session_id: &str,
        window: usize,
        requested: Option<&str>,
    ) -> Result<(Option<String>, String)> {
        let target = self.execution_target(requested).await?;
        let summary = target
            .agent
            .summarize_history(&session_id.to_string(), window)
            .await?;
        Ok((target.selected, summary))
    }

    /// Write the session's older (pre-window) history verbatim into its
    /// workspace as a context archive, for the operator-triggered Compact
    /// path under `compaction_strategy = "archive"`. Same single-agent shape
    /// as [`summarize_history`]: the archive write is best-effort filesystem
    /// work with a preview-digest fallback inside
    /// [`crate::runner::Agent::archive_history`], so there is no failover
    /// worth doing. Returns `(summary, archive_written)`.
    pub async fn archive_history(
        &self,
        session_id: &str,
        window: usize,
        requested: Option<&str>,
    ) -> Result<(String, bool)> {
        let target = self.execution_target(requested).await?;
        target
            .agent
            .archive_history(&session_id.to_string(), window)
            .await
    }

    /// Invalidate the cached auto-compaction summary for `session_id` on every
    /// profile's agent. Called when a session is deleted/cleared so a reused
    /// session id never inherits the prior session's summary. Iterates all
    /// profiles because a session's history may have run under any of them;
    /// each `Agent::invalidate_compaction_cache` is a no-op when the session
    /// has no cached entry under that profile.
    /// Group-kill every live background job across every profile's agent,
    /// after one bounded grace. The shutdown-drain hook `Runtime::shutdown`
    /// calls inside the existing run-drain window.
    pub async fn drain_process_jobs(&self, grace: std::time::Duration) -> usize {
        let mut reaped = 0;
        for managed in self.agents.values() {
            reaped += managed.agent.drain_all_process_jobs(grace).await;
        }
        reaped
    }

    pub async fn invalidate_compaction_cache(&self, session_id: &str) {
        for managed in self.agents.values() {
            managed
                .agent
                .invalidate_compaction_cache(&session_id.to_string())
                .await;
        }
    }

    pub async fn planner_chat(
        &self,
        messages: &[ChatMessage],
        requested: Option<&str>,
    ) -> Result<(Option<String>, llm_providers::ChatResponse)> {
        let mut walk = self.ladder_walk();
        let mut last_error = None;
        loop {
            let round_started = std::time::Instant::now();
            for (selected, managed) in self
                .execution_candidates(&SessionId::new(), requested, "", false)
                .await?
            {
                managed.request_count.fetch_add(1, Ordering::Relaxed);
                match managed.provider.chat(messages, &[]).await {
                    Ok(response) => {
                        shared::failover::global().record_success(&selected);
                        return Ok((Some(selected), response));
                    }
                    Err(error) => {
                        let eligible = fallback_eligible(&error);
                        record_dispatch_failure(&error, &selected, eligible);
                        last_error = Some((selected, error));
                        if !eligible {
                            return Err(ladder_exhausted(&last_error));
                        }
                    }
                }
            }
            if !self
                .ladder_recycle(&mut walk, round_started.elapsed())
                .await
            {
                break;
            }
        }
        Err(ladder_exhausted(&last_error))
    }

    pub async fn statuses(&self) -> Vec<FleetAgentStatus> {
        self.statuses_cached(std::time::Duration::ZERO, true).await
    }

    pub async fn statuses_cached(
        &self,
        ttl: std::time::Duration,
        force_refresh: bool,
    ) -> Vec<FleetAgentStatus> {
        let mut statuses = Vec::new();
        for agent_name in self.agent_names() {
            if let Some(agent) = self.agents.get(&agent_name) {
                let health = self
                    .cached_health(&agent_name, agent, ttl, force_refresh)
                    .await;
                let cached = self.health_cache.lock().await.get(&agent_name).cloned();
                statuses.push(FleetAgentStatus {
                    id: agent_name.clone(),
                    model: agent.model.clone(),
                    provider_name: agent.provider_name.clone(),
                    provider_type: agent.provider_type,
                    base_url: agent.base_url.clone(),
                    fallback_providers: agent.fallback_providers.clone(),
                    request_count: agent.request_count.load(Ordering::Relaxed),
                    health,
                    auth_configured: agent.secret_configured,
                    health_checked_at: cached.map(|entry| entry.checked_at),
                    is_default: self.default_agent.as_deref() == Some(agent_name.as_str()),
                });
            }
        }
        statuses
    }

    pub async fn statuses_snapshot(&self) -> Vec<FleetAgentStatus> {
        let cache = self.health_cache.lock().await.clone();
        self.agent_names()
            .into_iter()
            .filter_map(|agent_name| {
                let agent = self.agents.get(&agent_name)?;
                let cached = cache.get(&agent_name);
                Some(FleetAgentStatus {
                    id: agent_name.clone(),
                    model: agent.model.clone(),
                    provider_name: agent.provider_name.clone(),
                    provider_type: agent.provider_type,
                    base_url: agent.base_url.clone(),
                    fallback_providers: agent.fallback_providers.clone(),
                    request_count: agent.request_count.load(Ordering::Relaxed),
                    health: cached.map(|entry| entry.healthy).unwrap_or(false),
                    auth_configured: agent.secret_configured,
                    health_checked_at: cached.map(|entry| entry.checked_at),
                    is_default: self.default_agent.as_deref() == Some(agent_name.as_str()),
                })
            })
            .collect()
    }

    async fn cached_health(
        &self,
        agent_name: &str,
        agent: &ManagedAgent,
        ttl: std::time::Duration,
        force_refresh: bool,
    ) -> bool {
        if !force_refresh {
            let cache = self.health_cache.lock().await;
            if let Some(entry) = cache.get(agent_name) {
                if chrono::Utc::now()
                    .signed_duration_since(entry.checked_at)
                    .to_std()
                    .unwrap_or_default()
                    < ttl
                {
                    return entry.healthy;
                }
            }
        }
        let healthy = agent.provider.health_check().await;
        self.health_cache.lock().await.insert(
            agent_name.to_string(),
            CachedHealth {
                checked_at: chrono::Utc::now(),
                healthy,
            },
        );
        healthy
    }
}

pub fn selected_agent(meta: Option<&SessionMetadata>) -> Option<String> {
    meta.and_then(|value| value.metadata.get(SESSION_AGENT_KEY))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
}

pub fn apply_selected_agent(meta: &mut SessionMetadata, selected: Option<&str>) {
    match selected.map(str::trim).filter(|value| !value.is_empty()) {
        Some(agent_name) => {
            meta.metadata.insert(
                SESSION_AGENT_KEY.to_string(),
                serde_json::Value::String(agent_name.to_string()),
            );
        }
        None => {
            meta.metadata.remove(SESSION_AGENT_KEY);
        }
    }
}

pub fn selected_project_root(meta: Option<&SessionMetadata>) -> Option<String> {
    meta.and_then(|value| value.metadata.get(SESSION_PROJECT_ROOT_KEY))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
}

mod routing;
mod sessions;

#[cfg(test)]
mod tests;
