//! Worker supervision vocabulary: the status a background worker reports and
//! the traits a process-wide worker registry implements.
//!
//! The guard a host process holds for the runtime's lifetime lives with the
//! runtime that owns it (`runtime::runtime_guard`), not here.

use crate::error::Result;
use serde::{Deserialize, Serialize};

/// The current status of a background worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerStatus {
    /// The worker is actively running.
    Running,
    /// The worker is draining (shutting down).
    Draining,
    /// The worker has completed shutdown.
    Stopped,
    /// The worker encountered an error.
    Failed,
}

/// A background worker managed by the runtime lifecycle.
pub trait Worker: Send + Sync + std::fmt::Debug {
    /// The name of this worker, for logging and diagnostics.
    fn name(&self) -> &'static str;

    /// Start the worker. This should spawn a background task and return
    /// quickly. The worker runs until `stop()` is called or the runtime
    /// shuts down.
    fn start(&self) -> Result<()>;

    /// Signal the worker to stop. Returns immediately; the worker may
    /// continue running briefly. Call `join()` to wait for completion.
    fn stop(&self);

    /// Wait for the worker to fully stop, with a timeout.
    fn join(&self, timeout: std::time::Duration) -> Result<()>;

    /// Get the current status of this worker.
    fn status(&self) -> WorkerStatus;
}

/// The host-level worker supervisor. Manages the lifecycle of all background
/// workers — benchmark queue, scheduled session work, startup recovery,
/// orphaned workspace cleanup, and any future background tasks.
///
/// Workers are started in order by [`WorkerSupervisor::start_all()`] and
/// drained in reverse order by [`WorkerSupervisor::drain_all()`].
#[async_trait::async_trait]
pub trait WorkerSupervisor: Send + Sync + std::fmt::Debug {
    /// Register a worker with the supervisor.
    fn register(&self, worker: Box<dyn Worker>);

    /// Start all registered workers in order.
    async fn start_all(&self) -> Result<()>;

    /// Drain all workers in reverse order with a bounded timeout.
    async fn drain_all(&self, timeout: std::time::Duration) -> Result<()>;

    /// Get the status of all registered workers.
    fn worker_statuses(&self) -> Vec<(&'static str, WorkerStatus)>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_status_serializes_snake_case() {
        assert_eq!(
            serde_json::to_string(&WorkerStatus::Running).unwrap(),
            "\"running\""
        );
        assert_eq!(
            serde_json::to_string(&WorkerStatus::Draining).unwrap(),
            "\"draining\""
        );
    }
}
