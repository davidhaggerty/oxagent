use serde::{Deserialize, Serialize};
use shared::types::*;

/// Gateway protocol message: an event broadcast on the bus (SSE consumers).
/// The former request/command/response variants lived on the retired
/// WebSocket surface; the bus only ever carries events.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload")]
pub enum GatewayMessage {
    /// Gateway → Client: Event notification (broadcastable)
    Event(Event),
}

/// An event broadcasted by the gateway
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    pub name: String,
    pub data: serde_json::Value,
    pub timestamp: Timestamp,
}

// Predefined event names carried on the gateway broadcast bus and matched by
// the SSE streams.
pub mod events {
    pub const OXLOOP_EVENT: &str = "oxloop.event";
    /// An interactive (agent / benchmark / consult child) OxLoop run reached a
    /// terminal state. The broadcast-bus counterpart of the `run_completed`
    /// activity the initiating `/stream` client sees; carries `session_id`,
    /// `run_id`, `status`, and token totals. The re-attach SSE stream closes
    /// on it.
    pub const RUN_COMPLETED: &str = "run.completed";
    /// A Grug Swarm child started/completed/failed within a wave. Emitted by
    /// `PoolOrchestrator` through the gateway's `SwarmEventSink` so the UI can
    /// show live wave progress even though the wave runs synchronously inside
    /// the Big-Brain OxLoop turn.
    pub const SWARM_PROGRESS: &str = "swarm.progress";
    /// A whole Grug Swarm run finished (success or failure). Emitted once by
    /// the gateway's `POST /sessions/:id/swarm` handler right before it
    /// returns. Payload mirrors the POST response shape. Gives event
    /// consumers — the `/swarm/progress` SSE stream, a future WS client, a
    /// notification surface — a definitive terminal signal so they can close
    /// their subscription without waiting for the HTTP response.
    pub const SWARM_COMPLETED: &str = "swarm.completed";
    /// A note landed on a live Grug Swarm wave board from outside a child run
    /// — the operator's steer (delivery `inject` during a wave) or a direct
    /// board post (`POST /sessions/:id/swarm/board`). Payload carries
    /// `session_id`, `swarm_run_id`, `wave`, and the full `note`. Child-posted
    /// notes ride `oxloop.event` as `wave_note_posted` activities instead —
    /// they already flow through the per-run activity stream. Both fold into
    /// the operator's live board feed without a snapshot poll.
    pub(crate) const SWARM_WAVE_NOTE: &str = "swarm.wave_note";
    /// A Brain Router run published its routing decision (chosen brain +
    /// rationale + confidence). Emitted once by the `POST /sessions/:id/router`
    /// handler right after the engine classifies the message, before the chosen
    /// brain's turn runs — so the desktop can render the decision badge
    /// immediately while the answer streams.
    pub(crate) const ROUTER_PROGRESS: &str = "router.progress";
    /// A Brain Router run finished (success, failure, or cancellation). Emitted
    /// once by the supervised task when the chosen brain's turn ends. Payload
    /// carries the run id, status, tokens used, and any error — mirroring
    /// `swarm.completed` so the per-run SSE stream and the desktop bridge can
    /// treat it as a definitive terminal signal.
    pub(crate) const ROUTER_COMPLETED: &str = "router.completed";
    /// Goal-mode progress: a continuation iteration fired or usage moved.
    /// Carries `session_id`, goal `status`, `iteration`, and token
    /// used/budget. Emitted by the goal drain driver on the runtime event hub.
    pub(crate) const GOAL_PROGRESS: &str = "goal.progress";
    /// The session goal's status changed (pause / resume / budget-limited /
    /// operator write). Carries `session_id`, `status`, and the transition
    /// `reason`.
    pub(crate) const GOAL_STATUS_CHANGED: &str = "goal.status_changed";
    /// The session goal verified complete. Carries `session_id` and the
    /// verifier `reason`; the desktop turns the chip green.
    pub(crate) const GOAL_COMPLETED: &str = "goal.completed";
    /// The guard blocking an `active` goal's next continuation *changed*.
    /// Carries `session_id` and `blocked_by` (the guard name, `null` when the
    /// next pass will fire). Emitted only on a change, so a stalled goal
    /// explains itself on a live card without polling — and without spamming
    /// the bus.
    pub(crate) const GOAL_BLOCKED: &str = "goal.blocked";
    /// A pending command approval left the pending state (approved, denied,
    /// or timed out). The resolving client gets the HTTP response; this bus
    /// mirror is every OTHER client watching the session — the phone on its
    /// own connection — learning the banner can drop without a poll. Carries
    /// `session_id` (the session the approval row lives under — a delegation
    /// child when the resolve arrived through the parent's surface),
    /// `approval_id`, `run_id`, `tool_name`, `command`, `status`, and
    /// `resolved_by`.
    pub const APPROVAL_RESOLVED: &str = "approval.resolved";
    /// A session's display title changed. Carries `session_id` and the
    /// finished `title`. The gateway's auto-title generator emits it
    /// mid-run — the whole point of generating a title early is that the
    /// rail, the chat header, and the Command Center show a real name while
    /// the work is still under way, and a client learns it without polling
    /// (the previous terminal-only poll could not).
    pub(crate) const SESSION_TITLE: &str = "session.title";
}

impl GatewayMessage {
    /// Create an event message
    pub fn event(name: impl Into<String>, data: serde_json::Value) -> Self {
        Self::Event(Event {
            name: name.into(),
            data,
            timestamp: chrono::Utc::now(),
        })
    }
}
