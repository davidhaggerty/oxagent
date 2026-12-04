use super::*;
use llm_providers::{ChatChunk, ChatResponse, ProviderType, TokenUsage};
use shared::brain_router::{BrainCandidate, BrainProviderType, BrainRole};
use shared::error::{Error, Result as SharedResult};
use std::pin::Pin;

fn candidates() -> Vec<BrainCandidate> {
    vec![
        BrainCandidate {
            name: "grug".to_string(),
            role: BrainRole::Small,
            provider_type: BrainProviderType::Local,
            model: "qwen3-1.5b".to_string(),
            priority: 0,
            execution_only: false,
        },
        BrainCandidate {
            name: "cloud".to_string(),
            role: BrainRole::Big,
            provider_type: BrainProviderType::Cloud,
            model: "gpt-4o".to_string(),
            priority: 0,
            execution_only: false,
        },
    ]
}

#[test]
fn parse_decision_accepts_clean_json() {
    let content = r#"{"agent":"cloud","confidence":0.9,"rationale":"coding task"}"#;
    let decision = parse_decision(content, &candidates()).unwrap();
    assert_eq!(decision.chosen_agent, "cloud");
    assert_eq!(decision.chosen_role, BrainRole::Big);
    assert_eq!(decision.strategy, "prompt");
    assert_eq!(decision.confidence, 0.9);
}

#[test]
fn parse_decision_recovers_from_markdown_fence() {
    let content = "```json\n{\"agent\":\"grug\",\"confidence\":0.7,\"rationale\":\"quick\"}\n```";
    let decision = parse_decision(content, &candidates()).unwrap();
    assert_eq!(decision.chosen_agent, "grug");
    assert_eq!(decision.chosen_role, BrainRole::Small);
}

#[test]
fn parse_decision_clamps_confidence() {
    let content = r#"{"agent":"cloud","confidence":1.5,"rationale":"x"}"#;
    let decision = parse_decision(content, &candidates()).unwrap();
    assert_eq!(decision.confidence, 1.0);
}

#[test]
fn parse_decision_rejects_invented_agent() {
    let content = r#"{"agent":"bogus","confidence":0.5,"rationale":"x"}"#;
    assert!(parse_decision(content, &candidates()).is_none());
}

#[test]
fn parse_decision_matches_agent_case_insensitively() {
    let content = r#"{"agent":"CLOUD","confidence":0.5,"rationale":"x"}"#;
    let decision = parse_decision(content, &candidates()).unwrap();
    assert_eq!(decision.chosen_agent, "cloud");
}

#[test]
fn parse_decision_returns_none_on_garbage() {
    assert!(parse_decision("not json at all", &candidates()).is_none());
    assert!(parse_decision(r#"{"agent":"grug"}"#, &candidates()).is_none());
    // missing fields
}

#[test]
fn build_prompt_lists_roster_and_message() {
    let request = RouterRequest {
        message: "hello world".to_string(),
        has_attachments: false,
        available_brains: candidates(),
        session_context: None,
        prior_outcome: None,
    };
    let prompt = build_prompt(&request, 4_000);
    assert!(prompt.contains("grug: small brain"));
    assert!(prompt.contains("cloud: big brain"));
    assert!(prompt.contains("hello world"));
    assert!(!prompt.contains("attachments"));
}

#[test]
fn build_prompt_flags_attachments() {
    let request = RouterRequest {
        message: "look at this".to_string(),
        has_attachments: true,
        available_brains: candidates(),
        session_context: None,
        prior_outcome: None,
    };
    let prompt = build_prompt(&request, 4_000);
    assert!(prompt.contains("attachments"));
}

#[test]
fn truncate_cuts_on_char_boundary() {
    // Multi-byte: 'é' is 2 bytes. Cut mid-char is unsafe; the helper
    // walks back to a boundary.
    let msg = "aé".repeat(2_500);
    let cut = truncate(&msg, 1_000);
    assert!(cut.ends_with("…[truncated]"));
    assert!(cut.chars().count() <= 1_000 + "…[truncated]".len());
}

#[test]
fn extract_json_object_handles_nested_and_strings() {
    assert_eq!(
        extract_json_object(r#"{"a":{"b":1},"c":"}"},"c":"}"}"#),
        Some(r#"{"a":{"b":1},"c":"}"}"#)
    );
    assert_eq!(extract_json_object("no json"), None);
}

/// A scripted LLM provider for prompt-engine tests. Returns a queued
/// response (or errors) to exercise the parse and degrade paths.
#[derive(Debug)]
struct MockProvider {
    response: std::result::Result<String, Error>,
    /// the cap `chat_with_output_cap` was called with, if the
    /// router used the capped auxiliary path.
    recorded_cap: std::sync::Arc<std::sync::Mutex<Option<u64>>>,
}

#[async_trait::async_trait]
impl LLMProvider for MockProvider {
    async fn chat_stream(
        &self,
        _messages: &[ChatMessage],
        _tools: &[llm_providers::ToolSchema],
    ) -> SharedResult<Pin<Box<dyn futures::Stream<Item = SharedResult<ChatChunk>> + Send>>> {
        unimplemented!("router uses chat(), not chat_stream()")
    }
    async fn chat(
        &self,
        _messages: &[ChatMessage],
        _tools: &[llm_providers::ToolSchema],
    ) -> SharedResult<ChatResponse> {
        match &self.response {
            Ok(content) => Ok(ChatResponse {
                content: content.clone(),
                tool_calls: None,
                finish_reason: Some("stop".to_string()),
                usage: TokenUsage {
                    prompt_tokens: 10,
                    completion_tokens: 5,
                    total_tokens: 17,
                    reasoning_tokens: None,
                    total_tokens_source: llm_providers::TokenCountSource::ProviderReported,
                    cached_input_tokens: None,
                    cache_write_tokens: None,
                    cache_miss_tokens: None,
                    raw_usage: None,
                    provider_attempts: Some(1),
                },
                reasoning_content: None,
            }),
            Err(error) => Err(clone_error(error)),
        }
    }
    async fn chat_with_output_cap(
        &self,
        messages: &[ChatMessage],
        tools: &[llm_providers::ToolSchema],
        max_output_tokens: u64,
    ) -> SharedResult<ChatResponse> {
        *self.recorded_cap.lock().unwrap() = Some(max_output_tokens);
        self.chat(messages, tools).await
    }
    fn with_temperature(&self, _temperature: f32) -> Arc<dyn LLMProvider> {
        Arc::new(MockProvider {
            response: self.response.clone(),
            recorded_cap: Arc::clone(&self.recorded_cap),
        }) as Arc<dyn LLMProvider>
    }
    fn with_reasoning_effort(&self, _effort: shared::ReasoningEffort) -> Arc<dyn LLMProvider> {
        Arc::new(MockProvider {
            response: self.response.clone(),
            recorded_cap: Arc::clone(&self.recorded_cap),
        }) as Arc<dyn LLMProvider>
    }
    fn model(&self) -> &str {
        "mock-router"
    }
    fn provider_name(&self) -> &str {
        "mock"
    }
    fn provider_type(&self) -> ProviderType {
        ProviderType::Local
    }
    async fn health_check(&self) -> bool {
        true
    }
}

/// Clone an `Error` — needed because `chat` takes `&self` but the queued
/// response may be returned more than once. Reconstructs the variant.
fn clone_error(error: &Error) -> Error {
    match error {
        Error::Llm(msg) => Error::Llm(msg.clone()),
        Error::Config(msg) => Error::Config(msg.clone()),
        Error::Gateway(msg) => Error::Gateway(msg.clone()),
        _ => Error::Llm(error.to_string()),
    }
}

fn fallback() -> Arc<DeterministicRouter> {
    Arc::new(DeterministicRouter::new(true))
}

#[tokio::test]
async fn prompt_engine_uses_model_decision() {
    let provider = Arc::new(MockProvider {
        response: Ok(r#"{"agent":"cloud","confidence":0.9,"rationale":"coding"}"#.to_string()),
        recorded_cap: std::sync::Arc::new(std::sync::Mutex::new(None)),
    }) as Arc<dyn LLMProvider>;
    let engine = PromptRouter::new(provider, 4_000, fallback());
    let request = RouterRequest {
        message: "implement the feature".to_string(),
        has_attachments: false,
        available_brains: candidates(),
        session_context: None,
        prior_outcome: None,
    };
    let decision = engine.route(&request).await.unwrap();
    assert_eq!(decision.chosen_agent, "cloud");
    assert_eq!(decision.strategy, "prompt");
    assert_eq!(decision.confidence, 0.9);
    assert_eq!(decision.router_tokens, Some(17));
}

#[tokio::test]
async fn prompt_engine_degrades_to_deterministic_on_provider_error() {
    let provider = Arc::new(MockProvider {
        response: Err(Error::Llm("provider down".to_string())),
        recorded_cap: std::sync::Arc::new(std::sync::Mutex::new(None)),
    }) as Arc<dyn LLMProvider>;
    let engine = PromptRouter::new(provider, 4_000, fallback());
    let request = RouterRequest {
        message: "hi".to_string(),
        has_attachments: false,
        available_brains: candidates(),
        session_context: None,
        prior_outcome: None,
    };
    let decision = engine.route(&request).await.unwrap();
    // Degraded: deterministic strategy, "hi" → small brain.
    assert_eq!(decision.strategy, "deterministic");
    assert_eq!(decision.chosen_role, BrainRole::Small);
}

#[tokio::test]
async fn prompt_engine_degrades_to_deterministic_on_unparseable_json() {
    let provider = Arc::new(MockProvider {
        response: Ok("the model rambled with no JSON".to_string()),
        recorded_cap: std::sync::Arc::new(std::sync::Mutex::new(None)),
    }) as Arc<dyn LLMProvider>;
    let engine = PromptRouter::new(provider, 4_000, fallback());
    let request = RouterRequest {
        message: "hi".to_string(),
        has_attachments: false,
        available_brains: candidates(),
        session_context: None,
        prior_outcome: None,
    };
    let decision = engine.route(&request).await.unwrap();
    assert_eq!(decision.strategy, "deterministic");
    assert_eq!(decision.chosen_role, BrainRole::Small);
}

#[tokio::test]
async fn the_classifier_request_carries_the_auxiliary_output_cap() {
    // the router's
    // classification call is auxiliary — it must never inherit the profile's
    // full output budget. The cap rides the dedicated `chat_with_output_cap`
    // channel so the provider honors it per wire.
    let cap = Arc::new(std::sync::Mutex::new(None));
    let provider = Arc::new(MockProvider {
        response: Ok(r#"{"agent":"cloud","confidence":0.9,"rationale":"coding"}"#.to_string()),
        recorded_cap: Arc::clone(&cap),
    }) as Arc<dyn LLMProvider>;
    let engine = PromptRouter::new(provider, 4_000, fallback());
    let request = RouterRequest {
        message: "implement the feature".to_string(),
        has_attachments: false,
        available_brains: candidates(),
        session_context: None,
        prior_outcome: None,
    };
    let decision = engine.route(&request).await.unwrap();
    assert_eq!(decision.chosen_agent, "cloud");
    assert_eq!(
        *cap.lock().unwrap(),
        Some(super::AUXILIARY_MAX_OUTPUT_TOKENS),
        "the classification call must carry the auxiliary output cap"
    );
}
