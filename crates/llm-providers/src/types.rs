//! Types for configured LLM provider profiles.

use serde::{Deserialize, Serialize};
use shared::error::{Error, Result};
use std::collections::{BTreeMap, HashMap};

// Re-export ProviderType for external use
pub use crate::ProviderType;

fn default_true() -> bool {
    true
}

/// Configuration for a specific agent instance
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentConfig {
    /// Unique name for this agent
    pub name: String,
    /// Provider configuration
    pub provider: ProviderConfig,
    /// Agent behavior settings
    #[serde(default)]
    pub behavior: AgentBehaviorConfig,
    /// Grug Swarm role. Defaults to `Big` so every existing profile is a
    /// Big Brain unless explicitly marked `Small`. Big Brains receive the
    /// `swarm_spawn` tool when a `PoolOrchestrator` is wired at launch; small
    /// Brains (Grugs) are the worker children a Big Brain spawns, and never get
    /// the delegation tool.
    #[serde(default)]
    pub role: AgentRole,
    /// Optional reference to a reusable [`ConnectionConfig`] under
    /// `multi_agent.connections.<id>`. When set, the connection supplies the
    /// endpoint + API key + transport settings (`base_url`, `api_key_ref`,
    /// `provider_type`, `api_mode`, `request_options`, `timeout_seconds`,
    /// `max_retries`, `secret_configured`), and this profile layers on only its
    /// own `model`, `temperature`, `vision`, `fallback_providers`,
    /// `experimental_text_tool_protocol`, `reasoning_effort`,
    /// `thinking_style`, and `stream_output_char_cap`. This lets several profiles
    /// (e.g. `deepseek-pro` + `deepseek-flash`) share one provider and one key.
    ///
    /// When unset (the default), the inline [`ProviderConfig`] is used as-is —
    /// the legacy 1:1 provider-per-profile behavior, unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<String>,
    /// Whether `name` is the operator's own, or a [`derived_agent_name`] label
    /// tracking this profile's model. Populated by the runtime hydrator
    /// from the profile row and deliberately never serialized: the row is
    /// authoritative, and TOML has no say in it.
    #[serde(skip)]
    pub name_is_custom: bool,
    /// Whether the operator archived this profile — a model the upstream no
    /// longer serves, or a free tier that ended. An archived profile is not
    /// *offered*: the composer's picker lists it nowhere it could be chosen,
    /// and automatic selection (Auto's cohort, a swarm's default planner)
    /// skips it. It stays fully **resolvable**, so a thread pinned to it and
    /// every run, log, and artifact recorded against it keep working —
    /// archiving is a visibility latch, never a delete.
    ///
    /// Populated by the runtime hydrator from the profile row and deliberately
    /// never serialized: the row owns it, and TOML has no say in it (the same
    /// rule as `name_is_custom` — the archive route is the only writer).
    #[serde(skip)]
    pub archived: bool,
}

impl AgentConfig {
    /// Resolve this profile to a fully-populated [`ProviderConfig`].
    ///
    /// Resolution rules:
    /// - `connection` unset → return `self.provider` unchanged (today's
    ///   inline-provider behavior). Existing configs are byte-for-byte
    ///   unaffected.
    /// - `connection` set and found in `connections` → start from a clone of
    ///   the connection's fields, then overlay this profile's per-model fields
    ///   (`model`, `temperature`, `vision`, `fallback_providers`,
    ///   `experimental_text_tool_protocol`). The connection owns the key and
    ///   endpoint; the profile owns the model and behavior.
    /// - `connection` set but missing from `connections` → `Error::Config`
    ///   (dangling reference). This is caught by `Config::validate` at load and
    ///   reload, so a live runtime never observes it.
    pub fn resolve_provider(
        &self,
        connections: &HashMap<String, ConnectionConfig>,
    ) -> Result<ProviderConfig> {
        let Some(connection_id) = self.connection.as_deref() else {
            return Ok(self.provider.clone());
        };
        let connection = connections.get(connection_id).ok_or_else(|| {
            Error::Config(format!(
                "agent profile '{}' references connection '{}' which is not defined under multi_agent.connections",
                self.name, connection_id
            ))
        })?;
        // The connection owns the endpoint + key + transport; the profile layers
        // on its per-model fields (model, temperature, vision, fallback,
        // experimental_text_tool_protocol). A profile referencing a connection
        // must not also set a conflicting base_url/key on its inline provider —
        // the connection is authoritative for those.
        let subscription = connection.auth_mode == AuthMode::ChatGptSubscription;
        Ok(ProviderConfig {
            // A `chatgpt_subscription` connection IS the sign-in: profiles under
            // it ride the plan route on the Responses wire with no key of their
            // own, and the pinned public API root replaces whatever endpoint
            // they carry. The plan route forbids a second key source, so the
            // inherited subscription clears any inline key reference instead of
            // letting the constructor refuse the whole profile later.
            base_url: if subscription {
                crate::subscription::RESOURCE.to_string()
            } else {
                connection.base_url.clone()
            },
            api_key_ref: if subscription {
                None
            } else {
                connection.api_key_ref.clone()
            },
            model: self.provider.model.clone(),
            recover_leaked_tool_calls: self.provider.recover_leaked_tool_calls,
            temperature: self.provider.temperature,
            reasoning_effort: self
                .provider
                .reasoning_effort
                .or(connection.reasoning_effort),
            thinking_style: self.provider.thinking_style.or(connection.thinking_style),
            timeout_seconds: connection.timeout_seconds,
            max_retries: connection.max_retries,
            provider_type: connection.provider_type,
            // The plan token is accepted by the Responses endpoint only; the
            // constructor refuses any other wire, so the inheritance pins the
            // mode here where a stray save could not undo it.
            api_mode: if connection.api_mode == ApiMode::Disabled {
                ApiMode::Disabled
            } else if subscription {
                ApiMode::Responses
            } else {
                connection.api_mode
            },
            auth_mode: if subscription {
                AuthMode::ChatGptSubscription
            } else {
                self.provider.auth_mode
            },
            experimental_text_tool_protocol: self.provider.experimental_text_tool_protocol,
            vision: self.provider.vision,
            fallback_providers: self.provider.fallback_providers.clone(),
            request_options: connection.request_options.clone(),
            headers: connection.headers.clone(),
            stream_output_char_cap: self.provider.stream_output_char_cap,
            stream_stall_seconds: self.provider.stream_stall_seconds,
            secret_configured: connection.secret_configured,
        })
    }
}

/// Role an agent profile plays in Grug Swarm. Orthogonal to provider type — a
/// local or cloud model can be either role.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentRole {
    /// A Big Brain plans and delegates. Receives the delegation tool at launch
    /// when a `PoolOrchestrator` is wired. Existing profiles default to this.
    #[default]
    Big,
    /// A small Brain (Grug) — the worker child a Big Brain spawns. Never
    /// receives the delegation tool; resolved by name via `AgentPool::resolve_name`
    /// when the Big Brain calls `swarm_spawn`.
    Small,
}

/// The name an un-named profile shows: what it runs — `"deepseek-v4.1-flash"`;
/// empty when the profile has no model yet, which the caller labels with the
/// profile id. The name tracks the model, so a re-pointed profile renames
/// itself; operator-chosen names are kept as they are
/// (`AgentConfig::name_is_custom`). The role is deliberately not part of it:
/// switching a model between the two brain slots is a usage-time choice, and a
/// name that moved with it would rename a profile the operator just picked.
pub fn derived_agent_name(model: &str) -> String {
    model.trim().to_string()
}

/// Configuration for an LLM provider
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderConfig {
    /// Base URL for the API endpoint. Required for inline profiles; a profile
    /// that references a [`ConnectionConfig`] may leave this empty (the
    /// connection supplies it via [`AgentConfig::resolve_provider`]).
    #[serde(default)]
    pub base_url: String,
    /// Secret reference for the API key (for example keyring:oxmark/provider/main/api_key).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_ref: Option<String>,
    /// Model name to use
    pub model: String,
    /// Temperature for generation (0.0 - 2.0)
    #[serde(default = "default_temperature")]
    pub temperature: f32,
    /// Outbound reasoning ("thinking") level for this profile's model. `None`
    /// (the default) emits nothing — the request body stays byte-identical.
    /// The wire shape is chosen by the resolved [`ThinkingStyle`]; see
    /// `thinking::resolve_thinking_style`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<shared::ReasoningEffort>,
    /// Explicit thinking-control style pin. `None` resolves from the endpoint
    /// host, then the model-name prefix; `Some(ThinkingStyle::None)` suppresses
    /// emission even where detection would match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_style: Option<crate::ThinkingStyle>,
    /// Timeout in seconds
    #[serde(default = "default_timeout")]
    pub timeout_seconds: u64,
    /// Max retries on failure
    #[serde(default = "default_retries")]
    pub max_retries: u32,
    /// Provider type (auto-detected if not specified)
    #[serde(default)]
    pub provider_type: Option<ProviderType>,
    /// Opt in to leaked tool-call markup recovery for this profile: hosts
    /// that sometimes return the model's tool calls as inline tool-call
    /// markup in `content` instead of the structured `tool_calls` field
    /// get the markup
    /// parsed back into executable calls. Off everywhere by default — a host
    /// that never leaks gains nothing from it, and a false positive would
    /// execute markup the model wrote as documentation. This flag is the
    /// only gate for leaked-markup recovery.
    #[serde(default)]
    pub recover_leaked_tool_calls: bool,
    /// Provider wire protocol.
    #[serde(default)]
    pub api_mode: ApiMode,
    /// How this profile authenticates. `ApiKey` (the default) resolves
    /// `api_key_ref`; `ChatGptSubscription` signs in with the operator's
    /// ChatGPT plan and refuses a second key source. Profile-owned: it never
    /// inherits from a [`ConnectionConfig`], because choosing the credential
    /// store is a decision about the profile, not about the endpoint.
    #[serde(default)]
    pub auth_mode: AuthMode,
    /// Opt in to a text-only tool-call protocol for small local models whose
    /// native function calling is unreliable.
    #[serde(default)]
    pub experimental_text_tool_protocol: bool,
    /// Whether the backing model accepts image inputs (vision-capable). Auto
    /// routing uses this to pick a provider for image turns instead of guessing
    /// from the model name. Defaults to `false` (text-only).
    #[serde(default, skip_serializing_if = "is_false")]
    pub vision: bool,
    /// Explicit ordered failover profiles. Empty means no provider fallback.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fallback_providers: Vec<String>,
    /// Provider-specific request options passed by supported provider modes.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub request_options: BTreeMap<String, serde_json::Value>,
    /// Extra HTTP headers sent with every request to this provider. Values are
    /// literal strings (never secret references — auth stays harness-managed).
    /// Harness-computed headers (`Authorization` / `Content-Type`) always win
    /// over entries here, so a
    /// misconfigured map can add routing/attribution headers (`User-Agent`,
    /// `X-Title`, `HTTP-Referer`, tenant headers) but cannot break
    /// authentication or the wire encoding.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// Per-call streaming output budget for this profile, in emitted
    /// characters (content + reasoning + tool-call deltas). `None` (the
    /// default) keeps the built-in runaway guard at 1,000,000 chars; a value
    /// replaces it. Long-thinking models whose legitimate reasoning is
    /// counted against the budget are the raise case — the guard's whole job
    /// is bounding a degenerate loop, so a value this tight (below ~1,000)
    /// is rejected by `Config::validate`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_output_char_cap: Option<usize>,
    /// Per-profile stream-stall budget, in seconds: the longest a streaming
    /// response may go without a chunk that carries model output before the
    /// stream is declared dead (keep-alive bytes do not reset it — only real
    /// content does). `None` (the default) keeps the built-in 600 s budget;
    /// a value replaces it. Tight models that never legitimately pause are
    /// the lower case (a wedged OpenRouter upstream otherwise freezes the
    /// run for ten minutes per attempt); long-thinking models that pause
    /// minutes mid-reasoning must keep the default or raise it. Values below
    /// 30 are rejected by `Config::validate` — heartbeats plus scheduling
    /// jitter make anything tighter a false positive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_stall_seconds: Option<u64>,
    /// Non-secret status flag: whether the referenced API key is currently
    /// stored in the OS secret store. **Managed by OxAgent**, not user-authored
    /// — flipped to `true` after a successful keychain write, `false` after a
    /// delete. Read directly by UI/status projections so they never touch the
    /// keychain (see `secrets::secret_category_hint`). Never contains the key
    /// itself.
    #[serde(default, skip_serializing_if = "is_false")]
    pub secret_configured: bool,
}

fn is_false(value: &bool) -> bool {
    !value
}

/// A reusable provider connection: one endpoint + **one** API key + transport
/// settings, referenced by zero or more agent profiles via
/// [`AgentConfig::connection`].
///
/// This is the entity that lets several models (e.g. `deepseek-pro` and
/// `deepseek-flash`) live under a single provider and share a single stored
/// key, instead of each profile duplicating the endpoint and re-entering (or
/// re-aliasing) the key. A profile that references a connection contributes only
/// its own `model`, `temperature`, `vision`, `fallback_providers`,
/// `experimental_text_tool_protocol`, `reasoning_effort`, and `thinking_style`;
/// everything else comes from here.
///
/// The `secret_configured` flag follows the same write-driven metadata model as
/// [`ProviderConfig::secret_configured`]: flipped by OxAgent on key write/delete
/// and read directly by status projections so they never touch the OS keychain.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectionConfig {
    /// Optional display name shown in the UI (e.g. "DeepSeek"). The map key
    /// under `multi_agent.connections.<id>` is the canonical identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Base URL for the API endpoint.
    pub base_url: String,
    /// Secret reference for the API key, shared by every profile that points at
    /// this connection. One key per connection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_ref: Option<String>,
    /// How this connection authenticates. `api_key` (the default) resolves the
    /// shared API-key secret; `chatgpt_subscription` makes the connection the
    /// ChatGPT-plan sign-in itself — no key, the pinned public API root, and
    /// every profile under it rides the plan Responses route (the resolved
    /// credential story is the connection's, so profiles cannot fall back to
    /// a key).
    #[serde(default)]
    pub auth_mode: AuthMode,
    /// Outbound reasoning level — the connection-level default its profiles
    /// inherit when they don't set their own. `None` emits nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<shared::ReasoningEffort>,
    /// Explicit thinking-control style pin for this endpoint — the
    /// connection-level twin of [`ProviderConfig::thinking_style`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_style: Option<crate::ThinkingStyle>,
    /// Provider type (auto-detected from `base_url` if not specified).
    #[serde(default)]
    pub provider_type: Option<ProviderType>,
    /// Provider wire protocol.
    #[serde(default)]
    pub api_mode: ApiMode,
    /// Timeout in seconds.
    #[serde(default = "default_timeout")]
    pub timeout_seconds: u64,
    /// Max retries on failure.
    #[serde(default = "default_retries")]
    pub max_retries: u32,
    /// Provider-specific request options passed by supported provider modes.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub request_options: BTreeMap<String, serde_json::Value>,
    /// Extra HTTP headers sent with every request to this endpoint — the
    /// connection-level twin of [`ProviderConfig::headers`]. Every profile
    /// referencing the connection inherits the map via
    /// [`AgentConfig::resolve_provider`].
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// Non-secret status flag: whether the referenced API key is currently
    /// stored. Managed by OxAgent, not user-authored — see
    /// [`ProviderConfig::secret_configured`] for the full rationale.
    #[serde(default, skip_serializing_if = "is_false")]
    pub secret_configured: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiMode {
    #[default]
    ChatCompletions,
    Responses,
    /// A stored transport requiring explicit reconfiguration, never a wire.
    Disabled,
}

impl ApiMode {
    /// Stored and wire string form: the spelling TOML, the SQLite provider
    /// tables and the gateway payload all use. `disabled` is a stored state
    /// that refuses use, never a wire a request can be dispatched on.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ChatCompletions => "chat_completions",
            Self::Responses => "responses",
            Self::Disabled => "disabled",
        }
    }

    /// Every mode a request body can be built for. A new wire variant lands
    /// here or [`wire_mode_ordinal`] stops compiling — the mode's protocol
    /// spot for mid-run system text is a decision no constructor default can
    /// make for it.
    #[cfg(test)]
    pub(crate) const ALL: [ApiMode; 2] = [ApiMode::ChatCompletions, ApiMode::Responses];
}

/// Position of a mode in [`ApiMode::ALL`], as an exhaustive match: adding a
/// variant without a wire-shape decision fails the build rather than shipping
/// a mode whose mid-run system text nobody pinned. Test-only: [`ApiMode::ALL`]
/// excludes `Disabled`, so its arm is unreachable outside tests.
#[cfg(test)]
pub(crate) const fn wire_mode_ordinal(mode: ApiMode) -> usize {
    match mode {
        ApiMode::ChatCompletions => 0,
        ApiMode::Responses => 1,
        ApiMode::Disabled => panic!("disabled is not a wire mode"),
    }
}

/// How a profile authenticates. `ApiKey` (the default) resolves an API-key
/// secret per request; `ChatGptSubscription` rides the ChatGPT-plan Responses
/// route with the sign-in credential store and refuses a second key source —
/// a second key source is how a request silently moves onto separately
/// billed API usage.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMode {
    #[default]
    ApiKey,
    /// Named with the `chatgpt` camel segment collapsed: the value every
    /// surface (schema CHECK, runtime parser, gateway payload, CLI) spells
    /// `chatgpt_subscription`, so the serde name is pinned rather than
    /// derived.
    #[serde(rename = "chatgpt_subscription")]
    ChatGptSubscription,
}

// Interactive profile default: vendor reasoning models publish eval configs
// at temperature 1.0 and degrade under greedy decoding. Determinism is opted
// into per profile, per session, or per run.
fn default_temperature() -> f32 {
    1.0
}

fn default_timeout() -> u64 {
    60
}

fn default_retries() -> u32 {
    3
}

/// Agent behavior configuration — the per-profile overrides of the global
/// `[agent]` defaults (`max_iterations`, `max_history_window`,
/// `max_tool_output_chars`, `compact_mode`, `tool_use_policy`,
/// `inline_images`, `system_prompt_ids`). When a profile runs, its `behavior`
/// table replaces the corresponding `[agent]` values **wholesale** at pool
/// build (`AgentPool::runtime_config`); a key omitted from a partial
/// `[...behavior]` table takes the struct default here, not the `[agent]`
/// value — write the key explicitly if you want it set.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentBehaviorConfig {
    /// Max iterations per request
    #[serde(default = "default_max_iterations")]
    pub max_iterations: usize,
    /// Max history messages to include
    #[serde(default = "default_max_history")]
    pub max_history_window: usize,
    /// Max chars of tool output
    #[serde(default = "default_max_tool_output")]
    pub max_tool_output_chars: usize,
    /// Use short prompts (Tiny model mode) for weak local models.
    /// Off by default; context compaction is separate.
    #[serde(default)]
    pub compact_mode: bool,
    /// Contract for the first response on a workspace task. Off (`auto`) by
    /// default — the model decides whether a tool is needed; a profile opts
    /// in to challenge prose-only workspace work.
    #[serde(default)]
    pub tool_use_policy: ToolUsePolicy,
    /// Send images inline (multimodal models)
    #[serde(default = "default_true")]
    pub inline_images: bool,
    /// Ordered system-prompt asset IDs from SQLite. Multiple assets are
    /// composed in this order before the dynamic tool/context sections.
    #[serde(default)]
    pub system_prompt_ids: Vec<String>,
    /// Resolved prompt text populated by the runtime hydrator. It is never
    /// serialized or written back to SQLite; the catalog IDs are authoritative.
    #[serde(skip)]
    pub resolved_system_prompt: Option<String>,
    /// Explicit context window (tokens) for this profile's model. Beats the
    /// built-in model catalog and the global `[agent.loop]`
    /// `context_window_tokens`; unset means catalog-or-global resolution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window_tokens: Option<usize>,
    /// Per-model retained-text limit; unset inherits the agent loop default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_text_char_cap: Option<usize>,
}

impl Default for AgentBehaviorConfig {
    fn default() -> Self {
        Self {
            // One "unset" meaning on both the profile and `[agent]`
            // surfaces. `[agent.loop] max_turns` is a separate ceiling.
            max_iterations: DEFAULT_MAX_ITERATIONS,
            max_history_window: 40,
            max_tool_output_chars: 4000,
            compact_mode: false,
            tool_use_policy: ToolUsePolicy::default(),
            inline_images: true,
            system_prompt_ids: vec!["default".to_string()],
            resolved_system_prompt: None,
            context_window_tokens: None,
            turn_text_char_cap: None,
        }
    }
}

/// Controls whether OxLoop may finish a workspace task before taking a
/// concrete tool action. This is a policy, not a prompt heuristic: under the
/// required policy a workspace-action send carries the tool-use contract
/// line and a prose-only first response is held once. The wire `tool_choice`
/// is never constrained.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolUsePolicy {
    /// Let the model decide whether a tool is needed.
    #[default]
    Auto,
    /// Require a tool call on the first model response for a workspace task.
    RequiredForWorkspaceTasks,
}

/// The per-run turn ceiling a profile inherits when its `behavior` table omits
/// `max_iterations`. Generous on purpose: the completion gate, thrash
/// detection and compaction keep long runs healthy, so the cap is a runaway
/// backstop rather than a budget — and a run that stops on it costs the
/// operator a manual Continue, which is the friction the value is sized
/// against. Shared with the `[agent]` table's own default so the two config
/// surfaces cannot disagree about what "unset" means.
pub const DEFAULT_MAX_ITERATIONS: usize = 1234;

fn default_max_iterations() -> usize {
    DEFAULT_MAX_ITERATIONS
}

fn default_max_history() -> usize {
    40
}

fn default_max_tool_output() -> usize {
    4000
}

/// Multi-agent system configuration
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MultiAgentConfig {
    /// Version of the SQLite-only provider document contract.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_version: Option<u32>,
    /// All registered agents
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub agents: HashMap<String, AgentConfig>,
    /// Reusable provider connections keyed by id. A profile references one via
    /// [`AgentConfig::connection`]; the connection supplies the endpoint + key +
    /// transport, the profile supplies the model. Empty by default — omitted
    /// from serialized output when absent, so legacy configs are unchanged.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub connections: HashMap<String, ConnectionConfig>,
    /// Default agent name
    #[serde(default)]
    pub default_agent: Option<String>,
    /// Default agent for **project** sessions (those with a project root set,
    /// i.e. `session_kind == Project`). When unset, or when the named profile
    /// doesn't exist, falls back to [`Self::default_agent`]. Lets a coding-
    /// tuned profile (lower temperature, higher turn budget) be the default
    /// for project work while chat keeps the chat-tuned profile — without the
    /// user having to pick an agent each time.
    #[serde(default)]
    pub default_project_agent: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_behavior_table_without_a_turn_ceiling_inherits_the_shipped_default() {
        // A profile's `behavior` table is partial by design, so omitting a key
        // must mean "inherit the shipped default", not "inherit a different
        // number than the `[agent]` table uses".
        let behavior: AgentBehaviorConfig =
            toml::from_str("max_tool_output_chars = 2000\ncompact_mode = true\n").unwrap();
        assert_eq!(behavior.max_iterations, DEFAULT_MAX_ITERATIONS);
        assert_eq!(behavior.max_iterations, 1234);
        assert_eq!(
            AgentBehaviorConfig::default().max_iterations,
            DEFAULT_MAX_ITERATIONS
        );
    }

    #[test]
    fn a_behavior_table_without_a_tool_use_policy_lets_the_model_decide() {
        // The platform default is `auto` on every surface: the enum default,
        // the struct default, and a partial `[...behavior]` table that omits
        // the key. Forcing an initial tool action is an explicit opt-in.
        assert_eq!(ToolUsePolicy::default(), ToolUsePolicy::Auto);
        assert_eq!(
            AgentBehaviorConfig::default().tool_use_policy,
            ToolUsePolicy::Auto
        );
        let omitted: AgentBehaviorConfig =
            toml::from_str("max_tool_output_chars = 2000\n").unwrap();
        assert_eq!(omitted.tool_use_policy, ToolUsePolicy::Auto);
        let opted_in: AgentBehaviorConfig =
            toml::from_str("tool_use_policy = \"required_for_workspace_tasks\"\n").unwrap();
        assert_eq!(
            opted_in.tool_use_policy,
            ToolUsePolicy::RequiredForWorkspaceTasks
        );
    }

    fn inline_provider(base_url: &str, model: &str) -> ProviderConfig {
        ProviderConfig {
            stream_output_char_cap: None,
            stream_stall_seconds: None,
            recover_leaked_tool_calls: false,
            reasoning_effort: None,
            thinking_style: None,
            base_url: base_url.to_string(),
            api_key_ref: None,
            model: model.to_string(),
            temperature: 0.0,
            timeout_seconds: 60,
            max_retries: 3,
            provider_type: Some(ProviderType::Cloud),
            api_mode: ApiMode::ChatCompletions,
            auth_mode: AuthMode::ApiKey,
            experimental_text_tool_protocol: false,
            vision: false,
            fallback_providers: Vec::new(),
            request_options: BTreeMap::new(),
            headers: BTreeMap::new(),
            secret_configured: false,
        }
    }

    fn inline_agent(name: &str, model: &str) -> AgentConfig {
        AgentConfig {
            name: name.to_string(),
            name_is_custom: true,
            archived: false,
            provider: inline_provider("https://inline.example/v1", model),
            behavior: AgentBehaviorConfig::default(),
            role: AgentRole::Big,
            connection: None,
        }
    }

    #[test]
    fn derived_profile_names_are_the_model_and_nothing_else() {
        assert_eq!(
            derived_agent_name("deepseek-v4.1-flash"),
            "deepseek-v4.1-flash"
        );
        // Surrounding whitespace is the config's, not the label's.
        assert_eq!(
            derived_agent_name("  z-ai/glm-5.2:free  "),
            "z-ai/glm-5.2:free"
        );
        // A model-less profile has no label of its own — the caller falls back
        // to the profile id rather than inventing one.
        assert_eq!(derived_agent_name("   "), "");
    }

    #[test]
    fn resolve_provider_inline_passthrough_when_no_connection() {
        // The keystone backward-compat guarantee: a profile with no `connection`
        // resolves to its inline provider verbatim. Existing configs are
        // byte-for-byte unaffected.
        let agent = inline_agent("pro", "deepseek-pro");
        let conns = HashMap::new();
        let resolved = agent.resolve_provider(&conns).unwrap();
        assert_eq!(resolved.base_url, "https://inline.example/v1");
        assert_eq!(resolved.model, "deepseek-pro");
    }

    #[test]
    fn per_profile_cache_control_breakpoints_key_is_retired() {
        // Provider and connection schemas reject unsupported cache settings.
        let provider = serde_json::to_string(&inline_provider(
            "https://api.deepseek.com/v1",
            "deepseek-pro",
        ))
        .unwrap();
        let retired = provider.replace("}", ",\"cache_control_breakpoints\":true}");
        assert!(serde_json::from_str::<ProviderConfig>(&retired).is_err());

        let connection = serde_json::to_string(&ConnectionConfig {
            reasoning_effort: None,
            thinking_style: None,
            name: None,
            auth_mode: AuthMode::ApiKey,
            base_url: "https://api.deepseek.com/v1".to_string(),
            api_key_ref: None,
            provider_type: None,
            api_mode: ApiMode::ChatCompletions,
            timeout_seconds: 60,
            max_retries: 3,
            request_options: BTreeMap::new(),
            headers: BTreeMap::new(),
            secret_configured: false,
        })
        .unwrap();
        let retired = connection.replace("}", ",\"cache_control_breakpoints\":true}");
        assert!(serde_json::from_str::<ConnectionConfig>(&retired).is_err());
    }

    #[test]
    fn resolve_provider_merges_connection_fields() {
        // A connection-backed profile: the connection supplies endpoint + key +
        // transport; the profile supplies model + temperature + vision. This is
        // the core "one provider, many models" behavior.
        let mut conns = HashMap::new();
        conns.insert(
            "deepseek".to_string(),
            ConnectionConfig {
                reasoning_effort: None,
                thinking_style: None,
                name: Some("DeepSeek".to_string()),
                auth_mode: AuthMode::ApiKey,
                base_url: "https://api.deepseek.com/v1".to_string(),
                api_key_ref: Some("file:connection/deepseek/api_key".to_string()),
                provider_type: Some(ProviderType::Cloud),
                api_mode: ApiMode::ChatCompletions,
                timeout_seconds: 120,
                max_retries: 5,
                request_options: BTreeMap::new(),
                headers: BTreeMap::new(),
                secret_configured: true,
            },
        );
        let mut pro = inline_agent("deepseek_pro", "deepseek-pro");
        pro.connection = Some("deepseek".to_string());
        pro.provider.temperature = 0.2;
        pro.provider.vision = true;
        let resolved = pro.resolve_provider(&conns).unwrap();
        // From the connection:
        assert_eq!(resolved.base_url, "https://api.deepseek.com/v1");
        assert_eq!(
            resolved.api_key_ref.as_deref(),
            Some("file:connection/deepseek/api_key")
        );
        assert_eq!(resolved.provider_type, Some(ProviderType::Cloud));
        assert_eq!(resolved.timeout_seconds, 120);
        assert_eq!(resolved.max_retries, 5);
        assert!(resolved.secret_configured);
        // From the profile:
        assert_eq!(resolved.model, "deepseek-pro");
        assert_eq!(resolved.temperature, 0.2);
        assert!(resolved.vision);
    }

    #[test]
    fn resolve_provider_dangling_connection_ref_errors() {
        // A profile that points at a connection which doesn't exist must error,
        // not silently fall back. This is caught by Config::validate at load.
        let mut agent = inline_agent("orphan", "some-model");
        agent.connection = Some("nope".to_string());
        let conns = HashMap::new();
        let err = agent.resolve_provider(&conns).unwrap_err();
        assert!(
            err.to_string().contains("nope"),
            "error should name the missing connection: {err}"
        );
    }

    #[test]
    fn resolve_provider_keeps_the_profiles_auth_mode() {
        // The credential store is the profile's choice, never the
        // connection's: a subscription profile pointing at a shared endpoint
        // keeps its auth mode through resolution — every other transport
        // field still comes from the connection, and the resolved
        // combination the profile may not ship (a second key source) is left
        // for the constructor to refuse.
        let mut conns = HashMap::new();
        conns.insert(
            "deepseek".to_string(),
            ConnectionConfig {
                reasoning_effort: None,
                thinking_style: None,
                name: Some("DeepSeek".to_string()),
                auth_mode: AuthMode::ApiKey,
                base_url: "https://api.deepseek.com/v1".to_string(),
                api_key_ref: Some("file:connection/deepseek/api_key".to_string()),
                provider_type: Some(ProviderType::Cloud),
                api_mode: ApiMode::ChatCompletions,
                timeout_seconds: 120,
                max_retries: 5,
                request_options: BTreeMap::new(),
                headers: BTreeMap::new(),
                secret_configured: true,
            },
        );
        let mut plan = inline_agent("chatgpt_plan", "gpt-6.1-sol");
        plan.provider.auth_mode = AuthMode::ChatGptSubscription;
        plan.provider.api_mode = ApiMode::Responses;
        plan.connection = Some("deepseek".to_string());
        let resolved = plan.resolve_provider(&conns).unwrap();
        assert_eq!(resolved.auth_mode, AuthMode::ChatGptSubscription);
        // Transport fields still resolve from the connection.
        assert_eq!(resolved.base_url, "https://api.deepseek.com/v1");
        assert_eq!(resolved.timeout_seconds, 120);
        // The refusal case survives resolution: a subscription profile whose
        // connection supplies a key reference resolves to a config the
        // constructor must refuse at build.
        assert!(resolved.api_key_ref.is_some());
    }

    #[test]
    fn auth_mode_defaults_to_api_key_and_refuses_unknown_values() {
        // Existing configs never name auth_mode; the default must be the
        // API-key behavior they already have, and an unknown value is a
        // config error rather than a silently misrouted profile.
        let subscription: ProviderConfig = toml::from_str(
            r#"
base_url = "https://api.openai.com/v1"
model = "gpt-6.1-sol"
auth_mode = "chatgpt_subscription"
"#,
        )
        .unwrap();
        assert_eq!(subscription.auth_mode, AuthMode::ChatGptSubscription);

        let legacy: ProviderConfig = toml::from_str(
            r#"
base_url = "http://localhost:1234/v1"
model = "auto"
"#,
        )
        .unwrap();
        assert_eq!(legacy.auth_mode, AuthMode::ApiKey);

        let unknown = r#"
base_url = "http://localhost:1234/v1"
model = "auto"
auth_mode = "harness"
"#;
        assert!(toml::from_str::<ProviderConfig>(unknown).is_err());
    }

    #[test]
    fn deserialize_legacy_config_has_no_connections_and_inline_agent() {
        // Round-trips a legacy-style config (no connections map, inline
        // provider) to prove the TOML shape is unchanged for existing users —
        // `connections` defaults to empty and is absent from the file.
        let toml = r#"
default_agent = "local"

[agents.local]
name = "Local"

[agents.local.provider]
base_url = "http://localhost:1234/v1"
model = "auto"
"#;
        let parsed: MultiAgentConfig = toml::from_str(toml).unwrap();
        assert_eq!(parsed.agents.len(), 1);
        assert!(parsed.agents["local"].connection.is_none());
        assert!(
            parsed.connections.is_empty(),
            "legacy configs have no connections map"
        );
    }

    #[test]
    fn deserialize_connection_and_profiles_round_trips() {
        // The target shape: a connection plus two profiles that share it.
        let toml = r#"
[connections.deepseek]
name = "DeepSeek"
base_url = "https://api.deepseek.com/v1"
api_key_ref = "file:connection/deepseek/api_key"
provider_type = "cloud"

[agents.deepseek_pro]
name = "DeepSeek Pro"
connection = "deepseek"
role = "big"

[agents.deepseek_pro.provider]
model = "deepseek-pro"

[agents.deepseek_flash]
name = "DeepSeek Flash"
connection = "deepseek"
role = "small"

[agents.deepseek_flash.provider]
model = "deepseek-flash"
"#;
        // Note: the connection-backed profiles omit base_url on their inline
        // provider block — the connection supplies it, and ProviderConfig now
        // defaults base_url to empty so the block deserializes. The model
        // remains profile-level (each profile picks its own).
        let parsed: MultiAgentConfig = toml::from_str(toml).unwrap();
        assert_eq!(parsed.connections.len(), 1);
        assert_eq!(parsed.agents.len(), 2);
        let conn = &parsed.connections["deepseek"];
        assert_eq!(conn.base_url, "https://api.deepseek.com/v1");
        // Both profiles reference the connection and inherit its endpoint.
        let pro = &parsed.agents["deepseek_pro"];
        assert_eq!(pro.connection.as_deref(), Some("deepseek"));
        assert_eq!(pro.provider.model, "deepseek-pro");
        let resolved = pro.resolve_provider(&parsed.connections).unwrap();
        assert_eq!(resolved.base_url, "https://api.deepseek.com/v1");
        assert_eq!(resolved.model, "deepseek-pro");
        // The flash profile shares the same connection (same key).
        let flash = &parsed.agents["deepseek_flash"];
        let flash_resolved = flash.resolve_provider(&parsed.connections).unwrap();
        assert_eq!(
            flash_resolved.api_key_ref, resolved.api_key_ref,
            "both profiles share one key via the connection"
        );
    }

    #[test]
    fn resolve_provider_keeps_a_disabled_connection_disabled() {
        // Neither the connection's other fields nor a profile-level api_mode
        // may promote a disabled connection onto a live wire.
        let mut conns = HashMap::new();
        conns.insert(
            "retired".to_string(),
            ConnectionConfig {
                name: None,
                base_url: "https://retired.example/v1".to_string(),
                api_key_ref: None,
                auth_mode: AuthMode::ApiKey,
                reasoning_effort: None,
                thinking_style: None,
                provider_type: Some(ProviderType::Cloud),
                api_mode: ApiMode::Disabled,
                timeout_seconds: 60,
                max_retries: 3,
                request_options: BTreeMap::new(),
                headers: BTreeMap::new(),
                secret_configured: false,
            },
        );
        let mut agent = inline_agent("inherited", "some-model");
        agent.connection = Some("retired".to_string());
        agent.provider.api_mode = ApiMode::Responses;
        let resolved = agent.resolve_provider(&conns).unwrap();
        assert_eq!(resolved.api_mode, ApiMode::Disabled);
    }
}

#[cfg(test)]
mod api_mode_tests {
    use super::*;

    #[test]
    fn every_mode_is_enumerated_in_step() {
        for (index, mode) in ApiMode::ALL.iter().enumerate() {
            assert_eq!(wire_mode_ordinal(*mode), index, "{mode:?} is out of step");
        }
    }

    #[test]
    fn disabled_is_never_a_wire_mode() {
        // A wire-mode ordinal is a request-body decision; `disabled` builds no
        // body, so it is not a member of the wire enumeration.
        assert!(!ApiMode::ALL.contains(&ApiMode::Disabled));
    }

    #[test]
    fn api_mode_storage_names_are_pinned() {
        for mode in [
            ApiMode::ChatCompletions,
            ApiMode::Responses,
            ApiMode::Disabled,
        ] {
            let json = serde_json::to_string(&mode).unwrap();
            assert_eq!(json, format!("\"{}\"", mode.as_str()));
            assert_eq!(serde_json::from_str::<ApiMode>(&json).unwrap(), mode);
        }
        assert_eq!(ApiMode::Disabled.as_str(), "disabled");
        // The retired transport's TOML value is lifted by the config loader
        // before strict deserialization; serde itself does not accept it.
        assert!(serde_json::from_str::<ApiMode>("\"messages\"").is_err());
    }
}
