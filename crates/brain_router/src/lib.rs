//! Brain Router — classifies each chat request and routes it to the small or
//! big brain.
//!
//! In Router mode the gateway calls [`RouterEngine::route`] at launch to decide
//! which brain (small or big) runs a project-work message, then runs that
//! brain's turn and streams the answer back. The decision (chosen brain,
//! rationale, confidence) is shown as a badge and persisted for audit.
//!
//! ## Crate topology
//!
//! The [`RouterEngine`] trait lives in this crate (alongside its
//! implementations), and the gateway holds an `Option<Arc<dyn
//! RouterEngine>>` on the runtime generation. The request/decision shapes live in
//! `shared::brain_router`. This crate owns the only implementations:
//! [`PromptRouter`] (a narrow classification prompt, the default) and
//! [`DeterministicRouter`] (a port of the default-chat heuristic).
//! [`build_router_engine`] is the factory the gateway calls at startup,
//! selected by `[brain_router] engine`.
//!
//! ## Open for movement
//!
//! A future "tiny local model as a dedicated third router provider" is a new
//! impl + one `[brain_router] strategy` value — no structural change. The
//! prompt engine also degrades to [`DeterministicRouter`] on any provider or
//! parse failure, so a `route` call never errors into the run path.
//!
//! [`SwarmOrchestrator`]: ../../tools/trait.SwarmOrchestrator.html

mod deterministic;
pub mod probe;
mod prompt;
pub mod router_engine;

mod classifier;
pub use classifier::ClassifierRouter;
pub use deterministic::DeterministicRouter;
pub use probe::RouterProbe;
pub use prompt::PromptRouter;
pub use router_engine::RouterEngine;

use shared::error::Result;
use std::sync::Arc;

/// Per-message content cap for the session-context excerpt. Long assistant
/// turns (code dumps, tool output) would otherwise dominate the classifier
/// prompt; the router only needs the gist of each turn to gauge accumulated
/// complexity, not the full text.
const EXCERPT_CONTENT_CAP: usize = 280;

/// Max turns included in the session-context excerpt. Bounds the classifier
/// cost while still letting the router see that a session has grown into
/// multi-turn, multi-step territory — the signal that distinguishes a quick
/// one-off question from an in-flight long-horizon task.
const EXCERPT_MAX_TURNS: usize = 6;

/// Build a compact, Big-Brain-router-facing excerpt of recent session history.
///
/// The router is otherwise "flying blind" on long-horizon sessions: it sees
/// only the latest message, so a session that has accumulated multi-step
/// complexity across many turns looks identical to a fresh quick question. This
/// excerpt gives every engine the conversational shape — how many recent turns
/// there are, their roles, and a short snippet of each — so a prompt engine can
/// read the thread and the deterministic engine can use the turn
/// count as a signal.
///
/// Returns `None` for an empty or tool/system-only history (no useful signal
/// for routing). Each turn is rendered as `role: <snippet>` with the content
/// truncated to [`EXCERPT_CONTENT_CAP`] chars; tool/system messages are skipped
/// (they're noise for classification). At most [`EXCERPT_MAX_TURNS`] turns are
/// included, most-recent first.
pub fn build_session_excerpt(history: &[shared::types::Message]) -> Option<String> {
    use shared::types::MessageRole;
    // Walk most-recent-first, keep only user/assistant turns with content.
    let turns: Vec<(&str, &str)> = history
        .iter()
        .rev()
        .filter_map(|m| {
            let role = match m.role {
                MessageRole::User => "user",
                MessageRole::Assistant => "assistant",
                // System/tool messages are noise for routing classification.
                _ => return None,
            };
            let content = m.content.trim();
            if content.is_empty() {
                return None;
            }
            Some((role, content))
        })
        .take(EXCERPT_MAX_TURNS)
        .collect();
    if turns.is_empty() {
        return None;
    }
    // Render oldest-first for readability (reverse the most-recent-first walk).
    let mut out = String::new();
    for (role, content) in turns.into_iter().rev() {
        let snippet = if content.chars().count() > EXCERPT_CONTENT_CAP {
            let end = content
                .char_indices()
                .nth(EXCERPT_CONTENT_CAP)
                .map(|(i, _)| i)
                .unwrap_or(content.len());
            format!("{}…", &content[..end])
        } else {
            content.to_string()
        };
        out.push_str(&format!("{role}: {snippet}\n"));
    }
    Some(out.trim_end().to_string())
}

/// Build the router engine selected by `[brain_router] engine`.
///
/// `router_provider` is the already-resolved provider handle for the prompt
/// engine's classification call (the gateway resolves it from the configured
/// `router_model`, defaulting to the first small-brain profile). The
/// deterministic engine ignores it. Keeping the provider
/// resolution in the gateway (not here) lets this crate stay free of an
/// `agent` dependency — only `llm-providers` (for the trait) is needed.
pub fn build_router_engine(
    config: &config::BrainRouterConfig,
    router_provider: Option<Arc<dyn llm_providers::LLMProvider>>,
    decision: Option<Arc<dyn shared::decisions::DecisionProvider>>,
) -> Result<Arc<dyn RouterEngine>> {
    match config.engine {
        config::BrainRouterEngine::Prompt => match router_provider {
            // The prompt engine degrades to deterministic on any provider/parse
            // failure during a route call — never errors into the run path.
            Some(provider) => Ok(Arc::new(PromptRouter::new(
                provider,
                config.max_message_chars,
                Arc::new(DeterministicRouter::new(config.prefer_local)),
            ))),
            // No provider resolved (no small-brain profile and no router_model
            // override, or the named provider failed to resolve). Degrade to the
            // deterministic engine so Auto mode still works rather than silently
            // disabling routing. This honors the "degrade to deterministic"
            // contract documented at the gateway call site and in the module
            // docs — an Err here would surface to the gateway as "routing
            // disabled," leaving the Auto tab inert.
            None => {
                tracing::warn!(
                    "brain_router engine is 'prompt' but no router provider resolved \
                     (configure a small-brain profile or set brain_router.router_model); \
                     degrading to deterministic engine so Auto mode stays functional"
                );
                Ok(Arc::new(DeterministicRouter::new(config.prefer_local)))
            }
        },
        config::BrainRouterEngine::Deterministic => {
            Ok(Arc::new(DeterministicRouter::new(config.prefer_local)))
        }
        config::BrainRouterEngine::Classifier => match decision {
            Some(provider) => Ok(Arc::new(ClassifierRouter::new(
                provider,
                config.max_message_chars,
                Arc::new(DeterministicRouter::new(config.prefer_local)),
            ))),
            // Mirror of the prompt engine's no-provider path: degrade loudly
            // so Auto mode stays functional instead of going inert.
            None => {
                tracing::warn!(
                    "brain_router engine is 'classifier' but [decision.slots] router is \
                     unbound or failed to build; degrading to deterministic engine"
                );
                Ok(Arc::new(DeterministicRouter::new(config.prefer_local)))
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use config::{BrainRouterConfig, BrainRouterEngine};
    use llm_providers::{LLMProvider, ProviderType};
    use shared::brain_router::{BrainCandidate, BrainProviderType, BrainRole, RouterRequest};
    use shared::error::Result as SharedResult;

    /// A minimal stub provider mirroring prompt.rs's `MockProvider`. Build-time
    /// never calls into the provider, so the chat/chat_stream methods can panic
    /// — they only need to exist to satisfy the trait.
    #[derive(Debug)]
    struct StubProvider;

    #[async_trait::async_trait]
    impl LLMProvider for StubProvider {
        async fn chat_stream(
            &self,
            _messages: &[llm_providers::ChatMessage],
            _tools: &[llm_providers::ToolSchema],
        ) -> SharedResult<
            std::pin::Pin<
                Box<dyn futures::Stream<Item = SharedResult<llm_providers::ChatChunk>> + Send>,
            >,
        > {
            unimplemented!("router build never calls chat_stream")
        }
        async fn chat(
            &self,
            _messages: &[llm_providers::ChatMessage],
            _tools: &[llm_providers::ToolSchema],
        ) -> SharedResult<llm_providers::ChatResponse> {
            unimplemented!("router build never calls chat")
        }
        fn with_temperature(&self, _temperature: f32) -> Arc<dyn LLMProvider> {
            Arc::new(StubProvider) as Arc<dyn LLMProvider>
        }
        fn with_reasoning_effort(&self, _effort: shared::ReasoningEffort) -> Arc<dyn LLMProvider> {
            Arc::new(StubProvider) as Arc<dyn LLMProvider>
        }
        fn model(&self) -> &str {
            "stub"
        }
        fn provider_name(&self) -> &str {
            "stub"
        }
        fn provider_type(&self) -> ProviderType {
            ProviderType::Local
        }
        async fn health_check(&self) -> bool {
            true
        }
    }

    fn candidate(name: &str, role: BrainRole) -> BrainCandidate {
        BrainCandidate {
            name: name.to_string(),
            role,
            provider_type: BrainProviderType::Cloud,
            model: "stub-model".to_string(),
            priority: 0,
            execution_only: false,
        }
    }

    #[tokio::test]
    async fn prompt_engine_with_provider_builds_prompt() {
        let config = BrainRouterConfig::default();
        let provider: Arc<dyn LLMProvider> = Arc::new(StubProvider);
        let engine = build_router_engine(&config, Some(provider), None)
            .expect("prompt + provider must build");
        assert_eq!(engine.strategy_name(), "prompt");
    }

    /// Regression: the prompt engine with no resolvable provider must degrade
    /// to the deterministic engine so Auto mode stays functional — an Err
    /// would be treated by the gateway as "routing disabled," leaving the
    /// Auto tab inert on any config without a small-brain profile.
    #[tokio::test]
    async fn prompt_engine_without_provider_degrades_to_deterministic() {
        let config = BrainRouterConfig::default();
        let engine = build_router_engine(&config, None, None).expect("must degrade, not error");
        assert_eq!(
            engine.strategy_name(),
            "deterministic",
            "prompt engine with no provider must degrade to deterministic, not disable routing"
        );
    }

    #[tokio::test]
    async fn explicit_engines_ignore_missing_provider() {
        // Construct each config directly rather than mutating after Default so
        // clippy::field_reassign_with_default stays quiet.
        let deterministic = BrainRouterConfig {
            engine: BrainRouterEngine::Deterministic,
            ..BrainRouterConfig::default()
        };
        let engine = build_router_engine(&deterministic, None, None)
            .expect("deterministic builds without provider");
        assert_eq!(engine.strategy_name(), "deterministic");
    }

    /// A degraded deterministic engine must still produce a valid routing
    /// decision — the whole point of degrading is that Auto mode keeps working.
    #[tokio::test]
    async fn degraded_deterministic_engine_routes() {
        let config = BrainRouterConfig::default();
        let engine = build_router_engine(&config, None, None).expect("must degrade");
        let request = RouterRequest {
            message: "fix the failing test".to_string(),
            has_attachments: false,
            available_brains: vec![
                candidate("local-fast", BrainRole::Small),
                candidate("cloud-strong", BrainRole::Big),
            ],
            session_context: None,
            prior_outcome: None,
        };
        let decision = engine
            .route(&request)
            .await
            .expect("degraded engine must route");
        assert!(
            decision.chosen_agent == "local-fast" || decision.chosen_agent == "cloud-strong",
            "degraded engine must pick a real candidate, got {}",
            decision.chosen_agent
        );
        assert_eq!(decision.strategy, "deterministic");
    }

    // ---- session-context excerpt builder tests ----

    use shared::types::{Message, MessageRole};

    fn msg(role: MessageRole, content: &str) -> Message {
        match role {
            MessageRole::User => Message::user(content),
            MessageRole::Assistant => Message::assistant(content),
            MessageRole::System => Message {
                role: MessageRole::System,
                content: content.to_string(),
                ..Message::user("")
            },
            MessageRole::Tool => Message {
                role: MessageRole::Tool,
                content: content.to_string(),
                ..Message::user("")
            },
        }
    }

    #[test]
    fn excerpt_is_none_for_empty_history() {
        assert!(build_session_excerpt(&[]).is_none());
    }

    #[test]
    fn excerpt_renders_recent_user_assistant_turns() {
        // A multi-turn thread produces a readable excerpt with role prefixes,
        // giving the router visibility into accumulated complexity.
        let history = vec![
            msg(MessageRole::User, "help me debug this"),
            msg(MessageRole::Assistant, "sure, show me the error"),
            msg(MessageRole::User, "it's a null pointer at line 42"),
        ];
        let excerpt = build_session_excerpt(&history).expect("non-empty excerpt");
        assert!(excerpt.contains("user: help me debug this"));
        assert!(excerpt.contains("assistant: sure, show me the error"));
        assert!(excerpt.contains("user: it's a null pointer at line 42"));
    }

    #[test]
    fn excerpt_skips_system_and_tool_messages() {
        // System/tool messages are noise for routing classification — they
        // must not appear in the excerpt.
        let history = vec![
            msg(MessageRole::System, "you are an assistant"),
            msg(MessageRole::User, "hi"),
            msg(MessageRole::Tool, "tool output: 42"),
        ];
        let excerpt = build_session_excerpt(&history).expect("non-empty excerpt");
        assert!(excerpt.contains("user: hi"));
        assert!(!excerpt.contains("you are an assistant"));
        assert!(!excerpt.contains("tool output"));
    }

    #[test]
    fn excerpt_truncates_long_content() {
        // A long assistant turn (code dump) is truncated to keep the classifier
        // prompt bounded.
        let history = vec![msg(
            MessageRole::Assistant,
            &"x".repeat(EXCERPT_CONTENT_CAP * 3),
        )];
        let excerpt = build_session_excerpt(&history).expect("non-empty excerpt");
        assert!(
            excerpt.ends_with('…'),
            "long content must be truncated with ellipsis: {excerpt}"
        );
        assert!(
            excerpt.chars().count() < EXCERPT_CONTENT_CAP * 2,
            "excerpt must be bounded"
        );
    }

    #[test]
    fn excerpt_caps_turn_count() {
        // More than EXCERPT_MAX_TURNS messages yields only the most recent
        // EXCERPT_MAX_TURNS, so the classifier cost is bounded.
        let history: Vec<Message> = (0..EXCERPT_MAX_TURNS * 3)
            .map(|i| msg(MessageRole::User, &format!("turn {i}")))
            .collect();
        let excerpt = build_session_excerpt(&history).expect("non-empty excerpt");
        let turn_lines = excerpt.lines().filter(|l| l.starts_with("user:")).count();
        assert_eq!(
            turn_lines, EXCERPT_MAX_TURNS,
            "excerpt must cap at {EXCERPT_MAX_TURNS} turns, got {turn_lines}"
        );
        // And it keeps the MOST RECENT (highest indices).
        let last = EXCERPT_MAX_TURNS * 3 - 1;
        assert!(
            excerpt.contains(&format!("turn {last}")),
            "excerpt must include the most recent turn: {excerpt}"
        );
    }
}
