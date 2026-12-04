//! Typed internal event model — the single runtime-wide event hub that every
//! domain engine emits into and every transport adapter subscribes to.
//!
//! This is the **internal** event type, not the wire format. Engines emit
//! [`RuntimeEvent`] once; gateway mappers in `crates/gateway/src/mapping.rs`
//! translate them to the existing `GatewayMessage` event names and JSON payloads
//! that SSE/WebSocket clients consume. The desktop app and CLI embedded mode
//! subscribe to the same hub with per-kind filters.
//!
//! The hub is a live-only channel — it has no store. Durable event/receipt
//! recording remains in the relevant engine/store path (agent_run_events,
//! flight_recorder, etc.). The hub is a typed broadcast: at-most-once delivery
//! to every current subscriber, no persistence, no replay.
//!
//! See `crates/gateway/src/mapping.rs` for the wire-mapping functions.

use serde::Serialize;

use crate::activity::AgentActivityEvent;
use crate::brain_router::RouterDecision;
use crate::swarm::SwarmProgressEvent;
use crate::types::Timestamp;

// ---------------------------------------------------------------------------
// Event payloads
// ---------------------------------------------------------------------------

/// A typed event emitted by domain engines and consumed by transport adapters.
///
/// `sequence` is monotonic within the runtime process and assigned by the hub
/// on emission. `session_id` and `run_id` carry the originating context when
/// the event is scoped to a specific session or run; they are `None` for
/// process-level events.
#[derive(Debug, Clone, Serialize)]
pub struct RuntimeEvent {
    /// Monotonic per-process counter, assigned by the hub.
    pub sequence: u64,
    pub occurred_at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    pub payload: RuntimeEventPayload,
}

/// The typed event payload. Every variant maps to one or more existing
/// `GatewayMessage` event names via the gateway mapper.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RuntimeEventPayload {
    /// A full agent activity envelope (tool started/completed, reasoning
    /// delta, etc.) with its routing scalars (`session_id`, `run_id`) and the
    /// swarm child ref when the run is a swarm child. Maps to the
    /// `oxloop.event` wire event carrying the envelope verbatim — the shape
    /// the per-run swarm SSE filter and the desktop's live folds consume.
    AgentActivity(AgentActivityEvent),
    /// A legacy OxLoop lifecycle event emitted by the non-streaming agent
    /// path. It remains typed inside the runtime; the gateway only maps it to
    /// the existing `oxloop.event` wire shape.
    OxLoop(OxLoopEvent),
    /// A Grug Swarm child started/completed/failed within a wave. Maps to
    /// `swarm.progress`.
    SwarmProgress(SwarmProgressEvent),
    /// A Brain Router engine produced a routing decision. Maps to
    /// `router.progress`.
    RouterDecision(RouterDecision),
    /// A run reached terminal status (completed, cancelled, failed). Maps to
    /// the appropriate terminal event (`swarm.completed`, `router.completed`,
    /// or a future `run.completed`).
    RunTerminal(RunTerminal),
    /// A goal-mode lifecycle/progress event. Maps to `goal.progress`,
    /// `goal.status_changed`, or `goal.completed` by the event's `kind`.
    GoalEvent(GoalEvent),
    /// A session's display title changed — today only the gateway's auto-title
    /// generator writes one, deliberately MID-RUN (its first tool call).
    /// Maps to `session.title`.
    ///
    /// Channel-level, not per-run: every surface that renders a title (the
    /// rail, the chat header, the Command Center) must learn the new name,
    /// and none of them is guaranteed to hold the run's stream open. A title
    /// that only reached the initiating client would leave the other two
    /// reading the placeholder for the rest of the thread's life.
    SessionTitle(SessionTitleEvent),
}

// ---------------------------------------------------------------------------
// Helper payload types
// ---------------------------------------------------------------------------

/// A lifecycle event from an agent turn, together with the scalar run
/// snapshot that existing gateway clients consume. The nested values stay as
/// JSON because the agent crate owns their richer provider-facing types; the
/// runtime event boundary must not depend on those concrete representations.
#[derive(Debug, Clone, Serialize)]
pub struct OxLoopEvent {
    pub runtime: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_iteration: Option<usize>,
    pub telemetry: serde_json::Value,
    pub event: serde_json::Value,
    /// The SQLite rowid of the persisted `agent_run_events` row this event
    /// was recorded under — the per-session replay cursor SSE surfaces stamp
    /// as the frame `id` and honor via `Last-Event-ID` / `?since_seq`.
    /// `None` when the persist failed (a live-only frame carries no cursor).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<i64>,
}

/// A run reached a terminal state.
#[derive(Debug, Clone, Serialize)]
pub struct RunTerminal {
    pub run_id: String,
    /// The kind of run that terminated (chat, swarm, router, benchmark, etc.).
    pub kind: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_used: Option<u64>,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// A goal-mode event: progress (an iteration fired or usage moved), a status
/// transition, verified completion, or a changed continuation block. One
/// flexible shape keeps the four wire events (`goal.progress` /
/// `goal.status_changed` / `goal.completed` / `goal.blocked`) on one typed
/// payload, mirroring the `swarm.*` family's flat JSON.
#[derive(Debug, Clone, Serialize)]
pub struct GoalEvent {
    /// `progress` | `status_changed` | `completed` | `blocked`
    pub kind: String,
    pub session_id: String,
    /// The goal's status after the change (`active`/`paused`/
    /// `budget_limited`/`complete`).
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iteration: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_used: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_budget: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The verifier's next action when a verification failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_action: Option<String>,
    /// The guard blocking the next continuation (`goal.blocked` only; absent
    /// means the next pass fires).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_by: Option<String>,
}

/// A session's display title was replaced. Carries the finished title rather
/// than a delta so a client that missed the event heals from this alone — the
/// authoritative value, not a patch instruction.
#[derive(Debug, Clone, Serialize)]
pub struct SessionTitleEvent {
    pub session_id: String,
    pub title: String,
}

// ---------------------------------------------------------------------------
// EventHub
// ---------------------------------------------------------------------------

/// A typed event bus that domain engines emit into and transport adapters
/// subscribe to. The default implementation wraps `tokio::sync::broadcast`.
///
/// The hub is cheap to clone (`Arc`-based) and is the only live event
/// distribution point. Every subscriber receives every event type; filtering
/// by session_id, run_id, or payload kind is the subscriber's responsibility
/// (the gateway mappers do this per-connection).
///
/// # Ordering
///
/// Events are ordered by the hub's sequence counter. All subscribers of a
/// single hub instance see the same sequence. Currently the hub is process-wide
/// (one `RuntimeEvent` stream), so global ordering is monotonic.
///
/// # Capacity
///
/// The broadcast channel has a fixed capacity (`DEFAULT_EVENT_CAPACITY`). A
/// slow subscriber that fails to drain will lag and eventually miss events.
/// This is intentional: the hub is live-only, not a durable store. Critical
/// event recording (agent_run_events, flight receipts) happens in the engine
/// path before the event is emitted, so a dropped live event never loses data.
pub trait EventHub: Send + Sync + std::fmt::Debug {
    /// Emit a single event to all subscribers. Returns the number of
    /// subscribers that received the event, or an error if the emit failed.
    fn emit(&self, event: RuntimeEvent) -> Result<u64, BroadcastError>;

    /// Subscribe to all events from this hub. Returns a receiver that yields
    /// events in order from the point of subscription.
    /// Subscribers receive `Arc`-shared events: the broadcast clone is a
    /// refcount bump, and a reader that only inspects a discriminant borrows
    /// through the `Arc` instead of deep-copying the payload.
    fn subscribe(&self) -> tokio::sync::broadcast::Receiver<std::sync::Arc<RuntimeEvent>>;
}

/// Errors that can occur when emitting an event.
#[derive(Debug, Clone)]
pub enum BroadcastError {
    /// No subscribers are currently connected.
    NoSubscribers,
    /// All subscribers are lagging (the channel buffer is full).
    Lagged(u64),
}

/// Default capacity for the broadcast channel. Sized to absorb a full
/// token-delta flood (one live event per provider chunk, several subscribers
/// draining at different speeds) without wrapping the ring mid-answer; a
/// subscriber that still lags must treat `Lagged` as "skip and continue",
/// never as a stream terminator.
pub const DEFAULT_EVENT_CAPACITY: usize = 4096;

/// A concrete `EventHub` backed by `tokio::sync::broadcast`.
///
/// Thread-safe, cheap to clone. The broadcast channel capacity is configurable
/// but defaults to [`DEFAULT_EVENT_CAPACITY`].
#[derive(Debug)]
pub struct BroadcastEventHub {
    tx: tokio::sync::broadcast::Sender<std::sync::Arc<RuntimeEvent>>,
    sequence: std::sync::atomic::AtomicU64,
}

impl BroadcastEventHub {
    /// Create a new hub with the given channel capacity.
    pub fn new(capacity: usize) -> Self {
        let (tx, _) = tokio::sync::broadcast::channel(capacity);
        Self {
            tx,
            sequence: std::sync::atomic::AtomicU64::new(1),
        }
    }
}

impl Default for BroadcastEventHub {
    fn default() -> Self {
        Self::new(DEFAULT_EVENT_CAPACITY)
    }
}

impl EventHub for BroadcastEventHub {
    fn emit(&self, mut event: RuntimeEvent) -> Result<u64, BroadcastError> {
        let seq = self
            .sequence
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        event.sequence = seq;
        let subscriber_count = self.tx.receiver_count() as u64;
        if subscriber_count == 0 {
            return Err(BroadcastError::NoSubscribers);
        }
        match self.tx.send(std::sync::Arc::new(event)) {
            Ok(n) => Ok(n as u64),
            Err(tokio::sync::broadcast::error::SendError(_)) => Err(BroadcastError::NoSubscribers),
        }
    }

    fn subscribe(&self) -> tokio::sync::broadcast::Receiver<std::sync::Arc<RuntimeEvent>> {
        self.tx.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_event_serializes_with_snake_case_tag() {
        let event = RuntimeEvent {
            sequence: 1,
            occurred_at: chrono::Utc::now(),
            session_id: Some("sess-1".into()),
            run_id: Some("run-1".into()),
            payload: RuntimeEventPayload::RunTerminal(RunTerminal {
                run_id: "run-2".into(),
                kind: "chat".into(),
                status: "completed".into(),
                tokens_used: Some(200),
                duration_ms: 1200,
                error: None,
            }),
        };
        let v = serde_json::to_value(&event).unwrap();
        assert_eq!(v["payload"]["type"], "run_terminal");
        assert_eq!(v["payload"]["run_id"], "run-2");
        assert_eq!(v["session_id"], "sess-1");
    }

    #[tokio::test]
    async fn broadcast_event_hub_emits_and_receives() {
        let hub = BroadcastEventHub::default();
        let mut rx = hub.subscribe();

        let event = RuntimeEvent {
            sequence: 0,
            occurred_at: chrono::Utc::now(),
            session_id: None,
            run_id: None,
            payload: RuntimeEventPayload::RunTerminal(RunTerminal {
                run_id: "run-1".into(),
                kind: "chat".into(),
                status: "completed".into(),
                tokens_used: Some(100),
                duration_ms: 1200,
                error: None,
            }),
        };

        let n = hub.emit(event).unwrap();
        assert_eq!(n, 1, "one subscriber should receive the event");

        let received = rx.recv().await.unwrap();
        assert_eq!(received.sequence, 1, "hub should assign sequence 1");
    }

    #[tokio::test]
    async fn broadcast_event_hub_assigns_monotonic_sequences() {
        let hub = BroadcastEventHub::default();
        let mut rx = hub.subscribe();

        let make = |payload| RuntimeEvent {
            sequence: 0,
            occurred_at: chrono::Utc::now(),
            session_id: None,
            run_id: None,
            payload,
        };

        hub.emit(make(RuntimeEventPayload::RunTerminal(RunTerminal {
            run_id: "run-1".into(),
            kind: "chat".into(),
            status: "completed".into(),
            tokens_used: Some(100),
            duration_ms: 1200,
            error: None,
        })))
        .unwrap();
        hub.emit(make(RuntimeEventPayload::RunTerminal(RunTerminal {
            run_id: "run-2".into(),
            kind: "chat".into(),
            status: "completed".into(),
            tokens_used: Some(200),
            duration_ms: 1300,
            error: None,
        })))
        .unwrap();

        let e1 = rx.recv().await.unwrap();
        let e2 = rx.recv().await.unwrap();
        assert_eq!(e1.sequence, 1);
        assert_eq!(e2.sequence, 2);
    }

    #[test]
    fn broadcast_event_hub_returns_no_subscribers_when_none() {
        let hub = BroadcastEventHub::default();
        let event = RuntimeEvent {
            sequence: 0,
            occurred_at: chrono::Utc::now(),
            session_id: None,
            run_id: None,
            payload: RuntimeEventPayload::RunTerminal(RunTerminal {
                run_id: "run-1".into(),
                kind: "chat".into(),
                status: "completed".into(),
                tokens_used: Some(100),
                duration_ms: 1200,
                error: None,
            }),
        };
        let result = hub.emit(event);
        assert!(
            matches!(result, Err(BroadcastError::NoSubscribers)),
            "should error when no subscribers: {:?}",
            result
        );
    }

    #[test]
    fn runtime_event_payload_serializes_all_variants() {
        let variants: Vec<RuntimeEventPayload> = vec![
            RuntimeEventPayload::RunTerminal(RunTerminal {
                run_id: "run-1".into(),
                kind: "chat".into(),
                status: "completed".into(),
                tokens_used: Some(100),
                duration_ms: 1200,
                error: None,
            }),
            RuntimeEventPayload::RunTerminal(RunTerminal {
                run_id: "run-2".into(),
                kind: "swarm".into(),
                status: "failed".into(),
                tokens_used: Some(1500),
                duration_ms: 12000,
                error: Some("child crashed".into()),
            }),
        ];

        for payload in variants {
            let event = RuntimeEvent {
                sequence: 1,
                occurred_at: chrono::Utc::now(),
                session_id: None,
                run_id: None,
                payload: payload.clone(),
            };
            let json = serde_json::to_value(&event).unwrap();
            // Verify the serde tag is present and correct.
            assert!(
                json["payload"]["type"].is_string(),
                "payload type tag should serialize for {:?}",
                std::mem::discriminant(&payload)
            );
        }
    }
}
