//! Run supervision types — the host-level registry for live-run lifecycle,
//! cancellation, and parent-child relationships.
//!
//! The [`RunSupervisor`] trait defines the interface for a single process-wide
//! registry that owns:
//!
//! - Launch registration before task spawn
//! - One top-level interactive run per session across Chat, Auto, and Swarm
//! - Parent-child linkage for Swarm, Consult, benchmark cells, and scheduled work
//! - Cancellation tokens and join handles
//! - Cascading cancellation
//! - Process shutdown and bounded drain
//! - Live snapshots
//! - Removal of terminal in-memory handles
//!
//! Mode-specific engines continue to own their result models and durable tables.
//! SQLite is the canonical source for completed status and results; the live
//! registry contains only execution controls and a current snapshot. There is
//! no universal `runs` table — each run kind persists to its own table.

use serde::{Deserialize, Serialize};

use crate::types::Timestamp;

// ---------------------------------------------------------------------------
// Run kind
// ---------------------------------------------------------------------------

/// The kind of run being supervised. Each variant maps to a distinct durable
/// table and engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunKind {
    /// A chat (interactive agent) run.
    Chat,
    /// An Auto (Brain Router) run.
    Auto,
    /// A Grug Swarm run (Big Brain delegates to Small Brains).
    Swarm,
    /// One Small-Brain child inside a Swarm run.
    SwarmChild,
    /// A Consult run (Small Brain reaches up to Big Brain).
    Consult,
    /// A benchmark run (evaluates a task × agent matrix).
    Benchmark,
    /// A single benchmark cell (one task × one agent).
    BenchmarkCell,
    /// A scheduled/checklist session work item.
    ScheduledWork,
}

impl RunKind {
    /// Human-readable label for the kind.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Auto => "auto",
            Self::Swarm => "swarm",
            Self::SwarmChild => "swarm_child",
            Self::Consult => "consult",
            Self::Benchmark => "benchmark",
            Self::BenchmarkCell => "benchmark_cell",
            Self::ScheduledWork => "scheduled_work",
        }
    }
}

// ---------------------------------------------------------------------------
// Run ticket
// ---------------------------------------------------------------------------

/// A ticket issued by the supervisor at launch registration. Carries the
/// identity and metadata the supervisor tracks for the run's lifetime.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunTicket {
    /// Unique run id (UUID).
    pub run_id: String,
    /// The session this run belongs to, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// The kind of run.
    pub kind: RunKind,
    /// The parent run id, if this is a child run (swarm child, consult child,
    /// benchmark cell, scheduled work).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_run_id: Option<String>,
    /// The runtime generation id this run was launched against.
    pub generation_id: u64,
    /// When the run was registered.
    pub created_at: Timestamp,
}

// ---------------------------------------------------------------------------
// Run status
// ---------------------------------------------------------------------------

/// The current status of a supervised run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    /// The run is queued and waiting to start.
    Queued,
    /// The run is actively executing.
    Running,
    /// The operator paused the run between iterations. Non-terminal: cancel
    /// and shutdown drain still see it.
    Paused,
    /// The run completed successfully.
    Completed,
    /// The run was cancelled by the operator.
    Cancelled,
    /// The run failed with an error.
    Failed,
    /// The run was interrupted (process restart before terminal).
    Interrupted,
    /// The run exceeded its wall-clock bound and was aborted by the host
    /// (e.g. a consult's `max_turn_seconds`). Terminal, like `Failed`, but
    /// distinct so surfaces can show "timed out" instead of "failed".
    TimedOut,
}

impl RunStatus {
    /// Whether the run is in a terminal state.
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Cancelled | Self::Failed | Self::Interrupted | Self::TimedOut
        )
    }

    /// Whether the run is still active (not terminal).
    pub fn is_active(self) -> bool {
        !self.is_terminal()
    }

    /// Human-readable label for the status (snake_case wire form — the same
    /// strings the gateway DTO surfaces emit).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
            Self::Interrupted => "interrupted",
            Self::TimedOut => "timed_out",
        }
    }
}

// ---------------------------------------------------------------------------
// Run pause signal
// ---------------------------------------------------------------------------

/// Per-run operator pause state, shared between the supervisor (flips it) and
/// the agent run (honors it). Backed by a `watch` channel so a paused run
/// blocks on [`RunPauseSignal::wait_until_resumed`] and wakes exactly when the
/// operator resumes (or cancels) — no polling in the agent loop.
#[derive(Clone, Debug)]
pub struct RunPauseSignal {
    paused: tokio::sync::watch::Sender<bool>,
    // `watch::Sender::send` is a silent no-op when every receiver is dropped.
    // Hold one receiver for the signal's lifetime so a pause flipped before
    // the runner subscribes (e.g. paused-while-queued) still lands.
    _keepalive: tokio::sync::watch::Receiver<bool>,
}

impl RunPauseSignal {
    pub fn new() -> Self {
        let (paused, keepalive) = tokio::sync::watch::channel(false);
        Self {
            paused,
            _keepalive: keepalive,
        }
    }

    /// Pause the run. The agent loop honors this at its next iteration
    /// boundary (after the in-flight model call completes).
    pub fn pause(&self) {
        let _ = self.paused.send(true);
    }

    /// Resume a paused run.
    pub fn resume(&self) {
        let _ = self.paused.send(false);
    }

    /// Whether the run is currently paused.
    pub fn is_paused(&self) -> bool {
        *self.paused.borrow()
    }

    /// Wait until the run is resumed. Returns immediately when not paused.
    /// Aborts when `cancellation` fires so an operator cancel always
    /// interrupts the wait (the runner's existing cancellation check then
    /// finalizes the run as cancelled).
    pub async fn wait_until_resumed(&self, cancellation: &tokio_util::sync::CancellationToken) {
        let mut rx = self.paused.subscribe();
        loop {
            if !*rx.borrow() {
                return;
            }
            tokio::select! {
                // The sender lives for the run's lifetime (held by the
                // supervisor), so `changed` only errors on a closed channel —
                // treat that as "no longer paused".
                result = rx.changed() => {
                    if result.is_err() {
                        return;
                    }
                }
                _ = cancellation.cancelled() => return,
            }
        }
    }
}

impl Default for RunPauseSignal {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// RunSnapshot
// ---------------------------------------------------------------------------

/// A point-in-time snapshot of a supervised run. Returned by the supervisor
/// for live queries and SSE snapshots.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunSnapshot {
    pub ticket: RunTicket,
    pub status: RunStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_used: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

// ---------------------------------------------------------------------------
// RunSupervisor trait
// ---------------------------------------------------------------------------

/// The host-level run supervisor. One instance per process, stored on the
/// runtime and accessible to transport adapters through `OxAgentRuntime::runs()`.
///
/// The supervisor is the single source of truth for "what is running?" and
/// "cancel this run." Durable rows remain authoritative after completion or
/// restart — the supervisor is a live cache, not a store.
#[async_trait::async_trait]
pub trait RunSupervisor: Send + Sync + std::fmt::Debug {
    /// Register a new run and return its ticket. Fails if the session already
    /// has an active top-level run (Chat, Auto, or Swarm — one per session).
    async fn register(&self, ticket: RunTicket) -> crate::error::Result<()>;

    /// Transition a run to a new status. Returns an error if the transition
    /// is invalid (e.g. Completed → Running).
    async fn transition(&self, run_id: &str, status: RunStatus) -> crate::error::Result<()>;

    /// Cancel a run and all its children (cascading cancellation). When
    /// `expected_generation` is `Some`, a run launched under a different
    /// generation id is refused without cancelling anything — a stop carried
    /// over from a previous process generation must not land on a re-armed
    /// run id. Refusals are distinct: unknown run, stale generation, and an
    /// unreachable worker (already terminal).
    async fn cancel(
        &self,
        run_id: &str,
        expected_generation: Option<u64>,
    ) -> crate::error::Result<()>;

    /// Pause a run: flips the run's pause signal and transitions its status
    /// to [`RunStatus::Paused`]. Agent runs honor the signal at their next
    /// iteration boundary (never mid-call); other kinds reflect the status
    /// immediately. Errors when the run is not found or already terminal.
    async fn pause(&self, run_id: &str) -> crate::error::Result<()>;

    /// Resume a paused run, transitioning back to [`RunStatus::Running`].
    /// Errors when the run is not found or not paused.
    async fn resume(&self, run_id: &str) -> crate::error::Result<()>;

    /// The run's pause signal handle, for wiring into agent `RunBindings` at
    /// launch. `None` when the run is not registered.
    async fn pause_signal(&self, run_id: &str) -> Option<RunPauseSignal>;

    /// The run's cancellation token, for wiring into agent `RunBindings` at
    /// launch so an operator cancel or a host-initiated abort (e.g. a consult
    /// timeout) actually stops the loop. `None` when the run is not
    /// registered.
    async fn cancellation_token(&self, run_id: &str)
        -> Option<tokio_util::sync::CancellationToken>;

    /// Get a snapshot of a single run.
    async fn snapshot(&self, run_id: &str) -> crate::error::Result<Option<RunSnapshot>>;

    /// List all active (non-terminal) runs.
    async fn active_runs(&self) -> crate::error::Result<Vec<RunSnapshot>>;

    /// List all runs for a session.
    async fn session_runs(&self, session_id: &str) -> crate::error::Result<Vec<RunSnapshot>>;

    /// Remove a terminal run from the live registry. The durable row remains
    /// in SQLite.
    async fn remove(&self, run_id: &str) -> crate::error::Result<()>;

    /// Shut down all active runs with a bounded drain. Returns the number of
    /// runs that were still active when the drain completed.
    async fn drain(&self, timeout: std::time::Duration) -> crate::error::Result<usize>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_kind_serializes_snake_case() {
        assert_eq!(serde_json::to_string(&RunKind::Chat).unwrap(), "\"chat\"");
        assert_eq!(
            serde_json::to_string(&RunKind::BenchmarkCell).unwrap(),
            "\"benchmark_cell\""
        );
    }

    #[test]
    fn run_status_terminal_and_active() {
        assert!(RunStatus::Completed.is_terminal());
        assert!(RunStatus::Cancelled.is_terminal());
        assert!(RunStatus::Failed.is_terminal());
        assert!(RunStatus::Interrupted.is_terminal());
        assert!(RunStatus::TimedOut.is_terminal());
        assert!(!RunStatus::Queued.is_terminal());
        assert!(!RunStatus::Running.is_terminal());
        // Paused is an active (non-terminal) state: cancel and shutdown drain
        // must still see a paused run.
        assert!(!RunStatus::Paused.is_terminal());
        assert!(RunStatus::Paused.is_active());
        assert!(RunStatus::Running.is_active());
        assert!(!RunStatus::Completed.is_active());
        assert!(!RunStatus::TimedOut.is_active());
    }

    #[test]
    fn run_status_serializes_snake_case() {
        assert_eq!(
            serde_json::to_string(&RunStatus::Paused).unwrap(),
            "\"paused\""
        );
        assert_eq!(
            serde_json::to_string(&RunStatus::Running).unwrap(),
            "\"running\""
        );
        assert_eq!(
            serde_json::to_string(&RunStatus::TimedOut).unwrap(),
            "\"timed_out\""
        );
    }

    #[tokio::test]
    async fn pause_signal_blocks_until_resumed() {
        let signal = RunPauseSignal::new();
        let cancellation = tokio_util::sync::CancellationToken::new();
        // Not paused: the wait returns immediately.
        signal.wait_until_resumed(&cancellation).await;

        signal.pause();
        assert!(signal.is_paused());
        // The wait must NOT return while paused — bound it with a timeout.
        let held = tokio::time::timeout(
            std::time::Duration::from_millis(50),
            signal.wait_until_resumed(&cancellation),
        )
        .await;
        assert!(held.is_err(), "wait returned while still paused");

        signal.resume();
        assert!(!signal.is_paused());
        signal.wait_until_resumed(&cancellation).await;
    }

    #[tokio::test]
    async fn pause_signal_aborts_on_cancellation() {
        let signal = RunPauseSignal::new();
        let cancellation = tokio_util::sync::CancellationToken::new();
        signal.pause();
        cancellation.cancel();
        // Cancelling wakes the paused wait — bounded so a broken select hangs
        // the test instead of silently passing.
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            signal.wait_until_resumed(&cancellation),
        )
        .await
        .expect("cancel must wake a paused wait");
    }

    #[test]
    fn run_ticket_round_trips() {
        let ticket = RunTicket {
            run_id: "run-1".into(),
            session_id: Some("sess-1".into()),
            kind: RunKind::Swarm,
            parent_run_id: None,
            generation_id: 1,
            created_at: chrono::Utc::now(),
        };
        let json = serde_json::to_value(&ticket).unwrap();
        assert_eq!(json["run_id"], "run-1");
        assert_eq!(json["kind"], "swarm");
        let back: RunTicket = serde_json::from_value(json).unwrap();
        assert_eq!(back.run_id, "run-1");
        assert_eq!(back.kind, RunKind::Swarm);
    }

    #[test]
    fn run_snapshot_optional_fields_skip_when_none() {
        let snapshot = RunSnapshot {
            ticket: RunTicket {
                run_id: "run-1".into(),
                session_id: None,
                kind: RunKind::Chat,
                parent_run_id: None,
                generation_id: 1,
                created_at: chrono::Utc::now(),
            },
            status: RunStatus::Running,
            tokens_used: None,
            duration_ms: None,
            error: None,
        };
        let s = serde_json::to_string(&snapshot).unwrap();
        assert!(!s.contains("tokens_used"));
        assert!(!s.contains("duration_ms"));
        assert!(!s.contains("error"));
    }
}
