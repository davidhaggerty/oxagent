//! Background-wave completion stream (F-SWARM-13) — the state a launch's
//! detached waves report into and the planner's runner drains.
//!
//! A `swarm_spawn { background: true }` wave validates and detaches exactly
//! like a blocking one; the difference is where the results go. Every child
//! pushes a [`BackgroundUpdate`] here — `Started` when the detached run
//! creates its session (the earliest the session id exists), `Finished` when
//! it reaches a terminal state — and the runner drains the stream at
//! tool-iteration boundaries, injecting the updates as system notes so the
//! planner keeps planning while wave N executes. The in-flight count gates
//! finalization: the runner waits (bounded) for it to reach zero before a
//! final answer terminalizes the run.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use shared::swarm::BackgroundUpdate;

#[derive(Debug, Default)]
pub(crate) struct BackgroundState {
    in_flight: AtomicUsize,
    updates: Mutex<Vec<BackgroundUpdate>>,
}

impl BackgroundState {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Record the wave's width — called once per launched wave with the
    /// number of children actually scheduled (ramp/cancel exclusions never
    /// enter the count, so the count can only reach zero).
    pub(crate) fn launch(&self, scheduled: usize) {
        self.in_flight.fetch_add(scheduled, Ordering::SeqCst);
    }

    /// Push a `Started` event — the detached run just created its session.
    pub(crate) fn push_started(&self, child_index: usize, specialist: &str, session_id: &str) {
        self.push(BackgroundUpdate::Started {
            child_index,
            specialist: specialist.to_string(),
            session_id: session_id.to_string(),
        });
    }

    /// Push a `Finished` event and release the child's in-flight slot.
    /// Exactly one `Finished` is pushed per scheduled child (the wave's
    /// wrapper task owns the accounting), so zero is reachable.
    pub(crate) fn push_finished(&self, result: shared::swarm::GrubRunResult) {
        self.push(BackgroundUpdate::Finished {
            result: Box::new(result),
        });
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
    }

    fn push(&self, update: BackgroundUpdate) {
        // A poisoned lock means a sibling panicked while holding it; the
        // stream is diagnostics-adjacent, so panicking here would turn one
        // child's failure into the wave's. Take the lock's place if poisoned.
        let mut updates = match self.updates.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        updates.push(update);
    }

    /// The count the runner's finalization gate reads.
    pub(crate) fn in_flight(&self) -> usize {
        self.in_flight.load(Ordering::SeqCst)
    }

    /// Take every recorded update, oldest first. Draining consumes them —
    /// each update is injected exactly once, the wave-note cursor contract.
    pub(crate) fn drain(&self) -> Vec<BackgroundUpdate> {
        let mut updates = match self.updates.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        std::mem::take(&mut *updates)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::swarm::GrubRunResult;

    fn result(session: &str) -> GrubRunResult {
        GrubRunResult {
            session_id: session.to_string(),
            specialist: "grug".to_string(),
            task: "t".to_string(),
            status: shared::swarm::GrubRunStatus::Completed,
            final_response: None,
            final_reasoning: None,
            error: None,
            changed_files: Vec::new(),
            artifact: None,
            steps: Vec::new(),
            step_count: 0,
            prompt_tokens: 0,
            blocked: None,
            completion_tokens: 0,
            total_tokens: 0,
        }
    }

    #[test]
    fn in_flight_counts_down_to_reachable_zero() {
        // F-SWARM-13 acceptance (state half): the count the finalization
        // gate reads goes up by the scheduled width and reaches zero exactly
        // when every scheduled child pushed its Finished — started-but-
        // unfinished children hold it above zero, unscheduled children
        // (mid-ramp cancel) never enter it.
        let state = BackgroundState::new();
        assert_eq!(state.in_flight(), 0);
        state.launch(3);
        assert_eq!(state.in_flight(), 3);
        state.push_started(1, "grug-a", "session-1");
        assert_eq!(state.in_flight(), 3, "Started does not release the slot");
        state.push_finished(result("session-1"));
        assert_eq!(state.in_flight(), 2);
        state.push_finished(result("session-2"));
        state.push_finished(result("session-3"));
        assert_eq!(state.in_flight(), 0, "zero is reachable");
    }

    #[test]
    fn drain_returns_updates_oldest_first_and_consumes_them() {
        let state = BackgroundState::new();
        state.launch(1);
        state.push_started(1, "grug-a", "session-1");
        state.push_finished(result("session-1"));

        let drained = state.drain();
        assert_eq!(drained.len(), 2, "{drained:?}");
        assert!(
            matches!(&drained[0], BackgroundUpdate::Started { session_id, .. } if session_id == "session-1"),
            "{drained:?}"
        );
        assert!(
            matches!(&drained[1], BackgroundUpdate::Finished { .. }),
            "{drained:?}"
        );
        // Draining consumes: the next boundary injects nothing new.
        assert!(state.drain().is_empty());
    }
}
