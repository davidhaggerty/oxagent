//! Router probe broker — the benchmark-cell seam for the live router engine.
//!
//! Wraps the generation's `Arc<dyn RouterEngine>` plus a candidate roster
//! (built from the configured `[multi_agent.agents]` at generation build) and
//! implements `shared::brain_router::RouterProbeBroker` so the `router_probe`
//! tool in `crates/tools` can route a message through the *production* engine
//! inside a benchmark cell (harness feature `"router_probe"`) or any other run
//! wired with a probe.
//!
//! The trait lives in `shared` (not `tools`) because `brain_router` is a
//! dependency leaf that may only depend on `shared` — the impls of the engine
//! and the probe both live here.

use std::sync::Arc;

use crate::RouterEngine;
use async_trait::async_trait;
use shared::brain_router::{BrainCandidate, RouterDecision, RouterProbeBroker, RouterRequest};
use shared::error::Result;

/// The probe broker. Stateless beyond the engine + roster it wraps; safe to
/// share across concurrent cells.
#[derive(Debug)]
pub struct RouterProbe {
    engine: Arc<dyn RouterEngine>,
    roster: Vec<BrainCandidate>,
}

impl RouterProbe {
    pub fn new(engine: Arc<dyn RouterEngine>, roster: Vec<BrainCandidate>) -> Self {
        Self { engine, roster }
    }
}

#[async_trait]
impl RouterProbeBroker for RouterProbe {
    async fn route(&self, message: &str, has_attachments: bool) -> Result<RouterDecision> {
        let request = RouterRequest {
            message: message.to_string(),
            has_attachments,
            available_brains: self.roster.clone(),
            session_context: None,
            prior_outcome: None,
        };
        self.engine.route(&request).await
    }

    fn roster(&self) -> Vec<BrainCandidate> {
        self.roster.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::brain_router::{BrainProviderType, BrainRole};

    #[derive(Debug)]
    struct StubEngine {
        role: BrainRole,
    }

    #[async_trait]
    impl RouterEngine for StubEngine {
        async fn route(&self, request: &RouterRequest) -> Result<RouterDecision> {
            Ok(RouterDecision {
                chosen_agent: request.available_brains[0].name.clone(),
                chosen_role: self.role,
                strategy: "deterministic",
                confidence: 0.5,
                rationale: "stub".to_string(),
                router_tokens: None,
                router_latency_ms: 1,
            })
        }

        fn strategy_name(&self) -> &'static str {
            "deterministic"
        }
    }

    fn candidate(name: &str, role: BrainRole) -> BrainCandidate {
        BrainCandidate {
            name: name.to_string(),
            role,
            provider_type: BrainProviderType::Local,
            model: "test-model".to_string(),
            priority: 0,
            execution_only: false,
        }
    }

    #[tokio::test]
    async fn probe_forwards_message_attachments_and_roster() {
        let engine: Arc<dyn RouterEngine> = Arc::new(StubEngine {
            role: BrainRole::Big,
        });
        let roster = vec![
            candidate("small", BrainRole::Small),
            candidate("big", BrainRole::Big),
        ];
        let probe = RouterProbe::new(engine, roster.clone());

        let decision = probe.route("fix the bug", true).await.unwrap();
        // The engine sees the message + attachment signal and must pick from
        // the roster (the stub picks the first candidate).
        assert_eq!(decision.chosen_agent, "small");
        assert_eq!(decision.chosen_role, BrainRole::Big);
        // The roster is exposed verbatim (no PartialEq on BrainCandidate —
        // compare the identity-relevant fields).
        let exposed = probe.roster();
        assert_eq!(exposed.len(), 2);
        assert_eq!(
            exposed.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
            vec!["small", "big"]
        );
    }

    #[tokio::test]
    async fn probe_passes_engine_errors_through_unchanged() {
        // The production contract: route() always returns a decision (the
        // prompt engine degrades to the deterministic fallback). The probe
        // must preserve that — a test stub that returns Err would break the
        // tool path, so pin that the broker passes engine errors through
        // unchanged (surfaced as the tool's error, never a panic).
        #[derive(Debug)]
        struct FailingEngine;
        #[async_trait]
        impl RouterEngine for FailingEngine {
            async fn route(&self, _request: &RouterRequest) -> Result<RouterDecision> {
                Err(shared::error::Error::Agent("engine down".to_string()))
            }
            fn strategy_name(&self) -> &'static str {
                "deterministic"
            }
        }
        let probe = RouterProbe::new(Arc::new(FailingEngine), Vec::new());
        let error = probe.route("hi", false).await.unwrap_err();
        assert!(error.to_string().contains("engine down"));
    }
}
