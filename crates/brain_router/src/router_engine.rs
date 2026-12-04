//! Brain Router engine seam.
//!
//! The `RouterEngine` trait is the cross-crate seam for the Brain Router chat
//! mode: the runtime generation holds an `Option<Arc<dyn RouterEngine>>`
//! and calls [`RouterEngine::route`] at launch to decide which brain (small or
//! big) runs a project-work message. The impls live alongside this trait in
//! `crates/brain_router` (`PromptRouter`, `DeterministicRouter`);
//! the request/decision shapes live in `shared::brain_router`.
//!
//! The trait lives here rather than in `crates/tools` alongside
//! `SwarmOrchestrator` and `ConsultBroker` (both of which remain there because
//! they are threaded through `ToolContext`): it is not a tool-execution
//! seam and has no presence in `ToolContext`, so `brain_router` is its natural
//! home.

use shared::brain_router::{RouterDecision, RouterRequest};
use shared::error::Result;

/// Classify a Brain Router request and pick which brain handles it.
///
/// Implementations must be deterministic given their inputs *except* the
/// prompt engine, which calls a model — but even that degrades to the
/// deterministic engine on any provider/parse failure, so a `route` call never
/// errors out into the run path: a decision is always returned.
#[async_trait::async_trait]
pub trait RouterEngine: Send + Sync + std::fmt::Debug {
    /// Pick the brain for `request`. The returned decision's `chosen_agent`
    /// must be one of `request.available_brains` — the caller validates this
    /// and rejects (falling back to the first candidate) otherwise.
    async fn route(&self, request: &RouterRequest) -> Result<RouterDecision>;

    /// Stable identifier for the strategy (`"prompt"` | `"deterministic"`).
    /// Stamped on the persisted `router_runs` row and the decision badge so
    /// analytics can distinguish model-driven from heuristic decisions.
    fn strategy_name(&self) -> &'static str;
}
