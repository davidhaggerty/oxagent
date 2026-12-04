//! Ordered startup recovery owned by the runtime lifecycle.

use std::path::Path;
use std::sync::Arc;

use chrono::Utc;
use memory::Store;
use shared::error::Result;
use shared::supervisor::RunSupervisor;

/// How long a `running` agent-run row can go without a persisted event before
/// a sweep may read it as orphaned. The runner emits events at every iteration
/// boundary and tool completion, so a live run has fresh events; the longest
/// legitimate silent stretch is an approval wait (30-min timeout, with the
/// request itself persisted as an event) — 45 minutes clears that with margin.
/// One window serves both sweeps: the boot sweep spares a run whose trail is
/// fresher than this (another process in this shared database may be driving
/// it), and the periodic reaper treats the same trail as its zombie
/// candidates. A paused run is protected regardless: it stays in the
/// supervisor's live registry, which the reaper checks before finalizing.
pub(crate) const ORPHANED_EVENT_STALENESS_MINUTES: i64 = 45;
/// How often the reaper pass runs once the runtime is started (gateway /
/// desktop). Startup recovery handles the crash case; this handles the
/// in-flight task that dies while the process lives on (the `benches_` thread's
/// crashed authoring run sat at `status=running` for good — the desktop showed
/// a run that would never advance).
const ZOMBIE_SWEEP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(300);

/// Counts durable and workspace artifacts reconciled before workers start.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct StartupRecoveryReport {
    pub benchmark_runs: usize,
    pub swarm_runs: usize,
    pub router_runs: usize,
    pub agent_runs: usize,
    pub swarm_worktrees: usize,
    /// Always-on workers reset from a wedged `running`/`planning` state back
    /// to `idle`. Without this, a worker interrupted mid-task by a crash can
    /// never resume — the tick loop skips those statuses and `/run` only
    /// un-blocks `blocked`.
    pub worker_states: usize,
    /// Agent runs whose durable `cached_input_tokens` was raised to the
    /// per-call cache truth recorded in their usage events. Pre-observability
    /// binaries stored the breakdown only in the event payload, so the run
    /// rows under-reported cache hits to every stats surface. Idempotent.
    pub cache_token_repairs: usize,
    /// Agent runs whose durable usage totals were raised to the sum of the
    /// run's own usage frames. A run row is written per execution, so a run
    /// executed more than once kept only its last execution's slice and the
    /// durable bill read light against the store's own per-call record.
    /// Idempotent; never lowers a total.
    pub usage_total_repairs: usize,
    /// Pending command approvals whose owning run is no longer `running`,
    /// finalized to `timed_out`. The broker poll that would time them out is
    /// process-local, so a restart orphans them — the live DB accumulated 8
    /// rows spanning weeks, every one owned by a run this same sweep had
    /// already finalized. Best-effort and idempotent.
    pub orphaned_approvals: usize,
    /// Sessions whose `oxagent.last_run_status` was stamped from their latest
    /// finished run because nothing had ever recorded one. Forward-only
    /// settling cannot reach them, and the sidebar's child rows read the field.
    /// Idempotent.
    pub last_run_status_backfill: usize,
}

/// Counts the durable rows reconciled while the owning process shuts down.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ShutdownFinalizationReport {
    pub agent_runs: usize,
    pub swarm_runs: usize,
    pub router_runs: usize,
    pub orphaned_approvals: usize,
}

/// Shutdown-side finalization: reconcile the same run rows boot recovery
/// would, but at exit. Called after the supervisor drain has cancelled
/// in-flight work and waited out its grace window — whatever survived (a run
/// wedged past its cancellation, an approval stranded `pending`) finalizes
/// NOW, so the durable record reads the truth this process already knew
/// instead of staying `running` until the next boot happens to run recovery.
/// Deliberately narrower than [`recover_startup`]: benchmark runs are NOT
/// re-queued here (a queued run should survive the restart and start at next
/// boot), and worker-state resets stay boot-side. That boot sweep remains the
/// fallback for the exits where no code runs at all (SIGKILL, power loss).
pub(crate) async fn finalize_at_shutdown(
    memory: &Arc<Store>,
) -> Result<ShutdownFinalizationReport> {
    let swarm_runs = recover_interrupted_swarm_runs(memory).await?;
    let router_runs = recover_interrupted_router_runs(memory).await?;
    let agent_runs = memory
        .recover_interrupted_agent_runs_with_events(
            Utc::now() - chrono::Duration::minutes(ORPHANED_EVENT_STALENESS_MINUTES),
        )
        .await?;
    let orphaned_approvals = memory.finalize_orphaned_pending_approvals().await?;
    Ok(ShutdownFinalizationReport {
        agent_runs,
        swarm_runs,
        router_runs,
        orphaned_approvals,
    })
}

/// Finalize zombie agent runs on a timer, forever, until the cancellation
/// fires. Spawned by [`crate::Runtime::start`] next to the benchmark drain
/// worker. A pass: candidate `running` rows with stale event trails, minus
/// anything the supervisor still tracks (paused runs, in-flight runs of every
/// kind), each finalized to `interrupted` with a diagnostic — the same status
/// vocabulary the boot-time sweep uses. Best-effort: a failed pass logs and
/// waits for the next tick.
pub(crate) async fn run_zombie_reaper(
    memory: Arc<Store>,
    supervisor: Arc<dyn RunSupervisor>,
    cancellation: tokio_util::sync::CancellationToken,
) {
    loop {
        tokio::select! {
            _ = cancellation.cancelled() => break,
            _ = tokio::time::sleep(ZOMBIE_SWEEP_INTERVAL) => {}
        }
        match reap_zombie_agent_runs(&memory, supervisor.as_ref()).await {
            Ok(reaped) if reaped > 0 => {
                tracing::info!(reaped, "Zombie sweep finalized interrupted agent runs");
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(%error, "Zombie sweep failed; retrying next interval");
            }
        }
        // The other half of the invariant "no pending approval outlives its
        // run": the boot sweep only runs at startup, and a run can die
        // mid-boot while the gateway lives (consult deadline abort, an
        // operator cancel racing the broker's poll) — its approval rows are
        // then unresolvable by any process. Runs still `running`/`blocked`
        // are spared: their own broker poll is the authority.
        match memory
            .finalize_orphaned_pending_approvals_of_terminal_runs()
            .await
        {
            Ok(finalized) if finalized > 0 => {
                tracing::warn!(
                    finalized,
                    "Resolved approvals stranded pending by terminal runs"
                );
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(%error, "Approval orphan sweep failed; retrying next interval");
            }
        }
    }
}

/// One reaper pass. Returns the number of runs finalized.
pub async fn reap_zombie_agent_runs(
    memory: &Arc<Store>,
    supervisor: &dyn RunSupervisor,
) -> Result<usize> {
    let cutoff = Utc::now() - chrono::Duration::minutes(ORPHANED_EVENT_STALENESS_MINUTES);
    // First, recover lost finalizations: a candidate whose own finished event
    // names a terminal status finished — only its row write failed — and must
    // never be labeled interrupted.
    let recovered = memory
        .recover_finished_agent_runs_from_events()
        .await
        .unwrap_or(0);
    if recovered > 0 {
        tracing::info!(
            recovered,
            "Recovered finished agent runs whose terminal row write was lost"
        );
    }
    let candidates = memory
        .list_stale_running_agent_run_ids(&cutoff)
        .await
        .unwrap_or_default();
    if candidates.is_empty() {
        return Ok(0);
    }
    // The supervisor is the second signal: a run it still tracks is alive
    // (paused runs keep no fresh events, but they ARE registered).
    let live: std::collections::HashSet<String> = supervisor
        .active_runs()
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|snapshot| snapshot.ticket.run_id)
        .collect();
    let mut reaped = 0usize;
    for (run_id, session_id) in candidates {
        if live.contains(&run_id) {
            continue;
        }
        let finalized = memory
            .finalize_stale_agent_run(
                &run_id,
                "Run interrupted: the driving task died without finalizing (zombie sweep)",
            )
            .await
            .unwrap_or(0);
        reaped += finalized;
        if finalized > 0 {
            // The timeline companion: the row alone reads as finalization,
            // while the event stream would show a run that started and
            // vanished. Same payload shape the runner's own terminal path
            // writes; best-effort like the row write above.
            let event = memory::AgentRunEventRecord {
                event_id: uuid::Uuid::new_v4().to_string(),
                run_id: run_id.clone(),
                session_id: memory::SessionId::from(session_id.clone()),
                name: "oxloop.finished".to_string(),
                iteration: None,
                message: "OxLoop run finished with status interrupted".to_string(),
                payload: serde_json::json!({ "status": "interrupted" }),
                created_at: Utc::now(),
            };
            if let Err(error) = memory.record_agent_run_event(event).await {
                tracing::warn!(%run_id, %error, "Failed to persist the zombie sweep's terminal event");
            }
            // A session row carries its latest terminal status
            // (`oxagent.last_run_status`), and the sidebar's child rows read
            // it: a run reaped here never reached the runner's own terminal
            // stamp, so the row renders blank while the run reads
            // `interrupted`. Stamp the recovered truth, only where no status
            // is recorded yet — a later run's own settle is the newer truth.
            let stamped = memory
                .update_session_metadata(&session_id, |meta| {
                    if shared::types::last_run_status(meta).is_none() {
                        shared::types::apply_last_run_status(meta, Some("interrupted"));
                    }
                })
                .await;
            if let Err(error) = stamped {
                tracing::warn!(
                    %session_id,
                    %error,
                    "Failed to stamp the zombie sweep's session status"
                );
            }
            tracing::warn!(%run_id, %session_id, "Finalized zombie agent run");
        }
    }
    // The receipt half of the same invariant: the runner writes the terminal
    // receipt, so a run the sweep finalizes leaves its receipt 'running'
    // forever — the read projections showed a live run next to an
    // `interrupted` row. Best-effort
    // like the row write; the next pass retries.
    match memory.finalize_orphaned_flight_receipts().await {
        Ok(healed) if healed > 0 => {
            tracing::warn!(
                healed,
                "Finalized flight receipts orphaned by terminal runs"
            );
        }
        Ok(_) => {}
        Err(error) => {
            tracing::warn!(%error, "Orphaned-flight-receipt sweep failed; retrying next interval");
        }
    }
    Ok(reaped)
}

pub async fn recover_interrupted_swarm_runs(memory: &Arc<Store>) -> Result<usize> {
    let active = memory.list_active_swarm_runs().await?;
    let count = active.len();
    for run in active {
        // The targeted transition, never `upsert_swarm_run`: that block is a
        // delete-and-reinsert, and `swarm_children` cascades off its run row —
        // so re-inserting here erased the very wave grid the settle below is
        // about to mark. The launch fields are already durable.
        let _ = memory
            .update_swarm_run_status(
                &run.run_id,
                "interrupted",
                Some(&Utc::now()),
                None,
                Some("Gateway restarted while the run was active"),
            )
            .await;
        // A finalized run cannot settle its own children, so every seat still
        // `started` settles as failed here. The persisted wave grid otherwise
        // renders orphaned seats as in-flight beside an interrupted run, which
        // reads to the operator as a live child the session has forgotten.
        if let Err(error) = memory.settle_swarm_children_for_run(&run.run_id).await {
            tracing::warn!(
                %error,
                run_id = %run.run_id,
                "swarm: failed to settle orphaned child seats after restart"
            );
        }
    }
    Ok(count)
}

pub async fn recover_interrupted_router_runs(memory: &Arc<Store>) -> Result<usize> {
    let active = memory.list_active_router_runs().await?;
    let count = active.len();
    for run in active {
        let created_at = chrono::DateTime::parse_from_rfc3339(&run.created_at)
            .map(|value| value.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());
        let _ = memory
            .upsert_router_run(
                &run.run_id,
                &run.session_id,
                &run.message_excerpt,
                "interrupted",
                run.chosen_agent.as_deref(),
                run.chosen_role.as_deref(),
                run.strategy.as_deref(),
                run.confidence,
                run.rationale.as_deref(),
                run.router_tokens,
                run.router_latency_ms,
                &created_at,
                Some(&Utc::now()),
            )
            .await;
    }
    Ok(count)
}

/// Reconcile durable runs and orphaned workspace artifacts before workers
/// start. The order is deliberate: clean abandoned benchmark workspaces and
/// swarm worktrees before a queue worker can launch new work.
///
/// `worktrees_root` is injected rather than read from the environment: the
/// default root is shared by every OxAgent process on the machine, so a caller
/// that is not the live gateway must be able to supply a throwaway directory.
/// The prune also skips any run dir owned by a live process; see
/// [`git::prune_worktrees_by_prefix`].
pub async fn recover_startup(
    memory: Arc<Store>,
    worktrees_root: &Path,
) -> Result<StartupRecoveryReport> {
    let benchmark_runs = benchmarks::recover_orphaned_runs_on_startup(&memory).await?;
    let swarm_worktrees =
        git::prune_worktrees_by_prefix(worktrees_root, "swarm-", git::MIN_ORPHAN_WORKTREE_AGE);
    let swarm_runs = recover_interrupted_swarm_runs(&memory).await?;
    let router_runs = recover_interrupted_router_runs(&memory).await?;
    // Lost-finalization recovery runs BEFORE the interrupt sweep: a `running`
    // row whose own oxloop.finished event names a terminal status finished —
    // only its row write failed — and must recover that status, not read as
    // interrupted.
    let _finished_recovered = memory.recover_finished_agent_runs_from_events().await?;
    let agent_runs = memory
        .recover_interrupted_agent_runs_with_events(
            Utc::now() - chrono::Duration::minutes(ORPHANED_EVENT_STALENESS_MINUTES),
        )
        .await?;
    // Finalize approvals stranded `pending` by a restart. After the run
    // finalization above, every `running` row belongs to a live process, so
    // the predicate can't eat a concurrently-pending approval.
    let orphaned_approvals = memory.finalize_orphaned_pending_approvals().await?;
    // Repair under-reported cache-hit totals from the usage-event ground
    // truth (idempotent; no-op on databases written entirely by
    // cache-observability binaries). Placed with the other run-table fixes.
    let cache_token_repairs = memory.backfill_agent_run_cache_tokens().await?;
    // Repair the run rows whose usage totals disagree with the sum of the
    // run's own usage frames (idempotent; a no-op on a store written
    // entirely by the current write path). A run row is written per
    // execution, so the rows written before the write path started counting
    // every call still carry one execution's slice, and the durable bill
    // reads light against the store's own per-call record.
    let usage_total_repairs = memory.backfill_agent_run_usage_totals().await?;
    // Reset always-on workers wedged in a transient state by the crash. Runs
    // after `recover_interrupted_agent_runs` — the worker was driving one of
    // those runs, so finalize the run first, then un-wedge the worker that
    // owned it.
    let worker_states = memory.reset_running_worker_state().await?;
    // Last: every run above is settled, so a session whose latest finished run
    // still carries no status is one no write path ever reached. Stamping it
    // here makes the sidebar's nested child row honest after a reload.
    let last_run_status_backfill = memory.backfill_session_last_run_status().await?;
    Ok(StartupRecoveryReport {
        benchmark_runs,
        swarm_runs,
        router_runs,
        agent_runs,
        cache_token_repairs,
        usage_total_repairs,
        orphaned_approvals,
        swarm_worktrees,
        worker_states,
        last_run_status_backfill,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HostRunSupervisor;
    use memory::{AgentRunEventRecord, AgentRunRecord};
    use shared::supervisor::{RunKind, RunStatus, RunTicket};

    #[tokio::test]
    async fn recover_startup_recovers_finished_runs_before_labeling_interrupted() {
        // The ordering is the fix: a `running` row whose oxloop.finished
        // event names a terminal status must recover THAT status in the boot
        // sweep, not be mislabeled `interrupted` by the orphan pass.
        let (memory, _dir) = test_store().await;
        let session = "sess-startup-finished".to_string();
        memory
            .record_agent_run(running_run("finished-lost", &session))
            .await
            .unwrap();
        memory
            .record_agent_run(running_run("truly-orphaned", &session))
            .await
            .unwrap();
        memory
            .record_agent_run_event(memory::AgentRunEventRecord {
                event_id: "evt-finished".to_string(),
                run_id: "finished-lost".to_string(),
                session_id: session.clone(),
                name: "oxloop.finished".to_string(),
                iteration: None,
                message: "OxLoop run finished with status completed".to_string(),
                payload: serde_json::Value::Null,
                created_at: Utc::now(),
            })
            .await
            .unwrap();

        let worktrees = test_worktrees_root();
        let report = recover_startup(Arc::clone(&memory), worktrees.path())
            .await
            .unwrap();

        let runs = memory.list_agent_runs(&session, 100, false).await.unwrap();
        let by_id = |id: &str| runs.iter().find(|r| r.run_id == id).unwrap();
        assert_eq!(
            by_id("finished-lost").status,
            "completed",
            "the finished run recovers its true status, not interrupted"
        );
        assert_eq!(
            by_id("truly-orphaned").status,
            "interrupted",
            "the genuine orphan still finalizes interrupted"
        );
        assert_eq!(report.agent_runs, 1);
    }

    #[tokio::test]
    async fn recover_startup_backfills_a_session_status_nothing_stamped() {
        // Forward-only settling cannot reach a session whose run ended before
        // the stamp existed; the sidebar's nested child row reads that field,
        // so the boot pass fills it in — once, from the latest finished run.
        let (memory, _dir) = test_store().await;
        let session = "sess-backfill-status".to_string();
        memory.ensure_session(&session).await;
        let mut finished = running_run("run-backfill", &session);
        finished.status = "max_iterations".to_string();
        finished.finished_at = Some(Utc::now());
        memory.record_agent_run(finished).await.unwrap();
        assert!(
            memory
                .get_session_metadata(&session)
                .await
                .map(|meta| shared::types::last_run_status(&meta).is_none())
                .unwrap_or(true),
            "precondition: the session carries no recorded status"
        );

        let worktrees = test_worktrees_root();
        let report = recover_startup(Arc::clone(&memory), worktrees.path())
            .await
            .unwrap();
        assert_eq!(report.last_run_status_backfill, 1);
        let meta = memory.get_session_metadata(&session).await.unwrap();
        assert_eq!(
            shared::types::last_run_status(&meta).as_deref(),
            Some("max_iterations"),
            "the stamp carries the run's own ending, not a generic settled word"
        );

        // Idempotent: a second boot finds nothing left to stamp.
        let report = recover_startup(Arc::clone(&memory), worktrees.path())
            .await
            .unwrap();
        assert_eq!(report.last_run_status_backfill, 0);
    }

    #[tokio::test]
    async fn recover_interrupted_swarm_runs_settles_orphaned_child_seats() {
        // A finalized run cannot report on its own children, so seats still
        // `started` settle with it; a settled child keeps the truth it wrote.
        // The wave grid renders this row state, so the split it prevents is an
        // in-flight seat drawn beside an interrupted run.
        let (memory, _dir) = test_store().await;
        let session = "sess-swarm-crash".to_string();
        memory.ensure_session(&session).await;
        memory
            .upsert_swarm_run(
                "run-crash",
                &session,
                "goal",
                "running",
                2,
                "workspace",
                &Utc::now(),
                None,
                None,
                None,
            )
            .await
            .unwrap();
        for (child_index, status) in [(1usize, "started"), (2, "completed")] {
            memory
                .upsert_swarm_child(
                    "run-crash",
                    &format!("child-{child_index}"),
                    1,
                    child_index,
                    "grug",
                    "task",
                    status,
                    None,
                    None,
                    "pending_review",
                    None,
                )
                .await
                .unwrap();
        }

        let recovered = recover_interrupted_swarm_runs(&memory).await.unwrap();
        assert_eq!(recovered, 1);

        let children = memory.list_swarm_children("run-crash").await.unwrap();
        let settled: Vec<String> = children
            .iter()
            .map(|child| format!("{}:{}", child.child_index, child.status))
            .collect();
        assert_eq!(
            settled,
            vec!["1:failed".to_string(), "2:completed".to_string()],
            "the orphaned seat settles; a child that already reported keeps its own truth"
        );
    }

    async fn test_store() -> (Arc<Store>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::from(
            memory::Memory::load_persistent(dir.path().join("zombie.db"))
                .await
                .unwrap(),
        ));
        (store, dir)
    }

    /// A worktrees root that holds no run dirs: every startup-recovery test
    /// sweeps here. Tests once swept the real root, and a `cargo test` on a
    /// machine running a swarm deleted five live child worktrees mid-wave.
    fn test_worktrees_root() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn running_run(run_id: &str, session_id: &str) -> AgentRunRecord {
        let now = Utc::now();
        AgentRunRecord {
            final_message_id: None,
            harness_snapshot_id: None,
            thinking_style: None,
            reasoning_effort: None,
            run_id: run_id.to_string(),
            session_id: session_id.to_string(),
            channel: "chat".to_string(),
            user_id: None,
            model: "test".to_string(),
            thread_id: session_id.to_string(),
            route_mode: None,
            requested_agent: None,
            selected_agent: None,
            status: "running".to_string(),
            started_at: now,
            finished_at: None,
            final_response: None,
            final_reasoning: None,
            error: None,
            total_tool_calls: 0,
            steps: Vec::new(),
            events: Vec::new(),
            command_approvals: Vec::new(),
            prompt_tokens: 0,
            completion_tokens: 0,
            total_tokens: 0,
            reported_reasoning_tokens: 0,
            reasoning_tokens_complete: false,
            estimated_reasoning_tokens: 0,
            usage_source: "unknown".to_string(),
            provider_attempts: None,
            provider_retry_count: None,
            provider_attempts_complete: false,
            cached_input_tokens: 0,
            cache_write_tokens: 0,
            cache_miss_tokens: 0,
            cache_breakdown_calls: 0,

            prompt_section_sizes: Vec::new(),
            tool_surface_bytes: None,
        }
    }

    fn stale_event(run_id: &str, session_id: &str) -> memory::AgentRunEventRecord {
        memory::AgentRunEventRecord {
            event_id: format!("evt-{run_id}"),
            run_id: run_id.to_string(),
            session_id: session_id.to_string(),
            name: "oxloop.started".to_string(),
            iteration: Some(0),
            message: "OxLoop run started".to_string(),
            payload: serde_json::json!({}),
            created_at: Utc::now() - chrono::Duration::minutes(60),
        }
    }

    fn ticket(run_id: &str) -> RunTicket {
        RunTicket {
            run_id: run_id.to_string(),
            session_id: Some("sess".to_string()),
            kind: RunKind::Chat,
            parent_run_id: None,
            generation_id: 1,
            created_at: Utc::now(),
        }
    }

    #[tokio::test]
    async fn reaper_finalizes_zombies_and_spares_registered_runs() {
        let (store, _dir) = test_store().await;
        // A zombie: running, event trail an hour cold, not registered.
        store
            .record_agent_run(running_run("zombie", "sess"))
            .await
            .unwrap();
        store
            .record_agent_run_event(stale_event("zombie", "sess"))
            .await
            .unwrap();
        // A PAUSED run: identical stale event trail, but the supervisor still
        // tracks it — the reaper must not touch it (the operator held it).
        store
            .record_agent_run(running_run("paused", "sess"))
            .await
            .unwrap();
        store
            .record_agent_run_event(stale_event("paused", "sess"))
            .await
            .unwrap();
        let supervisor = HostRunSupervisor::new();
        supervisor.register(ticket("paused")).await.unwrap();
        supervisor
            .transition("paused", RunStatus::Paused)
            .await
            .unwrap();

        let reaped = reap_zombie_agent_runs(&store, &supervisor).await.unwrap();
        assert_eq!(reaped, 1, "only the unregistered zombie finalizes");

        let zombie = store.get_agent_run("zombie").await.unwrap().unwrap();
        assert_eq!(zombie.status, "interrupted");
        // The timeline companion: the reaped run's event stream carries the
        // terminal event, so it never reads as "started and vanished".
        let events = store
            .read_agent_run_events("zombie".to_string())
            .await
            .unwrap();
        let finished = events
            .iter()
            .find(|event| event.name == "oxloop.finished")
            .expect("the zombie's terminal event must exist");
        assert_eq!(finished.payload["status"], "interrupted");
        let paused = store.get_agent_run("paused").await.unwrap().unwrap();
        assert_eq!(paused.status, "running", "paused runs are protected");

        // Idempotent: the reaped row is terminal now, the paused row stays.
        let again = reap_zombie_agent_runs(&store, &supervisor).await.unwrap();
        assert_eq!(again, 0);
    }

    fn approval(id: &str, session_id: &str, run_id: &str) -> shared::types::AgentCommandApproval {
        shared::types::AgentCommandApproval {
            id: id.to_string(),
            session_id: session_id.to_string(),
            run_id: run_id.to_string(),
            tool_call_id: format!("call-{id}"),
            tool_name: "process_exec".to_string(),
            command: "cargo test".to_string(),
            reason: "shell command".to_string(),
            status: shared::types::AgentCommandApprovalStatus::Pending,
            requested_at: Utc::now(),
            resolved_at: None,
            resolved_by: None,
            arguments_json: None,
        }
    }

    #[tokio::test]
    async fn shutdown_finalization_sweeps_running_rows_and_stranded_approvals() {
        let (store, _dir) = test_store().await;
        // The shutdown shape: a run still `running` (its cancellation missed
        // it, or the drain's grace window elapsed first) with a pending
        // approval attached, plus a swarm run still active. The sweep
        // finalizes all of them NOW — the durable record must not sit at
        // `running` until the next boot's recovery pass happens to run.
        store
            .record_agent_run(running_run("live-at-exit", "sess-a"))
            .await
            .unwrap();
        store
            .upsert_agent_command_approval(approval("appr-exit", "sess-a", "live-at-exit"))
            .await
            .unwrap();
        let now = Utc::now();
        store.as_ref().ensure_session(&"sess-sw".to_string()).await;
        store
            .as_ref()
            .upsert_swarm_run(
                "swarm-exit",
                "sess-sw",
                "goal",
                "running",
                2,
                "workspace",
                &now,
                None,
                None,
                None,
            )
            .await
            .unwrap();

        let report = finalize_at_shutdown(&store).await.unwrap();
        assert_eq!(report.agent_runs, 1, "{report:?}");
        assert_eq!(report.swarm_runs, 1);
        assert_eq!(report.orphaned_approvals, 1);

        let run = store.get_agent_run("live-at-exit").await.unwrap().unwrap();
        assert_eq!(run.status, "interrupted");
        assert!(run.finished_at.is_some());
        // The timeline companion: the swept run's event stream carries the
        // terminal event with the sweep's status.
        let events = store
            .read_agent_run_events("live-at-exit".to_string())
            .await
            .unwrap();
        let finished = events
            .iter()
            .find(|event| event.name == "oxloop.finished")
            .expect("the swept run's terminal event must exist");
        assert_eq!(finished.payload["status"], "interrupted");
        let swarm = store
            .as_ref()
            .get_swarm_run("swarm-exit")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(swarm.status, "interrupted");
        let approval_row = store
            .read_agent_command_approval(&"sess-a".to_string(), "appr-exit")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            approval_row.status,
            shared::types::AgentCommandApprovalStatus::TimedOut
        );

        // Idempotent: a second pass is a no-op.
        let again = finalize_at_shutdown(&store).await.unwrap();
        assert_eq!(again.agent_runs, 0);
        assert_eq!(again.swarm_runs, 0);
        assert_eq!(again.orphaned_approvals, 0);
    }

    #[tokio::test]
    async fn recover_startup_finalizes_orphaned_pending_approvals() {
        let (store, _dir) = test_store().await;
        // Orphan shape 1: the run died while the approval was pending —
        // recovery finalizes the run, and nothing can ever resolve the row.
        store
            .record_agent_run(running_run("dead", "sess-a"))
            .await
            .unwrap();
        store
            .upsert_agent_command_approval(approval("appr-dead", "sess-a", "dead"))
            .await
            .unwrap();
        // Orphan shape 2: the run reached a terminal status without ever
        // resolving its pending approval (observed in the live DB).
        let mut finished = running_run("done", "sess-b");
        finished.status = "completed".to_string();
        finished.finished_at = Some(Utc::now());
        store.record_agent_run(finished).await.unwrap();
        store
            .upsert_agent_command_approval(approval("appr-done", "sess-b", "done"))
            .await
            .unwrap();
        // Contrast case: a run still `running` at insert time. The approval
        // sweep still finalizes it — `recover_interrupted_agent_runs` just
        // above is unconditional, so by the time this sweep runs the run is
        // already `interrupted` and its broker is gone with the old process.
        store
            .record_agent_run(running_run("live", "sess-c"))
            .await
            .unwrap();
        store
            .upsert_agent_command_approval(approval("appr-live", "sess-c", "live"))
            .await
            .unwrap();

        let worktrees = test_worktrees_root();
        let report = recover_startup(store.clone(), worktrees.path())
            .await
            .unwrap();
        assert_eq!(report.orphaned_approvals, 3, "{report:?}");

        let dead = store
            .read_agent_command_approval(&"sess-a".to_string(), "appr-dead")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            dead.status,
            shared::types::AgentCommandApprovalStatus::TimedOut
        );
        assert_eq!(dead.resolved_by.as_deref(), Some("startup_recovery"));
        assert!(dead.resolved_at.is_some());

        let done = store
            .read_agent_command_approval(&"sess-b".to_string(), "appr-done")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            done.status,
            shared::types::AgentCommandApprovalStatus::TimedOut
        );

        let live = store
            .read_agent_command_approval(&"sess-c".to_string(), "appr-live")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            live.status,
            shared::types::AgentCommandApprovalStatus::TimedOut,
            "boot recovery leaves no resolvable pending approval behind"
        );

        // Idempotent: everything is terminal now.
        let again = {
            let worktrees = test_worktrees_root();
            recover_startup(store.clone(), worktrees.path())
                .await
                .unwrap()
        };
        assert_eq!(again.orphaned_approvals, 0);
    }

    #[tokio::test]
    async fn terminal_run_sweep_resolves_orphaned_pending_approvals_mid_boot() {
        let (store, _dir) = test_store().await;
        // Orphan: a run that reached a terminal status with a pending
        // approval still attached (the consult deadline-abort shape, or an
        // operator cancel racing the broker's poll). The boot sweep already
        // ran — this row appeared mid-boot, so only the reaper's invariant
        // sweep can resolve it.
        let mut cancelled = running_run("aborted", "sess-a");
        cancelled.status = "cancelled".to_string();
        cancelled.finished_at = Some(Utc::now());
        store.record_agent_run(cancelled).await.unwrap();
        store
            .upsert_agent_command_approval(approval("appr-aborted", "sess-a", "aborted"))
            .await
            .unwrap();
        // Spared: a run still `running` — its broker poll is the authority.
        store
            .record_agent_run(running_run("live", "sess-b"))
            .await
            .unwrap();
        store
            .upsert_agent_command_approval(approval("appr-live", "sess-b", "live"))
            .await
            .unwrap();
        // Spared: `blocked` is resumable, not terminal.
        let mut blocked = running_run("blocked", "sess-c");
        blocked.status = "blocked".to_string();
        store.record_agent_run(blocked).await.unwrap();
        store
            .upsert_agent_command_approval(approval("appr-blocked", "sess-c", "blocked"))
            .await
            .unwrap();

        let finalized = store
            .finalize_orphaned_pending_approvals_of_terminal_runs()
            .await
            .unwrap();
        assert_eq!(finalized, 1, "only the terminal run's approval resolves");

        let aborted = store
            .read_agent_command_approval(&"sess-a".to_string(), "appr-aborted")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            aborted.status,
            shared::types::AgentCommandApprovalStatus::TimedOut
        );
        assert_eq!(aborted.resolved_by.as_deref(), Some("zombie_sweep"));
        assert!(aborted.resolved_at.is_some());

        for (session, id) in [("sess-b", "appr-live"), ("sess-c", "appr-blocked")] {
            let spared = store
                .read_agent_command_approval(&session.to_string(), id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                spared.status,
                shared::types::AgentCommandApprovalStatus::Pending,
                "{id} belongs to a possibly-alive run"
            );
        }

        // Idempotent: the orphan is resolved now.
        let again = store
            .finalize_orphaned_pending_approvals_of_terminal_runs()
            .await
            .unwrap();
        assert_eq!(again, 0);
    }

    /// The boot sweep repairs the run rows whose usage totals disagree with
    /// the run's own usage frames — the historical rows the write path's
    /// change did not rewrite. The wiring is the point here: the repair must
    /// run at startup, and the boot report must count what it repaired.
    #[tokio::test]
    async fn recover_startup_repairs_run_rows_that_disagree_with_their_frames() {
        let (store, _dir) = test_store().await;
        let session = "sess-startup-usage".to_string();
        let mut run = running_run("stale-usage", &session);
        run.status = "completed".to_string();
        run.finished_at = Some(Utc::now());
        run.prompt_tokens = 1_000;
        run.completion_tokens = 10;
        run.total_tokens = 1_010;
        store.record_agent_run(run).await.unwrap();
        // One usage frame carrying more than the row's slice: the row was
        // written per execution and kept only its last one.
        store
            .record_agent_run_event(AgentRunEventRecord {
                event_id: "startup-usage-evt".to_string(),
                run_id: "stale-usage".to_string(),
                session_id: session.clone(),
                name: "oxloop.usage.captured".to_string(),
                iteration: Some(0),
                message: "Captured provider usage for this model turn".to_string(),
                payload: serde_json::json!({
                    "prompt_tokens": 3_000,
                    "completion_tokens": 30,
                    "total_tokens": 3_030,
                    "total_tokens_source": "provider_reported"
                }),
                created_at: Utc::now(),
            })
            .await
            .unwrap();

        let worktrees = test_worktrees_root();
        let report = recover_startup(store.clone(), worktrees.path())
            .await
            .unwrap();
        assert_eq!(
            report.usage_total_repairs, 1,
            "the stale row is repaired at boot"
        );

        let runs = store.list_agent_runs(&session, 10, false).await.unwrap();
        let row = runs
            .iter()
            .find(|run| run.run_id == "stale-usage")
            .expect("the run row");
        assert_eq!(row.prompt_tokens, 3_000);
        assert_eq!(row.completion_tokens, 30);
        assert_eq!(row.total_tokens, 3_030);
    }
}
