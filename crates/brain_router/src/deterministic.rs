//! Deterministic routing engine — a code-based heuristic port of the default-
//! chat `RouteTask` classifier and score. Zero latency, zero tokens. The
//! default strategy when `[brain_router] strategy = "deterministic"`, and the
//! automatic fallback the prompt engine degrades to on any provider/parse
//! failure.
//!
//! This is a self-contained copy of `crates/agent/src/routing.rs`'s
//! classification, adapted to operate on `shared::brain_router::BrainCandidate`
//! instead of the agent crate's private `ManagedAgent`. The agent-crate
//! originals stay as the default-chat path; the router gets its own copy so
//! the engine is replaceable without touching the agent loop.

use std::time::Instant;

use crate::RouterEngine;
use async_trait::async_trait;
use shared::brain_router::{
    BrainCandidate, BrainProviderType, BrainRole, RouterDecision, RouterRequest,
};
use shared::error::Result;

/// Coarse task category derived from the message shape. Drives which brain the
/// heuristic prefers — quick chat → small brain; planning/long-context/vision →
/// big brain. Ported verbatim from `agent::routing::RouteTask`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RouteTask {
    QuickChat,
    Planning,
    LongContext,
    Vision,
}

impl RouteTask {
    fn classify(message: &str, has_attachments: bool) -> Self {
        if has_attachments {
            return Self::Vision;
        }
        let lower = message.to_lowercase();
        if message.len() > 8_000 || lower.contains("long context") || lower.contains("entire repo")
        {
            return Self::LongContext;
        }
        if contains_any(
            &lower,
            &[
                "fix",
                "debug",
                "error",
                "stack trace",
                "test",
                "cargo",
                "clippy",
                "diff",
                "implement",
                "refactor",
                "compile",
                "workspace",
                "pull request",
            ],
        ) {
            return Self::Planning;
        }
        if contains_any(
            &lower,
            &[
                "plan",
                "strategy",
                "architecture",
                "design",
                "review",
                "tradeoff",
                "roadmap",
            ],
        ) {
            return Self::Planning;
        }
        Self::QuickChat
    }
}

fn contains_any(value: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| value.contains(needle))
}

/// Count `user:`/`assistant:` prefixed lines in the session-context excerpt —
/// the accumulated-history depth signal. A deep multi-turn thread promotes a
/// QuickChat classification to Planning (see `route`).
pub(crate) fn excerpt_turn_depth(excerpt: Option<&str>) -> usize {
    let Some(excerpt) = excerpt else {
        return 0;
    };
    excerpt
        .lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            trimmed.starts_with("user:") || trimmed.starts_with("assistant:")
        })
        .count()
}

/// The deterministic engine. Stateless except for the `prefer_local` config
/// knob; safe to share across concurrent router launches.
#[derive(Debug)]
pub struct DeterministicRouter {
    prefer_local: bool,
}

impl DeterministicRouter {
    pub fn new(prefer_local: bool) -> Self {
        Self { prefer_local }
    }

    /// Score one candidate against the task. Mirrors `AgentPool::route_score`:
    /// a sum of weighted heuristics — provider locality, task↔role fit, and a
    /// model-name sub-score. Higher is better. Cohort overrides (priority,
    /// execution_only) are applied last so the operator's tuning always wins
    /// ties and can demote an execution-only brain.
    fn score(&self, candidate: &BrainCandidate, task: RouteTask) -> i32 {
        let mut score = 0;
        // Prefer local providers when the operator opted in (mirrors the
        // default-chat `prefer_local` bonus).
        if self.prefer_local && candidate.provider_type == BrainProviderType::Local {
            score += 40;
        }
        // Non-local (cloud) providers get a bonus on the heavier task classes.
        if candidate.provider_type != BrainProviderType::Local {
            score += match task {
                RouteTask::Planning | RouteTask::LongContext => 30,
                RouteTask::Vision => 45,
                RouteTask::QuickChat => 0,
            };
        }
        // Big brains (stronger models) get a bonus on planning/long-context.
        if candidate.role == BrainRole::Big {
            score += match task {
                RouteTask::Planning | RouteTask::LongContext => 25,
                RouteTask::Vision => 10,
                RouteTask::QuickChat => 0,
            };
        }
        // Model-name sub-score: strong model names lean planning/long-context,
        // small model names lean quick chat.
        score += model_route_score(&candidate.model, task);
        // Cohort overrides — applied last so operator tuning decides ties and
        // can demote an execution-only brain below the primaries. The execution
        // penalty is large enough that an execution-only brain only wins when
        // every primary is absent or scored identically.
        score += candidate.priority;
        if candidate.execution_only {
            score -= 1_000;
        }
        score
    }
}

#[async_trait]
impl RouterEngine for DeterministicRouter {
    async fn route(&self, request: &RouterRequest) -> Result<RouterDecision> {
        let start = Instant::now();
        let mut task = RouteTask::classify(&request.message, request.has_attachments);
        // Accumulated-history signal: a deep multi-turn thread means this isn't
        // a quick one-off, so promote a QuickChat classification to Planning —
        // the big brain is better suited to an in-flight long-horizon task even
        // if the latest message alone reads as simple. Threshold chosen so a
        // genuine back-and-forth (not just a single prior turn) trips it.
        if matches!(task, RouteTask::QuickChat) {
            let depth = excerpt_turn_depth(request.session_context.as_deref());
            if depth >= 4 {
                task = RouteTask::Planning;
            }
        }
        let candidates = &request.available_brains;

        // Empty roster: a cohort naming only unknown brains can resolve to
        // zero candidates at generation build. Indexing [0] on that would
        // panic (release builds abort) — an explicit error routes to the
        // caller's degrade path instead.
        if candidates.is_empty() {
            return Err(shared::error::Error::Config(
                "no agents available to route between — the roster resolved empty".to_string(),
            ));
        }

        // Score every candidate; pick the highest. Ties broken by candidate
        // name (stable, deterministic) — mirrors `AgentPool::route_agent`'s
        // max-by-key tiebreak.
        let prior_small_failed = matches!(
            request.prior_outcome.as_ref(),
            Some(p) if p.chosen_role == BrainRole::Small
                && p.status != shared::brain_router::PriorRouterStatus::Completed
        );
        let mut ranked = candidates
            .iter()
            .map(|c| {
                let mut s = self.score(c, task);
                // Closed-loop bias: don't re-pick a small brain that just
                // failed/cancelled. A prior failure is a strong signal, so the
                // bonus is large enough to overcome the small-brain's usual
                // prefer-local + quick-chat advantage — but not so large it
                // overrides an explicit operator priority pin.
                if prior_small_failed && c.role == BrainRole::Big {
                    s += 60;
                }
                (s, c.name.as_str(), c)
            })
            .collect::<Vec<_>>();
        ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));

        let (top_score, top_name, top) = ranked[0];

        // Confidence from the score margin between the top two candidates,
        // mapped into [0.5, 1.0]. A single candidate (no comparison) is a
        // forced choice, not a confident one — baseline 0.5. A decisive margin
        // (≥30 — one full heuristic bonus) saturates at 1.0; a tie (margin 0)
        // lands at 0.5. Heuristic, not calibrated — good enough for a badge
        // and to flag low-confidence decisions.
        let confidence = if ranked.len() <= 1 {
            0.5
        } else {
            let second_score = ranked[1].0;
            let margin = (top_score - second_score).max(0) as f32;
            ((0.5 + margin / 60.0).min(1.0) * 100.0).round() / 100.0
        };

        let rationale = match task {
            RouteTask::QuickChat => "quick question — small brain".to_string(),
            RouteTask::Planning => "planning or coding task — big brain".to_string(),
            RouteTask::LongContext => "long-context task — big brain".to_string(),
            RouteTask::Vision => "vision task (attachments) — big brain".to_string(),
        };

        Ok(RouterDecision {
            chosen_agent: top_name.to_string(),
            chosen_role: top.role,
            strategy: self.strategy_name(),
            confidence,
            rationale,
            router_tokens: None,
            router_latency_ms: start.elapsed().as_millis() as u64,
        })
    }

    fn strategy_name(&self) -> &'static str {
        "deterministic"
    }
}

/// Model-name sub-score, ported from `agent::routing::model_route_score`.
/// Substring match on the model name: strong names (gpt-4/5,
/// qwen3-32, coder, large) lean planning/long-context; small names (0.5b …
/// 3b, mini, small) lean quick chat.
fn model_route_score(model: &str, task: RouteTask) -> i32 {
    let model = model.to_lowercase();
    let strong = contains_any(
        &model,
        &[
            "gpt-4",
            "gpt-5",
            "qwen3-32",
            "qwen3-coder",
            "coder",
            "large",
        ],
    );
    let small = contains_any(&model, &["0.5b", "0.8b", "1.5b", "3b", "mini", "small"]);
    match task {
        RouteTask::QuickChat if small => 8,
        RouteTask::Planning | RouteTask::LongContext if strong => 18,
        // Vision selection is driven by the operator's roster (attachments →
        // big brain), not by guessing from the model name — same rationale as
        // the agent-crate original.
        RouteTask::Vision => 0,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn small(name: &str, model: &str) -> BrainCandidate {
        BrainCandidate {
            name: name.to_string(),
            role: BrainRole::Small,
            provider_type: BrainProviderType::Local,
            model: model.to_string(),
            priority: 0,
            execution_only: false,
        }
    }

    fn big(name: &str, model: &str) -> BrainCandidate {
        BrainCandidate {
            name: name.to_string(),
            role: BrainRole::Big,
            provider_type: BrainProviderType::Cloud,
            model: model.to_string(),
            priority: 0,
            execution_only: false,
        }
    }

    fn request(message: &str, brains: Vec<BrainCandidate>) -> RouterRequest {
        RouterRequest {
            message: message.to_string(),
            has_attachments: false,
            available_brains: brains,
            session_context: None,
            prior_outcome: None,
        }
    }

    #[tokio::test]
    async fn quick_chat_routes_to_small_brain() {
        let engine = DeterministicRouter::new(true);
        let decision = engine
            .route(&request(
                "hi",
                vec![small("grug", "qwen3-1.5b"), big("cloud", "gpt-4o")],
            ))
            .await
            .unwrap();
        assert_eq!(decision.chosen_agent, "grug");
        assert_eq!(decision.chosen_role, BrainRole::Small);
        assert_eq!(decision.strategy, "deterministic");
        assert!(decision.confidence >= 0.5);
        assert!(decision.rationale.contains("small brain"));
        assert!(decision.router_tokens.is_none());
    }

    #[tokio::test]
    async fn planning_task_routes_to_big_brain() {
        let engine = DeterministicRouter::new(true);
        let decision = engine
            .route(&request(
                "plan the architecture for the new auth module and review the tradeoffs",
                vec![small("grug", "qwen3-1.5b"), big("cloud", "gpt-4o")],
            ))
            .await
            .unwrap();
        assert_eq!(decision.chosen_agent, "cloud");
        assert_eq!(decision.chosen_role, BrainRole::Big);
        assert!(decision.rationale.contains("big brain"));
    }

    #[tokio::test]
    async fn long_context_routes_to_big_brain() {
        let engine = DeterministicRouter::new(true);
        let huge = "explain this\n".repeat(1_000);
        let decision = engine
            .route(&request(
                &huge,
                vec![small("grug", "qwen3-1.5b"), big("cloud", "gpt-4o")],
            ))
            .await
            .unwrap();
        assert_eq!(decision.chosen_role, BrainRole::Big);
        assert!(decision.rationale.contains("long-context"));
    }

    #[tokio::test]
    async fn attachments_route_to_big_brain() {
        let engine = DeterministicRouter::new(true);
        let req = RouterRequest {
            message: "what's in this image?".to_string(),
            has_attachments: true,
            available_brains: vec![small("grug", "qwen3-1.5b"), big("cloud", "gpt-4o")],
            session_context: None,
            prior_outcome: None,
        };
        let decision = engine.route(&req).await.unwrap();
        assert_eq!(decision.chosen_role, BrainRole::Big);
        assert!(decision.rationale.contains("vision"));
    }

    #[tokio::test]
    async fn single_candidate_returns_it() {
        let engine = DeterministicRouter::new(true);
        let decision = engine
            .route(&request("hello", vec![small("only", "qwen3-1.5b")]))
            .await
            .unwrap();
        assert_eq!(decision.chosen_agent, "only");
        // A single candidate is a tie (margin 0) → baseline 0.5 confidence.
        assert_eq!(decision.confidence, 0.5);
    }

    #[tokio::test]
    async fn confidence_saturates_at_one_on_decisive_margin() {
        let engine = DeterministicRouter::new(true);
        // Planning task: big brain wins by a wide margin.
        let decision = engine
            .route(&request(
                "implement the refactor and run cargo test",
                vec![small("grug", "qwen3-1.5b"), big("cloud", "gpt-4o")],
            ))
            .await
            .unwrap();
        assert_eq!(decision.confidence, 1.0);
    }

    #[tokio::test]
    async fn priority_override_swings_routing() {
        // "hi" → small brain normally. A high priority on the big brain flips it.
        let engine = DeterministicRouter::new(false);
        let mut big_override = big("cloud", "gpt-4o");
        big_override.priority = 1000;
        let decision = engine
            .route(&request(
                "hi",
                vec![small("grug", "qwen3-1.5b"), big_override],
            ))
            .await
            .unwrap();
        assert_eq!(decision.chosen_agent, "cloud");
    }

    #[tokio::test]
    async fn execution_only_brain_is_not_picked_first() {
        // "implement the feature" → big brain normally. But if the big brain is
        // execution-only, the small brain wins instead — execution-only brains
        // are overflow, not primaries.
        let engine = DeterministicRouter::new(false);
        let mut big_overflow = big("cloud", "gpt-4o");
        big_overflow.execution_only = true;
        let decision = engine
            .route(&request(
                "implement the feature",
                vec![small("grug", "qwen3-1.5b"), big_overflow],
            ))
            .await
            .unwrap();
        assert_eq!(decision.chosen_agent, "grug");
    }

    /// Build a request with the context signals set, so we can exercise the
    /// accumulated-history and prior-outcome behavior.
    fn request_with(
        message: &str,
        brains: Vec<BrainCandidate>,
        session_context: Option<&str>,
        prior_outcome: Option<shared::brain_router::PriorRouterOutcome>,
    ) -> RouterRequest {
        RouterRequest {
            message: message.to_string(),
            has_attachments: false,
            available_brains: brains,
            session_context: session_context.map(|s| s.to_string()),
            prior_outcome,
        }
    }

    #[tokio::test]
    async fn deep_history_promotes_quickchat_to_big_brain() {
        // The same "hi" that routes to the small brain on a fresh session
        // should route to the big brain when there's a deep multi-turn thread
        // — it's an in-flight long-horizon task, not a quick one-off.
        let engine = DeterministicRouter::new(true);
        let brains = vec![small("grug", "qwen3-1.5b"), big("cloud", "gpt-4o")];

        // Fresh session: quick chat → small brain.
        let fresh = engine.route(&request("hi", brains.clone())).await.unwrap();
        assert_eq!(
            fresh.chosen_role,
            BrainRole::Small,
            "fresh quick chat → small"
        );

        // Deep thread (4+ turns): promoted to Planning → big brain.
        let deep_ctx = "user: let's refactor the auth module\n\
                        assistant: ok, here's the plan\n\
                        user: start with the token refresh\n\
                        assistant: done, next?\n";
        let deep = engine
            .route(&request_with("hi", brains, Some(deep_ctx), None))
            .await
            .unwrap();
        assert_eq!(
            deep.chosen_role,
            BrainRole::Big,
            "deep multi-turn thread must promote to big brain"
        );
    }

    #[tokio::test]
    async fn prior_small_brain_failure_biases_to_big_brain() {
        // Closed-loop feedback: a small brain that just failed on the prior
        // turn should not be re-picked. "hi" (which normally → small brain)
        // routes to the big brain when the prior small-brain run failed.
        let engine = DeterministicRouter::new(true);
        let brains = vec![small("grug", "qwen3-1.5b"), big("cloud", "gpt-4o")];

        let prior = shared::brain_router::PriorRouterOutcome {
            chosen_role: BrainRole::Small,
            status: shared::brain_router::PriorRouterStatus::Failed,
        };
        let decision = engine
            .route(&request_with("hi", brains, None, Some(prior)))
            .await
            .unwrap();
        assert_eq!(
            decision.chosen_role,
            BrainRole::Big,
            "prior small-brain failure must bias to big brain"
        );
    }

    #[tokio::test]
    async fn prior_small_brain_success_does_not_bias() {
        // A completed prior run is no signal — don't bias on success. The
        // quick chat still routes to the small brain.
        let engine = DeterministicRouter::new(true);
        let brains = vec![small("grug", "qwen3-1.5b"), big("cloud", "gpt-4o")];
        let prior = shared::brain_router::PriorRouterOutcome {
            chosen_role: BrainRole::Small,
            status: shared::brain_router::PriorRouterStatus::Completed,
        };
        let decision = engine
            .route(&request_with("hi", brains, None, Some(prior)))
            .await
            .unwrap();
        assert_eq!(
            decision.chosen_role,
            BrainRole::Small,
            "a completed prior run must not bias routing"
        );
    }
}
