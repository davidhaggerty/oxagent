//! The goal continuation driver (`goal_drain`).
//!
//! While a session goal is `active`, this worker keeps the session working
//! toward it: a ticker (short enough that a finished run is picked up within
//! seconds) sweeps the active-goal worklist and, per session, first settles
//! bookkeeping for the latest terminal run — budget accounting, failure
//! counting, the completion-verifier pass — and then fires the next
//! continuation iteration when every guard holds.
//!
//! A continuation is an ordinary OxLoop run: approvals, plan mode, streaming,
//! the completion gate, and the single-active-run guard all apply unchanged.
//! The goal never bypasses an approval; a pending approval simply parks the
//! session like any other run.

use crate::goal;
use crate::goal::GoalBlock;
use crate::OxAgentRuntime;
use memory::AgentRunRecord;
use shared::error::Result;
use shared::goal::{GoalParkReason, GoalStatus, GoalVerificationSource, SessionGoal};
use shared::supervisor::{RunKind, RunStatus, RunSupervisor, RunTicket};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

/// Sweep interval. A finished run is accounted, verified, and continued
/// within one tick; the poll also covers CLI-embedded runs that never touch
/// the gateway's finalize path.
const DRAIN_INTERVAL: Duration = Duration::from_secs(3);

/// Per-session serialization: at most one drain pass (and one continuation
/// launch) per session at a time — the `followup_session_lock` pattern.
fn goal_session_lock(session_id: &str) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<std::sync::Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
    let locks = LOCKS.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    locks
        .lock()
        .expect("goal session lock registry")
        .entry(session_id.to_string())
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

/// The trickle that turns an operator verb into an immediate drain pass.
/// `wake()` is called by `runtime::goal` after a transition that changes what
/// the pass would do (a resume, a re-verification request), so the effect is
/// not gated on the tick. Process-wide by design: the drain is a worker, and
/// a wake that finds nothing to do costs one sweep.
fn drain_wake() -> &'static tokio::sync::Notify {
    static WAKE: OnceLock<tokio::sync::Notify> = OnceLock::new();
    WAKE.get_or_init(tokio::sync::Notify::new)
}

/// Ask the goal drain for a pass now. Never blocks and never fails — the
/// interval remains the safety net, so a missed wake (no worker spawned, a
/// wake already pending) only costs latency.
pub fn wake() {
    drain_wake().notify_one();
}

/// The last `blocked_by` value emitted per session — the `goal.blocked` event
/// fires only when the blockage *changes*, so a goal waiting on a live run
/// cannot spam the bus once per tick. Process-local on purpose: the read path
/// (`GET .../goal`) recomputes `blocked_by` on every load, so a restart costs
/// at most one redundant event and never a wrong card.
fn emitted_blocks() -> &'static std::sync::Mutex<HashMap<String, Option<String>>> {
    static EMITTED: OnceLock<std::sync::Mutex<HashMap<String, Option<String>>>> = OnceLock::new();
    EMITTED.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

/// Log one skipped pass and, when the blockage changed, emit `goal.blocked`.
/// `block` is `None` for the structural skips (a non-goal session, a parked
/// row) that are not "waiting on something" — they log, but the card's answer
/// is the park reason, not a block.
async fn note_pass(
    runtime: &OxAgentRuntime,
    session_id: &str,
    goal: Option<&SessionGoal>,
    guard: &str,
    detail: &str,
    block: Option<GoalBlock>,
) {
    tracing::debug!(
        target: "goal.drain",
        session = %session_id,
        guard = %guard,
        detail = %detail,
        "goal drain pass skipped"
    );
    let current = block.map(|block| block.as_str().to_string());
    let changed = {
        let mut emitted = emitted_blocks()
            .lock()
            .expect("goal block registry should not be poisoned");
        let changed = emitted.get(session_id) != Some(&current);
        if changed {
            emitted.insert(session_id.to_string(), current.clone());
        }
        changed
    };
    let Some(goal) = goal else { return };
    if changed {
        crate::goal::emit_blocked_event(runtime, session_id, goal, current.as_deref());
    }
}

/// The verifier's one-shot call bound — the `summarize_paths` pattern.
const VERIFY_TIMEOUT: Duration = Duration::from_secs(60);

/// Digest bound: the verifier sees the run's final answer + a bounded tool
/// timeline, never the full transcript.
const DIGEST_RESPONSE_CHARS: usize = 2_000;
const DIGEST_TOOL_LINES: usize = 24;

/// Spawn the goal drain worker. Returns the worker task so the facade's
/// worker registry owns shutdown; `None` when goal continuation is off
/// (`[goal] enabled` AND `[goal] continuation_enabled`).
pub(crate) fn spawn(
    runtime: &crate::OxAgentRuntime,
    cancellation: CancellationToken,
) -> Option<tokio::task::JoinHandle<()>> {
    if !runtime.generation().config.goal.enabled
        || !runtime.generation().config.goal.continuation_enabled
    {
        return None;
    }
    let runtime = runtime.clone();
    Some(tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = cancellation.cancelled() => break,
                // An operator verb (resume, re-verify) asks for a pass
                // immediately instead of waiting out the tick — the tick
                // stays the safety net for CLI-embedded runs that never
                // touch a gateway finalize path.
                _ = drain_wake().notified() => {
                    if let Err(error) = drain_once(&runtime).await {
                        tracing::warn!(target: "goal.drain", error = %error, "goal drain pass failed");
                    }
                }
                _ = tokio::time::sleep(DRAIN_INTERVAL) => {
                    if let Err(error) = drain_once(&runtime).await {
                        tracing::warn!(target: "goal.drain", error = %error, "goal drain pass failed");
                    }
                }
            }
        }
    }))
}

/// One sweep over every `active` goal.
pub(crate) async fn drain_once(runtime: &OxAgentRuntime) -> Result<()> {
    if !runtime.generation().config.goal.enabled
        || !runtime.generation().config.goal.continuation_enabled
    {
        return Ok(());
    }
    let goals = runtime.store().active_session_goals().await?;
    for goal in goals {
        // Per-session lock inside, so one slow session never serializes the
        // whole worklist; failures are per-session and never stop the sweep.
        let _ = process_goal_session(runtime, &goal).await;
    }
    auto_resume_sweep(runtime).await?;
    Ok(())
}

/// Ride out a roster-wide provider storm: an autonomous session whose goal
/// parked on the failure threshold gets the park cleared once the cool-down
/// elapses, bounded by `[goal] auto_resume_max` (a productive completed
/// continuation resets the counter). Attended sessions are never touched —
/// the park is operator surface there (the card and its Resume button), and
/// the sweep logs the skip so the board still shows the park as deliberate.
async fn auto_resume_sweep(runtime: &OxAgentRuntime) -> Result<()> {
    let config = runtime.generation().config.clone();
    if config.goal.auto_resume_max == 0 {
        return Ok(());
    }
    for parked in runtime.store().paused_failure_goals().await? {
        let session_id = parked.session_id.clone();
        let autonomous = runtime
            .store()
            .get_session_metadata(&session_id)
            .await
            .as_ref()
            .is_some_and(shared::types::autonomous_mode);
        if !autonomous {
            note_pass(
                runtime,
                &session_id,
                Some(&parked),
                "auto_resume_attended",
                "the failure-threshold park stays operator-owned (attended session)",
                None,
            )
            .await;
            continue;
        }
        if parked.auto_resume_count >= config.goal.auto_resume_max as i32 {
            note_pass(
                runtime,
                &session_id,
                Some(&parked),
                "auto_resume_capped",
                &format!(
                    "auto-resume budget spent ({}/{}) — operator resume grants more",
                    parked.auto_resume_count, config.goal.auto_resume_max
                ),
                None,
            )
            .await;
            continue;
        }
        let Some(parked_at) = parked.paused_at else {
            continue;
        };
        if (chrono::Utc::now() - parked_at).num_seconds()
            < config.goal.auto_resume_cooldown_seconds as i64
        {
            continue;
        }
        // The same per-session lock the continuation pass holds: an operator
        // patch or concurrent pass may have flipped the row while we waited,
        // so re-read and re-check the park under the lock.
        let _lock = goal_session_lock(&session_id);
        let _serial = _lock.lock().await;
        let Some(mut goal) = runtime.store().session_goal(&session_id).await? else {
            continue;
        };
        if goal.status != GoalStatus::Paused
            || goal.paused_reason != Some(GoalParkReason::FailureThreshold)
        {
            continue;
        }
        let cleared_failures = goal.consecutive_failures;
        goal.consecutive_failures = 0;
        goal.auto_resume_count += 1;
        goal.updated_at = chrono::Utc::now();
        transition_auto(
            runtime,
            &session_id,
            &mut goal,
            GoalStatus::Active,
            "auto-resume (failure cool-down elapsed on an autonomous session)",
        )
        .await?;
        runtime
            .store()
            .record_goal_event(
                &session_id,
                "auto_resumed",
                serde_json::json!({
                    "cleared_failures": cleared_failures,
                    "auto_resume_count": goal.auto_resume_count,
                    "cooldown_seconds": config.goal.auto_resume_cooldown_seconds,
                }),
            )
            .await?;
        tracing::info!(
            target: "goal.drain",
            session = %session_id,
            auto_resume_count = goal.auto_resume_count,
            "failure-threshold park auto-resumed (autonomous session)"
        );
        // The goal is active again — fire the continuation now, not a tick
        // later (same contract as the operator resume).
        wake();
    }
    Ok(())
}

/// Settle bookkeeping for the session's latest run, then fire the next
/// continuation when every guard holds.
async fn process_goal_session(runtime: &OxAgentRuntime, seeded: &SessionGoal) -> Result<()> {
    let session_id = seeded.session_id.clone();
    let _lock = goal_session_lock(&session_id);
    let _serial = _lock.lock().await;

    // An active run (operator-driven or a previous continuation) parks the
    // loop — the single-active-run guard does the rest.
    if runtime.runs().session_has_active_run(&session_id).await {
        note_pass(
            runtime,
            &session_id,
            Some(seeded),
            "active_run",
            "a run is live on the session",
            Some(GoalBlock::ActiveRun),
        )
        .await;
        return Ok(());
    }
    // Children never self-continue: a swarm/consult child works its parent's
    // wave, a benchmark cell answers the harness, and neither owns a goal.
    if !top_level_goal_session(runtime, &session_id).await {
        note_pass(
            runtime,
            &session_id,
            None,
            "not_top_level",
            "a swarm/consult child or benchmark session never self-continues",
            None,
        )
        .await;
        return Ok(());
    }

    let store = runtime.store();
    let Some(mut goal) = store.session_goal(&session_id).await? else {
        note_pass(
            runtime,
            &session_id,
            None,
            "no_goal_row",
            "no goal row",
            None,
        )
        .await;
        return Ok(());
    };
    if goal.status != GoalStatus::Active {
        note_pass(
            runtime,
            &session_id,
            Some(&goal),
            "not_active",
            &format!(
                "goal is {} (not a continuation candidate)",
                goal.status.as_str()
            ),
            None,
        )
        .await;
        return Ok(());
    }
    let config = runtime.generation().config.clone();
    let latest = store
        .list_agent_runs(&session_id, 1, false)
        .await?
        .into_iter()
        .next();

    // --- Accounting (dedup by watermark; every terminal run counts once) ---
    let mut accounted_run: Option<AgentRunRecord> = None;
    if let Some(run) = &latest {
        if run.status != "running"
            && goal.last_accounted_run_id.as_deref() != Some(run.run_id.as_str())
        {
            account_run(runtime, &session_id, &mut goal, run).await?;
            accounted_run = Some(run.clone());
        }
    }

    // --- End-of-goal: checklist completion when the verifier is off ---
    // With the completion verifier disabled there is no verdict step, so the
    // finished checklist itself completes the goal — the alternative is paid
    // no-op claim continuations spinning into the failure auto-pause (the
    // goal parked at the exact moment its list finished). With the verifier
    // on (the default), the verdict pass below decides: pass completes the
    // goal, a fail keeps iterating with the reason riding the next
    // continuation.
    if let Some(run) = &accounted_run {
        if run.status == "completed"
            && !config.goal.verify_enabled
            && session_checklist_complete(runtime, &session_id).await?
        {
            goal::complete_goal(runtime, &session_id, &mut goal, "goal checklist complete").await?;
        }
    }

    // --- Completion verification (Phase 3 gate) ---
    // Verification is its own watermark, not a rider on the accounting pass:
    // a run that completed but never earned a verdict — the verifier was down,
    // the process died mid-pass — is re-verified on the next pass instead of
    // requiring a fresh paid continuation to buy another attempt (the ten
    // verdict-less runs in the parked-goal investigation). The per-run
    // watermark bounds the retry (a verdict for that run ends it), and the
    // outage counter still auto-pauses a permanently-down verifier.
    // Goal-channel runs only: an operator-driven send is a turn the operator
    // asked for (a commit, a question), not goal work claiming completion —
    // grading it as a verification iteration rejects real work on the
    // operator's own request (grading it treats an operator-requested commit
    // run as "only unrelated work").
    if config.goal.verify_enabled {
        if let Some(run) = latest
            .as_ref()
            .filter(|run| run.status == "completed" && run.channel == goal::GOAL_CHANNEL)
        {
            let already_verified = store
                .goal_verification_for_run(&session_id, &run.run_id)
                .await?
                .is_some();
            if !already_verified {
                if verify_run(runtime, &session_id, &mut goal, run).await? {
                    // The verifier answered — pass or fail, it is alive; the
                    // outage streak is over.
                    if goal.consecutive_verifier_failures != 0 {
                        goal.consecutive_verifier_failures = 0;
                        goal.updated_at = chrono::Utc::now();
                        store.save_session_goal(&goal).await?;
                    }
                } else {
                    // Verifier infrastructure failure: the goal stays active
                    // (fail-closed-for-completion), but the outage is counted
                    // — a hard-down verifier must auto-pause rather than spin
                    // paid no-op continuations on every tick.
                    goal.consecutive_verifier_failures += 1;
                    goal.updated_at = chrono::Utc::now();
                    store.save_session_goal(&goal).await?;
                    let threshold = config.goal.failure_pause_threshold;
                    if threshold > 0 && goal.consecutive_verifier_failures >= threshold as i32 {
                        auto_pause(
                            runtime,
                            &session_id,
                            GoalParkReason::VerifierUnavailable,
                            &format!(
                                "completion verifier unavailable ({} consecutive failures)",
                                goal.consecutive_verifier_failures
                            ),
                        )
                        .await?;
                        return Ok(());
                    }
                }
            }
        }
    }

    // The goal just reached a terminal state inside this pass: leave the
    // completion divider in the transcript (the desktop renders persisted
    // system notes as dividers) and stop — a completed goal is
    // terminal until cleared.
    if goal.status == GoalStatus::Complete {
        goal::append_completion_marker(runtime, &session_id).await;
        return Ok(());
    }
    if goal.status != GoalStatus::Active {
        note_pass(
            runtime,
            &session_id,
            Some(&goal),
            "not_active",
            &format!(
                "goal is {} after the verification pass",
                goal.status.as_str()
            ),
            None,
        )
        .await;
        return Ok(());
    }

    // --- Continuation guards (all must hold) ---
    if !config.goal.continuation_enabled {
        note_pass(
            runtime,
            &session_id,
            Some(&goal),
            "continuation_disabled",
            "[goal] continuation_enabled = false",
            Some(GoalBlock::ContinuationDisabled),
        )
        .await;
        return Ok(());
    }
    if goal.iteration >= goal.iteration_cap(config.goal.max_iterations) {
        // Name the binding cap: the configured default and an operator-granted
        // ceiling have different "what works now" answers (raise the config /
        // resume to grant another window).
        let cap = goal.iteration_cap(config.goal.max_iterations);
        let source = if goal.iteration_ceiling.is_some() {
            "operator-granted ceiling"
        } else {
            "[goal] max_iterations"
        };
        auto_pause(
            runtime,
            &session_id,
            GoalParkReason::IterationCap,
            &format!("reached the continuation cap ({cap} iterations, {source})"),
        )
        .await?;
        return Ok(());
    }
    if config.goal.failure_pause_threshold > 0
        && goal.consecutive_failures >= config.goal.failure_pause_threshold as i32
    {
        auto_pause(
            runtime,
            &session_id,
            GoalParkReason::FailureThreshold,
            &format!(
                "{} consecutive failed or no-progress runs",
                goal.consecutive_failures
            ),
        )
        .await?;
        return Ok(());
    }
    if config.goal.reject_pause_threshold > 0
        && goal.consecutive_verdict_rejects >= config.goal.reject_pause_threshold as i32
    {
        auto_pause(
            runtime,
            &session_id,
            GoalParkReason::RejectStreak,
            &format!(
                "{} consecutive verifier rejects",
                goal.consecutive_verdict_rejects
            ),
        )
        .await?;
        return Ok(());
    }
    // The soft park for unbounded window cycling (F10): an unbudgeted,
    // unceilinged goal whose windows keep ending at max_iterations burns a
    // full window's tokens every cycle while every window "succeeds". Park
    // with the visible reason — Resume grants a new window, exactly like a
    // spent iteration cap. Zero disables (the operator chose no guard).
    if config.goal.window_cycle_park_threshold > 0
        && goal.consecutive_window_cycles >= config.goal.window_cycle_park_threshold as i32
    {
        auto_pause(
            runtime,
            &session_id,
            GoalParkReason::WindowCycling,
            &format!(
                "{} consecutive max_iterations windows without a completion — resume to grant a new window",
                goal.consecutive_window_cycles
            ),
        )
        .await?;
        return Ok(());
    }
    if goal.budget_exhausted() {
        // Accounting already flipped the status; this is a stale-row belt.
        note_pass(
            runtime,
            &session_id,
            Some(&goal),
            "budget",
            "the token budget is spent",
            Some(GoalBlock::Budget),
        )
        .await;
        return Ok(());
    }
    if has_pending_operator_input(runtime, &session_id).await {
        // Operator words outrank the loop — queued inbox items (steers,
        // followups) are the next turn, not a continuation.
        note_pass(
            runtime,
            &session_id,
            Some(&goal),
            "pending_operator_input",
            "queued operator input is the next turn",
            Some(GoalBlock::PendingOperatorInput),
        )
        .await;
        return Ok(());
    }
    // The latest run must be terminal (or absent — a freshly set goal fires
    // its first iteration with no run at all).
    if latest.as_ref().is_some_and(|run| run.status == "running") {
        note_pass(
            runtime,
            &session_id,
            Some(&goal),
            "latest_run_running",
            "the latest run is still live",
            None,
        )
        .await;
        return Ok(());
    }

    // The EMFILE load-shedding rule: an fd-starved process must not take on
    // a fresh continuation (a model call plus its tool children) — pressure
    // compounds exactly this way until the accept loop
    // wedges. The block is transient: when descriptors free up, the next
    // tick proceeds without operator action.
    if fd_pressure_blocks_continuation() {
        note_pass(
            runtime,
            &session_id,
            Some(&goal),
            "fd_pressure",
            "the process is file-descriptor starved",
            Some(GoalBlock::FdPressure),
        )
        .await;
        return Ok(());
    }

    // Failed-run backoff: after a failed continuation, space the next
    // attempt instead of re-dialing on every 3s tick. A provider mid-failure
    // (an empty-response streak, a 5xx burst) answers re-dials with more
    // failures, each burning its retry budget and latency — the
    // drain can fire within seconds of a 17-minute llm_error run and fail
    // again. The window is exponential in the failure streak (which
    // accounting keeps fresh) and self-clears: once it passes, the next tick
    // proceeds; the failure auto-pause above remains the harder stop.
    if let Some(run) = latest.as_ref().filter(|run| run.finished_at.is_some()) {
        if matches!(run.status.as_str(), "failed" | "llm_error" | "tool_error") {
            let finished = run.finished_at.expect("filtered to Some above");
            let wait = continuation_backoff(goal.consecutive_failures);
            let elapsed = chrono::Utc::now() - finished;
            if elapsed < wait {
                note_pass(
                    runtime,
                    &session_id,
                    Some(&goal),
                    "continuation_backoff",
                    &format!(
                        "the last run failed {}s ago; waiting out the {}s backoff before the next attempt",
                        elapsed.num_seconds(),
                        wait.num_seconds(),
                    ),
                    Some(GoalBlock::Backoff),
                )
                .await;
                return Ok(());
            }
        }
    }

    // A pass that fires is not blocked: forget the last emitted guard so the
    // next blockage is a change again and re-announces itself.
    emitted_blocks()
        .lock()
        .expect("goal block registry should not be poisoned")
        .remove(&session_id);
    fire_continuation(runtime, session_id, &mut goal).await
}

/// The fd-pressure circuit breaker for continuations: reads the process's
/// descriptor usage and reports whether it is at or past the starvation
/// fraction (`shared::fd::FD_STARVED_USAGE`). `None` (unsupported platform)
/// never blocks.
fn fd_pressure_blocks_continuation() -> bool {
    shared::fd::fd_pressure()
        .map(|pressure| {
            let starved = shared::fd::is_fd_starved(&pressure);
            if starved {
                tracing::warn!(
                    target: "goal.drain",
                    open = pressure.open,
                    soft = pressure.soft,
                    "file descriptors starved — goal continuations shed until pressure drops"
                );
            }
            starved
        })
        .unwrap_or(false)
}

/// Backoff base for the wait after a failed continuation.
const CONTINUATION_BACKOFF_BASE_SECONDS: i64 = 30;
/// Backoff ceiling: a provider outage longer than this is the failure
/// auto-pause's territory, not the backoff's — the streak trips
/// `[goal] failure_pause_threshold` long before the cap binds.
const CONTINUATION_BACKOFF_CAP_SECONDS: i64 = 600;

/// The wait before the next continuation after a failed run, exponential in
/// the goal's consecutive-failure streak (which accounting keeps fresh):
/// 30s, 60s, 120s … capped at 10 minutes. Pure so the window is
/// unit-testable without a drain pass.
fn continuation_backoff(consecutive_failures: i32) -> chrono::Duration {
    let exponent = consecutive_failures.max(1).saturating_sub(1).min(8) as u32;
    let seconds = CONTINUATION_BACKOFF_BASE_SECONDS
        .saturating_mul(1_i64 << exponent)
        .min(CONTINUATION_BACKOFF_CAP_SECONDS);
    chrono::Duration::seconds(seconds)
}

// ---------------------------------------------------------------------------
// Guards
// ---------------------------------------------------------------------------

/// Whether this session may drive its own goal loop: not a swarm/consult
/// child, not a benchmark bookkeeping session.
async fn top_level_goal_session(runtime: &OxAgentRuntime, session_id: &str) -> bool {
    if session_id.starts_with("benchmark:") || session_id.starts_with("benchmark-task:") {
        return false;
    }
    let Some(meta) = runtime.sessions().metadata(&session_id.to_string()).await else {
        return false;
    };
    if meta.parent_session_id.is_some() {
        return false;
    }
    if meta.channel.as_deref() == Some("consult") {
        return false;
    }
    true
}

/// Queued operator input (steered/followup inbox items) always preempts the
/// loop.
async fn has_pending_operator_input(runtime: &OxAgentRuntime, session_id: &str) -> bool {
    runtime
        .sessions()
        .work_state(&session_id.to_string())
        .await
        .map(|work| shared::session_work::pending_queued_input(&work.inbox))
        .unwrap_or(false)
}

/// Whether the session's todo checklist is non-empty and entirely done — the
/// completion evidence the checklist path honors when the verifier is off.
/// An empty (never planned) list is not completion.
async fn session_checklist_complete(runtime: &OxAgentRuntime, session_id: &str) -> Result<bool> {
    let todos = runtime
        .sessions()
        .metadata(&session_id.to_string())
        .await
        .map(|meta| shared::types::session_todos(&meta))
        .unwrap_or_default();
    Ok(!todos.is_empty() && todos.iter().all(|t| t.status == "done"))
}

// ---------------------------------------------------------------------------
// Accounting
// ---------------------------------------------------------------------------

/// Fold one terminal run into the goal row: usage counters, the run
/// watermarks, the failure counter, the operator-stop pause, and the budget
/// flip. Numbers come from the same `agent_runs` totals `session_stats`
/// reads — no new accounting path.
async fn account_run(
    runtime: &OxAgentRuntime,
    session_id: &str,
    goal: &mut SessionGoal,
    run: &AgentRunRecord,
) -> Result<()> {
    let session = session_id.to_string();
    // Read before this pass's writes: the run the goal last observed. A
    // cancellation of *that* run has already been honored (the cancel route
    // parks and stamps it), so replaying it here must not re-park a goal the
    // operator has since resumed.
    let observed_last_run = goal.last_run_id.clone();
    let tokens = run.total_tokens as i64;
    let seconds = run
        .finished_at
        .map(|finished| (finished - run.started_at).num_seconds().max(0))
        .unwrap_or(0);
    goal.tokens_used += tokens;
    goal.time_used_seconds += seconds;
    goal.last_run_id = Some(run.run_id.clone());
    goal.last_run_status = Some(run.status.clone());
    goal.last_accounted_run_id = Some(run.run_id.clone());
    goal.updated_at = chrono::Utc::now();

    // The window-cycle streak (F10): each `max_iterations` terminal burned a
    // full continuation window without finishing — windows land work, so the
    // failure streak resets and cannot see the cycling. A completed window
    // resets; a failed window leaves the streak (its own guard acts).
    if run.status == "max_iterations" {
        goal.consecutive_window_cycles += 1;
    } else if run.status == "completed" {
        goal.consecutive_window_cycles = 0;
    }
    let failed = matches!(run.status.as_str(), "failed" | "llm_error" | "tool_error");
    if failed {
        goal.consecutive_failures += 1;
    } else if run.status == "completed" {
        // A goal-channel continuation that completed without a single tool
        // call made no progress — it is a completion *claim*, which only a
        // verifier verdict may honor. It must not reset the failure streak,
        // or a claim-spin (verifier down, model re-asserting "already done")
        // never trips the failure auto-pause. Operator-driven turns and any
        // run that actually worked still reset it.
        let noop_claim = run.channel == crate::goal::GOAL_CHANNEL && run.total_tool_calls == 0;
        if noop_claim {
            goal.consecutive_failures += 1;
        } else {
            goal.consecutive_failures = 0;
            // A productive continuation is the storm-survival proof: the
            // auto-resume budget refills, so the next outage gets a fresh
            // set of rides instead of staying capped by an old one.
            goal.auto_resume_count = 0;
        }
    }
    runtime.store().save_session_goal(goal).await?;
    runtime
        .store()
        .record_goal_event(
            &session,
            "usage_accounted",
            serde_json::json!({
                "run_id": run.run_id,
                "status": run.status,
                "tokens": tokens,
                "seconds": seconds,
            }),
        )
        .await?;
    goal::emit_goal_event(runtime, session_id, goal, "progress", None, None);

    // Operator stop: a cancelled run means "stop working on it" — the goal
    // pauses with the run. The
    // local copy is mutated too, so the caller's stale-status guard sees the
    // pause and never fires a continuation over it. The cancel route already
    // parks the goal; `park_goal` is idempotent, so the same stop never lands
    // twice.
    if matches!(run.status.as_str(), "cancelled" | "canceled")
        && observed_last_run.as_deref() != Some(run.run_id.as_str())
    {
        goal::park_goal(
            runtime,
            session_id,
            GoalParkReason::OperatorStop,
            "operator stopped the run",
            Some(&run.run_id),
        )
        .await?;
        if let Some(row) = runtime.store().session_goal(&session).await? {
            *goal = row;
        }
        return Ok(());
    }

    if goal.status == GoalStatus::Active && goal.budget_exhausted() {
        transition_auto(
            runtime,
            session_id,
            goal,
            GoalStatus::BudgetLimited,
            "token budget exhausted",
        )
        .await?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Verification
// ---------------------------------------------------------------------------

/// The verifier pass for a completed goal-driven run. Returns `true` when a
/// verdict was recorded — the verifier is alive, pass or fail — and `false`
/// on infrastructure failure: fail-*closed*-for-completion (log
/// `goal.verification.failed_open`, record no verdict, the goal never
/// silently completes because the verifier was down), with the caller
/// counting consecutive outages toward the auto-pause.
async fn verify_run(
    runtime: &OxAgentRuntime,
    session_id: &str,
    goal: &mut SessionGoal,
    run: &AgentRunRecord,
) -> Result<bool> {
    let candidates = verifier_candidates(runtime).await;
    if candidates.is_empty() {
        tracing::warn!(
            target: "goal.verification.failed_open",
            session = %session_id,
            "no verifier provider resolved (configure a small-brain profile or goal.verify_profile); goal stays active"
        );
        runtime
            .store()
            .record_goal_event(
                &session_id.to_string(),
                "verification",
                serde_json::json!({"infra_error": "no verifier provider", "run_id": run.run_id}),
            )
            .await?;
        return Ok(false);
    };
    let digest = run_digest(runtime, session_id, run).await;
    let metadata = runtime.sessions().metadata(&session_id.to_string()).await;
    let origin_context = metadata
        .as_ref()
        .and_then(shared::types::session_goal_context);
    let todos = metadata
        .map(|meta| shared::types::session_todos(&meta))
        .unwrap_or_default();
    // The whipsaw guard compares this verdict's rationale against the one
    // before it, so it must read the row BEFORE the new verdict is recorded.
    let prior_reject = runtime
        .store()
        .latest_goal_verification(&session_id.to_string())
        .await
        .ok()
        .flatten()
        .filter(|prior| {
            !prior.passed
                && prior.source == shared::goal::GoalVerificationSource::Verifier
                && prior.run_id.as_deref() != Some(run.run_id.as_str())
        });

    let messages = vec![
        llm_providers::ChatMessage::text("system", verifier_system_prompt()),
        llm_providers::ChatMessage::text(
            "user",
            verifier_user_prompt(&goal.objective, &digest, &todos, origin_context.as_deref()),
        ),
    ];
    // Walk the candidates best-first; a provider-level failure (dead model
    // slug, auth, timeout) falls through to the next instead of failing
    // verification outright.
    let mut last_error: Option<String> = None;
    for (provider, name) in &candidates {
        let call = tokio::time::timeout(VERIFY_TIMEOUT, provider.chat(&messages, &[])).await;
        match call {
            Ok(Ok(response)) => {
                return match goal::parse_verdict(&response.content) {
                    Some(verdict) => {
                        goal::record_verification(
                            runtime,
                            session_id,
                            goal,
                            Some(run.run_id.clone()),
                            GoalVerificationSource::Verifier,
                            &verdict,
                        )
                        .await?;
                        // The verdict-reject streak: a recorded rejection is
                        // a judgement the work is not done, and a productive
                        // run resets the failure streak — so without this
                        // counter a reject → relaunch → reject loop on a
                        // goal the environment cannot satisfy burns tokens
                        // without bound (live: 3 rejects, 14.9M tokens,
                        // both budgets NULL). A pass clears it.
                        //
                        // It counts **stalled** cycles, never requirements:
                        // a goal with many must-haves is rejected once per
                        // must-have as each one lands, and counting those as
                        // a stall parked goals that were progressing (live:
                        // three rejects, every one of them after an edit
                        // landed). A cycle that changed files restarts the
                        // streak at 1 instead of extending it.
                        let landed = run_landed_work(runtime, run).await;
                        let rejects = if verdict.passed {
                            0
                        } else if landed {
                            1
                        } else {
                            goal.consecutive_verdict_rejects + 1
                        };
                        if rejects != goal.consecutive_verdict_rejects {
                            goal.consecutive_verdict_rejects = rejects;
                            goal.updated_at = chrono::Utc::now();
                            runtime.store().save_session_goal(goal).await?;
                        }
                        if !verdict.passed {
                            // The whipsaw guard: two consecutive verifier
                            // rejects whose rationales share NO substantive
                            // content mean the verifier cannot grade this
                            // objective stably — each pass invents a fresh
                            // complaint over the same artifacts. Park now,
                            // before the streak burns full-context reruns on
                            // evidence-chasing (three unrelated rejects can burn
                            // ~3.9M prompt tokens of
                            // evidence reruns before a silent pause anyway).
                            //
                            // Only a cycle that landed no work qualifies: a
                            // reject naming the next unmet requirement after
                            // an edit is disjoint from the one before it by
                            // construction, so judging the rationales alone
                            // parks ordinary progress.
                            if let Some(prior) = prior_reject.as_ref().filter(|_| !landed) {
                                if reject_reasons_are_disjoint(&prior.reason, &verdict.reason) {
                                    auto_pause(
                                        runtime,
                                        session_id,
                                        GoalParkReason::RejectStreak,
                                        "verifier rationale whipsaw — consecutive rejects cite \
                                         unrelated requirements; the goal needs an operator read",
                                    )
                                    .await?;
                                }
                            }
                            goal::emit_goal_event(
                                runtime,
                                session_id,
                                goal,
                                "progress",
                                Some(&verdict.reason),
                                verdict.next_action.as_deref(),
                            );
                        }
                        Ok(true)
                    }
                    None => {
                        tracing::warn!(
                            target: "goal.verification.failed_open",
                            session = %session_id,
                            "verifier returned unparsable output; goal stays active"
                        );
                        record_verification_infra_error(
                            runtime,
                            session_id,
                            &run.run_id,
                            "unparsable verdict",
                        )
                        .await?;
                        Ok(false)
                    }
                };
            }
            Ok(Err(error)) => {
                tracing::warn!(
                    target: "goal.verification.candidate_failed",
                    session = %session_id,
                    verifier = %name,
                    error = %error,
                    "verifier candidate failed; falling through to the next"
                );
                last_error = Some(error.to_string());
            }
            Err(_) => {
                tracing::warn!(
                    target: "goal.verification.candidate_failed",
                    session = %session_id,
                    verifier = %name,
                    "verifier candidate timed out; falling through to the next"
                );
                last_error = Some("verifier timed out".to_string());
            }
        }
    }
    let detail = last_error.unwrap_or_else(|| "no verifier candidate answered".to_string());
    record_verification_infra_error(runtime, session_id, &run.run_id, &detail).await?;
    Ok(false)
}

/// The verifier's contract. The blocker clause is the transcript-awareness
/// fix (harness review item 4): the reviewed verifier demanded build/launch
/// evidence the sandbox forbade and ignored the agent's own documented
/// blocker, so a correctly-working goal burned a reject cycle it could
/// never satisfy.
fn verifier_system_prompt() -> &'static str {
    "You are a completion verifier for a coding-agent session goal. Decide whether \
     the run's work satisfies EVERY requirement of the objective — not most of it, \
     not an in-progress version of it. Reply with ONLY a JSON object, no prose, no \
     code fence: {\"passed\": bool, \"reason\": string, \"next_action\": string}. \
     `passed` is true only when every requirement is complete and verified; \
     `reason` justifies the verdict in one sentence; `next_action` (set when not \
     passed) names the single most important thing to do next. \
     Grade STRUCTURED ARTIFACTS FIRST — the session checklist, the changed-files \
     list, executed-command evidence — and the run digest's narrative second: a \
     requirement the artifacts show satisfied is satisfied even if the prose never \
     narrates it. Grade only against the objective and, when provided, its \
     originating context — a reject must name which requirement OF THE OBJECTIVE \
     is unsatisfied; a rationale citing a requirement the objective never stated \
     is invalid, and if no objective requirement is unsatisfied you must pass. \
     The run may have documented an environment blocker — a missing tool, a denied \
     network path, a sandbox restriction — that makes specific evidence physically \
     impossible. Work demonstrated by other means plus a precisely documented blocker \
     counts as satisfying the requirement that blocker made undemonstrable: do not \
     reject solely for evidence the environment forbids. When you do reject, \
     `next_action` must demand evidence this environment can produce — never a \
     repetition of what the digest shows was already refused, and never a full \
     re-do of finished work: name the narrow missing piece only."
}

/// The verifier's user prompt: objective (with originating context when the
/// objective is deictic — "this plan" — and the referent was pinned at set
/// time), the FULL session checklist as structured evidence FIRST, then the
/// run digest narrative, then declared blockers.
fn verifier_user_prompt(
    objective: &str,
    digest: &str,
    todos: &[shared::types::TodoItem],
    origin_context: Option<&str>,
) -> String {
    let mut user = format!("Objective:\n{objective}\n");
    if let Some(context) = origin_context
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        user.push_str(&format!(
            "\nOriginating context (the transcript slice this objective's \
             \"this/that\" references point at — grade deictic requirements \
             against it):\n{context}\n"
        ));
    }
    if !todos.is_empty() {
        let checklist = todos
            .iter()
            .map(|t| {
                format!(
                    "- [{}] {}{}",
                    t.status,
                    t.title,
                    t.note
                        .as_deref()
                        .map(|n| format!(" — {n}"))
                        .unwrap_or_default()
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let done = todos.iter().filter(|t| t.status == "done").count();
        user.push_str(&format!(
            "\nSession checklist (STRUCTURED EVIDENCE — {done}/{} done; grade \
             against this before the narrative digest):\n{checklist}\n",
            todos.len()
        ));
    }
    user.push_str(&format!(
        "\nRun digest (final answer, tool timeline, changed files when known):\n{digest}\n"
    ));
    let blockers: Vec<String> = todos
        .iter()
        .filter(|t| {
            let title = t.title.to_ascii_lowercase();
            let note = t.note.as_deref().unwrap_or_default().to_ascii_lowercase();
            title.contains("blocker") || title.contains("blocked") || note.contains("blocker")
        })
        .map(|t| format!("- [{}] {}", t.status, t.title))
        .collect();
    if !blockers.is_empty() {
        user.push_str(&format!(
            "\nDeclared blockers (from the session checklist — treat as ground truth about what this environment forbids):\n{}\n",
            blockers.join("\n")
        ));
    }
    user
}

/// Tool names that change the workspace. The reject streak and the whipsaw
/// guard both ask "did this cycle land work?", and a run record carries tool
/// names rather than a diff, so this is the widest signal the drain can read
/// without shelling out to git. Shell commands are deliberately absent — a
/// `git status` and a `sed -i` share one name, and evidence-gathering turns
/// are the exact stall these guards exist to notice.
const LANDING_TOOLS: [&str; 4] = ["write", "edit", "apply_patch", "workspace_patch"];

/// Whether the run changed anything on disk — the "this cycle was not a
/// stall" test the reject accounting and the whipsaw guard share.
///
/// Steps ride a separate read: the drain's per-tick scan lists runs without
/// detail, so the run being verified is re-read once it has tool calls to
/// inspect. A run that called nothing at all is a completion claim, never
/// work.
async fn run_landed_work(runtime: &OxAgentRuntime, run: &AgentRunRecord) -> bool {
    if landed_work_in(&run.steps) {
        return true;
    }
    if run.total_tool_calls == 0 {
        return false;
    }
    match runtime.store().get_agent_run(&run.run_id).await {
        Ok(Some(detail)) => landed_work_in(&detail.steps),
        Ok(None) => false,
        Err(error) => {
            tracing::warn!(
                target: "goal.verification.landed",
                run = %run.run_id,
                "could not read the run's steps; treating the cycle as a stall: {error}"
            );
            false
        }
    }
}

fn landed_work_in(steps: &[memory::AgentRunStepRecord]) -> bool {
    steps.iter().any(|step| {
        step.tool_calls
            .iter()
            .any(|call| LANDING_TOOLS.contains(&call.name.as_str()))
    })
}

/// Whether two consecutive reject rationales share no substantive content —
/// the whipsaw signature. Each reject invents a fresh complaint while the
/// artifacts show the same work: "the digest never identifies a missing
/// todo", then "the plan omits BUILD_NOTES.md", then "only unrelated work"
/// are three unrelated readings of one objective, and the churn itself is
/// the signal that the verifier cannot grade this goal stably. Content words
/// ≥ 5 chars, lowercased — short tokens ("todo", "plan", "work") ride every
/// goal conversation and carry no subject; any shared long word means the
/// rationales agree on a subject and are not a whipsaw.
fn reject_reasons_are_disjoint(a: &str, b: &str) -> bool {
    fn content_words(text: &str) -> std::collections::HashSet<String> {
        text.to_ascii_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|word| word.chars().count() >= 5)
            .map(ToString::to_string)
            .collect()
    }
    let a_words = content_words(a);
    let b_words = content_words(b);
    a_words.is_disjoint(&b_words)
}

async fn record_verification_infra_error(
    runtime: &OxAgentRuntime,
    session_id: &str,
    run_id: &str,
    detail: &str,
) -> Result<()> {
    runtime
        .store()
        .record_goal_event(
            &session_id.to_string(),
            "verification",
            serde_json::json!({"infra_error": detail, "run_id": run_id}),
        )
        .await
}

/// The bounded trajectory digest: final answer, tool timeline from the run's
/// steps, changed files from the latest receipt diff when one was captured.
async fn run_digest(runtime: &OxAgentRuntime, session_id: &str, run: &AgentRunRecord) -> String {
    let mut lines = Vec::new();
    lines.push(format!(
        "Run {} (model {}, status {})",
        run.run_id, run.model, run.status
    ));
    if let Some(answer) = run
        .final_response
        .as_deref()
        .filter(|a| !a.trim().is_empty())
    {
        lines.push(format!(
            "Final answer: {}",
            shared::text::ellipsize(answer.trim(), DIGEST_RESPONSE_CHARS)
        ));
    } else {
        lines.push(format!("No final answer (run {})", run.status));
    }
    let mut tool_lines = Vec::new();
    for step in run.steps.iter().rev() {
        for call in &step.tool_calls {
            tool_lines.push(call.name.clone());
        }
        if tool_lines.len() >= DIGEST_TOOL_LINES {
            break;
        }
    }
    if !tool_lines.is_empty() {
        tool_lines.reverse();
        lines.push(format!(
            "Tools called ({}): {}",
            run.total_tool_calls,
            tool_lines.join(", ")
        ));
    } else if run.total_tool_calls > 0 {
        lines.push(format!("Tools called: {}", run.total_tool_calls));
    }
    let receipts = runtime
        .store()
        .list_flight_receipts(memory::FlightReceiptQuery {
            session_id: Some(session_id.to_string()),
            limit: 1,
            ..Default::default()
        })
        .await
        .unwrap_or_default();
    if let Some(diff) = receipts
        .first()
        .and_then(|receipt| receipt.changes_diff.as_deref())
    {
        if !diff.trim().is_empty() {
            lines.push(format!(
                "Changed files (git diff stat):\n{}",
                shared::text::ellipsize(diff, 1_500)
            ));
        }
    }
    lines.join("\n\n")
}

/// Verifier candidates, best-first: `[goal] verify_profile` → small-brain
/// profiles (sorted, deduped) → the default agent profile. `verify_run`
/// walks the list on provider-level failures, so one dead model slug
/// degrades verification to the next candidate instead of failing it
/// Outright (a 404ing small-brain slug while the default agent was
/// healthy left every verification an infra failure).
async fn verifier_candidates(
    runtime: &OxAgentRuntime,
) -> Vec<(Arc<dyn llm_providers::LLMProvider>, String)> {
    let config = runtime.generation().config.clone();
    let pool = runtime.generation().agents.clone();
    let mut wanted: Vec<String> = Vec::new();
    if let Some(name) = config.goal.verify_profile.as_deref() {
        wanted.push(name.to_string());
    }
    let mut smalls: Vec<&String> = config
        .multi_agent
        .agents
        .iter()
        .filter(|(_, profile)| {
            // The verifier default walks small brains in name order; a retired
            // model is skipped so verification lands on something that still
            // answers.
            !profile.archived && profile.role == llm_providers::AgentRole::Small
        })
        .map(|(name, _)| name)
        .collect();
    smalls.sort();
    wanted.extend(smalls.into_iter().cloned());
    if let Some(default) = config.multi_agent.default_agent.as_deref() {
        wanted.push(default.to_string());
    }
    let mut candidates: Vec<(Arc<dyn llm_providers::LLMProvider>, String)> = Vec::new();
    for name in wanted {
        if candidates.iter().any(|(_, existing)| *existing == name) {
            continue;
        }
        if let Ok(provider) = pool.provider_for(&name) {
            candidates.push((provider, name));
        }
    }
    candidates
}

// ---------------------------------------------------------------------------
// Continuation
// ---------------------------------------------------------------------------

/// The boundary-compaction trigger: estimated prompt pressure at or past the
/// amber line (80%) — the same line the in-run meter warns at. `None`
/// context agent resolution inside `inspect_context` is the drain's default.
async fn boundary_pressure_reached(agents: &agent::AgentPool, session_id: &str) -> bool {
    let reached = agents
        .inspect_context(session_id, "", None)
        .await
        .map(|(_, before)| pressure_at_amber(before.total_estimated_tokens, before.budget_tokens))
        .unwrap_or(false);
    if reached {
        tracing::info!(
            target: "goal.drain",
            session = %session_id,
            "context pressure at the amber line - compacting at the goal boundary"
        );
    }
    reached
}

/// Estimated-prompt pressure at or past the amber line (80%) — the same line
/// the in-run meter warns at.
const GOAL_BOUNDARY_COMPACT_PRESSURE: f32 = 0.80;

/// Whether `estimated` sits at or past the amber fraction of `budget`. A zero
/// budget reads as safe — there is nothing to overflow.
fn pressure_at_amber(estimated: usize, budget: usize) -> bool {
    budget > 0 && estimated as f32 / budget as f32 >= GOAL_BOUNDARY_COMPACT_PRESSURE
}

/// Fire the next goal-driven run: bump the iteration, register the
/// supervised run, and execute an ordinary OxLoop turn on the `goal` channel.
async fn fire_continuation(
    runtime: &OxAgentRuntime,
    session_id: String,
    goal: &mut SessionGoal,
) -> Result<()> {
    // The stale-todos fix (harness review item 5): after a verifier reject
    // the previous run's checklist is frozen at its end-of-run state — often
    // a green all-done list — while the loop re-attacks the goal. Re-plan
    // the surface instead: the verdict's `next_action` seeds a fresh
    // in-progress item (cleared when there is none), so the Progress badge
    // shows the work that is actually left and the completion gate's
    // open-todos nudge points at the rejection, not at finished work.
    let verification = runtime
        .store()
        .latest_goal_verification(&session_id)
        .await
        .ok()
        .flatten();
    if let Some(verification) = verification.filter(|verdict| !verdict.passed) {
        let todos = verification
            .next_action
            .as_deref()
            .map(str::trim)
            .filter(|action| !action.is_empty())
            .map(|action| {
                vec![shared::types::TodoItem {
                    title: action.to_string(),
                    status: "in_progress".to_string(),
                    note: None,
                }]
            })
            .unwrap_or_default();
        if let Err(error) = runtime
            .sessions()
            .update_metadata(&session_id, |meta| shared::types::apply_todos(meta, &todos))
            .await
        {
            tracing::warn!(target: "goal.drain", session = %session_id, error = %error, "could not seed the rejected iteration's todos");
        }
    }
    // Harness review item 8: compaction belongs at the iteration boundary.
    // The transcript inherits across goal iterations, so the in-run pressure
    // machinery would otherwise compact mid-verification; here the run has
    // not started, and the next continuation inherits a compacted (cheap)
    // prefix instead. Best-effort: a failed compaction logs and the
    // continuation fires anyway (the in-run machinery remains the backstop).
    if runtime.generation().config.goal.compact_at_boundaries
        && boundary_pressure_reached(&runtime.generation().agents, &session_id).await
    {
        match crate::slash::compact_session(runtime, &session_id).await {
            Ok(outcome) => {
                tracing::info!(
                    target: "goal.drain",
                    session = %session_id,
                    before = outcome.before_tokens,
                    after = outcome.after_tokens,
                    summarizer = ?outcome.agent,
                    "goal boundary compaction completed"
                );
            }
            Err(error) => {
                tracing::warn!(
                    target: "goal.drain",
                    session = %session_id,
                    error = %error,
                    "goal boundary compaction failed; continuing without it"
                );
            }
        }
    }
    goal.iteration += 1;
    goal.updated_at = chrono::Utc::now();
    runtime.store().save_session_goal(goal).await?;
    runtime
        .store()
        .record_goal_event(
            &session_id,
            "run_started",
            serde_json::json!({"iteration": goal.iteration}),
        )
        .await?;
    goal::emit_goal_event(runtime, &session_id, goal, "progress", None, None);

    let message = continuation_message(runtime, &session_id, goal.iteration).await;
    let runtime = runtime.clone();
    // The launch is detached: a slow run must never block the drain loop
    // (the per-session lock is released when this function returns).
    tokio::spawn(async move {
        if let Err(error) = run_supervised_goal_turn(runtime, session_id, message).await {
            tracing::warn!(target: "goal.drain", error = %error, "goal continuation run failed");
        }
    });
    Ok(())
}

/// The continuation send. The FIRST line is the iteration divider the
/// transcript keeps (the send persists as a system note — never a chat from
/// the user); the rest is the standing directive plus, when the previous
/// verification failed, the profile-rendered nudge (recovery route for
/// `goal_verification` — the same prompt asset the runner would inject,
/// rendered here because verification happens between runs).
async fn continuation_message(
    runtime: &OxAgentRuntime,
    session_id: &str,
    iteration: i64,
) -> String {
    let mut marker = format!("Iteration {iteration} · working toward the goal");
    let mut message = goal::GOAL_CONTINUATION_MESSAGE.to_string();
    let store = runtime.store();
    let verification = store
        .latest_goal_verification(&session_id.to_string())
        .await
        .ok()
        .flatten();
    let goal_row = store
        .session_goal(&session_id.to_string())
        .await
        .ok()
        .flatten();
    let mut evidence_scope = false;
    if let (Some(verification), Some(goal_row)) = (verification, goal_row) {
        if !verification.passed && goal_row.status == GoalStatus::Active {
            evidence_scope = true;
            marker = format!(
                "Iteration {iteration} · verification failed — {}",
                verification.reason
            );
            let nudge = rendered_verification_nudge(
                runtime,
                &verification.reason,
                &verification.next_action,
            )
            .await;
            message.push_str("\n\n");
            message.push_str(&nudge);
            // The evidence-scoped continuation: a reject names a narrow
            // missing piece, so the next turn produces exactly that — not a
            // full re-do of finished work (reruns otherwise
            // re-bill the whole context to produce proof of things the
            // checklist and diff already persisted).
            message.push_str(
                "\n\nScope: this turn is evidence-only. Produce exactly what the \
                 verdict names as missing — do not redo work the checklist and diff \
                 show finished. Present the evidence, then stop.",
            );
        }
    }
    // The checklist re-baseline: a window-exhausted iteration ends mid-work —
    // the completion gate's open-todos hold only fires at a final answer, so
    // the next continuation inherits whatever stale list the last run left
    // (two real runs held "2 of 7 done" across 17+ fresh iterations while
    // the transcript showed much further-along work). A non-empty persisted
    // list makes the continuation's first action one `todo` call. Stood down
    // on evidence-scope turns: the boundary path just re-seeded the list from
    // the verdict, so there is nothing stale to re-baseline.
    if !evidence_scope {
        if let Some(rebaseline) = todo_rebaseline_directive(runtime, session_id).await {
            message.push_str("\n\n");
            message.push_str(&rebaseline);
        }
    }
    format!("{marker}\n\n{message}")
}

/// The re-baseline directive appended to a continuation when the session
/// carries a persisted todo list: one `todo` call before new work — mark what
/// the transcript shows finished, restate the single in-flight item.
async fn todo_rebaseline_directive(runtime: &OxAgentRuntime, session_id: &str) -> Option<String> {
    let todos = runtime
        .sessions()
        .metadata(&session_id.to_string())
        .await
        .map(|meta| shared::types::session_todos(&meta))
        .unwrap_or_default();
    if todos.is_empty() {
        return None;
    }
    let total = todos.len();
    let done = todos.iter().filter(|item| item.status == "done").count();
    let live = todos
        .iter()
        .find(|item| item.status == "in_progress")
        .or_else(|| todos.iter().find(|item| item.status == "pending"));
    let live_line = live
        .map(|item| format!(" The item in flight is: \"{}\".", item.title))
        .unwrap_or_default();
    Some(format!(
        "Checklist re-baseline: {done}/{total} checklist items are marked done, but the list may \
         lag the transcript — the previous iteration could end mid-work without bookkeeping. \
         Before new work, make ONE `todo` call: mark the items the transcript shows finished, \
         and set exactly one item to in_progress (the one you will actually work next).{live_line}"
    ))
}

/// Render the `goal_verification` recovery route's prompt asset (nudge mode)
/// with the verdict's reason + next action; consult-mode routes fall back to
/// the plain note — a between-runs render has no consult turn to spend.
async fn rendered_verification_nudge(
    runtime: &OxAgentRuntime,
    reason: &str,
    next_action: &Option<String>,
) -> String {
    let fallback = format!(
        "[goal verification] The last completion claim was rejected: {reason}. Next: {}",
        next_action
            .clone()
            .unwrap_or_else(|| "finish the remaining work".to_string())
    );
    let Ok(profile_id) = runtime.store().active_recovery_profile_id().await else {
        return fallback;
    };
    let Some(profile_id) = profile_id else {
        return fallback;
    };
    let Ok(Some(row)) = runtime.store().get_recovery_profile(&profile_id).await else {
        return fallback;
    };
    let Ok(routes) = serde_json::from_str::<
        std::collections::BTreeMap<
            shared::recovery::RecoveryEvent,
            shared::recovery::RecoveryRoute,
        >,
    >(&row.routes_json) else {
        return fallback;
    };
    let Some(route) = routes.get(&shared::recovery::RecoveryEvent::GoalVerification) else {
        return fallback;
    };
    if route.mode != shared::recovery::RecoveryMode::Nudge {
        return fallback;
    }
    let Ok(Some(asset)) = runtime
        .store()
        .get_prompt_asset(&route.prompt_asset_id)
        .await
    else {
        return fallback;
    };
    asset.body.replace("{reason}", reason).replace(
        "{next_action}",
        next_action
            .as_deref()
            .unwrap_or("finish the remaining work"),
    )
}

/// The supervised-run launch — the gateway's `process_message_with_attachments`
/// lifecycle (register → running → bound run → terminal → remove), runtime-side.
async fn run_supervised_goal_turn(
    runtime: crate::OxAgentRuntime,
    session_id: String,
    message: String,
) -> Result<()> {
    let run_id = uuid::Uuid::new_v4().to_string();
    let generation_id = runtime.generation().id;
    let ticket = RunTicket {
        run_id: run_id.clone(),
        session_id: Some(session_id.clone()),
        kind: RunKind::Chat,
        parent_run_id: None,
        generation_id,
        created_at: chrono::Utc::now(),
    };
    runtime.runs().register(ticket).await?;
    runtime
        .runs()
        .transition(&run_id, RunStatus::Running)
        .await?;
    let pause_signal = runtime.runs().pause_signal(&run_id).await;
    let generation = runtime.generation();
    let binding = match runtime.runs().cancellation_token(&run_id).await {
        Some(cancellation) => {
            // Grug Agents (P0): goal-driven runs delegate like any other
            // turn — a continuation can spawn subagents without a swarm
            // launch. Goal autonomy is preserved end to end: the runner's
            // goal gate governs the parent, and children never see the
            // operator-parking tools.
            let swarm = generation
                .swarm
                .for_chat_run(
                    &session_id,
                    &run_id,
                    &generation.config.security,
                    cancellation.clone(),
                )
                .await;
            Some(crate::agent::RunBindings {
                run_id: run_id.clone(),
                generation_id,
                cancellation,
                pause: pause_signal,
                approval_broker: None,
                swarm,
                consult: generation.consult.clone(),
                router_probe: generation.router_probe.clone(),
                benchmark: generation.benchmark.clone(),
                benchmark_control: generation.benchmark_control.clone(),
                wave_channel: None,
                approved_command_prefixes: runtime.approvals().session_grants(&session_id),
                approval_policy_override: None,
                sandbox_read_only: false,
            })
        }
        None => None,
    };
    let pool = runtime.generation().agents.clone();
    // The session's model pin governs goal iterations under the same routing
    // contract as operator sends: explicit request → session pin → project
    // default → global default, and a thread pin must win over silent
    // re-routing. A pin naming a since-deleted profile falls through to the
    // default chain (the stale-value filter `project_default_for_kind`
    // applies to the project tier): `execution_candidates` errors before any
    // run row records, so a resolution failure here would refire every tick
    // without ever landing the llm_error row the backoff and failure
    // auto-pause key on.
    let stored_pin = runtime
        .sessions()
        .metadata(&session_id)
        .await
        .as_ref()
        .and_then(|meta| agent::selected_agent(Some(meta)));
    let requested_pin = match stored_pin.as_deref() {
        Some(name)
            if pool
                .resolve_agent_selector(Some(name))
                .ok()
                .flatten()
                .is_some() =>
        {
            stored_pin
        }
        _ => None,
    };
    // Runtime-launched runs need an explicit activity sink: without one the
    // turn's emitter is inert, no ReasoningDelta/ContentDelta/tool milestone
    // reaches the hub, and an attached client stares at a static "Thinking…"
    // bubble until the persisted turn lands at the next iteration boundary.
    // The full envelope rides the hub (the swarm sink's contract): the
    // gateway bridge maps it to the wire, and the re-attach SSE forwards it.
    let events = runtime.events().clone();
    let activity_sink: agent::ActivitySink = Arc::new(move |event| {
        let _ = events.emit(shared::events::RuntimeEvent {
            sequence: 0,
            occurred_at: event.timestamp,
            session_id: Some(event.session_id.to_string()),
            run_id: Some(event.run_id.to_string()),
            payload: shared::events::RuntimeEventPayload::AgentActivity(event),
        });
    });
    let started_at = std::time::Instant::now();
    let result = pool
        .process_message_streaming_with_bindings_and_overrides(
            session_id.clone(),
            &message,
            &[],
            goal::GOAL_CHANNEL,
            None,
            requested_pin.as_deref(),
            activity_sink,
            binding,
            agent::GenerationOverrides::default(),
            None,
        )
        .await;
    let status = if result.is_ok() {
        RunStatus::Completed
    } else {
        RunStatus::Failed
    };
    let _ = runtime.runs().transition(&run_id, status).await;
    let _ = runtime.runs().remove(&run_id).await;
    emit_chat_run_terminal(
        &runtime,
        &session_id,
        &run_id,
        status.as_str(),
        result.as_ref().err().map(|error| error.to_string()),
        started_at.elapsed().as_millis() as u64,
    );
    result.map(|_| ())
}

/// Announce a drain-driven chat run's terminal on the runtime event hub.
/// The gateway's run-terminal watcher (session titles for drain-driven
/// threads — a goal session never passes through a user send, so the
/// send-path title triggers can't fire) keys on exactly this event with kind
/// `chat`; the wire mapping renders it as `run.completed`. Without this
/// emission the watcher waits on an event nothing produced.
fn emit_chat_run_terminal(
    runtime: &crate::OxAgentRuntime,
    session_id: &str,
    run_id: &str,
    status: &str,
    error: Option<String>,
    duration_ms: u64,
) {
    let _ = runtime.events().emit(shared::events::RuntimeEvent {
        sequence: 0,
        occurred_at: chrono::Utc::now(),
        session_id: Some(session_id.to_string()),
        run_id: Some(run_id.to_string()),
        payload: shared::events::RuntimeEventPayload::RunTerminal(shared::events::RunTerminal {
            run_id: run_id.to_string(),
            kind: "chat".to_string(),
            status: status.to_string(),
            tokens_used: None,
            duration_ms,
            error,
        }),
    });
}

/// The failure/cap auto-pause: park the goal with the structured reason that
/// tripped, plus a dedicated `auto_paused` change-log entry naming the bound.
async fn auto_pause(
    runtime: &OxAgentRuntime,
    session_id: &str,
    reason: GoalParkReason,
    detail: &str,
) -> Result<()> {
    // Parking changes durable state, so it is logged above the skip noise —
    // the same `guard` vocabulary the debug skips and `blocked_by` use.
    tracing::warn!(
        target: "goal.drain",
        session = %session_id,
        guard = reason.as_str(),
        detail = %detail,
        "goal auto-parked"
    );
    runtime
        .store()
        .record_goal_event(
            &session_id.to_string(),
            "auto_paused",
            serde_json::json!({"reason": detail, "paused_reason": reason.as_str()}),
        )
        .await?;
    goal::park_goal(runtime, session_id, reason, detail, None).await?;
    Ok(())
}

/// The drain-side status flip (budget exhaustion): persists the row, appends
/// the event, and emits the wire event.
async fn transition_auto(
    runtime: &OxAgentRuntime,
    session_id: &str,
    goal: &mut SessionGoal,
    to: GoalStatus,
    reason: &str,
) -> Result<()> {
    if goal.status == to {
        // Both writers of this flip can observe the same underlying state
        // (the cancel route parks, then the accounting pass sees the same
        // cancelled run): the second pass must not duplicate the event.
        return Ok(());
    }
    goal.status = to;
    goal.clear_park();
    goal.updated_at = chrono::Utc::now();
    runtime.store().save_session_goal(goal).await?;
    runtime
        .store()
        .record_goal_event(
            &session_id.to_string(),
            "status_updated",
            serde_json::json!({"to": to.as_str(), "reason": reason}),
        )
        .await?;
    goal::emit_goal_event(
        runtime,
        session_id,
        goal,
        "status_changed",
        Some(reason),
        None,
    );
    Ok(())
}

#[cfg(test)]
mod tests;
