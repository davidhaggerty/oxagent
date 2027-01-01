//! [`Broker`] — the single [`ConsultBroker`] impl.
//!
//! Held by Small-Brain agents via `ToolContext::consult_broker`. Calls back
//! into the [`AgentPool`] over a [`Weak`] handle so the pool -> agent -> broker
//! -> pool reference cycle does not leak (the broker never keeps the pool
//! alive on its own; it upgrades at call time and fails clearly if the pool
//! has been dropped). This is the exact cycle-breaking pattern
//! `swarm::PoolOrchestrator` uses, with the polarity flipped: that attaches to
//! Big-Brain agents and fans work down; this attaches to Small-Brain agents
//! and reaches up.
//!
//! Unlike the swarm orchestrator, the broker has no per-run context state.
//! Everything it needs is either fixed at wiring time (the Big-Brain profile,
//! the access level, the iteration cap) or derived per call from the
//! [`ConsultSession`] the tool passes in (the parent session id, the effective
//! approval policy). That keeps the gateway's message-send hot path untouched.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};

use async_trait::async_trait;
use shared::consult::{
    ConsultAccess, ConsultBudget, ConsultRequest, ConsultResult, ConsultSession,
};
use shared::error::{Error, Result};
use shared::supervisor::{RunKind, RunStatus, RunSupervisor, RunTicket};
use tools::ConsultBroker;

use agent::AgentPool;

use crate::result::{build_consult_result, build_failed_consult_result};

/// Per-turn consult ledger: the questions already asked (for dedup) and how
/// many consults have been consumed against the `max_per_turn` cap. Keyed by
/// the Small-Brain OxLoop `run_id` in the broker's map, so a fresh run id each
/// turn resets the ledger naturally — no explicit clear needed, and stale
/// entries age out on a (bounded, best-effort) cleanup pass.
#[derive(Debug)]
struct ConsultLedger {
    /// Normalized question fingerprints already asked this turn. A repeat hit
    /// is refused rather than re-billed — the Small Brain already has that
    /// answer in its tool history.
    asked: HashSet<u64>,
    /// Consults consumed this turn (after dedup). Bounded by `max_per_turn`.
    used: usize,
    /// Last time a charge touched this ledger. The eviction sweep drops only
    /// entries idle longer than [`LEDGER_STALENESS`] — a live turn's ledger is
    /// touched on every consult, so it can never be evicted (F-29).
    last_touched: std::time::Instant,
}

impl Default for ConsultLedger {
    fn default() -> Self {
        Self {
            asked: HashSet::new(),
            used: 0,
            last_touched: std::time::Instant::now(),
        }
    }
}

/// The soft cap that triggers the eviction sweep. Past it, only
/// [`LEDGER_STALENESS`]-idle entries are dropped — the cap never evicts a
/// live turn's ledger.
const LEDGER_CAP: usize = 64;

/// An entry idle longer than this is considered a finished turn. Far beyond
/// any realistic turn length (including operator-paused turns), so a live
/// ledger can only be swept if its turn has been idle for an hour.
const LEDGER_STALENESS: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// Drop ledgers idle longer than [`LEDGER_STALENESS`], always keeping the
/// current caller's entry. `now` is injectable so the policy is testable
/// without time travel. The cap is soft by design: fresh entries are kept
/// even past [`LEDGER_CAP`] (the memory cost is a `HashSet` + a counter per
/// finished turn — negligible next to the cost of silently resetting a live
/// turn's budget, which the old blanket retain did).
fn retain_stale_ledgers(
    state: &mut HashMap<String, ConsultLedger>,
    now: std::time::Instant,
    current: &str,
) {
    state.retain(|run_id, ledger| {
        run_id == current || now.duration_since(ledger.last_touched) <= LEDGER_STALENESS
    });
}

/// Builtin tools a Big Brain is allowed to use while answering a `read_only`
/// consult. Mirrors the swarm investigate-child allowlist minus the delegation
/// tools — a Big Brain answering a consult must not fan out a swarm or recurse
/// back down. `consult` itself is deliberately absent.
const READONLY_CONSULT_TOOLS: &[&str] = &["read", "grep", "glob", "process_exec", "skill_load"];

/// Builtin tools a Big Brain is allowed to use while answering a
/// `workspace_write` consult. Adds the mutation tools so the Big Brain can draft
/// changes in the Small Brain's workspace. Still no `consult`/`swarm_*` — one
/// level only.
const WRITE_CONSULT_TOOLS: &[&str] = &[
    "read",
    "grep",
    "glob",
    "workspace_patch",
    "apply_patch",
    "process_exec",
    "skill_load",
];

/// The broker impl. Constructed at gateway startup, wrapped in `Arc`, and
/// handed to the pool's Small-Brain agents via
/// [`AgentPool::set_consult_broker`]. Nearly stateless across turns — every
/// call derives what it needs from the [`ConsultSession`] argument — except
/// the per-turn consult ledger, which lives behind `budget_state` so a Small
/// Brain can be capped at N reach-ups per turn (closing the "burning its
/// budget" hole) and so identical questions are deduped.
///
/// [`AgentPool::set_consult_broker`]: ../../agent/fleet/struct.AgentPool.html#method.set_consult_broker
pub struct Broker {
    /// Weak so the pool -> agent -> broker -> pool arc does not leak. Upgraded
    /// on every `consult` call.
    pool: Weak<AgentPool>,
    config: Arc<config::ConsultConfig>,
    /// The single Big-Brain profile this broker routes to. Resolved once at
    /// wiring time (the first configured Big Brain) so the Small Brain never
    /// picks the profile — the host owns that decision, same as swarm's
    /// round-robin.
    big_brain_profile: String,
    /// Exact configured profile ids allowed to answer a consult. The broker
    /// will only ever run `big_brain_profile`, and only if it's in this set —
    /// a stale config or a role change between wiring and call still fails
    /// cleanly. Mirrors `PoolOrchestrator::small_brain_agents` with the
    /// polarity flipped.
    big_brain_agents: Arc<HashSet<String>>,
    /// Per-turn consult ledgers, keyed by the Small-Brain OxLoop `run_id`.
    /// Tracks the questions already asked (dedup) and consults consumed
    /// (budget cap) for the current turn. Inert when `max_per_turn` is unset
    /// — the consult path then skips the lock entirely (the unlimited default
    /// pays no synchronization cost).
    budget_state: Arc<Mutex<HashMap<String, ConsultLedger>>>,
    supervisor: Option<Arc<dyn RunSupervisor>>,
    generation_id: u64,
    /// How the failover walk cycles: how many rounds, and the between-round
    /// backoff. Read from `[agent.loop] failover_*` at wiring time, so one
    /// setting governs every ladder that shares the breaker.
    round_policy: shared::failover::RoundPolicy,
    /// The wall clock the walk may spend. `[consult] max_turn_seconds` when
    /// set — the question's own bound is config, not provider health — else
    /// unbounded.
    round_budget: std::time::Duration,
}

impl std::fmt::Debug for Broker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("consult::Broker")
            .field("big_brain_profile", &self.big_brain_profile)
            .field("access", &self.config.big_brain_access)
            .field("max_per_turn", &self.config.max_per_turn)
            .field("has_supervisor", &self.supervisor.is_some())
            .finish()
    }
}

impl Broker {
    /// Construct the broker. `pool` is held weakly; the caller keeps the strong
    /// `Arc<AgentPool>` for the process lifetime. `big_brain_profile` is the
    /// profile the broker routes every consult to (the first configured Big
    /// Brain, picked at wiring time). `big_brain_agents` is the full configured
    /// set, used to validate `big_brain_profile` is still a Big Brain at call
    /// time. The failover walk starts single-round and unbounded; the wiring
    /// site sets the cycling policy and wall clock through
    /// [`Self::with_round_walk`].
    pub fn new(
        pool: Weak<AgentPool>,
        config: Arc<config::ConsultConfig>,
        big_brain_profile: String,
        big_brain_agents: HashSet<String>,
    ) -> Self {
        Self {
            pool,
            config,
            big_brain_profile,
            big_brain_agents: Arc::new(big_brain_agents),
            budget_state: Arc::new(Mutex::new(HashMap::new())),
            supervisor: None,
            generation_id: 0,
            round_policy: shared::failover::RoundPolicy::default(),
            round_budget: std::time::Duration::MAX,
        }
    }

    /// Set the failover walk's cycling policy and wall clock — read from
    /// `[agent.loop] failover_*` and `[consult] max_turn_seconds` at wiring, so
    /// one setting governs every ladder that shares the breaker.
    pub fn with_round_walk(
        mut self,
        round_policy: shared::failover::RoundPolicy,
        round_budget: std::time::Duration,
    ) -> Self {
        self.round_policy = round_policy;
        self.round_budget = round_budget;
        self
    }

    /// Attach the host supervisor used to register each consult as a child of
    /// the Small-Brain run that issued it.
    pub fn with_supervisor(
        mut self,
        supervisor: Arc<dyn RunSupervisor>,
        generation_id: u64,
    ) -> Self {
        self.supervisor = Some(supervisor);
        self.generation_id = generation_id;
        self
    }

    fn pool(&self) -> Result<Arc<AgentPool>> {
        self.pool.upgrade().ok_or_else(|| {
            Error::Agent("consult broker: agent pool has been dropped (shutdown race)".to_string())
        })
    }

    /// Reject the configured profile if it isn't a Big Brain. The profile is
    /// fixed at wiring time, but a config reload could change roles without
    /// re-wiring the broker — this guard catches that at call time. Mirrors
    /// `PoolOrchestrator::ensure_small_brain` with the polarity flipped.
    fn ensure_big_brain(&self) -> Result<()> {
        if self.big_brain_agents.contains(&self.big_brain_profile) {
            return Ok(());
        }
        let mut available = self.big_brain_agents.iter().cloned().collect::<Vec<_>>();
        available.sort();
        Err(Error::Agent(format!(
            "consult: big-brain profile '{}' is no longer configured as a Big Brain; available \
             Big Brains: {}",
            self.big_brain_profile,
            available.join(", ")
        )))
    }

    /// The wire access level, derived from the config enum.
    fn access(&self) -> ConsultAccess {
        match self.config.big_brain_access {
            config::ConsultAccess::ReadOnly => ConsultAccess::ReadOnly,
            config::ConsultAccess::WorkspaceWrite => ConsultAccess::WorkspaceWrite,
        }
    }

    /// The Big Brain's builtin-tool allowlist for the configured access level
    /// (F-27): the operator's exact list from `[consult] big_brain_read_tools`
    /// / `big_brain_write_tools` when set, else the built-in lists. The
    /// `consult`/`swarm_*` names are filtered here unconditionally — one level
    /// only is a correctness invariant, enforced at use time even if config
    /// validation were bypassed.
    fn tool_allowlist(&self) -> Vec<String> {
        let mut allowed: Vec<String> = match self.access() {
            ConsultAccess::ReadOnly => {
                self.config.big_brain_read_tools.clone().unwrap_or_else(|| {
                    READONLY_CONSULT_TOOLS
                        .iter()
                        .map(|s| s.to_string())
                        .collect()
                })
            }
            ConsultAccess::WorkspaceWrite => self
                .config
                .big_brain_write_tools
                .clone()
                .unwrap_or_else(|| WRITE_CONSULT_TOOLS.iter().map(|s| s.to_string()).collect()),
        };
        allowed.retain(|name| {
            !matches!(
                name.as_str(),
                "consult" | "swarm_spawn" | "swarm_apply" | "swarm_channel"
            )
        });
        allowed
    }

    /// Charge one consult against the per-turn budget and dedup the question.
    /// Returns:
    /// - `Ok(None)` when the budget is unlimited (`max_per_turn` unset) — the
    ///   consult proceeds and no budget is stamped on the result.
    /// - `Ok(Some(budget))` when the consult is charged — the budget summary
    ///   (with the post-charge remaining count) is stamped on the result so the
    ///   Small Brain can conserve its reach-ups.
    /// - `Err` when the question is a duplicate of one already asked this turn,
    ///   or when the per-turn budget is exhausted. Both are surfaced as tool
    ///   errors to the Small Brain rather than silently dropped.
    ///
    /// Dedup is keyed by a normalized fingerprint of the question (case-folded,
    /// whitespace-collapsed), so a re-ask with trivial formatting differences is
    /// still caught. A duplicate does NOT decrement the remaining budget — the
    /// Small Brain already holds that answer in its tool history.
    fn charge_budget(&self, run_id: Option<&str>, question: &str) -> Result<Option<ConsultBudget>> {
        // No run id (outside OxLoop) or no cap → unlimited. Pay no lock cost.
        let max = match self.config.max_per_turn {
            Some(max) => max,
            None => return Ok(None),
        };
        let run_id = match run_id {
            Some(id) => id,
            None => return Ok(None),
        };

        let fp = normalize_question(question);
        let mut state = self
            .budget_state
            .lock()
            .map_err(|e| Error::Agent(format!("consult ledger lock poisoned: {e}")))?;

        // Opportunistic cleanup (F-29): past the cap, drop only ledgers idle
        // longer than LEDGER_STALENESS — never another live turn's ledger. The
        // old blanket `retain(|k, _| k == run_id)` evicted every other entry
        // at 65, silently resetting concurrent turns' caps and dedup sets
        // mid-turn. The sweep is skipped below the cap so the common path pays
        // nothing.
        let now = std::time::Instant::now();
        if state.len() > LEDGER_CAP {
            retain_stale_ledgers(&mut state, now, run_id);
        }

        let ledger = state.entry(run_id.to_string()).or_default();
        // Touch the ledger so a live turn is never swept as stale.
        ledger.last_touched = now;
        // Dedup: an identical (normalized) question already asked this turn.
        if !ledger.asked.insert(fp) {
            return Err(Error::Tool(
                "consult: this question (or a near-identical one) was already asked this turn \
                 and answered by the Big Brain. Re-read your previous consult result instead of \
                 asking again — duplicate consults don't consume the budget but they do consume \
                 your turn."
                    .to_string(),
            ));
        }

        // Budget cap.
        if ledger.used >= max {
            // Roll back the dedup insertion so a re-ask after budget reset
            // (next turn) isn't falsely treated as a duplicate of a question
            // that was never actually answered.
            ledger.asked.remove(&fp);
            let used = ledger.used;
            return Err(Error::Tool(format!(
                "consult: per-turn reach-up budget exhausted ({used}/{max} consults used this \
                 turn). Finish the task with what you have, or wait for the next turn to consult \
                 again."
            )));
        }

        ledger.used += 1;
        let used = ledger.used;
        Ok(Some(ConsultBudget {
            used,
            max,
            remaining: max.saturating_sub(used),
        }))
    }

    /// Finalize a consult that exceeded `max_turn_seconds`: fire the child's
    /// cancellation token (the bound token makes the abort real — the Big
    /// Brain loop exits at its next boundary), transition the supervisor entry
    /// to the terminal `TimedOut` status, and remove it from the live
    /// registry. Without this the entry stays `Running` forever — `remove`
    /// refuses non-terminal runs — and the child keeps burning budget until
    /// its own profile cap saves it. Best-effort, like the completed/failed
    /// finalize: a race with an operator cancel can make a transition fail,
    /// and that must never fail the Small Brain's turn.
    async fn abort_timed_out_consult<S: RunSupervisor + ?Sized>(
        &self,
        supervisor: &Arc<S>,
        run_id: &str,
    ) {
        if let Some(token) = supervisor.cancellation_token(run_id).await {
            token.cancel();
        }
        let _ = supervisor.transition(run_id, RunStatus::TimedOut).await;
        let _ = supervisor.remove(run_id).await;
    }

    /// Finalize a consult that ran to completion or error: map the consult
    /// result's status onto a supervisor terminal status, transition, and
    /// remove. Shared by the completed and failed exits so both branches take
    /// the same finalize path (mirroring the timeout abort above — every
    /// exit finalizes).
    async fn finalize_finished_consult<S: RunSupervisor + ?Sized>(
        &self,
        supervisor: &Arc<S>,
        run_id: &str,
        result: &Result<ConsultResult>,
    ) {
        let status = match result {
            Ok(result) if result.status == shared::consult::ConsultStatus::Completed => {
                RunStatus::Completed
            }
            Ok(_) | Err(_) => RunStatus::Failed,
        };
        let _ = supervisor.transition(run_id, status).await;
        let _ = supervisor.remove(run_id).await;
    }

    /// Run one consult attempt end to end against `profile`: resolve the
    /// parent workspace, create the child session, register the supervisor
    /// ticket, run the Big Brain bounded by `max_turn_seconds`, and build the
    /// wire result. The unit of the failover walk — [`Broker::consult`]
    /// loops this over the candidate Bigs. Returns [`FailedAttempt`] for local setup, task join
    /// or dispatch errors; a timeout or a
    /// `Failed` trajectory is a final answer for this profile and comes back
    /// as `Ok`.
    async fn consult_attempt(
        &self,
        pool: &Arc<AgentPool>,
        profile: &str,
        session: &ConsultSession,
        request: &ConsultRequest,
        budget: Option<ConsultBudget>,
    ) -> std::result::Result<ConsultResult, FailedAttempt> {
        let access = self.access();
        // Early `?` sites (session/ticket/policy setup) fail the attempt
        // before a child run exists — the walk only needs the error, so the
        // session id stays empty unless the run got far enough to have one.
        // The Small Brain's session is the parent; inherit its project root so
        // the Big Brain reads/writes the same workspace. No worktree — a
        // consult is a sub-question inside the Small Brain's turn.
        //
        // F-28: resolution must be LOUD. Both silent paths are now surfaced:
        // an Err from `session_workspace` (stale/unknown profile) and the
        // fallback case where the parent has no declared absolute project root
        // and `session_workspace` substitutes the Big Brain's profile
        // workspace — advice against the wrong repository. Each stamps a
        // `workspace_note` onto the result so the Small Brain (and the
        // operator reading the tool cell) can verify the guidance applies.
        let declared_root = pool
            .session_declared_project_root(profile, &session.parent_session_id)
            .await;
        let (project_root, workspace_note) = match pool
            .session_workspace(profile, &session.parent_session_id)
            .await
        {
            Err(error) => {
                tracing::warn!(
                    ?error,
                    parent = %session.parent_session_id,
                    profile,
                    "consult: parent workspace resolution failed; the Big Brain may answer \
                     against the wrong repository"
                );
                (None, Some(workspace_error_note(&error)))
            }
            Ok(root) => {
                // `session_declared_project_root` applies the same absoluteness
                // filter `session_workspace` does, so None here is exactly the
                // fallback case.
                if declared_root.is_none() {
                    tracing::warn!(
                        parent = %session.parent_session_id,
                        profile,
                        "consult: parent session has no declared project root; the Big Brain \
                         is answering against its profile workspace"
                    );
                    (
                        Some(root.to_string_lossy().to_string()),
                        Some(workspace_fallback_note().to_string()),
                    )
                } else {
                    (Some(root.to_string_lossy().to_string()), None)
                }
            }
        };

        let child_session = pool
            .create_consult_session(profile, &session.parent_session_id, project_root)
            .await
            .map_err(FailedAttempt::local)?;
        let consult_run_id = uuid::Uuid::new_v4().to_string();
        if let Some(supervisor) = &self.supervisor {
            supervisor
                .register(RunTicket {
                    run_id: consult_run_id.clone(),
                    session_id: Some(child_session.clone()),
                    kind: RunKind::Consult,
                    parent_run_id: session.parent_run_id.clone(),
                    generation_id: self.generation_id,
                    created_at: chrono::Utc::now(),
                })
                .await
                .map_err(FailedAttempt::local)?;
            supervisor
                .transition(&consult_run_id, RunStatus::Running)
                .await
                .map_err(FailedAttempt::local)?;
        }
        // The supervisor's token is created at registration; bind it to the
        // child's RunBindings so a host abort (timeout) or an operator cancel
        // actually stops the Big Brain's loop at its next boundary.
        let cancellation = match &self.supervisor {
            Some(supervisor) => supervisor.cancellation_token(&consult_run_id).await,
            None => None,
        };

        // Scope the Big Brain's builtin tools to the configured access level.
        // The allowlist is operator-tunable (F-27: `[consult]
        // big_brain_read_tools` / `big_brain_write_tools`), defaulting to the
        // built-in lists; `consult`/`swarm_*` are filtered here regardless —
        // a Big Brain answering a consult cannot recurse or fan out. One
        // level only.
        let allowed_tools = self.tool_allowlist();
        let (command_policy, network_policy) = pool
            .execution_policies(profile)
            .map_err(FailedAttempt::local)?;
        // Parse the per-call approval policy from the session. Falls back to
        // Workspace (the config default) if the string is unrecognized.
        let approval_policy = match session.approval_policy.as_str() {
            "prompt" => config::ApprovalPolicy::Prompt,
            "unattended" => config::ApprovalPolicy::Unattended,
            _ => config::ApprovalPolicy::Workspace,
        };
        let emitter = agent::ActivityEmitter::none();

        // Compose the Big Brain's prompt from the repository-owned template and
        // the Small Brain's question/context. Keeping the instruction in a
        // Markdown asset makes consult behavior easy to tune without changing
        // orchestration code.
        let context_block = match &request.context {
            Some(context) if !context.is_empty() => {
                format!("Context from the Small Brain:\n{context}\n\n")
            }
            _ => String::new(),
        };
        let user_message = include_str!("../../../prompts/consult-task.md")
            .replace("{question}", &request.question)
            .replace("{context_block}", &context_block);

        // Operator pause rides the same supervisor handle as registration: the
        // Command Center pauses the consult run by flipping this signal and the
        // Big Brain holds between iterations until resumed.
        let pause = match &self.supervisor {
            Some(supervisor) => supervisor.pause_signal(&consult_run_id).await,
            None => None,
        };

        // The allowlist is operator-tunable (F-27) via `allowed_tools`; the
        // builtin const still drives the child's disabled-set computation in
        // `scoped_swarm_config` — for const tools the two lists agree, and a
        // config-added tool (e.g. `edit`) is never in the const so it can't be
        // wrongly disabled there.
        let builtin_tools: &[&'static str] = match access {
            ConsultAccess::ReadOnly => READONLY_CONSULT_TOOLS,
            ConsultAccess::WorkspaceWrite => WRITE_CONSULT_TOOLS,
        };
        // bound the Big Brain's run with a wall-clock timeout
        // so a hung or runaway consult can't block the Small Brain's turn
        // indefinitely. The child future runs on its OWN task and the deadline
        // is a `select!` in this task, so expiry is observed by this task's
        // timer alone — a child wedged inside a provider call cannot defer it
        // (an inline `timeout(deadline, run_fut)` can sit 21+
        // minutes past a 600s bound while the child's first provider call
        // never returned, because every bound inside the child's own retry
        // path was supposed to fire first and none did). On expiry the child
        // task is hard-aborted — `JoinHandle::abort` drops the future at its
        // next await, closing the provider connection mid-generation — the
        // bound cancellation token is fired, and the supervisor entry is
        // finalized to `TimedOut` and removed; the timeout path must not leak
        // a `Running` entry. Unbounded when the config omits
        // `max_turn_seconds` (the default).
        let mut child_task = {
            let pool = Arc::clone(pool);
            let child_session = child_session.clone();
            let user_message = user_message.clone();
            let allowed_tools = allowed_tools.clone();
            let command_policy = command_policy.clone();
            let profile = profile.to_string();
            let max_iterations = self.config.max_iterations;
            let emitter = emitter.clone();
            tokio::spawn(async move {
                pool.run_to_trajectory_consult(
                    child_session,
                    &user_message,
                    "consult",
                    None,
                    Some(&profile),
                    &allowed_tools,
                    &command_policy,
                    network_policy,
                    approval_policy,
                    max_iterations,
                    builtin_tools,
                    emitter,
                    pause,
                    cancellation,
                )
                .await
            })
        };
        let run_result = match self.config.max_turn_seconds {
            Some(seconds) => {
                match raced_against_deadline(seconds, &mut child_task).await {
                    ChildRaced::Finished(inner) => inner
                        .map_err(|join| {
                            Error::Agent(format!("consult child task panicked: {join}"))
                        })
                        .map_err(FailedAttempt::local)?,
                    ChildRaced::Expired => {
                        // Hard-stop the child at its next await point — dropping
                        // the future closes the provider connection mid-call —
                        // then run the graceful teardown for host bookkeeping.
                        child_task.abort();
                        tracing::warn!(
                            seconds,
                            profile,
                            "consult exceeded max_turn_seconds; aborting child and finalizing \
                             supervisor entry"
                        );
                        if let Some(supervisor) = &self.supervisor {
                            self.abort_timed_out_consult(supervisor, &consult_run_id)
                                .await;
                        }
                        // The durable half of F-23: the aborted child future
                        // never runs the runner's terminal persist, so the
                        // child's `agent_runs` row would otherwise stay
                        // `running` forever (the read-projection shows a stale
                        // status). Flip it to the same terminal status the
                        // runner's own cancellation path would have written
                        // (`cancelled` — the `agent_runs` status vocabulary has
                        // no `timed_out` literal), with the timeout diagnostic
                        // in the error. Best-effort — a row-update failure must
                        // never fail the Small Brain's turn.
                        if let Err(error) = pool
                            .finalize_aborted_consult_row(
                                &child_session,
                                shared::supervisor::RunStatus::Cancelled.as_str(),
                                &format!(
                                    "consult exceeded max_turn_seconds ({seconds}s); aborting \
                                     child and finalizing supervisor entry"
                                ),
                            )
                            .await
                        {
                            tracing::warn!(
                                ?error,
                                child = %child_session,
                                "consult: failed to finalize the aborted child's durable run row"
                            );
                        }
                        let mut result = crate::result::build_timeout_consult_result(
                            &child_session,
                            profile,
                            seconds,
                        );
                        result.budget = budget;
                        result.workspace_note = workspace_note.clone();
                        return Ok(result);
                    }
                }
            }
            None => child_task
                .await
                .map_err(|join| Error::Agent(format!("consult child task panicked: {join}")))
                .map_err(FailedAttempt::local)?,
        };

        let outcome: Result<ConsultResult> = match run_result {
            Ok((selected, trajectory)) => {
                // For workspace_write consults, snapshot what the Big Brain
                // changed in the (shared) workspace so the Small Brain knows
                // where to look. Read-only consults never touched the
                // filesystem, so skip the git call entirely.
                let changed_files = if access == ConsultAccess::WorkspaceWrite
                    && trajectory.status == "completed"
                {
                    let workspace = pool
                        .session_workspace(&selected, &session.parent_session_id)
                        .await
                        .unwrap_or_else(|_| std::path::PathBuf::from("."));
                    match git::dirty_files(&workspace).await {
                        Ok(files) => files,
                        Err(error) => {
                            tracing::warn!(
                                ?error,
                                workspace = %workspace.display(),
                                "consult: failed to snapshot changed files; reporting empty list"
                            );
                            Vec::new()
                        }
                    }
                } else {
                    Vec::new()
                };
                let mut result = build_consult_result(&trajectory, &selected, changed_files);
                // Stamp the post-charge budget so the Small Brain sees how many
                // reach-ups it has left this turn. The charge already happened
                // once per consult call (not per attempt); a Failed/errored
                // Big-Brain run still consumed the budget because the reach-up
                // itself occurred.
                result.budget = budget;
                result.workspace_note = workspace_note.clone();
                Ok(result)
            }
            Err(error) => {
                tracing::warn!(
                    ?error,
                    child = %child_session,
                    profile = %profile,
                    "consult: Big Brain run failed at the transport level; the failover \
                     walk takes over"
                );
                Err(error)
            }
        };
        if let Some(supervisor) = &self.supervisor {
            self.finalize_finished_consult(supervisor, &consult_run_id, &outcome)
                .await;
        }
        match outcome {
            Ok(result) => Ok(result),
            Err(error) => Err(FailedAttempt {
                child_session,
                error,
            }),
        }
    }
}

/// The result note for a consult whose parent session has no declared project
/// root — the Big Brain answered against its profile workspace, which may not
/// be the parent's repository (F-28 fallback case). Free function so the
/// wording is pinned by a test.
fn workspace_fallback_note() -> &'static str {
    "The parent session has no project root — the Big Brain answered against \
     its profile workspace, which may not be your repository. Verify the \
     guidance before applying it."
}

/// The result note for a consult whose parent workspace resolution errored
/// (F-28 Err case — e.g. a stale/unknown Big-Brain profile). Names the error
/// so the model and operator see *why* the resolution failed.
fn workspace_error_note(error: &shared::error::Error) -> String {
    format!(
        "Parent workspace resolution failed ({error}); the Big Brain answered \
         against its profile workspace, which may not be your repository — \
         verify the guidance before applying it."
    )
}

/// One local or dispatched consult failure: the error plus the child session the
/// attempt ran on. The failover walk carries the last one so the terminal
/// Failed result names where the fleet finally died.
struct FailedAttempt {
    child_session: String,
    error: shared::error::Error,
}

impl FailedAttempt {
    fn local(error: Error) -> Self {
        Self {
            child_session: String::new(),
            error,
        }
    }
}

/// The failover walk order for one consult call: the requested target (or
/// the wiring-time default) first, then every remaining reachable Big Brain
/// in sorted order. The first candidate is the only one the Small Brain (or
/// the P1 roster star) chose; the rest are the walk's safety net, tried only
/// when a run dies at the transport level. A single-Big fleet degenerates to
/// one candidate — no walk.
fn failover_candidates(
    requested: Option<&str>,
    default: &str,
    big_brains: &HashSet<String>,
) -> Vec<String> {
    let first = requested.unwrap_or(default).to_string();
    let mut rest: Vec<String> = big_brains
        .iter()
        .filter(|id| id.as_str() != first)
        .cloned()
        .collect();
    rest.sort();
    let mut candidates = vec![first];
    candidates.extend(rest);
    candidates
}

/// One round's walk order (L2a): the requested/default lead first, then the
/// breaker-ordered tail with the recent winner promoted. Recomputed at the
/// start of every round, so a Big that failed or recovered mid-question
/// re-ranks the next pass instead of the round-1 ladder repeating verbatim.
/// The requested target still leads — explicit selection outranks health.
fn walk_order(
    breaker: &shared::failover::FailoverBreaker,
    candidates: &[String],
    lead: &str,
) -> Vec<String> {
    let (tail, _) = breaker.order(&candidates[1..]);
    let (tail, _) = breaker.promote_recent_success(&tail);
    let mut ordered = Vec::with_capacity(candidates.len());
    ordered.push(lead.to_string());
    ordered.extend(tail);
    ordered
}

/// Health bookkeeping for one returned consult result. A result returning
/// through `Ok` is not automatically a healthy provider: only a completed
/// consult credits the profile that actually answered. Eligible dispatch
/// failures were already stamped by the fleet against its selected profile;
/// setup and join errors never establish provider health.
fn observe_consult_result(
    breaker: &shared::failover::FailoverBreaker,
    attempt: &std::result::Result<ConsultResult, FailedAttempt>,
) {
    if let Ok(result) = attempt {
        if result.status == shared::consult::ConsultStatus::Completed {
            breaker.record_success(&result.profile);
        }
    }
}

/// Normalize a consult question for dedup: lowercase, collapse runs of
/// whitespace, trim. Two questions that differ only by case or spacing collide,
/// so a re-ask with trivial formatting changes is still caught. Intentionally
/// shallow (no semantic comparison) — cheap, deterministic, and conservative.
fn normalize_question(question: &str) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut normalized = String::with_capacity(question.len());
    let mut prev_space = false;
    for ch in question.trim().chars() {
        if ch.is_whitespace() {
            if !prev_space {
                normalized.push(' ');
            }
            prev_space = true;
        } else {
            for c in ch.to_lowercase() {
                normalized.push(c);
            }
            prev_space = false;
        }
    }
    let mut hasher = DefaultHasher::new();
    normalized.hash(&mut hasher);
    hasher.finish()
}

/// Outcome of racing a spawned child task against a wall-clock deadline.
enum ChildRaced<T> {
    /// The child finished (or its task panicked — inspect the inner result).
    Finished(std::result::Result<T, tokio::task::JoinError>),
    /// The deadline elapsed first. The caller must `abort()` the task — the
    /// race does not, so the caller owns the hard-stop plus its teardown.
    Expired,
}

/// Race `child` against a plain `sleep` deadline on THIS task. Expiry is
/// observed by this task's timer alone: a child wedged inside a poll that
/// never yields cannot defer the deadline the way an inline
/// `tokio::time::timeout(seconds, child_await)` can when the awaited future
/// stops making progress inside the child's own task. The child keeps running
/// after `Expired` — the caller aborts it and runs its teardown.
async fn raced_against_deadline<T: Send + 'static>(
    seconds: u64,
    child: &mut tokio::task::JoinHandle<T>,
) -> ChildRaced<T> {
    let deadline = tokio::time::sleep(std::time::Duration::from_secs(seconds));
    tokio::pin!(deadline);
    tokio::select! {
        inner = child => ChildRaced::Finished(inner),
        _ = deadline => ChildRaced::Expired,
    }
}

#[async_trait]
impl ConsultBroker for Broker {
    async fn consult(
        &self,
        session: ConsultSession,
        request: ConsultRequest,
    ) -> Result<ConsultResult> {
        let pool = self.pool()?;
        self.ensure_big_brain()?;
        let profile = request
            .target_profile
            .as_deref()
            .unwrap_or(&self.big_brain_profile);
        if !self.big_brain_agents.contains(profile) {
            // Model-visible correction, not a silent default: an off-list
            // target names the reachable Bigs so the next call can aim.
            let mut available = self.big_brain_agents.iter().cloned().collect::<Vec<_>>();
            available.sort();
            return Err(Error::Agent(format!(
                "consult: requested target '{profile}' is not a configured Big Brain; \
                 reachable Bigs: {}",
                available.join(", ")
            )));
        }
        // Charge the per-turn budget and dedup the question BEFORE doing any
        // Big-Brain work. A duplicate or an exhausted cap returns an error to
        // the Small Brain rather than burning a Big-Brain run. `budget` is
        // None when the budget is unlimited (the default). The charge is
        // once per call, not per failover attempt — the Small Brain pays for
        // the reach-up, not for the broker's walk.
        let budget = self.charge_budget(session.run_id.as_deref(), &request.question)?;

        // The failover walk: the requested (or wiring-default) Big Brain
        // answers first; a transport-level failure of its run — the
        // provider-down class, not a `Failed` trajectory the Big itself
        // produced — walks the remaining reachable Bigs before the consult
        // degrades to a Failed result. The breaker orders the ladder and is
        // tripped by eligible dispatch failures, and the walk cycles: when every
        // candidate has failed, it sleeps the policy's backoff and re-walks,
        // re-ordering by health and last-known-good so a Big that recovers
        // mid-question is reached instead of the consult dying on its first
        // pass. Timeouts do not walk (the question's own budget bound is
        // config, not provider health), and cycling is bounded by
        // `[agent.loop] failover_max_rounds` and the consult's own turn bound.
        let breaker = shared::failover::global();
        let candidates = failover_candidates(
            request.target_profile.as_deref(),
            &self.big_brain_profile,
            &self.big_brain_agents,
        );
        // The requested target still leads: an explicit pick outranks health
        // bookkeeping, so only the tail reorders — and last-known-good recall
        // applies there too. The full order is recomputed at the top of every
        // round (L2a) so a Big that just failed or recovered mid-question is
        // re-ranked for the next pass instead of keeping the round-1 ladder.
        let lead = candidates
            .first()
            .expect("the candidate list is never empty")
            .clone();
        let mut walk = shared::failover::RoundWalk::new(self.round_policy, self.round_budget);
        let mut last_failure: Option<(String, FailedAttempt)> = None;
        loop {
            let round_started = std::time::Instant::now();
            let ordered = walk_order(breaker, &candidates, &lead);
            for profile in ordered.iter() {
                if lead != *profile {
                    tracing::warn!(
                        profile = %profile,
                        round = walk.round(),
                        "consult: failing over to the next Big Brain"
                    );
                }
                let attempt = self
                    .consult_attempt(&pool, profile, &session, &request, budget.clone())
                    .await;
                observe_consult_result(breaker, &attempt);
                match attempt {
                    Ok(result) => return Ok(result),
                    Err(failure) => last_failure = Some((profile.clone(), failure)),
                }
            }
            let Some(delay) = walk.next_round(round_started.elapsed()) else {
                break;
            };
            tracing::warn!(
                round = walk.round(),
                delay_secs = delay.as_secs(),
                "consult: ladder exhausted this round; re-walking after backoff"
            );
            tokio::time::sleep(delay).await;
        }
        // Every candidate returned an attempt error. Keep the
        // degrade-gracefully contract — a Failed result instead of a tool
        // error — and name the walk so the Small Brain (and the operator
        // reading the tool cell) sees the fleet was tried.
        let (last_profile, failure) = last_failure.expect("the candidate list is never empty");
        let attempted = candidates.join(", ");
        let mut result = build_failed_consult_result(
            &failure.child_session,
            &last_profile,
            &Error::Agent(format!(
                "every reachable Big Brain failed (attempted: {attempted}); last error: {}",
                failure.error
            )),
        );
        result.budget = budget;
        Ok(result)
    }

    fn turn_budget(&self, run_id: &str) -> Option<shared::consult::ConsultBudget> {
        let max = self.config.max_per_turn?;
        let state = self.budget_state.lock().ok()?;
        let ledger = state.get(run_id)?;
        Some(shared::consult::ConsultBudget {
            used: ledger.used,
            max,
            remaining: max.saturating_sub(ledger.used),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_broker(big_brains: &[&str], profile: &str) -> Broker {
        Broker::new(
            // The pool is never upgraded in these tests — only the role guard
            // and access derivation are exercised, neither of which touches
            // the pool.
            Weak::new(),
            Arc::new(config::ConsultConfig::default()),
            profile.to_string(),
            HashSet::from_iter(big_brains.iter().map(|s| s.to_string())),
        )
    }

    #[test]
    fn ensure_big_brain_rejects_when_profile_not_in_set() {
        let broker = make_broker(&["big-brain"], "small-brain");
        let err = broker.ensure_big_brain().unwrap_err();
        assert!(err
            .to_string()
            .contains("no longer configured as a Big Brain"));
        assert!(err.to_string().contains("big-brain"));

        // The empty set rejects the same way (nothing to list as available).
        let broker = make_broker(&[], "anything");
        let err = broker.ensure_big_brain().unwrap_err();
        assert!(err
            .to_string()
            .contains("no longer configured as a Big Brain"));
    }

    #[test]
    fn ensure_big_brain_passes_when_profile_is_big() {
        let broker = make_broker(&["big-brain", "other-big"], "big-brain");
        assert!(broker.ensure_big_brain().is_ok());
    }

    #[test]
    fn readonly_allowlist_excludes_consult_and_swarm() {
        // One level only: the Big Brain answering a consult cannot itself
        // consult, swarm_spawn, or swarm_apply.
        for forbidden in &["consult", "swarm_spawn", "swarm_apply", "swarm_channel"] {
            assert!(
                !READONLY_CONSULT_TOOLS.contains(forbidden),
                "read-only allowlist must not include {forbidden}"
            );
            assert!(
                !WRITE_CONSULT_TOOLS.contains(forbidden),
                "write allowlist must not include {forbidden}"
            );
        }
    }

    /// F-27: unset knobs derive today's built-in lists.
    #[test]
    fn tool_allowlist_defaults_to_builtin_lists() {
        let broker = make_broker(&["big-brain"], "big-brain");
        assert_eq!(
            broker.tool_allowlist(),
            READONLY_CONSULT_TOOLS
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>()
        );

        let cfg = config::ConsultConfig {
            big_brain_access: config::ConsultAccess::WorkspaceWrite,
            ..config::ConsultConfig::default()
        };
        let broker = Broker::new(
            Weak::new(),
            Arc::new(cfg),
            "big-brain".to_string(),
            HashSet::from(["big-brain".to_string()]),
        );
        assert_eq!(
            broker.tool_allowlist(),
            WRITE_CONSULT_TOOLS
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>()
        );
    }

    /// F-27: an operator-configured write list is honored verbatim — the
    /// main mutation surface (`edit`/`write`) becomes reachable under
    /// `workspace_write`.
    #[test]
    fn tool_allowlist_honors_configured_write_list() {
        let cfg = config::ConsultConfig {
            big_brain_access: config::ConsultAccess::WorkspaceWrite,
            big_brain_write_tools: Some(vec![
                "read".to_string(),
                "edit".to_string(),
                "write".to_string(),
            ]),
            ..config::ConsultConfig::default()
        };
        let broker = Broker::new(
            Weak::new(),
            Arc::new(cfg),
            "big-brain".to_string(),
            HashSet::from(["big-brain".to_string()]),
        );
        assert_eq!(
            broker.tool_allowlist(),
            vec!["read".to_string(), "edit".to_string(), "write".to_string()]
        );
    }

    /// F-27 defense in depth: even if a config list carries `consult` (e.g.
    /// validation bypassed), the broker filters it — one level only is a use-
    /// time invariant, not just a load-time check.
    #[test]
    fn tool_allowlist_filters_recursion_tools_at_use_time() {
        let cfg = config::ConsultConfig {
            big_brain_access: config::ConsultAccess::WorkspaceWrite,
            big_brain_write_tools: Some(vec![
                "read".to_string(),
                "edit".to_string(),
                "consult".to_string(),
                "swarm_apply".to_string(),
            ]),
            ..config::ConsultConfig::default()
        };
        let broker = Broker::new(
            Weak::new(),
            Arc::new(cfg),
            "big-brain".to_string(),
            HashSet::from(["big-brain".to_string()]),
        );
        assert_eq!(
            broker.tool_allowlist(),
            vec!["read".to_string(), "edit".to_string()]
        );
    }

    #[test]
    fn write_allowlist_includes_workspace_patch() {
        assert!(WRITE_CONSULT_TOOLS.contains(&"workspace_patch"));
        assert!(!READONLY_CONSULT_TOOLS.contains(&"workspace_patch"));
    }

    #[test]
    fn access_derives_from_config() {
        let mut cfg = config::ConsultConfig::default();
        assert_eq!(
            Broker::new(
                Weak::new(),
                Arc::new(cfg.clone()),
                "b".into(),
                HashSet::new()
            )
            .access(),
            ConsultAccess::ReadOnly
        );
        cfg.big_brain_access = config::ConsultAccess::WorkspaceWrite;
        assert_eq!(
            Broker::new(Weak::new(), Arc::new(cfg), "b".into(), HashSet::new()).access(),
            ConsultAccess::WorkspaceWrite
        );
    }

    /// Build a broker with a per-turn consult cap set. The pool is never
    /// upgraded in these tests — `charge_budget` touches only the ledger, never
    /// the pool.
    fn make_budget_broker(max_per_turn: usize) -> Broker {
        let cfg = config::ConsultConfig {
            max_per_turn: Some(max_per_turn),
            ..config::ConsultConfig::default()
        };
        Broker::new(
            Weak::new(),
            Arc::new(cfg),
            "big-brain".to_string(),
            HashSet::from(["big-brain".to_string()]),
        )
    }

    /// `turn_budget` is the operator-facing read of the live ledger: present
    /// only when the cap is set and the run has charged at least once, with
    /// the same used/max/remaining the model's footer carries.
    #[test]
    fn turn_budget_reads_the_live_ledger() {
        let broker = make_budget_broker(3);
        assert!(broker.turn_budget("run-1").is_none(), "not yet charged");
        let _ = broker.charge_budget(Some("run-1"), "q1").unwrap();
        let budget = broker.turn_budget("run-1").expect("charged ledger");
        assert_eq!((budget.used, budget.max, budget.remaining), (1, 3, 2));
        let _ = broker.charge_budget(Some("run-1"), "q2").unwrap();
        let budget = broker.turn_budget("run-1").expect("charged twice");
        assert_eq!((budget.used, budget.max, budget.remaining), (2, 3, 1));
        assert!(broker.turn_budget("other-run").is_none(), "unknown run");
    }

    /// Uncapped brokers never report a budget — the unlimited default is
    /// inert on operator surfaces, same as on the model footer.
    #[test]
    fn turn_budget_none_when_uncapped() {
        // Explicitly uncapped brokers never report a budget — the opt-out
        // stays inert on operator surfaces, same as on the model footer.
        let cfg = config::ConsultConfig {
            max_per_turn: None,
            ..config::ConsultConfig::default()
        };
        let broker = Broker::new(
            Weak::new(),
            Arc::new(cfg),
            "big-brain".to_string(),
            HashSet::from(["big-brain".to_string()]),
        );
        let _ = broker.charge_budget(Some("run-1"), "q1").unwrap();
        assert!(broker.turn_budget("run-1").is_none());
    }

    #[test]
    fn charge_budget_unlimited_when_cap_unset() {
        // An EXPLICITLY unset cap (`max_per_turn: None`) is unlimited.
        // charge_budget returns None (no budget to stamp) and never errors,
        // even for the same question repeated. (The default is now bounded —
        // see the config crate's bounded-by-default tests.)
        let cfg = config::ConsultConfig {
            max_per_turn: None,
            ..config::ConsultConfig::default()
        };
        let broker = Broker::new(
            Weak::new(),
            Arc::new(cfg),
            "big-brain".to_string(),
            HashSet::from(["big-brain".to_string()]),
        );
        let b1 = broker
            .charge_budget(Some("run-1"), "same question")
            .unwrap();
        let b2 = broker
            .charge_budget(Some("run-1"), "same question")
            .unwrap();
        assert!(b1.is_none(), "unlimited broker returns None budget");
        assert!(b2.is_none(), "unlimited broker never dedups or caps");
    }

    #[test]
    fn charge_budget_unlimited_when_run_id_none() {
        // Even with a cap set, a missing run_id (outside OxLoop) skips
        // enforcement — the broker can't key a ledger without a run id.
        let broker = make_budget_broker(2);
        let b = broker.charge_budget(None, "anything").unwrap();
        assert!(b.is_none(), "None run_id is treated as unlimited");
    }

    #[test]
    fn charge_budget_counts_down_and_caps() {
        // cap = 2: first two consults charge (remaining 1, then 0); the third
        // is refused with a budget-exhausted error.
        let broker = make_budget_broker(2);
        let b1 = broker.charge_budget(Some("run-1"), "q1").unwrap().unwrap();
        assert_eq!((b1.used, b1.remaining), (1, 1));
        let b2 = broker.charge_budget(Some("run-1"), "q2").unwrap().unwrap();
        assert_eq!((b2.used, b2.remaining), (2, 0));
        let err = broker.charge_budget(Some("run-1"), "q3").unwrap_err();
        assert!(
            err.to_string().contains("budget exhausted"),
            "third consult must be refused: {err}"
        );
        assert!(err.to_string().contains("2/2"), "error reports the count");
    }

    #[test]
    fn charge_budget_dedups_identical_questions() {
        // The same question asked twice in one turn is refused as a duplicate,
        // and does NOT consume the budget (the Small Brain already has that
        // answer).
        let broker = make_budget_broker(3);
        let b1 = broker
            .charge_budget(Some("run-1"), "How do I retry?")
            .unwrap()
            .unwrap();
        assert_eq!(b1.used, 1);
        let err = broker
            .charge_budget(Some("run-1"), "How do I retry?")
            .unwrap_err();
        assert!(
            err.to_string().contains("already asked"),
            "duplicate must be refused: {err}"
        );
        // A genuinely different question still charges (and at used=2, not 3 —
        // the duplicate didn't consume a slot).
        let b2 = broker
            .charge_budget(Some("run-1"), "different q")
            .unwrap()
            .unwrap();
        assert_eq!(b2.used, 2, "duplicate must not have consumed the budget");
    }

    #[test]
    fn charge_budget_dedups_with_trivial_formatting_differences() {
        // Case-folding + whitespace collapse: the dedup catches a re-ask that
        // differs only by capitalization or extra spacing.
        let broker = make_budget_broker(3);
        let _ = broker
            .charge_budget(Some("run-1"), "How should I structure the retry loop?")
            .unwrap();
        let err = broker
            .charge_budget(
                Some("run-1"),
                "  how   SHOULD I structure the retry loop?  ",
            )
            .unwrap_err();
        assert!(
            err.to_string().contains("already asked"),
            "formatting-only re-ask must be deduped: {err}"
        );
    }

    #[test]
    fn charge_budget_ledger_resets_per_run_id() {
        // Each OxLoop turn gets a fresh run_id → a fresh ledger. A question
        // asked in run-1 is NOT a duplicate in run-2, and the budget restarts.
        let broker = make_budget_broker(1);
        let b1 = broker
            .charge_budget(Some("run-1"), "same q")
            .unwrap()
            .unwrap();
        assert_eq!(b1.remaining, 0);
        // run-2 is a new turn: same question is allowed, budget is fresh.
        let b2 = broker
            .charge_budget(Some("run-2"), "same q")
            .unwrap()
            .unwrap();
        assert_eq!(b2.used, 1);
        assert_eq!(b2.remaining, 0);
    }

    #[test]
    fn charge_budget_rolls_back_dedup_on_cap_exhaustion() {
        // When the cap is exhausted, the just-inserted question fingerprint is
        // rolled back so a re-ask in a future turn isn't falsely treated as a
        // duplicate of a question that was never actually answered.
        let broker = make_budget_broker(1);
        let _ = broker.charge_budget(Some("run-1"), "answered q").unwrap();
        // This one hits the cap (used=1 == max=1) and must roll back its
        // fingerprint.
        let _ = broker.charge_budget(Some("run-1"), "capped q").unwrap_err();
        // Next turn (new run id): "capped q" is NOT a duplicate.
        let b = broker
            .charge_budget(Some("run-2"), "capped q")
            .unwrap()
            .unwrap();
        assert_eq!(b.used, 1, "rolled-back question charges cleanly next turn");
    }

    /// F-29 regression: when the ledger map crosses the cap, the eviction must
    /// drop only stale entries — a charge by one turn can never wipe another
    /// live turn's dedup set or budget. The old blanket retain failed exactly
    /// this: at 65 entries every other ledger vanished, so `run-40`'s re-ask
    /// charged fresh instead of deduping, and `run-1`'s cap reset.
    #[test]
    fn charge_budget_never_evicts_other_live_ledgers_at_cap() {
        let broker = make_budget_broker(1);
        // 65 live turns, each charging once against its own cap=1.
        for i in 0..65 {
            let run_id = format!("run-{i}");
            let b = broker
                .charge_budget(Some(&run_id), &format!("question {i}"))
                .unwrap()
                .unwrap();
            assert_eq!((b.used, b.remaining), (1, 0));
        }
        // run-40's ledger survived every sweep: the identical question is a
        // duplicate (its asked set is intact)...
        let err = broker
            .charge_budget(Some("run-40"), "question 40")
            .unwrap_err();
        assert!(
            err.to_string().contains("already asked"),
            "a live turn's dedup set must survive the cap sweep: {err}"
        );
        // ...and run-1's cap is still exhausted (its used count survived).
        let err = broker
            .charge_budget(Some("run-1"), "a fresh question")
            .unwrap_err();
        assert!(
            err.to_string().contains("budget exhausted"),
            "a live turn's budget must survive the cap sweep: {err}"
        );
    }

    /// The eviction predicate: past the cap, only entries idle longer than
    /// LEDGER_STALENESS are dropped — fresh entries and the current caller's
    /// entry are always kept.
    #[test]
    fn retain_stale_ledgers_drops_only_stale_entries() {
        let now = std::time::Instant::now();
        let stale = now
            .checked_sub(std::time::Duration::from_secs(2 * 60 * 60))
            .unwrap();
        let fresh = now.checked_sub(std::time::Duration::from_secs(60)).unwrap();

        let mut state = HashMap::new();
        for (run_id, last_touched) in [
            ("stale-a", stale),
            ("stale-b", stale),
            ("fresh-a", fresh),
            ("fresh-b", fresh),
            ("current", stale), // the current caller, even if idle an hour
        ] {
            state.insert(
                run_id.to_string(),
                ConsultLedger {
                    asked: HashSet::new(),
                    used: 0,
                    last_touched,
                },
            );
        }

        retain_stale_ledgers(&mut state, now, "current");

        let ids = state.keys().cloned().collect::<Vec<_>>();
        assert!(ids.contains(&"fresh-a".to_string()), "fresh kept");
        assert!(ids.contains(&"fresh-b".to_string()), "fresh kept");
        assert!(ids.contains(&"current".to_string()), "current always kept");
        assert!(!ids.contains(&"stale-a".to_string()), "stale dropped");
        assert!(!ids.contains(&"stale-b".to_string()), "stale dropped");
    }

    /// Two turns charging interleaved (the concurrent-pair shape) keep fully
    /// independent budgets and dedup sets — no cross-talk at the cap.
    #[test]
    fn interleaved_turns_keep_independent_budgets() {
        let broker = make_budget_broker(2);
        // Turn A: question a1 charges, a1 re-asks dedup.
        let b = broker.charge_budget(Some("run-a"), "a1").unwrap().unwrap();
        assert_eq!(b.used, 1);
        let err = broker.charge_budget(Some("run-a"), "a1").unwrap_err();
        assert!(err.to_string().contains("already asked"));
        // Turn B interleaves: its own budget starts at 1 (untouched by A).
        let b = broker.charge_budget(Some("run-b"), "b1").unwrap().unwrap();
        assert_eq!(b.used, 1);
        // A's second consult charges at 2 (B's charge didn't reset it).
        let b = broker.charge_budget(Some("run-a"), "a2").unwrap().unwrap();
        assert_eq!((b.used, b.remaining), (2, 0));
        // B's second consult charges at 2.
        let b = broker.charge_budget(Some("run-b"), "b2").unwrap().unwrap();
        assert_eq!((b.used, b.remaining), (2, 0));
        // Both turns now refuse a third consult independently.
        let err = broker.charge_budget(Some("run-a"), "a3").unwrap_err();
        assert!(err.to_string().contains("budget exhausted"));
        let err = broker.charge_budget(Some("run-b"), "b3").unwrap_err();
        assert!(err.to_string().contains("budget exhausted"));
    }

    // ------------------------------------------------------------------
    // F-23: supervisor finalization on every exit path.
    //
    // The host supervisor's contract (`runtime::supervisor`): `remove`
    // refuses non-terminal runs. These tests use a mock that enforces the
    // same contract, so a finalize that skips the terminal transition can
    // only fail the test — the leak is observable, not just asserted.
    // ------------------------------------------------------------------

    /// A minimal [`RunSupervisor`] test double enforcing the pieces of the
    /// host contract the finalize paths touch: `remove` refuses non-terminal
    /// runs, `cancellation_token` returns a token the test can observe, and
    /// every transition/removal is recorded for assertion.
    #[derive(Debug)]
    struct MockSupervisor {
        runs: std::sync::Mutex<HashMap<String, RunStatus>>,
        transitions: std::sync::Mutex<Vec<(String, RunStatus)>>,
        removed: std::sync::Mutex<Vec<String>>,
        token: tokio_util::sync::CancellationToken,
    }

    impl MockSupervisor {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                runs: std::sync::Mutex::new(HashMap::new()),
                transitions: std::sync::Mutex::new(Vec::new()),
                removed: std::sync::Mutex::new(Vec::new()),
                token: tokio_util::sync::CancellationToken::new(),
            })
        }

        fn status(&self, run_id: &str) -> Option<RunStatus> {
            self.runs.lock().unwrap().get(run_id).copied()
        }
    }

    #[async_trait]
    impl RunSupervisor for MockSupervisor {
        async fn register(&self, ticket: RunTicket) -> Result<()> {
            self.runs
                .lock()
                .unwrap()
                .insert(ticket.run_id, RunStatus::Queued);
            Ok(())
        }

        async fn transition(&self, run_id: &str, status: RunStatus) -> Result<()> {
            let mut runs = self.runs.lock().unwrap();
            let current = runs
                .get_mut(run_id)
                .ok_or_else(|| Error::Agent(format!("run {run_id} is not registered")))?;
            if current.is_terminal() {
                return Err(Error::Agent(format!("run {run_id} is already terminal")));
            }
            *current = status;
            self.transitions
                .lock()
                .unwrap()
                .push((run_id.to_string(), status));
            Ok(())
        }

        async fn cancel(&self, run_id: &str, _expected_generation: Option<u64>) -> Result<()> {
            if self.runs.lock().unwrap().contains_key(run_id) {
                self.token.cancel();
            }
            Ok(())
        }

        async fn pause(&self, _run_id: &str) -> Result<()> {
            Ok(())
        }

        async fn resume(&self, _run_id: &str) -> Result<()> {
            Ok(())
        }

        async fn pause_signal(&self, _run_id: &str) -> Option<shared::supervisor::RunPauseSignal> {
            None
        }

        async fn cancellation_token(
            &self,
            _run_id: &str,
        ) -> Option<tokio_util::sync::CancellationToken> {
            Some(self.token.clone())
        }

        async fn snapshot(&self, _run_id: &str) -> Result<Option<shared::supervisor::RunSnapshot>> {
            Ok(None)
        }

        async fn active_runs(&self) -> Result<Vec<shared::supervisor::RunSnapshot>> {
            Ok(Vec::new())
        }

        async fn session_runs(
            &self,
            _session_id: &str,
        ) -> Result<Vec<shared::supervisor::RunSnapshot>> {
            Ok(Vec::new())
        }

        async fn remove(&self, run_id: &str) -> Result<()> {
            let mut runs = self.runs.lock().unwrap();
            let Some(status) = runs.get(run_id).copied() else {
                return Ok(());
            };
            if !status.is_terminal() {
                return Err(Error::Agent(format!("run {run_id} is still active")));
            }
            runs.remove(run_id);
            self.removed.lock().unwrap().push(run_id.to_string());
            Ok(())
        }

        async fn drain(&self, _timeout: std::time::Duration) -> Result<usize> {
            Ok(0)
        }
    }

    async fn register_running(supervisor: &Arc<MockSupervisor>, run_id: &str) {
        let ticket = RunTicket {
            run_id: run_id.to_string(),
            session_id: Some("child-session".to_string()),
            kind: RunKind::Consult,
            parent_run_id: Some("parent-run".to_string()),
            generation_id: 1,
            created_at: chrono::Utc::now(),
        };
        // register → Running mirrors the broker's launch sequence.
        supervisor.register(ticket).await.unwrap();
        supervisor
            .transition(run_id, RunStatus::Running)
            .await
            .unwrap();
    }

    /// The timeout abort is the F-23 path: it must fire the child's bound
    /// cancellation token, transition to the terminal `TimedOut` status, and
    /// remove the entry — in that order, since `remove` only succeeds on
    /// terminal runs.
    #[tokio::test]
    async fn abort_timed_out_fires_token_transitions_and_removes() {
        let supervisor = MockSupervisor::new();
        register_running(&supervisor, "consult-1").await;

        let broker =
            make_broker(&["big-brain"], "big-brain").with_supervisor(supervisor.clone(), 1);
        broker
            .abort_timed_out_consult(&supervisor, "consult-1")
            .await;

        assert!(
            supervisor.token.is_cancelled(),
            "abort must fire the child's cancellation token"
        );
        assert_eq!(
            *supervisor.transitions.lock().unwrap(),
            vec![
                ("consult-1".to_string(), RunStatus::Running),
                ("consult-1".to_string(), RunStatus::TimedOut),
            ],
            "timeout must transition the entry to TimedOut"
        );
        assert_eq!(
            *supervisor.removed.lock().unwrap(),
            vec!["consult-1".to_string()],
            "entry must be removed — remove only succeeds on terminal runs"
        );
        assert_eq!(supervisor.status("consult-1"), None);
    }

    /// The consult child's first provider call can hang without returning,
    /// and an inline `timeout(seconds, run_fut)` sits past
    /// its 600s bound for 21+ minutes. The deadline must be observed by the
    /// caller's own timer even when the child stops making progress, and expiry
    /// must leave the caller free to hard-abort the wedged child — observed
    /// here via a Drop guard inside a child that never yields.
    #[tokio::test]
    async fn deadline_expires_against_a_child_that_never_yields() {
        struct DropFlag(Arc<std::sync::atomic::AtomicBool>);
        impl Drop for DropFlag {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = DropFlag(Arc::clone(&dropped));
        // Parks forever: nothing ever sends on `rx`, and the future yields
        // only on the receive — the shape of a provider call that never comes
        // back and never errors.
        let (_tx, rx) = tokio::sync::oneshot::channel::<()>();
        let child = async move {
            let _flag = flag;
            let _ = rx.await;
        };
        let mut task = tokio::spawn(child);

        assert!(
            matches!(
                raced_against_deadline(1, &mut task).await,
                ChildRaced::Expired
            ),
            "the caller's deadline must win against a child that never yields"
        );

        task.abort();
        // Give the runtime a tick to process the abort and drop the child.
        tokio::task::yield_now().await;
        assert!(
            dropped.load(std::sync::atomic::Ordering::SeqCst),
            "expiry followed by abort must drop the wedged child future"
        );
    }

    /// A child that finishes inside the window passes its output through.
    #[tokio::test]
    async fn deadline_passes_a_finished_child_through() {
        let mut task = tokio::spawn(async { 42u8 });
        match raced_against_deadline(600, &mut task).await {
            ChildRaced::Finished(inner) => assert_eq!(inner.unwrap(), 42),
            ChildRaced::Expired => panic!("a finished child must not read as expired"),
        }
    }

    /// The completed exit finalizes to `Completed` + remove.
    #[tokio::test]
    async fn finalize_finished_maps_completed_and_removes() {
        let supervisor = MockSupervisor::new();
        register_running(&supervisor, "consult-1").await;

        let mut trajectory = agent::TrajectoryRecord::new(
            "child-session".to_string(),
            "consult",
            None,
            "how do I retry?",
            "big-brain-model",
            None,
        );
        trajectory.status = "completed".to_string();
        let result: Result<ConsultResult> =
            Ok(build_consult_result(&trajectory, "big-brain", Vec::new()));

        let broker =
            make_broker(&["big-brain"], "big-brain").with_supervisor(supervisor.clone(), 1);
        broker
            .finalize_finished_consult(&supervisor, "consult-1", &result)
            .await;

        assert!(
            supervisor
                .transitions
                .lock()
                .unwrap()
                .contains(&("consult-1".to_string(), RunStatus::Completed)),
            "completed consult must transition to Completed"
        );
        assert_eq!(
            *supervisor.removed.lock().unwrap(),
            vec!["consult-1".to_string()]
        );
    }

    /// The failed exit finalizes to `Failed` + remove (a failed reach-up still
    /// consumed its budget, but the supervisor entry must not leak).
    #[tokio::test]
    async fn finalize_finished_maps_failed_and_removes() {
        let supervisor = MockSupervisor::new();
        register_running(&supervisor, "consult-1").await;

        let result: Result<ConsultResult> = Ok(build_failed_consult_result(
            "child-session",
            "big-brain",
            &shared::error::Error::Agent("boom".to_string()),
        ));

        let broker =
            make_broker(&["big-brain"], "big-brain").with_supervisor(supervisor.clone(), 1);
        broker
            .finalize_finished_consult(&supervisor, "consult-1", &result)
            .await;

        assert!(
            supervisor
                .transitions
                .lock()
                .unwrap()
                .contains(&("consult-1".to_string(), RunStatus::Failed)),
            "failed consult must transition to Failed"
        );
        assert_eq!(
            *supervisor.removed.lock().unwrap(),
            vec!["consult-1".to_string()]
        );
    }

    /// Pin the mock to the host contract the tests rely on: a non-terminal
    /// run is refused by `remove`. If this ever loosens, the finalize tests
    /// above stop proving the F-23 fix.
    #[tokio::test]
    async fn mock_remove_refuses_non_terminal_runs() {
        let supervisor = MockSupervisor::new();
        register_running(&supervisor, "consult-1").await;
        assert!(
            supervisor.remove("consult-1").await.is_err(),
            "non-terminal remove must be refused (host contract)"
        );
        assert!(supervisor.status("consult-1").is_some());
    }

    /// F-28: the fallback note must name the wrong-repo risk so the Small
    /// Brain (and the operator reading the tool cell) verifies the guidance.
    #[test]
    fn workspace_fallback_note_names_the_profile_workspace_risk() {
        let note = workspace_fallback_note();
        assert!(
            note.contains("no project root"),
            "note must state the trigger: {note}"
        );
        assert!(
            note.contains("profile workspace"),
            "note must name the fallback: {note}"
        );
        assert!(
            note.contains("Verify the guidance"),
            "note must tell the Small Brain what to do: {note}"
        );
    }

    /// F-28: the error note must carry the underlying error so the reason is
    /// visible, not just the symptom.
    #[test]
    fn workspace_error_note_names_the_error() {
        let error = shared::error::Error::Agent("Unknown agent 'stale-brain'".to_string());
        let note = workspace_error_note(&error);
        assert!(note.contains("resolution failed"), "{note}");
        assert!(note.contains("Unknown agent 'stale-brain'"), "{note}");
        assert!(note.contains("profile workspace"), "{note}");
    }

    // ------------------------------------------------------------------
    // P1.5: the consult failover walk. The pool-touching paths can't run
    // without a live AgentPool, so the walk's ordering contract — the only
    // decision the broker owns — is pinned as a pure function.
    // ------------------------------------------------------------------

    #[test]
    fn local_attempt_errors_do_not_penalize_a_provider() {
        let breaker = shared::failover::FailoverBreaker::default();
        let profiles = vec!["big".to_owned()];
        for error in [
            Error::Agent("create session".into()),
            Error::Agent("register ticket".into()),
            Error::Agent("policy".into()),
            Error::Agent("child task panicked".into()),
            Error::Llm("HTTP error: 429: usage_limit_exceeded".into()),
        ] {
            let diagnostic = error.to_string();
            let failure = FailedAttempt::local(error);
            let attempt: std::result::Result<ConsultResult, FailedAttempt> = Err(failure);
            observe_consult_result(&breaker, &attempt);
            let failed = match attempt {
                Err(failure) => failure,
                Ok(_) => panic!("a local setup failure must not become a consult result"),
            };
            assert_eq!(failed.error.to_string(), diagnostic);
            assert!(!breaker.is_quota_parked("big", chrono::Utc::now()));
            assert!(breaker.order(&profiles).1.is_empty(), "{diagnostic}");
        }
        let failure = FailedAttempt {
            child_session: "child".into(),
            error: Error::Llm("HTTP error: 503".into()),
        };
        // A wrapped dispatch error cannot identify which profile the fleet tried.
        observe_consult_result(&breaker, &Err(failure));
        assert!(breaker.order(&profiles).1.is_empty());
    }

    /// L2b: a consult that returns a non-completed result (timeout, exhausted
    /// iterations, failure) still returns through `Ok` so the Small Brain sees
    /// the diagnostic, but it is not a health success. Only a completed
    /// consult clears the breaker and marks the profile a recent winner.
    #[test]
    fn non_completed_result_does_not_clear_failure_history_or_promote_the_target() {
        let ladder = vec!["healthy-big".to_string(), "hung-big".to_string()];
        for status in [
            shared::consult::ConsultStatus::Timeout,
            shared::consult::ConsultStatus::MaxIterations,
            shared::consult::ConsultStatus::Failed,
        ] {
            let breaker = shared::failover::FailoverBreaker::default();
            breaker.record_failure("hung-big");
            let mut result = crate::result::build_timeout_consult_result("child", "hung-big", 5);
            result.status = status.clone();
            observe_consult_result(&breaker, &Ok(result));
            let (ordered, demoted) = breaker.order(&ladder);
            assert_eq!(ordered, ladder, "{status:?}: the Big stays demoted");
            assert_eq!(demoted, vec!["hung-big".to_string()], "{status:?}");
            let (_, promoted) = breaker.promote_recent_success(&ladder);
            assert_eq!(promoted, None, "{status:?}: not a recent success");
        }

        // Positive control: a completed consult clears the demotion and is
        // promoted once as the recent winner.
        let breaker = shared::failover::FailoverBreaker::default();
        breaker.record_failure("hung-big");
        let mut completed = crate::result::build_timeout_consult_result("child", "hung-big", 5);
        completed.status = shared::consult::ConsultStatus::Completed;
        observe_consult_result(&breaker, &Ok(completed));
        let (ordered, demoted) = breaker.order(&ladder);
        assert!(demoted.is_empty());
        assert_eq!(ordered, ladder);
        let (_, promoted) = breaker.promote_recent_success(&ladder);
        assert_eq!(promoted, Some("hung-big".to_string()));
    }

    #[test]
    fn completed_result_credits_the_responder_not_the_requested_label() {
        let breaker = shared::failover::FailoverBreaker::default();
        let ladder = vec!["requested-big".to_string(), "actual-big".to_string()];
        let mut result = crate::result::build_timeout_consult_result("child", "actual-big", 5);
        result.status = shared::consult::ConsultStatus::Completed;
        observe_consult_result(&breaker, &Ok::<_, FailedAttempt>(result));
        let (_, promoted) = breaker.promote_recent_success(&ladder);
        assert_eq!(promoted, Some("actual-big".to_string()));
        assert_ne!(promoted, Some("requested-big".to_string()));
    }

    #[test]
    fn the_walk_ladder_is_breaker_ordered_with_the_requested_target_leading() {
        // Mirror of the walk's ordering: the requested target leads and only
        // the tail reorders. A tail profile the breaker demoted moves behind
        // the healthy ones — a hard-dead Big is not re-paid its timeout bill
        // before a live one is tried — while the requested Big answers first
        // even when it is the one tripped. Local breaker: the process-wide one
        // is shared with every other test in this binary.
        let breaker = shared::failover::FailoverBreaker::default();
        breaker.record_failure("alpha-big");
        let candidates = failover_candidates(
            Some("mid-big"),
            "unused",
            &HashSet::from([
                "zeta-big".to_string(),
                "alpha-big".to_string(),
                "mid-big".to_string(),
            ]),
        );
        let lead = candidates.first().expect("never empty").clone();
        let ordered = walk_order(&breaker, &candidates, &lead);
        let (_, demoted) = breaker.order(&candidates[1..]);
        assert_eq!(
            ordered,
            vec![
                "mid-big".to_string(),
                "zeta-big".to_string(),
                "alpha-big".to_string()
            ],
            "a tripped tail Big moves behind the healthy ones"
        );
        assert_eq!(demoted, vec!["alpha-big".to_string()]);

        // The requested Big is the tripped one: it still leads — an explicit
        // pick outranks health bookkeeping — and the tail keeps its own order.
        breaker.record_failure("mid-big");
        let lead = candidates.first().expect("never empty").clone();
        let ordered = walk_order(&breaker, &candidates, &lead);
        assert_eq!(
            ordered,
            vec![
                "mid-big".to_string(),
                "zeta-big".to_string(),
                "alpha-big".to_string()
            ],
            "health bookkeeping never demotes the requested target"
        );
    }

    #[test]
    fn walk_order_re_resolves_the_tail_every_round() {
        // L2a: the ladder is not frozen at round 1. A Big that dies in round
        // one is demoted for round two; a Big that recovers is promoted back
        // ahead; the explicit lead never moves.
        let breaker = shared::failover::FailoverBreaker::default();
        let candidates = vec![
            "lead-big".to_string(),
            "alpha-big".to_string(),
            "beta-big".to_string(),
        ];
        assert_eq!(walk_order(&breaker, &candidates, "lead-big"), candidates);
        breaker.record_failure("alpha-big");
        assert_eq!(
            walk_order(&breaker, &candidates, "lead-big"),
            vec![
                "lead-big".to_string(),
                "beta-big".to_string(),
                "alpha-big".to_string()
            ],
            "round two moves the tripped tail Big behind the healthy one"
        );
        breaker.record_success("alpha-big");
        assert_eq!(
            walk_order(&breaker, &candidates, "lead-big"),
            vec![
                "lead-big".to_string(),
                "alpha-big".to_string(),
                "beta-big".to_string()
            ],
            "a recovered Big is promoted back ahead"
        );
        breaker.record_failure("lead-big");
        let order = walk_order(&breaker, &candidates, "lead-big");
        assert_eq!(order[0], "lead-big", "the explicit target still leads");
    }

    #[test]
    fn failover_candidates_walk_requested_then_sorted_rest() {
        let bigs = HashSet::from([
            "zeta-big".to_string(),
            "alpha-big".to_string(),
            "mid-big".to_string(),
        ]);
        let candidates = failover_candidates(Some("mid-big"), "unused", &bigs);
        assert_eq!(
            candidates,
            vec![
                "mid-big".to_string(),
                "alpha-big".to_string(),
                "zeta-big".to_string()
            ],
            "the requested target answers first; the walk is sorted"
        );
    }

    #[test]
    fn failover_candidates_default_first_when_unrequested() {
        let bigs = HashSet::from(["b".to_string(), "a".to_string()]);
        let candidates = failover_candidates(None, "b", &bigs);
        assert_eq!(candidates, vec!["b".to_string(), "a".to_string()]);
    }

    #[test]
    fn failover_candidates_single_big_walks_one() {
        let bigs = HashSet::from(["only-big".to_string()]);
        assert_eq!(
            failover_candidates(None, "only-big", &bigs),
            vec!["only-big".to_string()],
            "no second Big means no walk"
        );
    }
}
