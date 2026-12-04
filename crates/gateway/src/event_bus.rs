//! The gateway's outbound event bus.
//!
//! Every SSE surface that follows a run — the send streams, the re-attach
//! stream, swarm progress, router decisions, goal drains — is a SUBSCRIBER of
//! this one bus, so one event fans out to N connections. Two per-subscriber
//! costs are structural in that shape and are removed here:
//!
//! - **Serialization.** The wire frame is `data: <json of Event::data>`. Doing
//!   `serde_json::to_string` inside each subscriber's loop serializes the same
//!   bytes N times — expensive exactly when it matters most, since content
//!   deltas are the highest-frequency event on the bus. The payload is
//!   serialized once, by the publisher, and the subscribers share it.
//! - **Deep clone.** A `broadcast::Sender<GatewayMessage>` hands every
//!   subscriber its own clone of the message, and `Event::data` is a
//!   `serde_json::Value` — a full tree clone per subscriber per event. The bus
//!   carries `Arc<BusEvent>` instead, so a subscriber's receive is a pointer
//!   bump.
//!
//! The remaining per-subscriber copy is the SSE frame's own `String`, which
//! axum's `Event` builder owns; it is a flat memcpy of bytes that are already
//! serialized.

use std::sync::Arc;

use crate::protocol::{Event, GatewayMessage};
use tokio::sync::broadcast;

/// One message on the bus, pre-serialized for the SSE `data:` field.
#[derive(Debug)]
pub struct BusEvent {
    pub message: GatewayMessage,
    /// The `data:` payload — `Event::data` serialized once at publish time.
    /// A `serde_json::to_string` failure (impossible for a `Value`, which is
    /// always serializable) degrades to `{}`, the same fallback the
    /// per-subscriber paths used.
    pub data_json: Arc<str>,
    /// Monotonic per-process publish sequence, stamped by
    /// `TransportState::publish_bus` and surfaced as the SSE frame `id:` —
    /// the cursor the global `/api/v1/events` surface replays past. `0` for
    /// events constructed without the sequence (tests).
    pub seq: u64,
}

impl BusEvent {
    pub fn new(message: GatewayMessage) -> Self {
        Self::with_seq(message, 0)
    }

    pub(crate) fn with_seq(message: GatewayMessage, seq: u64) -> Self {
        let data_json: Arc<str> = match &message {
            GatewayMessage::Event(event) => {
                Arc::from(serde_json::to_string(&event.data).unwrap_or_else(|_| "{}".to_string()))
            }
        };
        Self {
            message,
            data_json,
            seq,
        }
    }

    /// The broadcastable event inside this message. The bus carries only
    /// events today; the accessor keeps subscribers off the enum's shape.
    pub fn event(&self) -> &Event {
        match &self.message {
            GatewayMessage::Event(event) => event,
        }
    }
}

/// The bus handle held by `TransportState` and cloned into publishers.
pub type EventBus = broadcast::Sender<Arc<BusEvent>>;

/// The bus capacity, and the reason a lagging subscriber skips events instead
/// of stalling the publisher.
pub const EVENT_BUS_CAPACITY: usize = 100;

pub fn event_bus() -> EventBus {
    broadcast::channel(EVENT_BUS_CAPACITY).0
}

// ---------------------------------------------------------------------------
// Channel-level replay (the global `/api/v1/events` surface)
// ---------------------------------------------------------------------------

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

/// How many channel-level events the replay ring keeps. The ring records only
/// the channel events listed in `is_channel_event` — the per-run `oxloop.event`
/// activity envelope (thousands of token deltas per run) is deliberately
/// excluded, so the ring holds hours of session-level traffic, not seconds.
pub(crate) const BUS_REPLAY_CAPACITY: usize = 1024;

/// The per-connection replay window: a cursor further behind the ring than
/// this many entries degrades to a single `resync.required` frame (the
/// client refetches authoritative state via REST) instead of a truncated
/// slice — never guess across a gap.
pub const BUS_REPLAY_WINDOW: usize = 500;

/// Whether a bus event name belongs to the channel-level surface. The
/// per-run `oxloop.event` activity envelope is excluded: those frames are the
/// per-run streams' payload (attach via `/sessions/:id/oxloop/events`), and
/// keeping them out of the ring is what makes the ring hold session-level
/// history rather than token deltas.
pub(crate) fn is_channel_event(name: &str) -> bool {
    !matches!(name, "oxloop.event")
}

#[derive(Debug, Clone)]
pub struct ReplayEntry {
    pub seq: u64,
    pub name: String,
    pub data_json: Arc<str>,
}

/// The result of a replay read: entries strictly after the cursor, whether
/// the gap was too wide to replay safely, and where the ring's frontier is.
#[derive(Debug, Clone)]
pub struct ReplayBatch {
    pub entries: Vec<ReplayEntry>,
    pub overflow: bool,
    pub last_seq: Option<u64>,
}

/// Monotonic sequence assignment plus a bounded replay ring over the
/// channel-level events. In memory by design: after a gateway restart the
/// sequence restarts at 1 and reconnecting clients resync from their own
/// next-frame handling (the ring is the reconnect surface, not history).
pub struct BusReplay {
    capacity: usize,
    next: AtomicU64,
    ring: Mutex<VecDeque<ReplayEntry>>,
}

impl BusReplay {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            next: AtomicU64::new(0),
            ring: Mutex::new(VecDeque::new()),
        }
    }

    pub(crate) fn next_seq(&self) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub(crate) fn record(&self, seq: u64, name: &str, data_json: &Arc<str>) {
        let mut ring = self.ring.lock().expect("bus replay lock");
        while ring.len() >= self.capacity {
            ring.pop_front();
        }
        ring.push_back(ReplayEntry {
            seq,
            name: name.to_string(),
            data_json: Arc::clone(data_json),
        });
    }

    /// Channel-level events strictly after `after`. `overflow` reports a gap
    /// too wide to replay safely (more than `limit` entries behind): the
    /// caller sends one `resync.required` frame instead of a partial slice.
    pub(crate) fn replay_after(&self, after: u64, limit: usize) -> ReplayBatch {
        let ring = self.ring.lock().expect("bus replay lock");
        let pending: Vec<&ReplayEntry> = ring.iter().filter(|entry| entry.seq > after).collect();
        let overflow = pending.len() > limit;
        let entries = if overflow {
            Vec::new()
        } else {
            pending.into_iter().cloned().collect::<Vec<ReplayEntry>>()
        };
        let last_seq = ring.back().map(|entry| entry.seq);
        ReplayBatch {
            entries,
            overflow,
            last_seq,
        }
    }

    /// The ring's frontier — `None` before the first channel event.
    pub fn last_seq(&self) -> Option<u64> {
        self.ring
            .lock()
            .expect("bus replay lock")
            .back()
            .map(|e| e.seq)
    }
}

#[cfg(test)]
mod replay_tests {
    use super::*;

    #[test]
    fn ring_evicts_oldest_and_replays_strictly_after_the_cursor() {
        let replay = BusReplay::new(3);
        for seq in 1..=5u64 {
            replay.record(
                seq,
                "run.completed",
                &Arc::from(format!("{{\"seq\":{seq}}}")),
            );
        }
        // Capacity 3: seqs 3, 4, 5 survive.
        let batch = replay.replay_after(0, 500);
        assert_eq!(
            batch
                .entries
                .iter()
                .map(|entry| entry.seq)
                .collect::<Vec<_>>(),
            vec![3, 4, 5]
        );
        assert!(!batch.overflow);
        assert_eq!(batch.last_seq, Some(5));

        // Strictly after: a cursor inside the ring skips everything at or
        // below it.
        let batch = replay.replay_after(4, 500);
        assert_eq!(
            batch.entries.iter().map(|e| e.seq).collect::<Vec<_>>(),
            vec![5]
        );
    }

    #[test]
    fn a_gap_wider_than_the_window_is_overflow_not_a_truncated_slice() {
        let replay = BusReplay::new(16);
        for seq in 1..=10u64 {
            replay.record(seq, "approval.resolved", &Arc::from("{}"));
        }
        // A client at 0 is 10 entries behind with a window of 3: overflow.
        let batch = replay.replay_after(0, 3);
        assert!(batch.overflow);
        assert!(batch.entries.is_empty(), "overflow replays nothing");

        // A cursor close enough to the frontier replays fine.
        let batch = replay.replay_after(8, 3);
        assert!(!batch.overflow);
        assert_eq!(batch.entries.len(), 2);
    }

    #[test]
    fn channel_allowlist_excludes_the_per_run_activity_envelope() {
        assert!(is_channel_event("run.completed"));
        assert!(is_channel_event("approval.resolved"));
        assert!(is_channel_event("swarm.progress"));
        assert!(is_channel_event("goal.completed"));
        assert!(
            !is_channel_event("oxloop.event"),
            "token deltas are per-run payload"
        );
    }
}
