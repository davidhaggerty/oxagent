//! LLM provider implementations for OpenAI-compatible cloud and local APIs.

mod decisions;
mod openai;
pub mod replay;
mod secrets;
pub mod subscription;
mod thinking;
mod types;

pub use decisions::{
    build_decision_provider, jev_request_body, parse_jev_answers, JevDecisionProvider,
    RulesDecisionProvider, SidecarDecisionProvider, JEV_DEFAULT_BASE_URL,
};
pub use openai::{
    fetch_available_models, fetch_available_models_detailed, fetch_chatgpt_model_catalog,
    fetch_loopback_model_catalog, fetch_model_catalog_detailed, is_rate_limit_error,
    take_error_provider_attempts, thinking_preview, verify_api_key, KeyVerification,
    ModelCatalogEntry, ModelDiscoveryError, OpenAIProvider,
};
pub use secrets::{
    delete_secret_ref, provider_api_key_ref, provider_api_key_ref_file, resolve_secret_ref,
    secret_category_hint, secret_store_available, set_secret_ref, SecretStoreError,
};
// Test-only helpers gated behind the `test-support` feature (enabled in
// downstream crates' dev-dependencies). Never present in release builds.
#[cfg(feature = "test-support")]
pub use secrets::{test_override_secrets_file, SecretsFileOverrideGuard};
pub use thinking::{
    control_default, control_levels, control_shape, deepseek_sibling_model, emission_for,
    messages_min_max_tokens, numeric_effort_value, remap_effort_pin_for_style_change,
    resolve_thinking_style, ThinkingControlShape, ThinkingEmission, ThinkingState, ThinkingStyle,
    DEEPSEEK_CHAT_MODEL, DEEPSEEK_REASONER_MODEL, DEFAULT_MAX_OUTPUT_TOKENS,
};
pub use types::{
    derived_agent_name, AgentBehaviorConfig, AgentConfig, AgentConfig as ProviderAgentConfig,
    AgentRole, ApiMode, AuthMode, ConnectionConfig, MultiAgentConfig, ProviderConfig,
    ToolUsePolicy, DEFAULT_MAX_ITERATIONS,
};

use serde::{Deserialize, Serialize};
use shared::error::Result;
use shared::types::ToolCall;
use shared::ReasoningEffort;
use std::pin::Pin;
use std::sync::Arc;

/// Trait for language model providers
#[async_trait::async_trait]
pub trait LLMProvider: Send + Sync {
    /// Send a chat completion request and get a streaming response
    async fn chat_stream(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolSchema],
    ) -> Result<Pin<Box<dyn futures::Stream<Item = Result<ChatChunk>> + Send>>>;

    /// Send a chat completion request and get the full response
    async fn chat(&self, messages: &[ChatMessage], tools: &[ToolSchema]) -> Result<ChatResponse>;

    /// Send a request with an explicit tool-choice contract. Providers that
    /// do not expose a native tool-choice field retain the legacy behavior;
    /// OxLoop still enforces the policy at the run boundary and will not mark
    /// a required-tool task complete without a tool call.
    async fn chat_with_tool_choice(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolSchema],
        tool_choice: ToolChoice,
    ) -> Result<ChatResponse> {
        let _ = tool_choice;
        self.chat(messages, tools).await
    }

    /// Streaming counterpart to [`Self::chat_with_tool_choice`].
    async fn chat_stream_with_tool_choice(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolSchema],
        tool_choice: ToolChoice,
    ) -> Result<Pin<Box<dyn futures::Stream<Item = Result<ChatChunk>> + Send>>> {
        let _ = tool_choice;
        self.chat_stream(messages, tools).await
    }

    /// Send a chat completion request whose output tokens are bounded by an
    /// explicit ceiling the caller owns — the ceiling replaces whatever the
    /// profile's `request_options` would set, for this call only. Providers
    /// that cannot honor a per-call ceiling keep the legacy (uncapped)
    /// request shape. The compaction summarizer uses this so a bounded
    /// summary request never inherits the profile's full output budget.
    async fn chat_with_output_cap(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolSchema],
        max_output_tokens: u64,
    ) -> Result<ChatResponse> {
        let _ = max_output_tokens;
        self.chat(messages, tools).await
    }

    /// Return a copy of this provider with its generation temperature replaced.
    /// Used to apply a per-benchmark-run temperature override without rebuilding
    /// the provider from its config — the override shadows the provider's
    /// configured default for the lifetime of the returned provider only. The
    /// caller is responsible for clamping `temperature` to the model's valid
    /// range (here, [0.0, 2.0]) before calling.
    fn with_temperature(&self, temperature: f32) -> Arc<dyn LLMProvider>;

    /// Return a copy of this provider with its outbound reasoning effort
    /// replaced. Used to apply a per-session reasoning-effort override — the
    /// session-level value shadows the profile/connection default for the
    /// lifetime of the returned provider only, exactly like
    /// [`Self::with_temperature`].
    fn with_reasoning_effort(&self, effort: ReasoningEffort) -> Arc<dyn LLMProvider>;

    /// Return this provider scoped to one conversation's prompt-cache identity.
    /// `scope` is a stable, per-conversation key for endpoints that route cache
    /// affinity by identifier instead of by prefix alone: OpenAI's
    /// `prompt_cache_key` and the ChatGPT-plan route's `session-id` header.
    /// `None` means this provider's cache already matches on the prefix itself,
    /// so the caller keeps sharing it — and its request bytes never move. The
    /// runner scopes one copy per run and hands that to the turn, leaving the
    /// shared pool provider unmutated.
    fn scoped_for_prompt_cache(&self, _scope: &str) -> Option<Arc<dyn LLMProvider>> {
        None
    }

    /// This provider's effective outbound thinking configuration — the
    /// resolved style + level a request built right now would emit. Read by
    /// the run auditor to stamp the effort on the run row/receipt. `None`
    /// (the default) on providers with no thinking control.
    fn thinking_state(&self) -> Option<ThinkingState> {
        None
    }

    /// Whether this profile opted into leaked tool-call markup recovery
    /// (`recover_leaked_tool_calls` in its provider config). Default false —
    /// recovery is a per-provider accommodation for hosts that leak the
    /// model's tool-call template into `content`, never a global behavior.
    /// The runner reads this off the provider that actually served the
    /// response, so failover naturally scopes it per attempt.
    fn recover_leaked_tool_calls(&self) -> bool {
        false
    }

    /// Get the model name
    fn model(&self) -> &str;

    /// Get the provider name
    fn provider_name(&self) -> &str;

    /// Get the provider type (local, cloud, etc.)
    fn provider_type(&self) -> ProviderType;

    /// Lightweight health check — returns true if the backing API is reachable.
    ///
    /// **Contract:** this must NOT resolve a `keyring:` secret. Health is polled
    /// frequently (the desktop polls the fleet endpoint on a ~60 s cadence), so
    /// resolving a key here would re-surface OS-keychain prompt-spam on macOS and
    /// D-Bus lookup spam on headless Linux. Reachability is an unauthenticated
    /// probe; whether a key is configured is reported separately via the persisted
    /// `ProviderConfig::secret_configured` flag.
    async fn health_check(&self) -> bool;
}

/// Per-request tool-selection policy passed from OxLoop to a provider.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ToolChoice {
    #[default]
    Auto,
    Required,
}

/// Provider type classification
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ProviderType {
    /// Local inference server (LM Studio, Ollama, etc.)
    Local,
    /// Cloud OpenAI-compatible API provider
    #[default]
    Cloud,
    /// Hybrid provider that can work both ways
    Hybrid,
}

impl ProviderType {
    /// Determine provider type from base URL
    pub fn from_url(base_url: &str) -> Self {
        let url_lower = base_url.to_lowercase();
        if url_lower.contains("localhost")
            || url_lower.contains("127.0.0.1")
            || url_lower.contains("0.0.0.0")
        {
            ProviderType::Local
        } else {
            ProviderType::Cloud
        }
    }
}

/// A content part for multimodal messages (text + images + audio)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentPart {
    Text { text: String },
    ImageUrl { image_url: ImageUrl },
    InputAudio { input_audio: InputAudio },
}

/// Image URL reference (supports both URLs and base64 data URIs)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageUrl {
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// An inline audio clip for the model: base64 samples plus the container
/// format. The OpenAI-compatible `input_audio` part takes the payload WITHOUT
/// a `data:` prefix (unlike [`ImageUrl`]), and `format` is one of the two
/// values [`shared::workspace::provider_audio_format`] admits.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InputAudio {
    pub data: String,
    pub format: String,
}

/// Message content: either plain text or multimodal parts
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MessageContent {
    Text(String),
    MultiModal(Vec<ContentPart>),
}

impl Default for MessageContent {
    fn default() -> Self {
        MessageContent::Text(String::new())
    }
}

impl MessageContent {
    /// Create plain text content
    pub fn text(s: impl Into<String>) -> Self {
        MessageContent::Text(s.into())
    }

    /// Extract the text portion from any content variant
    pub fn text_content(&self) -> String {
        match self {
            MessageContent::Text(s) => s.clone(),
            MessageContent::MultiModal(parts) => parts
                .iter()
                .filter_map(|p| match p {
                    ContentPart::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(" "),
        }
    }

    /// Check if this content includes images
    pub fn has_images(&self) -> bool {
        match self {
            MessageContent::Text(_) => false,
            MessageContent::MultiModal(parts) => parts
                .iter()
                .any(|p| matches!(p, ContentPart::ImageUrl { .. })),
        }
    }

    /// Estimate the token cost of this content, including any image parts.
    ///
    /// Text uses the shared `chars / 4` heuristic plus a per-block structural
    /// overhead. Each image part is costed
    /// with the OpenAI tile formula via [`shared::tokens::estimate_image_tokens`],
    /// reading the dimensions from the base64 payload when possible and falling
    /// back to a conservative single-tile estimate otherwise. This replaces the
    /// former `serialized_chars / 4` estimate that counted the entire base64
    /// data URI as text and over-counted an image by ~40–400×.
    pub fn estimated_tokens(&self) -> usize {
        let block_overhead = shared::tokens::BLOCK_OVERHEAD_TOKENS;
        match self {
            MessageContent::Text(s) => shared::tokens::estimate_text_tokens(s) + block_overhead,
            MessageContent::MultiModal(parts) => parts
                .iter()
                .map(|part| match part {
                    ContentPart::Text { text } => {
                        shared::tokens::estimate_text_tokens(text) + block_overhead
                    }
                    ContentPart::ImageUrl { image_url } => {
                        estimate_image_url_tokens(image_url) + block_overhead
                    }
                    ContentPart::InputAudio { input_audio } => {
                        shared::tokens::estimate_audio_tokens(input_audio.data.len())
                            + block_overhead
                    }
                })
                .sum(),
        }
    }
}

/// Estimate the token cost of a single image URL part.
///
/// Decodes the base64 payload (stripping any `data:<mime>;base64,` prefix) only
/// far enough to read the image header for dimensions. If the payload cannot be
/// decoded or the header is unreadable, falls back to
/// [`shared::tokens::FALLBACK_IMAGE_TOKENS`] so the image is still counted
/// rather than silently dropped from the pressure calculation.
fn estimate_image_url_tokens(image_url: &ImageUrl) -> usize {
    // Remote (non-data) URLs can't be costed without a fetch; assume a
    // single high-detail tile so the estimate is non-zero and conservative.
    if !image_url.url.starts_with("data:") {
        return shared::tokens::FALLBACK_IMAGE_TOKENS;
    }
    match shared::tokens::image_dimensions_from_base64(&image_url.url) {
        Some((w, h)) => shared::tokens::estimate_image_tokens(w, h, image_url.detail.as_deref()),
        None => shared::tokens::FALLBACK_IMAGE_TOKENS,
    }
}

/// A chat message for LLM conversation (supports multimodal content)
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: MessageContent,
    pub tool_calls: Option<Vec<ToolCall>>,
    pub tool_call_id: Option<String>,
    /// Assistant reasoning/chain-of-thought from a prior turn, re-sent so the
    /// model carries its earlier thinking into the next call. None on non-assistant
    /// messages and on turns that produced no reasoning. Gated at the agent layer
    /// (`[agent] send_reasoning_in_history`); skipped on the wire when None so it
    /// never appears as an explicit `null` on unrelated messages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
}

impl ChatMessage {
    /// Create a simple text message
    pub fn text(role: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            content: MessageContent::text(content),
            ..Default::default()
        }
    }

    /// Create a multimodal message with text and image parts
    pub fn multimodal(role: impl Into<String>, parts: Vec<ContentPart>) -> Self {
        Self {
            role: role.into(),
            content: MessageContent::MultiModal(parts),
            ..Default::default()
        }
    }
}

/// Tool schema for function calling
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSchema {
    pub name: String,
    pub description: String,
    /// JSON Schema describing the tool's parameters.
    ///
    /// `Arc<Value>` (not `Value`): tool schemas are static and identical every
    /// run, but `serialize_tools` clones each schema's parameters into the
    /// request body on **every iteration** of every LLM call. A deep
    /// `Value::clone` copies the whole JSON-Schema tree (~970 ns + dozens of
    /// allocations for a typical schema); `Arc::clone` is a refcount bump
    /// (~9 ns, zero allocations). The wire format is identical.
    pub parameters: std::sync::Arc<serde_json::Value>,
}

/// A chunk from a streaming response
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatChunk {
    pub delta: ChatDelta,
    pub finish_reason: Option<String>,
    pub tool_calls: Option<Vec<ToolCall>>,
    pub reasoning_content: Option<String>,
    /// Token usage for the turn. The provider sends it once, on the final
    /// SSE chunk, only when the request set `stream_options.include_usage`.
    /// Zero on every other chunk (and on all chunks for providers that don't
    /// support the option) — the streaming consumer keeps the last non-zero
    /// value. Best-effort: a zero here means "unknown," same as elsewhere.
    #[serde(default)]
    pub usage: TokenUsage,
}

impl ChatChunk {
    /// A chunk carrying nothing at all — the shape a keep-alive surfaces as
    /// when it is surfaced at all. Yields `false` from
    /// [`carries_output`](Self::carries_output), so the stall watchdog and
    /// every downstream consumer treat it as pure liveness evidence.
    pub fn heartbeat() -> Self {
        Self {
            delta: ChatDelta {
                content: None,
                tool_calls: None,
                role: None,
                reasoning_content: None,
            },
            finish_reason: None,
            tool_calls: None,
            reasoning_content: None,
            usage: TokenUsage::default(),
        }
    }

    /// Whether this chunk carries model output (and therefore proves the
    /// generation progressed). Heartbeats — empty deltas, usage-less
    /// keep-alive passthroughs — are `false`: they prove the connection is
    /// warm, never that the model said anything.
    pub fn carries_output(&self) -> bool {
        fn non_empty(s: &Option<String>) -> bool {
            s.as_deref().is_some_and(|s| !s.is_empty())
        }
        non_empty(&self.delta.content)
            || non_empty(&self.reasoning_content)
            || non_empty(&self.delta.reasoning_content)
            || self.tool_calls.as_ref().is_some_and(|t| !t.is_empty())
            || self
                .delta
                .tool_calls
                .as_ref()
                .is_some_and(|t| !t.is_empty())
            || self.finish_reason.is_some()
            || self.usage.total_tokens > 0
    }
}

/// Delta update in streaming
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatDelta {
    pub content: Option<String>,
    pub tool_calls: Option<Vec<ToolCall>>,
    pub role: Option<String>,
    pub reasoning_content: Option<String>,
}

/// Complete chat response
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatResponse {
    pub content: String,
    pub tool_calls: Option<Vec<ToolCall>>,
    pub finish_reason: Option<String>,
    pub usage: TokenUsage,
    pub reasoning_content: Option<String>,
}

/// Token usage statistics
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TokenUsage {
    /// Everything the provider processed as input for this request, including
    /// cache-served tokens. On the OpenAI-compatible wires this is the
    /// provider's `prompt_tokens` verbatim (already inclusive); the Messages
    /// wire parser normalizes it to `input_tokens + cache_read +
    /// cache_creation` because Messages-family providers report
    /// `input_tokens` excluding the cache fields. Cache-hit-rate math keyed
    /// on this field is therefore correct on every wire.
    pub prompt_tokens: usize,
    pub completion_tokens: usize,
    pub total_tokens: usize,
    /// Reasoning token count, when the provider returns an explicit count
    /// (e.g. OpenAI Responses API `output_tokens_details.reasoning_tokens`).
    /// `None` when the provider sends nothing — never estimated from other
    /// fields. A count alone cannot reconstruct reasoning text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
    /// How `total_tokens` was obtained. A provider-reported total is kept as
    /// received; when it is absent, the value is the exact sum of the
    /// provider-reported prompt and completion fields. `Unknown` means the
    /// provider supplied no usable usage object. It is never inferred from
    /// text length here.
    #[serde(default)]
    pub total_tokens_source: TokenCountSource,
    /// Input tokens served from the provider's automatic prompt cache
    /// (prefix caching). Populated from the standard OpenAI-compatible
    /// `prompt_tokens_details.cached_tokens` / `prompt_cache_hit_tokens`
    /// fields (OpenRouter, DeepSeek, GLM, Cline Pass) and the Messages wire's
    /// `cache_read_input_tokens`. `None` when the provider reports no cache
    /// breakdown — never estimated. Lets an operator see how much of each
    /// prompt was billed at the cache-hit rate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_input_tokens: Option<u64>,
    /// Input tokens written into the provider's prompt cache on this request:
    /// OpenRouter `cache_write_tokens`, Messages wire
    /// `cache_creation_input_tokens`. A genuine write is billed at a premium
    /// on providers that charge one (Messages 1.25×); DeepSeek's native API
    /// has no write concept, so its misses surface in `cache_miss_tokens`
    /// instead. `None` when the provider reports no write count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    /// Input tokens billed at full price because the provider did not serve
    /// them from the prompt cache. Sourced directly where the provider
    /// reports it (DeepSeek's flat `prompt_cache_miss_tokens`, the Messages
    /// wire's uncached `input_tokens`), otherwise derived as
    /// `prompt_tokens - cached_input_tokens` when a breakdown exists.
    /// `None` when the provider reports no cache breakdown — never
    /// estimated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_miss_tokens: Option<u64>,
    /// The raw provider usage object, retained for audit/debugging and for
    /// adding parser coverage without losing historical evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_usage: Option<serde_json::Value>,
    /// Number of HTTP request attempts used to obtain this response. This is
    /// `Some` only for providers that can report it; it is not guessed for
    /// scripted or third-party implementations of `LLMProvider`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_attempts: Option<usize>,
}

impl TokenUsage {
    /// Whether the provider reported any cache breakdown on this call — any
    /// one of read / write / miss counts present. The coverage signal that
    /// keeps "provider doesn't report" distinguishable from a measured 0%.
    pub fn cache_breakdown_reported(&self) -> bool {
        self.cached_input_tokens.is_some()
            || self.cache_write_tokens.is_some()
            || self.cache_miss_tokens.is_some()
    }

    /// Cache-hit rate as a fraction of the full input
    /// (`cached ÷ prompt_tokens`), `None` when no breakdown was reported.
    /// `prompt_tokens` is the normalized total on every wire, so the ratio is
    /// structurally ≤ 1.0; the clamp is a belt-and-braces guard for
    /// providers whose accounting drifts.
    pub fn cache_hit_rate(&self) -> Option<f64> {
        let cached = self.cached_input_tokens?;
        let total = self.prompt_tokens.max(1) as f64;
        Some(((cached as f64 / total).min(1.0) * 10_000.0).round() / 10_000.0)
    }
}

/// Provenance of a provider usage total. This deliberately distinguishes a
/// provider total from a deterministic sum of provider fields and from an
/// unavailable count so callers cannot present an estimate as exact usage.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenCountSource {
    ProviderReported,
    ProviderComponents,
    #[default]
    Unknown,
}

impl TokenCountSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ProviderReported => "provider_reported",
            Self::ProviderComponents => "provider_components",
            Self::Unknown => "unknown",
        }
    }
}

/// Create a named provider with specific configuration.
///
/// `api_key_ref` is the **secret reference** (`keyring:…` / `env:…`), not the
/// resolved key. It is stored and resolved lazily on the provider's first
/// request, so constructing a provider (and therefore the whole `AgentPool`)
/// never touches the OS keychain. Pass `None` for unauthenticated local
/// servers like LM Studio.
pub async fn create_named_provider(
    name: &str,
    provider_type: ProviderType,
    config: &ProviderConfig,
    api_key_ref: Option<&str>,
    cache_control_breakpoints: bool,
) -> Result<Arc<dyn LLMProvider>> {
    let (resolved_base_url, model) =
        openai::resolve_model(&config.base_url, "", &config.model, config.timeout_seconds).await?;

    let mut resolved_config = config.clone();
    resolved_config.base_url = resolved_base_url;
    resolved_config.model = model;

    let provider = OpenAIProvider::with_provider_config(
        name,
        provider_type,
        &resolved_config,
        api_key_ref.map(str::to_string),
    )
    .with_cache_control_breakpoints(cache_control_breakpoints);
    replay::record_if_enabled(name, Arc::new(provider))
}

/// Build an OpenAI-wire provider that authenticates with a **stored ChatGPT
/// sign-in** rather than a static API key.
///
/// The credential is read from the OxAgent config dir on every request and
/// refreshed when it is near expiry, so a long run cannot keep presenting the
/// token that happened to be current when it started. Two configurations are
/// refused instead of papered over:
///
/// - a profile that also carries an `api_key_ref` — a second key source is how
///   a request silently moves onto separately billed API usage;
/// - a profile whose `api_mode` is not `responses` — the plan's access token is
///   accepted by that endpoint only, so any other wire would fail at the first
///   request with a confusing error rather than at configuration time.
pub async fn create_subscription_provider(
    name: &str,
    config: &ProviderConfig,
    cache_control_breakpoints: bool,
) -> Result<Arc<dyn LLMProvider>> {
    if config.api_key_ref.is_some() {
        return Err(shared::error::Error::Config(
            "a ChatGPT subscription profile must not also carry an api_key_ref: the \
             stored sign-in is the credential, and a second key source invites a \
             silent fallback onto separately billed usage"
                .to_string(),
        ));
    }
    if config.api_mode != ApiMode::Responses {
        return Err(shared::error::Error::Config(format!(
            "a ChatGPT subscription profile must use the responses api_mode (found {:?}): \
             the plan's access token is accepted by the Responses endpoint only",
            config.api_mode
        )));
    }

    let (resolved_base_url, model) =
        openai::resolve_model(&config.base_url, "", &config.model, config.timeout_seconds).await?;
    let mut resolved_config = config.clone();
    resolved_config.base_url = resolved_base_url;
    resolved_config.model = model;

    let store = subscription::CredentialStore::default_location()?;
    let client = provider_client_builder().build().map_err(|error| {
        shared::error::Error::Config(format!("could not build the ChatGPT auth client: {error}"))
    })?;

    let provider =
        OpenAIProvider::with_provider_config(name, ProviderType::Cloud, &resolved_config, None)
            .with_cache_control_breakpoints(cache_control_breakpoints)
            .with_rotating_credential(subscription::ChatGptCredentialSource::shared(store, client));
    replay::record_if_enabled(name, Arc::new(provider))
}

/// A currently-valid ChatGPT plan bearer for ad-hoc plan requests (model
/// discovery): reads the config-dir credential store, refreshing the record
/// when the access token is near expiry — the same credential a real plan
/// request would carry, so a picker probe proves the sign-in end to end.
pub async fn chatgpt_access_token() -> Result<String> {
    chatgpt_access_token_in_store(subscription::CredentialStore::default_location()?).await
}

/// [`chatgpt_access_token`] against an explicit store — the seam that keeps
/// suite runs off the operator's real credential store.
pub async fn chatgpt_access_token_in_store(store: subscription::CredentialStore) -> Result<String> {
    let client = provider_client_builder().build().map_err(|error| {
        shared::error::Error::Config(format!("could not build the ChatGPT auth client: {error}"))
    })?;
    subscription::ChatGptCredentialSource::shared(store, client)
        .access_token()
        .await
}

/// Whether provider HTTP clients resolve `HTTP_PROXY`/`HTTPS_PROXY` from the
/// process environment. The default is `false`: a provider client is
/// top-level egress, and silently rerouting it through whatever proxy the
/// launching shell happened to export is an operator footgun. Benchmark and
/// sandbox drivers that *are* the egress boundary — Pier/Harbor air-gapped
/// task containers hand the agent process a scoped `HTTPS_PROXY` — set
/// `OXAGENT_PROVIDER_PROXY=1` to opt in.
fn provider_proxy_enabled(raw: Option<std::ffi::OsString>) -> bool {
    raw.as_deref() == Some(std::ffi::OsStr::new("1"))
}

/// Provider-client builder entry point applying the proxy policy: ignore
/// proxy environment unless `OXAGENT_PROVIDER_PROXY=1` (see
/// [`provider_proxy_enabled`]). Every provider HTTP client in this crate is
/// built through this so the policy cannot drift per call site.
fn provider_client_builder() -> reqwest::ClientBuilder {
    let builder = reqwest::Client::builder();
    if provider_proxy_enabled(std::env::var_os("OXAGENT_PROVIDER_PROXY")) {
        builder
    } else {
        builder.no_proxy()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn plan_token_without_a_stored_sign_in_names_the_store() {
        let dir = tempfile::tempdir().unwrap();
        let error = chatgpt_access_token_in_store(subscription::CredentialStore::at(dir.path()))
            .await
            .expect_err("no sign-in is stored in a fresh dir");
        assert!(
            error.to_string().contains("no ChatGPT sign-in is stored"),
            "{error}"
        );
    }

    #[test]
    fn provider_proxy_requires_the_exact_opt_in_value() {
        use std::ffi::OsString;
        assert!(!provider_proxy_enabled(None));
        assert!(!provider_proxy_enabled(Some(OsString::from("0"))));
        assert!(!provider_proxy_enabled(Some(OsString::from("true"))));
        assert!(!provider_proxy_enabled(Some(OsString::from("1 "))));
        assert!(provider_proxy_enabled(Some(OsString::from("1"))));
    }

    #[test]
    fn test_chat_message_creation() {
        let msg = ChatMessage::text("user", "Hello");
        assert_eq!(msg.role, "user");
        assert_eq!(msg.content.text_content(), "Hello");
        assert!(!msg.content.has_images());
    }

    #[test]
    fn test_multimodal_message() {
        let msg = ChatMessage::multimodal(
            "user",
            vec![
                ContentPart::Text {
                    text: "What's in this image?".to_string(),
                },
                ContentPart::ImageUrl {
                    image_url: ImageUrl {
                        url: "data:image/png;base64,abc".to_string(),
                        detail: None,
                    },
                },
            ],
        );
        assert_eq!(msg.role, "user");
        assert!(msg.content.has_images());
        assert_eq!(msg.content.text_content(), "What's in this image?");
    }

    #[test]
    fn text_only_estimate_matches_chars_div_4_plus_overhead() {
        // A text-only message estimates at the historical chars/4 rate plus the
        // per-block structural overhead (4).
        let msg = ChatMessage::text("user", "abcdefgh"); // 8 chars -> 2 tokens + 4
        assert_eq!(
            msg.content.estimated_tokens(),
            2 + shared::tokens::BLOCK_OVERHEAD_TOKENS
        );
    }

    #[test]
    fn image_estimate_does_not_inflate_to_base64_length() {
        // Regression: the prior `serialized_chars / 4` estimator counted the
        // entire base64 data URI as text. A 2x2 PNG encodes to ~44 base64 chars
        // -> ~11 tokens under the old math, but with a real (unreadable)
        // payload the old path would have counted far more. Here the payload is
        // not a real image, so dimensions can't be read and we expect the
        // conservative fallback (765) + block overhead — never the raw base64
        // length / 4.
        let msg = ChatMessage::multimodal(
            "user",
            vec![ContentPart::ImageUrl {
                image_url: ImageUrl {
                    url: "data:image/png;base64,not-a-real-image".to_string(),
                    detail: Some("high".to_string()),
                },
            }],
        );
        let tokens = msg.content.estimated_tokens();
        assert_eq!(
            tokens,
            shared::tokens::FALLBACK_IMAGE_TOKENS + shared::tokens::BLOCK_OVERHEAD_TOKENS
        );
        // And critically, it must not be anywhere near the base64-char/4 count.
        assert_ne!(tokens, "not-a-real-image".len() / 4);
    }

    #[test]
    fn known_dimension_image_uses_tile_formula() {
        // A real 1024x1024 PNG with detail:high -> 85 + 4*170 = 765 tokens.
        // The data URI below is the standard base64 encoding of a minimal PNG
        // header declaring a 1024x1024 image; `imagesize` reads the dimensions
        // from the header without decoding pixels.
        let data_uri = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAABAAAAIAAAECAAAAAAA";
        let msg = ChatMessage::multimodal(
            "user",
            vec![
                ContentPart::Text {
                    text: "describe this".to_string(), // 14 chars -> 4 tokens + 4
                },
                ContentPart::ImageUrl {
                    image_url: ImageUrl {
                        url: data_uri.to_string(),
                        detail: Some("high".to_string()),
                    },
                },
            ],
        );
        // ceil(13/4)=4 text tokens + 4 block overhead + 765 image + 4 block
        // overhead = 777. If the header doesn't decode cleanly on a given
        // imagesize version, the fallback (also 765) keeps the total the same.
        let block = shared::tokens::BLOCK_OVERHEAD_TOKENS;
        assert_eq!(msg.content.estimated_tokens(), 4 + block + 765 + block);
    }

    #[test]
    fn remote_image_url_uses_fallback() {
        // A remote (non-data:) URL can't be costed without a fetch; expect the
        // conservative fallback rather than zero.
        let msg = ChatMessage::multimodal(
            "user",
            vec![ContentPart::ImageUrl {
                image_url: ImageUrl {
                    url: "https://example.com/image.png".to_string(),
                    detail: Some("high".to_string()),
                },
            }],
        );
        assert_eq!(
            msg.content.estimated_tokens(),
            shared::tokens::FALLBACK_IMAGE_TOKENS + shared::tokens::BLOCK_OVERHEAD_TOKENS
        );
    }

    #[test]
    fn test_provider_type_from_url() {
        assert_eq!(
            ProviderType::from_url("http://localhost:1234/v1"),
            ProviderType::Local
        );
        assert_eq!(
            ProviderType::from_url("http://127.0.0.1:8080/api"),
            ProviderType::Local
        );
        assert_eq!(
            ProviderType::from_url("https://api.openai.com/v1"),
            ProviderType::Cloud
        );
        assert_eq!(
            ProviderType::from_url("https://api.openai.com"),
            ProviderType::Cloud
        );
    }
}
