use std::collections::HashMap;
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use shared::error::{Error, Result};
use shared::supervisor::{RunKind, RunSnapshot, RunStatus, RunSupervisor, RunTicket};

#[derive(Debug)]
struct LiveRun {
    snapshot: RunSnapshot,
    cancellation: CancellationToken,
    /// Operator pause state. The supervisor flips it; the agent loop honors it
    /// between iterations via the cloned handle in `RunBindings`.
    pause: shared::supervisor::RunPauseSignal,
    /// Open-descriptor count captured when the run went `Running` — the
    /// baseline the terminal log compares against so per-run fd growth
    /// surfaces as the leak signal it is (an EMFILE meltdown is otherwise
    /// invisible because nothing measures descriptors per run).
    fd_open_at_start: Option<u64>,
    /// What those descriptors WERE at the same moment — the breakdown the
    /// terminal comparison attributes a growth delta to (pipes = children,
    /// sockets = client/provider streams, files = data holders, other =
    /// IO drivers/watchers), so a recurrence names its subsystem without
    /// needing an external `lsof` capture.
    fd_composition_at_start: Option<shared::fd::FdComposition>,
}

/// Per-run fd growth at or above this delta is logged as a suspected leak,
/// not just measured.
const FD_GROWTH_LEAK_DELTA: u64 = 50;

/// In-process host supervisor for live runs. Durable mode-specific records stay
/// in SQLite; this registry owns only execution controls and live snapshots.
#[derive(Debug, Default)]
pub struct HostRunSupervisor {
    runs: Mutex<HashMap<String, LiveRun>>,
}

impl HostRunSupervisor {
    pub fn new() -> Self {
        Self::default()
    }

    fn is_top_level(kind: RunKind) -> bool {
        matches!(kind, RunKind::Chat | RunKind::Auto | RunKind::Swarm)
    }

    /// Kinds a session-level stop reaches directly. Scheduled work is
    /// deliberately present here and absent from [`Self::is_top_level`]: it
    /// is background work that must register and run beside an interactive
    /// run, yet a stop that cannot fire a scheduled thread's tokens leaves it
    /// unkillable from the composer once the runner's per-session flag entry
    /// is gone.
    ///
    /// A swarm child joins the set for the same reason, from the other side:
    /// its own session's pane reports it as `active_run` (see
    /// [`Self::session_watch_snapshot`]), which puts a Stop in front of the
    /// operator. A stop that missed it would be a dead control. The child's
    /// parent still cancels it by cascade, so this only adds the child
    /// thread's own Stop.
    fn is_session_stoppable(kind: RunKind) -> bool {
        matches!(
            kind,
            RunKind::Chat
                | RunKind::Auto
                | RunKind::Swarm
                | RunKind::ScheduledWork
                | RunKind::SwarmChild
        )
    }

    /// Collect `roots` plus every active descendant reachable through
    /// `parent_run_id` links, in breadth-first order.
    fn cascade_ids(runs: &HashMap<String, LiveRun>, roots: Vec<String>) -> Vec<String> {
        let mut ids = roots;
        let mut index = 0;
        while index < ids.len() {
            let parent = ids[index].clone();
            for (candidate_id, candidate) in runs.iter() {
                if candidate.snapshot.ticket.parent_run_id.as_deref() == Some(&parent)
                    && candidate.snapshot.status.is_active()
                    && !ids.contains(candidate_id)
                {
                    ids.push(candidate_id.clone());
                }
            }
            index += 1;
        }
        ids
    }

    /// Return the cancellation token owned by a live run. Hosts hand this
    /// token to the agent as part of immutable [`agent::RunBindings`].
    pub async fn cancellation_token(&self, run_id: &str) -> Option<CancellationToken> {
        self.runs
            .lock()
            .await
            .get(run_id)
            .map(|run| run.cancellation.clone())
    }

    /// True when any active top-level run is registered for `session_id` —
    /// the same predicate [`Self::register`] enforces for session collisions,
    /// exposed so transport guards can consult the registry directly. The
    /// per-agent active map only fills in when the OxLoop loop starts, so a
    /// guard keyed on it alone has a blind window between dispatch and loop
    /// start; a duplicate send must require BOTH registries to be blind.
    pub async fn session_has_active_run(&self, session_id: &str) -> bool {
        let runs = self.runs.lock().await;
        runs.values().any(|run| {
            run.snapshot.status.is_active()
                && Self::is_top_level(run.snapshot.ticket.kind)
                && run.snapshot.ticket.session_id.as_deref() == Some(session_id)
        })
    }

    /// The newest active top-level run registered for `session_id` — the
    /// dispatch-lifecycle view the per-agent pool map can lack (that map's
    /// entry fills only when the OxLoop starts and can be superseded while
    /// the ticket still holds). The oxloop snapshot surface falls back to
    /// this so a live run never reads as absent to adopting clients.
    pub async fn session_active_snapshot(&self, session_id: &str) -> Option<RunSnapshot> {
        let runs = self.runs.lock().await;
        runs.values()
            .find(|run| {
                run.snapshot.status.is_active()
                    && Self::is_top_level(run.snapshot.ticket.kind)
                    && run.snapshot.ticket.session_id.as_deref() == Some(session_id)
            })
            .map(|run| run.snapshot.clone())
    }

    /// The newest active run registered for `session_id` of **any** kind — the
    /// WATCH view, as opposed to the dispatch view above.
    ///
    /// A swarm child is why the two differ. `RunKind::SwarmChild` is
    /// deliberately outside [`Self::is_top_level`] (a child must never hold its
    /// session's dispatch slot, and its OxLoop runs on a scoped `Agent` the
    /// pool's per-session map cannot see), so a live child read as *absent*
    /// from the only session that displays it: its own thread. The child's
    /// activity envelopes are published under that child session id, so the
    /// re-attach stream already carries them — a client just needs the run
    /// identity to attach. This is that identity; it changes no dispatch,
    /// send-guard, or turn-limit semantics because nothing but the read path
    /// consults it.
    ///
    /// Top-level wins when a session has both (an interactive run is never
    /// shadowed by background work); otherwise the newest by dispatch time.
    pub async fn session_watch_snapshot(&self, session_id: &str) -> Option<RunSnapshot> {
        let runs = self.runs.lock().await;
        Self::session_watch_run(&runs, session_id, |_| true).map(|run| run.snapshot.clone())
    }

    fn session_watch_run<'a>(
        runs: &'a HashMap<String, LiveRun>,
        session_id: &str,
        include: impl Fn(RunKind) -> bool,
    ) -> Option<&'a LiveRun> {
        let mut best: Option<&LiveRun> = None;
        for run in runs.values() {
            if !run.snapshot.status.is_active()
                || !include(run.snapshot.ticket.kind)
                || run.snapshot.ticket.session_id.as_deref() != Some(session_id)
            {
                continue;
            }
            let outranks = match best {
                None => true,
                Some(current) => {
                    let current_top = Self::is_top_level(current.snapshot.ticket.kind);
                    let candidate_top = Self::is_top_level(run.snapshot.ticket.kind);
                    (candidate_top && !current_top)
                        || (candidate_top == current_top
                            && run.snapshot.ticket.created_at > current.snapshot.ticket.created_at)
                }
            };
            if outranks {
                best = Some(run);
            }
        }
        best
    }

    /// Validate identity and fire the token under the same lock. A replacement
    /// run can share the old run's generation, so callers can pin the run ID too.
    pub async fn cancel_guarded_session_run(
        &self,
        session_id: &str,
        expected_generation: Option<u64>,
        expected_run_id: Option<&str>,
    ) -> Result<()> {
        let runs = self.runs.lock().await;
        let run = match expected_run_id {
            Some(run_id) => runs.get(run_id).filter(|run| {
                run.snapshot.status.is_active()
                    && Self::is_session_stoppable(run.snapshot.ticket.kind)
                    && run.snapshot.ticket.session_id.as_deref() == Some(session_id)
            }),
            None => Self::session_watch_run(&runs, session_id, Self::is_session_stoppable),
        }
        .ok_or_else(|| {
            Error::Agent(format!(
                "session {session_id} run is unreachable: no matching active run"
            ))
        })?;
        Self::check_cancel_generation(&run.snapshot.ticket, expected_generation)?;
        Self::fire_run_cascade(&runs, vec![run.snapshot.ticket.run_id.clone()]);
        Ok(())
    }

    fn check_cancel_generation(ticket: &RunTicket, expected_generation: Option<u64>) -> Result<()> {
        if let Some(expected) =
            expected_generation.filter(|expected| *expected != ticket.generation_id)
        {
            let RunTicket {
                run_id,
                generation_id: live,
                ..
            } = ticket;
            return Err(Error::Agent(format!(
                "run {run_id} is stale: expected generation {expected}, live generation {live}"
            )));
        }
        Ok(())
    }

    fn fire_run_cascade(runs: &HashMap<String, LiveRun>, roots: Vec<String>) -> usize {
        let ids = Self::cascade_ids(runs, roots);
        for id in &ids {
            if let Some(run) = runs.get(id) {
                run.cancellation.cancel();
            }
        }
        ids.len()
    }

    /// Fire the cancellation tokens of every active stop-reachable run
    /// registered for `session_id` — the session's own top-level runs plus,
    /// through the parent links, their descendants (a scheduled-work item is
    /// reached through its umbrella) — and return how many tokens were fired.
    /// The runner observes its binding token at the next loop boundary, so
    /// this reaches runs the pool's per-agent map cannot see (superseded
    /// entries, runs parked inside a long tool call). Best-effort by contract.
    pub async fn cancel_session_runs(&self, session_id: &str) -> usize {
        let runs = self.runs.lock().await;
        let roots: Vec<String> = runs
            .values()
            .filter(|run| {
                run.snapshot.status.is_active()
                    && Self::is_session_stoppable(run.snapshot.ticket.kind)
                    && run.snapshot.ticket.session_id.as_deref() == Some(session_id)
            })
            .map(|run| run.snapshot.ticket.run_id.clone())
            .collect();
        Self::fire_run_cascade(&runs, roots)
    }

    /// Return the pause signal owned by a live run. Hosts hand this to the
    /// agent as part of immutable [`agent::RunBindings`] so the runner can
    /// gate between iterations while the operator pauses the run.
    pub async fn pause_signal(&self, run_id: &str) -> Option<shared::supervisor::RunPauseSignal> {
        self.runs
            .lock()
            .await
            .get(run_id)
            .map(|run| run.pause.clone())
    }
}

#[async_trait]
impl RunSupervisor for HostRunSupervisor {
    async fn register(&self, ticket: RunTicket) -> Result<()> {
        let mut runs = self.runs.lock().await;
        if Self::is_top_level(ticket.kind)
            && ticket.session_id.as_deref().is_some_and(|session_id| {
                runs.values().any(|run| {
                    run.snapshot.status.is_active()
                        && Self::is_top_level(run.snapshot.ticket.kind)
                        && run.snapshot.ticket.session_id.as_deref() == Some(session_id)
                })
            })
        {
            return Err(Error::Agent(format!(
                "session {} already has an active top-level run",
                ticket.session_id.as_deref().unwrap_or("unknown")
            )));
        }
        if runs.contains_key(&ticket.run_id) {
            return Err(Error::Agent(format!(
                "run {} is already registered",
                ticket.run_id
            )));
        }
        runs.insert(
            ticket.run_id.clone(),
            LiveRun {
                snapshot: RunSnapshot {
                    ticket,
                    status: RunStatus::Queued,
                    tokens_used: None,
                    duration_ms: None,
                    error: None,
                },
                cancellation: CancellationToken::new(),
                pause: shared::supervisor::RunPauseSignal::new(),
                fd_open_at_start: None,
                fd_composition_at_start: None,
            },
        );
        Ok(())
    }

    async fn transition(&self, run_id: &str, status: RunStatus) -> Result<()> {
        let mut runs = self.runs.lock().await;
        let run = runs
            .get_mut(run_id)
            .ok_or_else(|| Error::Agent(format!("run {} is not registered", run_id)))?;
        if run.snapshot.status.is_terminal() {
            return Err(Error::Agent(format!("run {} is already terminal", run_id)));
        }
        run.snapshot.status = status;
        // fd telemetry: best-effort readings around the run's working life.
        // A read failure or an unsupported platform simply leaves the
        // baseline unset and skips the comparison — never the transition.
        if matches!(status, RunStatus::Running) {
            let open = shared::fd::fd_pressure().map(|pressure| pressure.open);
            if let Some(open) = open {
                let composition = shared::fd::fd_composition();
                tracing::debug!(
                    target: "runtime.fds",
                    run = %run_id,
                    open,
                    composition = %composition.as_ref().map(|c| c.render()).unwrap_or_else(|| "unavailable".into()),
                    "run started"
                );
                run.fd_open_at_start = Some(open);
                run.fd_composition_at_start = composition;
            }
        } else if status.is_terminal() {
            if let Some(start) = run.fd_open_at_start {
                if let Some(pressure) = shared::fd::fd_pressure() {
                    let delta = pressure.open as i64 - start as i64;
                    if delta >= FD_GROWTH_LEAK_DELTA as i64 {
                        // Attribute the growth: per-class deltas against the
                        // run's start composition name the holding subsystem
                        // (children → pipes, streams → sockets, data →
                        // files, drivers/watchers → other).
                        let growth = run
                            .fd_composition_at_start
                            .zip(shared::fd::fd_composition())
                            .map(|(start_composition, end_composition)| {
                                start_composition.growth_since(&end_composition).render()
                            })
                            .unwrap_or_else(|| "unavailable".to_string());
                        tracing::warn!(
                            target: "runtime.fds",
                            run = %run_id,
                            open_at_start = start,
                            open_at_end = pressure.open,
                            delta,
                            growth = %growth,
                            "run ended with substantial fd growth — suspected child or stream leak"
                        );
                    } else {
                        tracing::debug!(
                            target: "runtime.fds",
                            run = %run_id,
                            open_at_start = start,
                            open_at_end = pressure.open,
                            delta,
                            "run ended"
                        );
                    }
                }
            }
        }
        Ok(())
    }

    async fn cancel(&self, run_id: &str, expected_generation: Option<u64>) -> Result<()> {
        let runs = self.runs.lock().await;
        let run = runs
            .get(run_id)
            .ok_or_else(|| Error::Agent(format!("run {} is not registered", run_id)))?;
        if run.snapshot.status.is_terminal() {
            // The owning worker is gone — firing the token could reach
            // nothing. Refuse loudly instead of silently "succeeding".
            return Err(Error::Agent(format!(
                "run {} is unreachable: already terminal ({})",
                run_id,
                run.snapshot.status.as_str()
            )));
        }
        Self::check_cancel_generation(&run.snapshot.ticket, expected_generation)?;
        Self::fire_run_cascade(&runs, vec![run_id.to_string()]);
        Ok(())
    }

    async fn pause(&self, run_id: &str) -> Result<()> {
        let mut runs = self.runs.lock().await;
        let run = runs
            .get_mut(run_id)
            .ok_or_else(|| Error::Agent(format!("run {run_id} is not registered")))?;
        if run.snapshot.status.is_terminal() {
            return Err(Error::Agent(format!("run {run_id} is already terminal")));
        }
        if !matches!(run.snapshot.status, RunStatus::Paused) {
            // Flip the signal first: the agent loop gates on it, so a run
            // already mid-iteration stops at its next boundary even though
            // the snapshot status update below is what the UI reads.
            run.pause.pause();
            run.snapshot.status = RunStatus::Paused;
        }
        Ok(())
    }

    async fn resume(&self, run_id: &str) -> Result<()> {
        let mut runs = self.runs.lock().await;
        let run = runs
            .get_mut(run_id)
            .ok_or_else(|| Error::Agent(format!("run {run_id} is not registered")))?;
        if !matches!(run.snapshot.status, RunStatus::Paused) {
            return Err(Error::Agent(format!("run {run_id} is not paused")));
        }
        run.pause.resume();
        run.snapshot.status = RunStatus::Running;
        Ok(())
    }

    async fn pause_signal(&self, run_id: &str) -> Option<shared::supervisor::RunPauseSignal> {
        self.runs
            .lock()
            .await
            .get(run_id)
            .map(|run| run.pause.clone())
    }

    async fn cancellation_token(&self, run_id: &str) -> Option<CancellationToken> {
        HostRunSupervisor::cancellation_token(self, run_id).await
    }

    async fn snapshot(&self, run_id: &str) -> Result<Option<RunSnapshot>> {
        Ok(self
            .runs
            .lock()
            .await
            .get(run_id)
            .map(|run| run.snapshot.clone()))
    }

    async fn active_runs(&self) -> Result<Vec<RunSnapshot>> {
        Ok(self
            .runs
            .lock()
            .await
            .values()
            .filter(|run| run.snapshot.status.is_active())
            .map(|run| run.snapshot.clone())
            .collect())
    }

    async fn session_runs(&self, session_id: &str) -> Result<Vec<RunSnapshot>> {
        Ok(self
            .runs
            .lock()
            .await
            .values()
            .filter(|run| run.snapshot.ticket.session_id.as_deref() == Some(session_id))
            .map(|run| run.snapshot.clone())
            .collect())
    }

    async fn remove(&self, run_id: &str) -> Result<()> {
        let mut runs = self.runs.lock().await;
        let Some(run) = runs.get(run_id) else {
            return Ok(());
        };
        if !run.snapshot.status.is_terminal() {
            return Err(Error::Agent(format!("run {} is still active", run_id)));
        }
        runs.remove(run_id);
        Ok(())
    }

    async fn drain(&self, timeout: Duration) -> Result<usize> {
        let cancellation_tokens = {
            let runs = self.runs.lock().await;
            runs.values()
                .filter(|run| run.snapshot.status.is_active())
                .map(|run| run.cancellation.clone())
                .collect::<Vec<_>>()
        };
        for cancellation in &cancellation_tokens {
            cancellation.cancel();
        }
        let deadline = tokio::time::sleep(timeout);
        tokio::pin!(deadline);
        loop {
            let active = self.active_runs().await?.len();
            if active == 0 {
                return Ok(0);
            }
            tokio::select! {
                _ = &mut deadline => return Ok(active),
                _ = tokio::time::sleep(Duration::from_millis(10)) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticket(run_id: &str, session_id: &str, kind: RunKind) -> RunTicket {
        RunTicket {
            run_id: run_id.into(),
            session_id: Some(session_id.into()),
            kind,
            parent_run_id: None,
            generation_id: 1,
            created_at: chrono::Utc::now(),
        }
    }

    #[tokio::test]
    async fn session_has_active_run_tracks_top_level_lifecycle() {
        let supervisor = HostRunSupervisor::new();
        assert!(!supervisor.session_has_active_run("sess-1").await);

        supervisor
            .register(ticket("run-1", "sess-1", RunKind::Chat))
            .await
            .unwrap();
        // Queued is active — the ticket exists from dispatch start, before
        // the OxLoop loop's own registry entry does.
        assert!(supervisor.session_has_active_run("sess-1").await);

        supervisor
            .transition("run-1", RunStatus::Running)
            .await
            .unwrap();
        assert!(supervisor.session_has_active_run("sess-1").await);

        // A child-scope ticket (consult) on the same session is not top-level.
        supervisor
            .register(ticket("child-1", "sess-1", RunKind::Consult))
            .await
            .unwrap();
        assert!(supervisor.session_has_active_run("sess-1").await);

        supervisor
            .transition("run-1", RunStatus::Completed)
            .await
            .unwrap();
        supervisor.remove("run-1").await.unwrap();
        assert!(
            !supervisor.session_has_active_run("sess-1").await,
            "a completed+removed top-level run must not hold the session"
        );

        // A different session was never involved.
        assert!(!supervisor.session_has_active_run("sess-2").await);
    }

    #[tokio::test]
    async fn session_watch_snapshot_sees_the_child_its_own_thread_shows() {
        let supervisor = HostRunSupervisor::new();
        supervisor
            .register(ticket("child-1", "child-sess", RunKind::SwarmChild))
            .await
            .unwrap();
        supervisor
            .transition("child-1", RunStatus::Running)
            .await
            .unwrap();

        // Dispatch guards stay blind to a child: it never holds the session's
        // slot, so a send into the child's thread is not refused as busy.
        assert!(!supervisor.session_has_active_run("child-sess").await);
        assert!(supervisor
            .session_active_snapshot("child-sess")
            .await
            .is_none());

        // The thread that displays it can watch it — the attach path's key.
        let watch = supervisor
            .session_watch_snapshot("child-sess")
            .await
            .expect("a live child is watchable from its own session");
        assert_eq!(watch.ticket.run_id, "child-1");
        assert!(supervisor
            .session_watch_snapshot("other-sess")
            .await
            .is_none());

        // And the Stop that watch view puts on screen reaches the child's
        // token — a dead control is worse than no control.
        assert_eq!(supervisor.cancel_session_runs("child-sess").await, 1);
        assert!(supervisor
            .cancellation_token("child-1")
            .await
            .unwrap()
            .is_cancelled());
    }

    #[tokio::test]
    async fn session_watch_snapshot_prefers_the_top_level_run() {
        let supervisor = HostRunSupervisor::new();
        supervisor
            .register(ticket("child-1", "sess-1", RunKind::SwarmChild))
            .await
            .unwrap();
        supervisor
            .register(ticket("chat-1", "sess-1", RunKind::Chat))
            .await
            .unwrap();

        let watch = supervisor
            .session_watch_snapshot("sess-1")
            .await
            .expect("a run");
        assert_eq!(
            watch.ticket.run_id, "chat-1",
            "the interactive run is never shadowed by background work"
        );

        // With the interactive run over, the child still answers the watch
        // view for its session.
        supervisor
            .transition("chat-1", RunStatus::Completed)
            .await
            .unwrap();
        let watch = supervisor
            .session_watch_snapshot("sess-1")
            .await
            .expect("the child remains watchable");
        assert_eq!(watch.ticket.run_id, "child-1");
    }

    #[tokio::test]
    async fn cancel_session_runs_fires_only_active_top_level_tokens() {
        let supervisor = HostRunSupervisor::new();
        supervisor
            .register(ticket("run-1", "sess-1", RunKind::Chat))
            .await
            .unwrap();
        supervisor
            .transition("run-1", RunStatus::Running)
            .await
            .unwrap();
        supervisor
            .register(ticket("child-1", "sess-1", RunKind::Consult))
            .await
            .unwrap();
        supervisor
            .transition("child-1", RunStatus::Running)
            .await
            .unwrap();
        supervisor
            .register(ticket("run-2", "sess-2", RunKind::Chat))
            .await
            .unwrap();
        supervisor
            .transition("run-2", RunStatus::Running)
            .await
            .unwrap();

        assert_eq!(supervisor.cancel_session_runs("sess-1").await, 1);
        let token = supervisor.cancellation_token("run-1").await.unwrap();
        assert!(token.is_cancelled(), "the chat run's token must be fired");
        assert!(
            !supervisor
                .cancellation_token("child-1")
                .await
                .unwrap()
                .is_cancelled(),
            "consult children are cancelled through their parent's lifecycle, not session cancel"
        );
        assert!(
            !supervisor
                .cancellation_token("run-2")
                .await
                .unwrap()
                .is_cancelled(),
            "other sessions are untouched"
        );
        assert_eq!(supervisor.cancel_session_runs("sess-3").await, 0);
    }

    #[tokio::test]
    async fn cancel_session_runs_cascades_into_scheduled_work_children() {
        // A scheduled-work umbrella and its item run are both session-anchored
        // work: a session stop fires the umbrella's token AND the item's, the
        // same way a run-id cancel cascades.
        let supervisor = HostRunSupervisor::new();
        supervisor
            .register(ticket("scheduled-work:s1", "s1", RunKind::ScheduledWork))
            .await
            .unwrap();
        supervisor
            .transition("scheduled-work:s1", RunStatus::Running)
            .await
            .unwrap();
        let mut child = ticket("scheduled-work:s1:item:1", "s1", RunKind::ScheduledWork);
        child.parent_run_id = Some("scheduled-work:s1".to_string());
        supervisor.register(child).await.unwrap();
        supervisor
            .transition("scheduled-work:s1:item:1", RunStatus::Running)
            .await
            .unwrap();

        assert_eq!(supervisor.cancel_session_runs("s1").await, 2);
        assert!(supervisor
            .cancellation_token("scheduled-work:s1")
            .await
            .unwrap()
            .is_cancelled());
        assert!(supervisor
            .cancellation_token("scheduled-work:s1:item:1")
            .await
            .unwrap()
            .is_cancelled());
        // The umbrella is background work: it never trips the one-active-run
        // guard, so a chat run can start on the session while it is live.
        supervisor
            .register(ticket("chat-1", "s1", RunKind::Chat))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn pause_flips_status_and_signal() {
        let supervisor = HostRunSupervisor::new();
        supervisor
            .register(ticket("run-1", "sess-1", RunKind::Chat))
            .await
            .unwrap();
        supervisor
            .transition("run-1", RunStatus::Running)
            .await
            .unwrap();

        supervisor.pause("run-1").await.unwrap();
        let snapshot = supervisor.snapshot("run-1").await.unwrap().unwrap();
        assert_eq!(snapshot.status, RunStatus::Paused);
        assert!(supervisor.pause_signal("run-1").await.unwrap().is_paused());

        // Pausing an already-paused run is a no-op, not an error.
        supervisor.pause("run-1").await.unwrap();

        supervisor.resume("run-1").await.unwrap();
        let snapshot = supervisor.snapshot("run-1").await.unwrap().unwrap();
        assert_eq!(snapshot.status, RunStatus::Running);
        assert!(!supervisor.pause_signal("run-1").await.unwrap().is_paused());

        // Resuming a non-paused run is an error.
        assert!(supervisor.resume("run-1").await.is_err());
    }

    #[tokio::test]
    async fn pause_errors_on_unknown_and_terminal_runs() {
        let supervisor = HostRunSupervisor::new();
        assert!(supervisor.pause("missing").await.is_err());
        assert!(supervisor.pause_signal("missing").await.is_none());

        supervisor
            .register(ticket("run-1", "sess-1", RunKind::Chat))
            .await
            .unwrap();
        supervisor
            .transition("run-1", RunStatus::Completed)
            .await
            .unwrap();
        assert!(supervisor.pause("run-1").await.is_err());
    }

    #[tokio::test]
    async fn paused_runs_stay_visible_to_cancel_and_drain() {
        let supervisor = HostRunSupervisor::new();
        supervisor
            .register(ticket("run-1", "sess-1", RunKind::Chat))
            .await
            .unwrap();
        supervisor
            .transition("run-1", RunStatus::Running)
            .await
            .unwrap();
        supervisor.pause("run-1").await.unwrap();

        // Paused is active: the list sees it (drain and the command center
        // both rely on this) and cancel still reaches it.
        assert_eq!(supervisor.active_runs().await.unwrap().len(), 1);
        let cancellation = supervisor.cancellation_token("run-1").await.unwrap();
        supervisor.cancel("run-1", None).await.unwrap();
        // Cancel fires the token; the engine finalizes the status
        // asynchronously (the runner observes the token and transitions to
        // Cancelled + removes the run). Before that, the run is still
        // listed as active — which is exactly why drain can see it.
        assert!(cancellation.is_cancelled());
        assert_eq!(supervisor.active_runs().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn cancel_refuses_a_stale_generation_and_cancels_nothing() {
        let supervisor = HostRunSupervisor::new();
        supervisor
            .register(ticket("run-1", "sess-1", RunKind::Chat))
            .await
            .unwrap();
        supervisor
            .transition("run-1", RunStatus::Running)
            .await
            .unwrap();

        // A stop carrying a generation the live run was not launched under
        // is refused loudly — and cancels nothing.
        let error = supervisor
            .cancel("run-1", Some(999))
            .await
            .expect_err("a stale generation must be refused");
        assert!(
            error.to_string().contains("is stale"),
            "the refusal must name the staleness: {error}"
        );
        let snapshot = supervisor.snapshot("run-1").await.unwrap().unwrap();
        assert_eq!(
            snapshot.status,
            RunStatus::Running,
            "a stale stop must leave the run running"
        );
        assert!(!supervisor
            .cancellation_token("run-1")
            .await
            .unwrap()
            .is_cancelled());

        // The live generation cancels.
        supervisor.cancel("run-1", Some(1)).await.unwrap();
        assert!(supervisor
            .cancellation_token("run-1")
            .await
            .unwrap()
            .is_cancelled());

        // An unknown run id is refused, not silently dropped.
        let error = supervisor.cancel("missing-run", None).await.unwrap_err();
        assert!(
            error.to_string().contains("not registered"),
            "the refusal must name the unknown run: {error}"
        );
    }

    #[tokio::test]
    async fn cancel_wakes_a_paused_wait() {
        let supervisor = HostRunSupervisor::new();
        supervisor
            .register(ticket("run-1", "sess-1", RunKind::Chat))
            .await
            .unwrap();
        let signal = supervisor.pause_signal("run-1").await.unwrap();
        let cancellation = supervisor.cancellation_token("run-1").await.unwrap();
        supervisor.pause("run-1").await.unwrap();

        // The wait must block while paused...
        let held = tokio::time::timeout(
            Duration::from_millis(50),
            signal.wait_until_resumed(&cancellation),
        )
        .await;
        assert!(held.is_err(), "wait returned while still paused");

        // ...and wake when the run is cancelled.
        supervisor.cancel("run-1", None).await.unwrap();
        tokio::time::timeout(
            Duration::from_secs(1),
            signal.wait_until_resumed(&cancellation),
        )
        .await
        .expect("cancel must wake a paused wait");
    }
}
