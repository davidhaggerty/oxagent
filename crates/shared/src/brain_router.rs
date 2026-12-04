//! Brain Router types — protocol shapes for the Brain Router chat mode.
//!
//! These are the wire types that cross the `tools ↔ brain_router` crate
//! boundary: the [`RouterEngine`] trait (defined in `crates/tools`) takes a
//! [`RouterRequest`] (built at launch from the live agent roster + the user's
//! message) and returns a [`RouterDecision`]. They live here in `shared` so
//! neither `crates/tools` (which defines the trait) nor `crates/gateway`
//! (which stores the trait object on the runtime generation) needs a dependency on
//! `crates/brain_router` — the impls live there, the shapes live here.
//!
//! This mirrors the `shared::swarm` layout (shapes in `shared`, trait in
//! `tools`, impl in a dedicated crate) so the engine is open for movement: a
//! future "tiny local model as a dedicated third router provider" is a new
//! impl + one `[brain_router] strategy` value, not a structural change.
//!
//! These shapes are deliberately self-contained — `shared` cannot depend on
//! `llm-providers` (the reverse dep would cycle), so [`BrainRole`] and
//! [`BrainProviderType`] are owned here and converted at the gateway boundary
//! where the live `AgentRole`/`ProviderType` are known.

use crate::error::Result;
use serde::{Deserialize, Serialize};

/// Which brain a routing decision assigned. Mirrors the
/// `llm_providers::AgentRole` split (`Big`/`Small`) so router decisions
/// compose with the configured provider roster without `shared` taking a
/// dependency on `llm-providers`. The gateway converts from `AgentRole` at
/// the boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrainRole {
    Big,
    Small,
}

impl BrainRole {
    pub fn as_str(self) -> &'static str {
        match self {
            BrainRole::Big => "big",
            BrainRole::Small => "small",
        }
    }
}

/// Convert from a string role label (`"big"` / `"small"`), as read from
/// config columns or DB rows. Unknown strings default to [`BrainRole::Big`] —
/// the safer (more capable) choice when the persisted value is ambiguous.
impl From<&str> for BrainRole {
    fn from(value: &str) -> Self {
        match value.to_ascii_lowercase().as_str() {
            "small" => BrainRole::Small,
            _ => BrainRole::Big,
        }
    }
}

/// Provider classification mirrored from `llm_providers::ProviderType`. Owned
/// here (not re-exported) so `shared` stays free of the `llm-providers` dep.
/// The gateway converts at the boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrainProviderType {
    Local,
    Cloud,
    Hybrid,
}

/// One candidate brain the router may select. Built at launch from the live
/// agent pool — the host filters the configured `[multi_agent.agents]` roster
/// down to the cohort the operator assembled, then stamps each with its
/// per-member overrides (priority, execution_only).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrainCandidate {
    /// The agent profile id (the `[multi_agent.agents.<id>]` key).
    pub name: String,
    pub role: BrainRole,
    pub provider_type: BrainProviderType,
    /// The provider's resolved model name, for the router's prompt to
    /// describe each candidate without leaking the agent profile beyond its
    /// model id.
    pub model: String,
    /// Priority weight from the cohort member config. Higher biases the
    /// deterministic engine toward this brain on near-ties. The
    /// prompt engine receives it as guidance. Default 0.
    #[serde(default)]
    pub priority: i32,
    /// When `true`, this brain may be *executed* but the engine will not *pick
    /// it first* — it is a fallback/fill brain, not a primary. The
    /// deterministic engine applies a penalty; the prompt engine is
    /// instructed to treat it as overflow-only.
    #[serde(default)]
    pub execution_only: bool,
}

/// The terminal outcome of a prior router run on the same session, surfaced
/// to the engine as closed-loop feedback so a recent misroute isn't repeated.
/// This is the practical form of "mid-session re-evaluation": rather than
/// re-routing mid-turn (which would require splitting the OxLoop), the router
/// looks back at what just happened and biases the next decision accordingly.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PriorRouterOutcome {
    /// Which brain the prior run picked.
    pub chosen_role: BrainRole,
    /// Whether that run succeeded, failed, or was cancelled.
    pub status: PriorRouterStatus,
}

/// How the prior router run ended.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PriorRouterStatus {
    Completed,
    Failed,
    Cancelled,
}

/// The request the gateway hands the router at launch: the user's message,
/// whether it carried attachments, the candidate roster the router may choose
/// among, and optional context signals (recent history + prior-run outcome)
/// that let the engine weigh accumulated complexity and avoid repeating a
/// recent misroute.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouterRequest {
    /// The user's message verbatim (truncated by the caller before handing it
    /// to a prompt engine to bound the classification cost).
    pub message: String,
    /// True if the message carried image/PDF attachments — vision-capable
    /// brains are preferred, mirroring the default-chat `RouteTask::Vision`
    /// branch.
    pub has_attachments: bool,
    /// The candidates the router may choose among. Never empty — the gateway
    /// rejects a router launch with no configured brains before calling the
    /// engine.
    pub available_brains: Vec<BrainCandidate>,
    /// Optional recent-history excerpt so the router can consider
    /// conversational context, not just the latest turn. `None` for a fresh
    /// session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_context: Option<String>,
    /// Optional outcome of the prior router run on this session — closed-loop
    /// feedback so the engine can bias away from a brain that just failed
    /// (e.g. a small brain that errored on the previous turn). `None` for the
    /// session's first router run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prior_outcome: Option<PriorRouterOutcome>,
}

/// A routing decision: which brain runs the turn, why, and how confident the
/// engine is. Persisted on the `router_runs` row and surfaced to the UI as a
/// badge ("→ Small Brain · quick question · 92%").
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouterDecision {
    /// The chosen agent profile id. Must be one of `request.available_brains`
    /// (validated by the caller; engines that invent ids are rejected).
    pub chosen_agent: String,
    pub chosen_role: BrainRole,
    /// Which engine produced this decision (`"prompt"` | `"deterministic"`).
    /// Lets the UI and the persisted row distinguish a model-driven decision
    /// from a heuristic one for analytics.
    pub strategy: &'static str,
    /// Engine-reported confidence in `[0.0, 1.0]`. Heuristic engines derive it
    /// from the score margin between the top two candidates; prompt engines
    /// take it from the model's JSON output. Saturating-clamped at the caller.
    pub confidence: f32,
    /// One-line human-readable rationale shown in the decision badge.
    pub rationale: String,
    /// Tokens used by the router's own classification call, if any. `None` for
    /// the deterministic engine (no model call).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub router_tokens: Option<u64>,
    /// Wall-clock latency of the routing call in milliseconds.
    pub router_latency_ms: u64,
}

/// The benchmark-cell seam for the live router engine (the harness-abilities
/// `router_probe_live_engine` task, harness feature `"router_probe"`).
///
/// This trait is deliberately defined in `shared` (not `tools` like
/// `SwarmOrchestrator`/`ConsultBroker`) because `crates/brain_router` — the
/// home of the `RouterEngine` impls — is a dependency leaf that may only
/// depend on `shared`. The impl wraps the live engine plus the candidate
/// roster; the `router_probe` tool in `crates/tools` holds an
/// `Option<Arc<dyn RouterProbeBroker>>` on `ToolContext` (mirroring
/// `consult_broker`) and surfaces a clear error when the run was not wired
/// with one.
#[async_trait::async_trait]
pub trait RouterProbeBroker: Send + Sync + std::fmt::Debug {
    /// Route one message through the live engine and return its decision.
    /// `has_attachments` mirrors the attachment signal the production router
    /// sees at launch. Implementations must never error into the tool path —
    /// every `RouterEngine::route` returns a decision (the prompt engine
    /// degrades to the deterministic fallback), so a probe failure is the
    /// engine itself failing, surfaced as the tool's error.
    async fn route(&self, message: &str, has_attachments: bool) -> Result<RouterDecision>;

    /// The candidate roster the engine chooses among, for tool output
    /// transparency (the model sees which brains exist and their roles).
    fn roster(&self) -> Vec<BrainCandidate>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brain_role_serializes_lowercase() {
        // The on-wire shape is part of the persisted-row contract and the SSE
        // payload the desktop badge renders, so lock it.
        assert_eq!(serde_json::to_string(&BrainRole::Big).unwrap(), "\"big\"");
        assert_eq!(
            serde_json::to_string(&BrainRole::Small).unwrap(),
            "\"small\""
        );
        let back: BrainRole = serde_json::from_str("\"small\"").unwrap();
        assert_eq!(back, BrainRole::Small);
    }

    #[test]
    fn brain_provider_type_serializes_lowercase() {
        assert_eq!(
            serde_json::to_string(&BrainProviderType::Local).unwrap(),
            "\"local\""
        );
        let back: BrainProviderType = serde_json::from_str("\"cloud\"").unwrap();
        assert_eq!(back, BrainProviderType::Cloud);
    }
}
