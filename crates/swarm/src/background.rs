//! Background-wave completion stream (F-SWARM-13) — the state a launch's
//! detached waves report into and the planner's runner drains.
//!
//! A `swarm_spawn { background: true }` wave validates and detaches exactly
//! like a blocking one; the difference is where the results go. Every child
//! pushes a [`BackgroundUpdate`] here — `Started` when the detached run
//! creates its session (the earliest the session id exists), `Finished` when
//! it reaches a terminal state — and the runner drains the stream at
//! tool-iteration boundaries, injecting the updates as system notes so the
//! planner keeps planning while wave N executes. When idle the planner
//! can wait for the next result without polling.

use std::sync::{Arc, Mutex, MutexGuard};

use shared::swarm::BackgroundUpdate;
use tokio::sync::Notify;

#[derive(Debug, Default)]
struct Stream {
    in_flight: usize,
    updates: Vec<BackgroundUpdate>,
}

#[derive(Debug, Default)]
pub(crate) struct BackgroundState {
    stream: Mutex<Stream>,
    wake: Notify,
}

impl BackgroundState {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn stream(&self) -> MutexGuard<'_, Stream> {
        // A panic in one child must not poison the rest of the wave.
        self.stream
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    /// Count each detached child before passing the stream to its task.
    pub(crate) fn register_child(self: &Arc<Self>) -> Arc<Self> {
        self.stream().in_flight += 1;
        Arc::clone(self)
    }

    pub(crate) fn push_started(&self, child_index: usize, specialist: &str, session_id: &str) {
        self.stream().updates.push(BackgroundUpdate::Started {
            child_index,
            specialist: specialist.to_string(),
            session_id: session_id.to_string(),
        });
        self.wake.notify_waiters();
    }

    /// Publish the result and release its slot as one state change.
    pub(crate) fn push_finished(&self, result: shared::swarm::GrubRunResult) {
        let mut stream = self.stream();
        stream.updates.push(BackgroundUpdate::Finished {
            result: Box::new(result),
        });
        stream.in_flight -= 1;
        drop(stream);
        self.wake.notify_waiters();
    }

    pub(crate) fn in_flight(&self) -> usize {
        self.stream().in_flight
    }

    pub(crate) fn drain(&self) -> Vec<BackgroundUpdate> {
        std::mem::take(&mut self.stream().updates)
    }

    pub(crate) async fn wait_updates(&self) -> Vec<BackgroundUpdate> {
        loop {
            // notify_waiters reaches futures created before publication, even
            // before their first poll. Recheck in case another reader drained.
            let notified = self.wake.notified();
            {
                let mut stream = self.stream();
                if stream.in_flight == 0 || !stream.updates.is_empty() {
                    return std::mem::take(&mut stream.updates);
                }
            }
            notified.await;
        }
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
        let state = Arc::new(BackgroundState::new());
        assert_eq!(state.in_flight(), 0);
        for _ in 0..3 {
            state.register_child();
        }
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
        let state = Arc::new(BackgroundState::new());
        state.register_child();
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

    #[tokio::test]
    async fn wait_updates_wakes_competing_readers_and_delivers_the_last_result_once() {
        let state = Arc::new(BackgroundState::new());
        state.register_child();
        let readers = async { tokio::join!(state.wait_updates(), state.wait_updates()) };
        tokio::pin!(readers);
        tokio::select! {
            biased;
            _ = &mut readers => panic!("live readers should park"),
            _ = std::future::ready(()) => state.push_finished(result("last")),
        }
        let (first, second) = tokio::time::timeout(std::time::Duration::from_secs(1), readers)
            .await
            .expect("all readers wake on idle");
        assert_eq!(first.len() + second.len(), 1);
        assert_eq!(state.in_flight(), 0);
        assert!(state.drain().is_empty());
    }

    #[tokio::test]
    async fn cancelled_wait_leaves_future_updates_for_the_next_reader() {
        let state = Arc::new(BackgroundState::new());
        state.register_child();
        tokio::select! {
            biased;
            _ = state.wait_updates() => panic!("no child reported yet"),
            _ = std::future::ready(()) => {},
        }
        state.push_started(1, "grug", "first");
        assert!(matches!(
            state.wait_updates().await.as_slice(),
            [BackgroundUpdate::Started { .. }]
        ));
        state.push_finished(result("first"));
        assert!(matches!(
            state.wait_updates().await.as_slice(),
            [BackgroundUpdate::Finished { .. }]
        ));
        assert!(state.wait_updates().await.is_empty());
    }
}
