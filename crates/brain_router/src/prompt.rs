//! Prompt-based routing engine — a narrow classification prompt run on the
//! router's provider (default: the small-brain profile, or
//! `[brain_router] router_model`). The default strategy.
//!
//! The model is asked to return a small JSON object `{agent, confidence,
//! rationale}` naming which candidate brain should handle the message. On any
//! provider error or malformed response, the engine degrades to a
//! [`DeterministicRouter`] fallback so a routing call never errors into the run
//! path — the worst case is a heuristic decision, not a failed launch.

use std::sync::Arc;
use std::time::Instant;

use crate::RouterEngine;
use async_trait::async_trait;
use llm_providers::{ChatMessage, LLMProvider};
use shared::brain_router::{RouterDecision, RouterRequest};
use shared::error::Result;

use crate::DeterministicRouter;

/// The classification prompt's output ceiling (ZCode
/// `AUXILIARY_MAX_OUTPUT_TOKENS` parity): the decision is a small JSON
/// object, so a bounded auxiliary request never inherits the profile's full
/// output budget.
pub(crate) const AUXILIARY_MAX_OUTPUT_TOKENS: u64 = 5_000;

/// The prompt engine. Holds the classification provider and a deterministic
/// fallback. The prompt text is a `const` so it's trivially swappable; the
/// engine does not call tools (`&[]`), so it is one cheap non-streaming
/// completion per router launch.
pub struct PromptRouter {
    provider: Arc<dyn LLMProvider>,
    max_message_chars: usize,
    fallback: Arc<DeterministicRouter>,
}

impl std::fmt::Debug for PromptRouter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PromptRouter")
            .field("provider", &self.provider.provider_name())
            .field("model", &self.provider.model())
            .field("max_message_chars", &self.max_message_chars)
            .finish_non_exhaustive()
    }
}

impl PromptRouter {
    pub fn new(
        provider: Arc<dyn LLMProvider>,
        max_message_chars: usize,
        fallback: Arc<DeterministicRouter>,
    ) -> Self {
        Self {
            provider,
            max_message_chars,
            fallback,
        }
    }
}

#[async_trait]
impl RouterEngine for PromptRouter {
    async fn route(&self, request: &RouterRequest) -> Result<RouterDecision> {
        let start = Instant::now();
        let prompt = build_prompt(request, self.max_message_chars);
        let messages = vec![
            ChatMessage::text("system", SYSTEM_PROMPT),
            ChatMessage::text("user", prompt),
        ];

        let response = self
            .provider
            .chat_with_output_cap(&messages, &[], AUXILIARY_MAX_OUTPUT_TOKENS)
            .await;
        let latency = start.elapsed().as_millis() as u64;

        let parsed = match response {
            Ok(response) => match parse_decision(&response.content, &request.available_brains) {
                Some(mut decision) => {
                    decision.router_tokens = (!matches!(
                        response.usage.total_tokens_source,
                        llm_providers::TokenCountSource::Unknown
                    ))
                    .then_some(response.usage.total_tokens as u64);
                    decision.router_latency_ms = latency;
                    decision
                }
                None => {
                    tracing::warn!(
                        content = %response.content.chars().take(500).collect::<String>(),
                        "router model returned unparseable JSON; degrading to deterministic"
                    );
                    return self.fallback.route(request).await;
                }
            },
            Err(error) => {
                tracing::warn!(%error, "router provider call failed; degrading to deterministic");
                return self.fallback.route(request).await;
            }
        };

        Ok(parsed)
    }

    fn strategy_name(&self) -> &'static str {
        "prompt"
    }
}

/// System prompt for the classification call. Narrow and JSON-anchored so even
/// a small local model returns a usable decision. The source lives in the
/// repository prompt assets so routing guidance can be tuned without editing
/// Rust string literals.
const SYSTEM_PROMPT: &str = include_str!("../../../prompts/brain-router-system.md");

/// Build the user-side classification prompt: the candidate roster and the
/// (truncated) message. Truncation bounds the classification cost — the full
/// message is always delivered to the chosen brain, only the router sees the
/// truncated view.
fn build_prompt(request: &RouterRequest, max_message_chars: usize) -> String {
    let roster = request
        .available_brains
        .iter()
        .map(|c| {
            let role = match c.role {
                shared::brain_router::BrainRole::Small => "small",
                shared::brain_router::BrainRole::Big => "big",
            };
            // Surface cohort overrides so the model can honor operator intent:
            // an execution-only brain is marked as overflow, a non-zero
            // priority is shown as a hint.
            let mut extras = vec![];
            if c.execution_only {
                extras.push("execution-only (overflow)".to_string());
            }
            if c.priority != 0 {
                extras.push(format!("priority {:+}", c.priority));
            }
            let extras = if extras.is_empty() {
                String::new()
            } else {
                format!(" [{}]", extras.join(", "))
            };
            format!(
                "- {}: {} brain using model {}{extras}",
                c.name, role, c.model
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    let message = truncate(request.message.as_str(), max_message_chars);
    let attachments = if request.has_attachments {
        "\nThe message includes file attachments (images or PDFs)."
    } else {
        ""
    };
    // Inject recent session context when present so the router can weigh
    // accumulated-history complexity, not just the latest message. A long,
    // multi-turn thread signals a long-horizon task that may need the big
    // brain even if the latest message looks simple in isolation.
    let context_block = match &request.session_context {
        Some(ctx) if !ctx.trim().is_empty() => {
            format!("Recent conversation so far:\n{ctx}\n\n")
        }
        _ => String::new(),
    };
    // Closed-loop feedback: surface a recent misroute so the model doesn't
    // repeat it. "The prior turn went to a small brain and failed" is a strong
    // signal to escalate this turn.
    let prior_block = match &request.prior_outcome {
        Some(p) if p.status != shared::brain_router::PriorRouterStatus::Completed => {
            let role = match p.chosen_role {
                shared::brain_router::BrainRole::Small => "small",
                shared::brain_router::BrainRole::Big => "big",
            };
            let outcome = match p.status {
                shared::brain_router::PriorRouterStatus::Failed => "failed",
                shared::brain_router::PriorRouterStatus::Cancelled => "was cancelled",
                shared::brain_router::PriorRouterStatus::Completed => "completed",
            };
            format!(
                "Note: the previous turn was routed to the {role} brain and {outcome}. \
                 Avoid repeating a brain that just failed.\n\n"
            )
        }
        _ => String::new(),
    };
    include_str!("../../../prompts/brain-router-user.md")
        .replace("{roster}", &roster)
        .replace("{context}", &context_block)
        .replace("{prior}", &prior_block)
        .replace("{attachments}", attachments)
        .replace("{message}", &message)
}

pub(crate) fn truncate(message: &str, max_chars: usize) -> String {
    if message.chars().count() <= max_chars {
        return message.to_string();
    }
    let mut end = max_chars;
    let bytes = message.as_bytes();
    while end > 0 && !message.is_char_boundary(bytes[..end].len()) {
        end -= 1;
    }
    format!("{}…[truncated]", &message[..end])
}

/// Parse the model's JSON response into a [`RouterDecision`]. Returns `None`
/// on any parse failure or if the chosen agent is not in the candidate roster
/// (the model must not invent ids). Confidence is saturating-clamped to
/// `[0.0, 1.0]`.
fn parse_decision(
    content: &str,
    candidates: &[shared::brain_router::BrainCandidate],
) -> Option<RouterDecision> {
    // Models occasionally wrap JSON in prose or markdown fences; strip a
    // leading ``` fence and try to recover the JSON object.
    let json = extract_json_object(content)?;
    let parsed: ParsedDecision = serde_json::from_str(json).ok()?;
    let candidate = candidates
        .iter()
        .find(|c| c.name == parsed.agent)
        .or_else(|| {
            candidates
                .iter()
                .find(|c| c.name.eq_ignore_ascii_case(&parsed.agent))
        })?;
    let confidence = parsed.confidence.clamp(0.0, 1.0);
    Some(RouterDecision {
        chosen_agent: candidate.name.clone(),
        chosen_role: candidate.role,
        strategy: "prompt",
        confidence,
        rationale: parsed.rationale,
        router_tokens: None,
        router_latency_ms: 0,
    })
}

#[derive(serde::Deserialize)]
struct ParsedDecision {
    agent: String,
    confidence: f32,
    rationale: String,
}

/// Recover the first `{ ... }` object from the model output, tolerating a
/// leading code fence or surrounding prose. Returns the substring (still owned
/// by `content`) on success.
fn extract_json_object(content: &str) -> Option<&str> {
    let start = content.find('{')?;
    // Find the matching closing brace by depth-counting from `start`.
    let bytes = content.as_bytes();
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escape = false;
    for (i, &b) in bytes.iter().enumerate().skip(start) {
        let c = b as char;
        if in_string {
            if escape {
                escape = false;
            } else if c == '\\' {
                escape = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&content[start..=i]);
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests;
