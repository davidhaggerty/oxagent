//! The guard a host process holds for the runtime's lifetime.

/// A guard that keeps the runtime and its workers alive. Dropping the guard
/// triggers a bounded drain of all active workers and background tasks.
///
/// Created by [`OxAgentRuntime::start()`](crate::OxAgentRuntime::start) and
/// held by the gateway or CLI for the process lifetime.
pub struct RuntimeGuard {
    /// Number of active workers when the guard was created.
    pub worker_count: usize,
    shutdown: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
}

impl std::fmt::Debug for RuntimeGuard {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RuntimeGuard")
            .field("worker_count", &self.worker_count)
            .field("has_shutdown", &self.shutdown.is_some())
            .finish()
    }
}

impl RuntimeGuard {
    /// Create a new runtime guard.
    pub fn new(worker_count: usize) -> Self {
        Self {
            worker_count,
            shutdown: None,
        }
    }

    /// Attach a synchronous stop signal used by the owning runtime to begin
    /// bounded worker shutdown when the host drops its guard.
    pub(crate) fn with_shutdown(
        mut self,
        shutdown: std::sync::Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        self.shutdown = Some(shutdown);
        self
    }
}

impl Drop for RuntimeGuard {
    fn drop(&mut self) {
        if let Some(shutdown) = &self.shutdown {
            shutdown();
        }
    }
}
