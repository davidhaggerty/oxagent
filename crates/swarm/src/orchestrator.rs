//! [`PoolOrchestrator`] — the single [`SwarmOrchestrator`] impl.
//!
//! Held by Big-Brain agents via `ToolContext::orchestrator`. Calls back into
//! the [`AgentPool`] over a [`Weak`] handle so the pool -> agent -> orchestrator
//! -> pool reference cycle does not leak (the orchestrator never keeps the pool
//! alive on its own; it upgrades at call time and fails clearly if the pool has
//! been dropped).
//!
//! [`AgentPool`]: ../../agent/fleet/struct.AgentPool.html

use std::collections::HashSet;
use std::sync::{Arc, Mutex, Weak};

use agent::AgentPool;
use async_trait::async_trait;
use shared::error::{Error, Result};
use shared::supervisor::{RunKind, RunStatus, RunSupervisor, RunTicket};
use shared::swarm::{
    child_session_title, ChildSeatKind, GrubRunResult, SwarmEventSink, SwarmPhase,
    SwarmProgressEvent, SwarmRunContext, SwarmSpawnRequest, SwarmSpawnTask, SwarmTaskAccess,
};
use tools::{SwarmOrchestrator, WaveChannel};

use crate::background::BackgroundState;
use crate::channel::SharedWaveChannel;
use crate::flow::{FlowTuning, SwarmFlow};
use crate::result::{
    build_failed_grub_run_result, build_grub_run_result, changed_files_in, enrich_child_receipt,
};
use crate::roster::{ChildStart, LiveRoster};

/// Builtin tools a small-Brain (Grug) child is allowed to use when mutating.
/// Mirrors the benchmark allowlist minus the delegation tools — a child must
/// not recurse without bounds. `todo` is pure bookkeeping (not a mutation, no
/// approval gate): a child handed a multi-step task can self-organize with a
/// checklist, and the runner's completion-gate machinery engages so it cannot
/// declare done with open items.
///
/// **Cache invariant (Phase 5, docs/grug-swarm.md):** the tool
/// surface feeds the provider's cached prefix, so every child of a wave must
/// serialize the SAME list — the only per-child variation (worktree path,
/// task text) lives in the task message or the post-history workspace_state
/// tail, never in the stable brief or the `tools` array. Build surfaces only
/// through [`child_tool_surface`], never inline.
const CHILD_BUILTIN_TOOLS: &[&str] = &[
    "read",
    "grep",
    "glob",
    "workspace_patch",
    "apply_patch",
    "process_exec",
    // A child may launch a background job, so it must be able to collect or
    // kill one — the allowlist carried `process_exec` alone and left a live
    // job reachable only by ending the run.
    "process_control",
    "skill_load",
    "todo",
    // Context tools: a long child run (a real worktree, a big repo) hits
    // pressure with no way to see its budget or compact on demand.
    "get_context_remaining",
    "compact_context",
    // The repo index. A child's task is bounded but the tree it reads is the
    // whole repository: without the index a small model answers "where is X
    // written" by walking `grep`/`read` until the budget runs out. Gating is
    // the registration seam — `[agent.loop] repo_index` decides whether the
    // generation catalog carries them, so the entries are inert when the flag
    // is off and the child's session is not a git workspace (the runner's
    // surface gate).
    "repo_context",
    "repo_symbols",
    "repo_map",
    "web_search",
    "web_fetch",
];

/// What a direct-write seat adds on top of [`CHILD_BUILTIN_TOOLS`]: the
/// ordinary editing pair.
///
/// A `workspace_write` seat works on its own worktree, so its output is a
/// captured diff the planner applies — the patch pair is the shape that
/// captures cleanly. A direct-write seat is the other shape entirely: it edits
/// the parent's REAL tree, there is nothing to capture and nothing to apply,
/// and it IS the final editor of the files the planner reviews. Handing it
/// patch-only editing costs a hunk of context per change and a retry per stale
/// hunk, so it gets the pair chat edits with.
const DIRECT_WRITE_EXTRA_TOOLS: &[&str] = &["edit", "write"];

/// Read-only builtin tools for read-only (`access: "read_only"`) investigation
/// children. They must not mutate, so mutation tools are dropped. The web
/// tools ride the surface: both are read-only, and the "gating" is the
/// registration seam — the generation catalog only carries them when enabled
/// (`[web_search]` for search, the tools config for `web_fetch`), so the
/// extra allowlist entries are inert when the features are off (the catalog
/// filter never matches an unregistered tool). A research child WITHOUT
/// sanctioned fetch improvises `curl` through `process_exec` — one approval
/// per call under `workspace`, and raw-shell egress where the in-process
/// fetch would have needed none.
///
/// `todo` rides this tier too: it is bookkeeping, not a mutation, and an
/// investigation that cannot track its own sub-questions drifts. So do the
/// context tools, `process_control`, and the repo index — the same reach
/// argument as the mutating tier, and none of them touch the workspace. The
/// index matters most here: this is the seat whose whole job is answering
/// "where is this written", and a small model with only `grep` spends its
/// budget walking a multi-crate tree one text match at a time.
const INVESTIGATE_BUILTIN_TOOLS: &[&str] = &[
    "read",
    "grep",
    "glob",
    "process_exec",
    "process_control",
    "skill_load",
    "todo",
    "get_context_remaining",
    "compact_context",
    "repo_context",
    "repo_symbols",
    "repo_map",
    "web_search",
    "web_fetch",
];

/// The builtin tools behind one seat: its tier list, plus the direct-write
/// additions. Both the wire surface and the scoped config's disabled-set
/// computation read this one function, so the two halves of a child's surface
/// can never disagree.
fn child_builtin_tools(read_only: bool, direct_write: bool) -> Vec<&'static str> {
    let mut builtin: Vec<&'static str> = if read_only {
        INVESTIGATE_BUILTIN_TOOLS.to_vec()
    } else {
        CHILD_BUILTIN_TOOLS.to_vec()
    };
    if direct_write && !read_only {
        builtin.extend_from_slice(DIRECT_WRITE_EXTRA_TOOLS);
    }
    builtin
}

/// The exact tool surface for one child: the seat's builtin list plus
/// `swarm_channel` when the wave board is wired. One builder so every child
/// of a wave serializes an identical wire `tools` array for identical inputs
/// — `stable_tool_surface` pins the array within a run, this pins it across
/// sibling children (whose provider prefix cache is shared through it). The
/// seat shape is a wave-level constant: wave seats are always
/// worktree-isolated, and a direct-write seat is solo-locked, so the array
/// never varies inside a wave.
fn child_tool_surface(read_only: bool, direct_write: bool, wave_channel: bool) -> Vec<String> {
    let mut allowed_tools: Vec<String> = child_builtin_tools(read_only, direct_write)
        .iter()
        .map(|name| (*name).to_string())
        .collect();
    if wave_channel {
        allowed_tools.push("swarm_channel".to_string());
    }
    allowed_tools
}

/// One resolved Grug agent type (P2): a named, described, optionally
/// restricted subagent definition. Sources, in resolution order (highest
/// wins): a workspace `.agents/agents/<name>/AGENT.md`, a user
/// `~/.agents/agents/<name>/AGENT.md`, the config `[grug_agents.named]`
/// table, then the built-ins (`explore` / `general`). A workspace definition
/// named `explore` shadows the built-in, exactly like skills.
#[derive(Debug, Clone)]
pub struct AgentType {
    pub name: String,
    pub description: String,
    /// Maximum access class calls may request — a PIN, not a default: an
    /// `explore`-class type called with `access: "workspace_write"` is a
    /// tool error, never a silent downgrade or an honored escalation.
    /// `None` = permissive (either access per call).
    pub access_pin: Option<shared::swarm::SwarmTaskAccess>,
    /// Optional Small-Brain profile pin. `None` rotates the session roster.
    pub model: Option<String>,
    /// Per-type tool allowlist — NARROWING only: the child surface is the
    /// access-tier list filtered to these, so a type can never elevate a
    /// tool its tier could not carry. Preserves the sibling cache
    /// invariant: every child of the same type serializes the identical
    /// `tools` array.
    pub tools: Vec<String>,
    /// The definition body — a role prelude on the child's task message.
    pub instructions: Option<String>,
}

/// The built-in defaults when no definition overrides them (the
/// `Explore` + general-purpose taxonomy).
pub fn built_in_agent_types() -> Vec<AgentType> {
    vec![
        AgentType {
            name: "explore".to_string(),
            description: "read-only investigation: search, read, report findings"
                .to_string(),
            access_pin: Some(shared::swarm::SwarmTaskAccess::ReadOnly),
            model: None,
            tools: Vec::new(),
            instructions: Some(
                "You are running as the 'explore' agent type: a read-only                  investigator. Search and read the repository, run read-only                  commands, and report concrete findings — file paths, symbols, \
                  line-level facts — in your final answer. Do not attempt changes;                  your seat is sandbox-clamped read-only."
                    .to_string(),
            ),
        },
        AgentType {
            name: "general".to_string(),
            description: "general-purpose delegation: any self-contained task; writes land in an isolated worktree"
                .to_string(),
            access_pin: None,
            model: None,
            tools: Vec::new(),
            instructions: Some(
                "You are running as the 'general' agent type: a self-contained \
                 worker. Complete the delegated task end to end with the tools                  available to your seat and report the outcome."
                    .to_string(),
            ),
        },
    ]
}

/// The orchestrator impl. One of these is constructed at launch (gateway or
/// CLI), wrapped in `Arc`, and handed to the pool's Big-Brain agents via
/// the runtime generation's immutable tool catalog and per-run bindings.
///
/// Unlike the old design (one process-wide orchestrator with a mutable
/// `Mutex<Option<SwarmRunContext>>` that was overwritten per launch), each
/// run gets its own orchestrator instance via [`for_run`](Self::for_run) with
/// an **immutable** context baked in at construction. Two concurrent swarms
/// on different sessions cannot clobber each other's run context.
///
pub struct PoolOrchestrator {
    /// Weak so the pool -> agent -> orchestrator -> pool arc does not leak.
    /// Upgraded on every `swarm_spawn` call.
    pool: Weak<AgentPool>,
    config: Arc<config::SwarmConfig>,
    /// Exact configured profile ids allowed to run children. Keeping this at
    /// the orchestration boundary prevents a Big Brain from delegating back to
    /// itself or to another planning model.
    small_brain_agents: Arc<HashSet<String>>,
    /// Bounds concurrent small-Brain runs and adapts that width under
    /// provider rate limiting — the F-SWARM-02 AIMD flow controller. Sized
    /// from the run's `worker_count` when a [`SwarmRunContext`] is provided;
    /// falls back to the config default so the orchestrator is usable before
    /// a run context is set.
    flow: Arc<SwarmFlow>,
    /// Optional progress sink. The gateway wires this so wave progress surfaces
    /// live to the UI; tests use a collecting sink. `None` in unit contexts.
    event_sink: Option<Arc<dyn SwarmEventSink>>,
    /// Optional activity sink for forwarding child tool/milestone events to
    /// the parent swarm UI. Wired by the gateway at launch; `None` in tests.
    activity_sink: Option<agent::ActivitySink>,
    supervisor: Option<Arc<dyn RunSupervisor>>,
    generation_id: u64,
    /// Per-run launch options, set at construction and immutable for the run's
    /// lifetime. Read via `run_context()`.
    run_context: SwarmRunContext,
    /// Per-workspace serial locks for the `apply_child` path, so concurrent
    /// tool applies (and any future in-process callers) can't race on the
    /// check-clean → cherry-pick window. Keyed by workspace path.
    apply_locks:
        Arc<Mutex<std::collections::HashMap<std::path::PathBuf, Arc<tokio::sync::Mutex<()>>>>>,
    /// Live-wave registry shared with the runtime's `SwarmFactory`, so the
    /// gateway's mid-run steering path can post an operator note onto the
    /// session's in-flight wave board (the steering × swarm join). `None` in
    /// unit contexts; set via [`Self::with_wave_registry`] by `for_run`.
    wave_registry: Option<Arc<crate::channel::WaveBoardRegistry>>,
    /// Cumulative child tokens spent by this run's waves so far — the child
    /// half of the `[swarm] max_total_tokens` gate. Each drained wave folds
    /// its results' totals in; the next wave's entry reads it. Shared across
    /// the per-child clones (which never write it) and reset per run.
    child_token_spend: Arc<std::sync::atomic::AtomicU64>,
    /// F-SWARM-13: completion stream + in-flight counter for this launch's
    /// background waves. Fresh per launch (`new`/`for_run`), shared by the
    /// per-child clones; the runner drains it through the
    /// `SwarmOrchestrator` seam.
    background: Arc<BackgroundState>,
    /// Every seat this launch spawned, with the exact task message it was
    /// given, the bounds the host enforces, and its recent activity — what
    /// `swarm_status` reads back to the planner. Shared by the per-child
    /// clones; fresh per launch.
    roster: Arc<LiveRoster>,
    /// P2: the config `[grug_agents]` section — the config-form type table
    /// plus the roster cascade defaults. `Empty` (the default in tests)
    /// resolves only built-ins and workspace/user file definitions.
    agent_types: Arc<config::GrugAgentsConfig>,
    /// Shared by both launch paths, including seats not persisted yet.
    child_high_water: Arc<Mutex<usize>>,
    /// Single-call roster rotation stays independent of wave width.
    next_subagent_index: Arc<std::sync::atomic::AtomicU64>,
    /// Live child cancellation handles, keyed by 1-based child index — the
    /// `swarm_steer { action: "stop" }` path. Each entry is that child run's
    /// own token (derived from the launch token, so an operator cancel still
    /// cascades); the guard in `run_child` removes it when the child returns,
    /// so a finished seat never answers a later stop. Fresh per run.
    child_cancels:
        Arc<Mutex<std::collections::HashMap<usize, tokio_util::sync::CancellationToken>>>,
    /// Whether this run's children ALSO acquire the process-wide AIMD
    /// controller ([`crate::flow::process_flow`]) on top of the launch's own
    /// width gate. Chat subagents opt in (concurrent sessions' children are
    /// one fleet against the provider account); benchmark cells and CLI
    /// runs keep the hermetic per-launch controller — a scored surface can
    /// never couple to whatever else the process is doing. Default `false`.
    process_flow: bool,
}

/// Registers one child run's cancellation handle for the run's lifetime and
/// removes it on the way out — a finished seat must never answer a later
/// `swarm_steer { action: "stop" }`, and the count a stop reports must be the
/// children it actually reached.
struct ChildCancelGuard {
    registry: Arc<Mutex<std::collections::HashMap<usize, tokio_util::sync::CancellationToken>>>,
    child_index: usize,
}

impl ChildCancelGuard {
    fn register(
        registry: Arc<Mutex<std::collections::HashMap<usize, tokio_util::sync::CancellationToken>>>,
        child_index: usize,
        token: tokio_util::sync::CancellationToken,
    ) -> Self {
        registry
            .lock()
            .expect("child cancel registry poisoned")
            .insert(child_index, token);
        Self {
            registry,
            child_index,
        }
    }
}

impl Drop for ChildCancelGuard {
    fn drop(&mut self) {
        self.registry
            .lock()
            .expect("child cancel registry poisoned")
            .remove(&self.child_index);
    }
}

/// The cancellation handle one seat's runner observes, and the watcher that
/// keeps the wave's own token reaching it.
///
/// The supervisor's per-run token is the handle every stop-by-run-id fires —
/// guarded Stop, the session cascade, a host abort — and it is the same seam
/// the child's pause signal rides. A child token derived from the wave alone
/// leaves those handles firing into nothing: the stop reports success while
/// the seat keeps running. The wave token still reaches the seat, through the
/// watcher below, so a superseded planner turn keeps stopping its children.
async fn seat_cancel_token(
    supervisor: Option<&Arc<dyn RunSupervisor>>,
    run_id: &str,
    wave: Option<&tokio_util::sync::CancellationToken>,
) -> tokio_util::sync::CancellationToken {
    let registered = match supervisor {
        Some(supervisor) => supervisor.cancellation_token(run_id).await,
        None => None,
    };
    let token = registered
        .or_else(|| wave.map(|parent| parent.child_token()))
        .unwrap_or_default();
    if let Some(parent) = wave {
        let parent = parent.clone();
        let seat = token.clone();
        tokio::spawn(async move {
            parent.cancelled().await;
            seat.cancel();
        });
    }
    token
}

// Where this child runs. A worktree seat is the isolated path (every
// wave child, every write child, every resume); the shared seat is a
// read-only `grug_agent` child on the parent's real workspace.
enum ChildSeat {
    Worktree(git::Worktree, git::CarriedChanges),
    /// Shared-tree read-only child: no worktree, nothing to capture,
    /// nothing to dispose, and the changed-file snapshot stays empty
    /// (the operator's uncommitted edits are not the child's changes).
    Shared,
    /// P2 direct-write child: edits the parent's REAL workspace with
    /// no capture and no worktree; the shadow-repo checkpoint pinned
    /// before spawn (held in `direct_write_checkpoint`, fn scope) is
    /// the rollback (`/undo` restores the whole edit set in one
    /// step) and the post-run diff against it is the child's
    /// changed-file set.
    DirectWrite,
}
/// Everything artifact capture reads about the finished child. Capturing
/// happens after the run completes and before the worktree is disposed, so
/// this is the whole of what the capture phase needs from `run_child`.
struct ChildCaptureInput<'a> {
    pool: &'a Arc<AgentPool>,
    request: &'a ChildRequest,
    seat: ChildSeat,
    resolved: &'a str,
    run_result: &'a Result<(String, agent::TrajectoryRecord)>,
    child_session: &'a String,
    direct_write_checkpoint: &'a Option<(git::ShadowRepo, String)>,
}

/// What artifact capture hands back to the teardown tail: the worktree
/// still to dispose, and the note to fold into the result when PR
/// publication failed after the capture itself succeeded.
#[derive(Default)]
struct ChildCaptureOutcome {
    worktree_seat: Option<git::Worktree>,
    capture_failure: Option<String>,
    pr_failure_note: Option<String>,
    changed_files: Vec<String>,
    artifact_summary: Option<shared::swarm::SwarmArtifactSummary>,
    /// Set when the child's checkout was gone at snapshot time. The child is
    /// reported `Failed` with this reason rather than passing an empty
    /// changed-file list off as a clean result.
    workspace_lost: Option<String>,
}

/// Everything one child attempt-run reads: the run's policies, the seat it
/// occupies, and the session a requeue must continue.
struct ChildRunInput<'a> {
    request: &'a ChildRequest,
    pool: &'a Arc<AgentPool>,
    resolved: &'a str,
    child_session: &'a String,
    seat: &'a ChildSeat,
    run_ctx: &'a shared::swarm::SwarmRunContext,
    command_policy: shared::command_policy::CommandPolicy,
    network_policy: shared::command_policy::NetworkPolicy,
    allowed_tools: &'a [String],
    approval_policy: config::ApprovalPolicy,
    resumed: bool,
    requeues_used: usize,
    accrued: &'a mut AccruedTokens,
}

/// What one child attempt-run leaves behind: the attempt's own outcome
/// (which may itself be a failure the caller turns into a failed child) and
/// the run id the loop minted for it.
struct ChildRunOutcome {
    result: Result<(String, agent::TrajectoryRecord)>,
    child_run_id: String,
}

/// Keeps a swarm child's supervisor ticket from outliving its run. Every path
/// out of the child's post-attempt work either settles the ticket itself
/// (`defuse`) or this guard closes it when the driving future is dropped.
struct ChildTicketGuard {
    supervisor: Option<Arc<dyn RunSupervisor>>,
    run_id: String,
    status: RunStatus,
    armed: bool,
}

impl ChildTicketGuard {
    fn arm(supervisor: Option<&Arc<dyn RunSupervisor>>, run_id: &str) -> Self {
        Self {
            supervisor: supervisor.cloned(),
            run_id: run_id.to_string(),
            status: RunStatus::Failed,
            armed: true,
        }
    }

    /// Disarm before a path that transitions and removes the ticket itself.
    fn defuse(mut self) {
        self.armed = false;
    }
}

impl Drop for ChildTicketGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let Some(supervisor) = self.supervisor.take() else {
            return;
        };
        // A runtime-less drop (process shutdown) has no task to spawn;
        // recovery owns those tickets.
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let run_id = std::mem::take(&mut self.run_id);
        let status = self.status;
        drop(tokio::spawn(async move {
            let _ = supervisor.transition(&run_id, status).await;
            let _ = supervisor.remove(&run_id).await;
        }));
    }
}

/// The child's iteration cap, in tiers: an explicit `[swarm] max_iterations`
/// (the operator's override) wins; otherwise the worker profile's own
/// `max_iterations` — the model's configured budget, which is the cap its
/// maker sized it for; otherwise the spawning session's turn ceiling
/// (`parent_max_turns`, stamped by the launch factory), so a child doing the
/// parent's delegated work never hits a tighter wall than the parent. A profile
/// that records `0` (or is unknown) means "no model preference" and falls
/// through. When every tier is unknown the launch passes `None` and the fleet
/// applies the profile's own budget. A running child can be checked and steered from
/// the parent (`swarm_status`, `swarm_steer`), so the model's own number is a
/// budget, not a cage.
fn child_iteration_cap(
    config: &config::SwarmConfig,
    run_ctx: &SwarmRunContext,
    profile_cap: usize,
) -> Option<i64> {
    config
        .max_iterations
        .map(|value| value as i64)
        .or_else(|| (profile_cap > 0).then_some(profile_cap as i64))
        .or(run_ctx.parent_max_turns.map(|value| value as i64))
}

/// The wave's admission decisions, taken before any child exists: is there
/// planner spend budget left, is there a Small Brain roster, and does this
/// run carry a steering board.
struct WaveStaging {
    profiles: Vec<String>,
    wave_board: Option<Arc<SharedWaveChannel>>,
    wave_registration: Option<crate::channel::WaveRegistration>,
}

impl PoolOrchestrator {
    /// Resolve which agent this call targets and refuse the ones the session
    /// does not admit: an empty Small Brain roster, more than one resume
    /// target, an unknown name, and a type whose access class the call may
    /// not request. All pure — they run before any pool or budget work, so a
    /// bad request costs the model nothing. Returns the sorted roster because
    /// seat assignment reads it below.
    async fn resolve_agent_target(
        &self,
        request: &shared::swarm::GrugAgentRequest,
    ) -> Result<(Option<AgentType>, Vec<String>)> {
        let mut roster: Vec<String> = self.run_context.worker_profiles.clone();
        roster.sort();
        if roster.is_empty() {
            return Err(Error::Agent(
                "grug_agent: no subagent profiles available — pick subagent models \
                 in the composer's Agents pill, or mark a provider as a worker in \
                 Configure workers…"
                    .to_string(),
            ));
        }
        // One resume target per call — several is a wave (`swarm_spawn`).
        if request.resume.len() > 1 {
            return Err(Error::Agent(format!(
                "grug_agent: {} resume ids given but a subagent call resumes ONE \
             child — pass a single id, or use swarm_spawn to resume a batch",
                request.resume.len()
            )));
        }
        // The named agent resolves against the session's EFFECTIVE roster
        // OR the type catalog (roster member > workspace/user definition >
        // config `[grug_agents.named]` > built-ins), not the global profile
        // table. An unknown name is a pure, model-visible refusal before any
        // pool/budget work — the model can only aim at members its session
        // admits or a defined type.
        let named_type = match &request.agent {
            Some(name) => {
                if roster.iter().any(|id| id == name) {
                    None
                } else {
                    Some(self.resolve_agent_type(name).await?)
                }
            }
            None => None,
        };
        // Access pinning (P2): a type may CAP the access class calls may
        // request — an explore-class type called with `workspace_write` or
        // the full-access tier is a tool error, never a silent downgrade. An
        // omitted access is not an escalation: it is clamped to the pin when
        // the seat resolves.
        if let (Some(agent_type), Some(name), Some(requested)) =
            (&named_type, &request.agent, request.access)
        {
            if agent_type.access_pin == Some(SwarmTaskAccess::ReadOnly) && requested.is_write_tier()
            {
                return Err(Error::Agent(format!(
                    "grug_agent: agent type '{name}' is read-only — it cannot run with \
                 access=\"{}\" (use the default read_only access)",
                    match requested {
                        SwarmTaskAccess::WorkspaceWrite => "workspace_write",
                        SwarmTaskAccess::FullAccess => "full_access",
                        SwarmTaskAccess::ReadOnly => "read_only",
                    }
                )));
            }
        }
        Ok((named_type, roster))
    }
}

impl PoolOrchestrator {
    async fn resolve_wave_base(
        &self,
        pool: &AgentPool,
        request: &SwarmSpawnRequest,
    ) -> Result<Option<String>> {
        let Some(base_ref) = request.base_ref.as_deref() else {
            return Ok(None);
        };
        if request.tasks.is_empty() {
            return Err(Error::Tool(
                "swarm_spawn: base_ref requires a fresh task".into(),
            ));
        }
        let profile = self.run_context.worker_profiles.first().ok_or_else(|| {
            Error::Agent("swarm_spawn: no subagent profiles available to resolve base_ref".into())
        })?;
        let repo = pool
            .session_workspace(profile, &self.run_context.parent_session_id)
            .await?;
        git::commit_at_ref(&repo, base_ref)
            .await
            .map(Some)
            .map_err(|error| {
                Error::Tool(format!(
                    "swarm_spawn: cannot resolve base_ref {base_ref:?} in {}: {error}",
                    repo.display()
                ))
            })
    }

    /// Everything `swarm_spawn` settles before it starts a child: the run's
    /// token budget, the worker roster (probing for live profiles when
    /// configured), and the per-wave steering board with its registration.
    async fn stage_wave(
        &self,
        pool: &Arc<AgentPool>,
        request: &SwarmSpawnRequest,
        run_ctx: &shared::swarm::SwarmRunContext,
        parent: &str,
        wave_size: usize,
    ) -> Result<WaveStaging> {
        let planner_tokens = self.planner_tokens_in_launch_window(pool).await;
        self.check_budget(planner_tokens)?;
        tracing::info!(
            wave = request.wave_index,
            tasks = wave_size,
            worker_count = run_ctx.worker_count,
            approval = %run_ctx.approval_policy,
            "swarm_spawn: fanning out"
        );
        let profiles = if run_ctx.worker_profiles.is_empty() {
            return Err(Error::Agent(
                "swarm_spawn: no subagent profiles available — pick subagent models \
                 in the composer's Agents pill, or mark a provider as a worker in \
                 Configure workers…"
                    .to_string(),
            ));
        } else {
            run_ctx.worker_profiles.clone()
        };
        let profiles = if self.config.worker_probe {
            self.probe_worker_roster(pool, &profiles).await?
        } else {
            profiles
        };
        // Sibling communication: one shared board per wave, an author-stamped
        // view per child. Created only when the run context enabled it —
        // `[swarm] child_channel`, stamped at launch.
        let wave_board = if run_ctx.child_channel {
            Some(Arc::new(SharedWaveChannel::new()))
        } else {
            None
        };
        // Steering × swarm join: hold the board in the shared registry for
        // the wave's lifetime — every exit path (drain, first-error abort,
        // panic) unregisters via the guard's Drop — so a mid-wave operator
        // steer can be posted onto it where children read `swarm_channel`.
        // The true wave index + run id ride the registration: the operator
        // board read labels waves by run history and the gateway's live
        // wave-note event routes by run id.
        let wave_registration = wave_board.as_ref().and_then(|board| {
            self.wave_registry.as_ref().map(|registry| {
                crate::channel::WaveRegistration::new(
                    Arc::clone(registry),
                    parent,
                    request.wave_index,
                    run_ctx.swarm_run_id.clone(),
                    Arc::clone(board),
                )
            })
        });
        Ok(WaveStaging {
            profiles,
            wave_board,
            wave_registration,
        })
    }
}

impl PoolOrchestrator {
    /// Decide where this child runs and open its session. A resumed child
    /// continues on its prior worktree when the directory still exists
    /// (F-SWARM-03), else a fresh one; the read-only `grug_agent` seat runs
    /// on the parent's real workspace, and the direct-write seat takes the
    /// solo lock the caller already pinned.
    async fn place_child_seat(
        &self,
        pool: &Arc<AgentPool>,
        request: &ChildRequest,
        resolved: String,
        repo: std::path::PathBuf,
        run_ctx: &shared::swarm::SwarmRunContext,
    ) -> Result<(String, ChildSeat, bool)> {
        let (child_session, seat, resumed) = match &request.resume {
            Some(target) => {
                let child_session = target.session_id.clone();
                let adopted = match &target.worktree_root {
                    Some(root) => git::Worktree::attach(&repo, root).await,
                    None => Err(Error::Tool(
                        "resumed child has no recorded worktree root".to_string(),
                    )),
                };
                match adopted {
                    Ok(worktree) => {
                        tracing::info!(
                            child = %child_session,
                            worktree = %worktree.path.display(),
                            "swarm: resuming child in its prior worktree"
                        );
                        (
                            child_session,
                            ChildSeat::Worktree(worktree, git::CarriedChanges::default()),
                            true,
                        )
                    }
                    Err(error) => {
                        tracing::info!(
                            ?error,
                            child = %child_session,
                            "swarm: prior worktree unavailable; resuming on a fresh worktree"
                        );
                        let (worktree, carried) = git::Worktree::create_carrying_local_changes(
                            &repo,
                            &format!("swarm-{}", uuid_str()),
                            None,
                        )
                        .await?;
                        // Point the session at its new worktree so the next
                        // resume (and the runner's workspace resolution)
                        // finds it. Best-effort — a metadata write failure
                        // logs and never kills the resumed run.
                        if let Some(memory) = pool.memory_handle() {
                            let root = worktree.path.to_string_lossy().to_string();
                            if let Err(error) = memory
                                .update_session_metadata(&child_session.clone(), |meta| {
                                    shared::types::apply_project_root(meta, Some(&root));
                                    meta.metadata.insert(
                                        shared::swarm::SWARM_BASE_SHA_KEY.to_string(),
                                        serde_json::json!(worktree.base_revision),
                                    );
                                })
                                .await
                            {
                                tracing::warn!(
                                    ?error,
                                    child = %child_session,
                                    "swarm: failed to re-stamp resumed child's worktree root and base"
                                );
                            }
                        }
                        (child_session, ChildSeat::Worktree(worktree, carried), true)
                    }
                }
            }
            None if request.direct_write => {
                let child_session = pool
                    .create_swarm_session(
                        &resolved,
                        &request.parent_session_id,
                        request.wave_index,
                        Some(child_session_title(
                            &request.parent_session_id,
                            request.child_index,
                            &request.specialist,
                            ChildSeatKind::DirectWrite,
                        )),
                        Some(repo.to_string_lossy().to_string()),
                        run_ctx.worker_reasoning.get(&resolved).copied(),
                    )
                    .await?;
                (child_session, ChildSeat::DirectWrite, false)
            }
            None if request.shared_tree => {
                let child_session = pool
                    .create_swarm_session(
                        &resolved,
                        &request.parent_session_id,
                        request.wave_index,
                        Some(child_session_title(
                            &request.parent_session_id,
                            request.child_index,
                            &request.specialist,
                            ChildSeatKind::Subagent,
                        )),
                        // The parent's real workspace is the child's project
                        // root — reads see the operator's uncommitted edits,
                        // exactly the explore behavior.
                        Some(repo.to_string_lossy().to_string()),
                        run_ctx.worker_reasoning.get(&resolved).copied(),
                    )
                    .await?;
                (child_session, ChildSeat::Shared, false)
            }
            None => {
                let (worktree, carried) = git::Worktree::create_carrying_local_changes(
                    &repo,
                    &format!("swarm-{}", uuid_str()),
                    request.base_sha.as_deref(),
                )
                .await?;
                // Create the child session on the specialist's shared memory,
                // stamping the worktree path as the project root so the
                // scoped agent's tools resolve against the isolated checkout.
                // The Crew per-worker thinking level rides the launch context
                // and is stamped on the child session at creation, so the
                // child's provider requests carry the level from its very
                // first turn.
                let worker_reasoning = run_ctx.worker_reasoning.get(&resolved).copied();
                let child_session = pool
                    .create_swarm_session(
                        &resolved,
                        &request.parent_session_id,
                        request.wave_index,
                        Some(child_session_title(
                            &request.parent_session_id,
                            request.child_index,
                            &request.specialist,
                            if request.subagent {
                                ChildSeatKind::Subagent
                            } else {
                                ChildSeatKind::Wave
                            },
                        )),
                        Some(worktree.path.to_string_lossy().to_string()),
                        worker_reasoning,
                    )
                    .await?;
                if let Some(memory) = pool.memory_handle() {
                    memory
                        .update_session_metadata(&child_session, |meta| {
                            meta.metadata.insert(
                                shared::swarm::SWARM_BASE_SHA_KEY.to_string(),
                                serde_json::json!(worktree.base_revision),
                            );
                        })
                        .await?;
                }
                (child_session, ChildSeat::Worktree(worktree, carried), false)
            }
        };
        Ok((child_session, seat, resumed))
    }
}

impl PoolOrchestrator {
    /// Run the child to completion, requeuing a rate-limited death
    /// (F-SWARM-02) on its own session so the retry continues where it left
    /// off instead of re-billing a fresh child. Bounded by
    /// `[swarm] flow_max_requeues`; every rate-limited death, requeued or
    /// not, feeds the AIMD width controller.
    async fn run_child_attempts(&self, input: ChildRunInput<'_>) -> Result<ChildRunOutcome> {
        let ChildRunInput {
            request,
            pool,
            resolved,
            child_session,
            seat,
            run_ctx,
            command_policy,
            network_policy,
            allowed_tools,
            approval_policy,
            resumed,
            mut requeues_used,
            accrued,
        } = input;
        // The loop mints the run id on its first pass, before anything
        // reads it, so the run id belongs to the attempt-run phase.
        let mut child_run_id;
        let run_result = loop {
            // The process-wide pressure gate (chat subagents): one shared
            // AIMD controller across every opting-in launch in the process,
            // acquired IN ADDITION to the launch's own width controller —
            // process-first then launch, the same order everywhere, so the
            // two semaphores cannot deadlock. A 429 in any participating
            // run shrinks the whole fleet's width; quiet intervals grow it
            // back fleet-wide. Hermetic launches (benchmark cells, CLI)
            // skip this entirely.
            let _process_permit = if self.process_flow {
                Some(
                    crate::flow::process_flow(&self.config, self.generation_id)
                        .acquire(std::time::Instant::now())
                        .await?,
                )
            } else {
                None
            };
            let _permit = self.flow.acquire(std::time::Instant::now()).await?;
            child_run_id = uuid_str();
            if let Some(supervisor) = &self.supervisor {
                supervisor
                    .register(RunTicket {
                        run_id: child_run_id.clone(),
                        session_id: Some(child_session.clone()),
                        kind: RunKind::SwarmChild,
                        parent_run_id: Some(run_ctx.swarm_run_id.clone()),
                        generation_id: self.generation_id,
                        created_at: chrono::Utc::now(),
                    })
                    .await?;
                supervisor
                    .transition(&child_run_id, RunStatus::Running)
                    .await?;
            }
            // The ticket exists from here, and it must not outlive the run: a
            // dropped future (an operator interrupt drops the parent run's
            // foreground JoinSet, aborting its children mid-await) leaves no
            // terminal site behind, and the child's own thread then keeps a
            // live badge over a dead run. Every path that settles the ticket
            // itself defuses this first.
            let attempt_ticket_guard =
                ChildTicketGuard::arm(self.supervisor.as_ref(), &child_run_id);
            // Build a child-scoped activity emitter carrying SwarmChildRef so the
            // parent UI can route tool/milestone events to the right worker slot.
            // When no activity sink is wired (tests), this is a zero-cost no-op.
            //
            // The same stream feeds this run's live roster: the planner's own
            // record of a delegated task is its transcript, and compaction
            // rewrites that — so "what is child 2 doing?" has to be answerable
            // from host state, not the model's memory. Recording rides the
            // emitter the UI sink already pays for; without a sink the roster
            // still holds the task message and clocks, just not the activity.
            let emitter = match &self.activity_sink {
                Some(sink) => {
                    let swarm_ref = shared::activity::SwarmChildRef {
                        swarm_run_id: run_ctx.swarm_run_id.clone(),
                        wave_index: request.wave_index,
                        child_index: request.child_index,
                        worker_slot: request.child_index,
                        profile_id: request.specialist.clone(),
                    };
                    let roster = Arc::clone(&self.roster);
                    let child_index = request.child_index;
                    let recording: agent::ActivitySink = {
                        let sink = Arc::clone(sink);
                        Arc::new(move |event: shared::activity::AgentActivityEvent| {
                            roster.note_activity(child_index, &event.activity);
                            sink(event);
                        })
                    };
                    agent::ActivityEmitter::new(
                        recording,
                        agent::ActivityContext {
                            session_id: Arc::from(child_session.as_str()),
                            run_id: Arc::from(child_run_id.as_str()),
                            parent_session_id: Some(Arc::from(run_ctx.parent_session_id.as_str())),
                            swarm: Some(swarm_ref),
                        },
                    )
                }
                None => agent::ActivityEmitter::none(),
            };

            // The seat's cancel handle. An operator cancel, the session cascade,
            // and a wave supersession all have to arrive here: the runner only
            // polls what it is handed at launch.
            let child_cancel = seat_cancel_token(
                self.supervisor.as_ref(),
                &child_run_id,
                run_ctx.cancel_token.as_ref(),
            )
            .await;
            let _cancel_registration = ChildCancelGuard::register(
                Arc::clone(&self.child_cancels),
                request.child_index,
                child_cancel.clone(),
            );

            // Operator pause rides the same supervisor handle as cancellation:
            // the Command Center pauses a child by flipping this signal, and the
            // child's runner holds between iterations until resumed. `None` when
            // no supervisor is wired (tests/legacy).
            let child_pause = match &self.supervisor {
                Some(supervisor) => supervisor.pause_signal(&child_run_id).await,
                None => None,
            };

            // Sibling-communication framing: a one-line pointer so the child knows
            // the wave board exists, what it is for, and WHEN to read it — the
            // read cadence (after each significant step, before claiming files)
            // is what makes a mid-wave operator steer reachable; reading only at
            // finalization would miss it. Appended to the task body — no separate
            // prompt asset for a single sentence.
            // The carry note tells the child the parent's uncommitted files are
            // ALREADY in its worktree — otherwise a task like "build per
            // docs/GAME_PLAN.md" reads as referencing a file the child cannot see.
            // Tell the child its resolved iteration budget so it can pace the work.
            let iteration_cap =
                child_iteration_cap(&self.config, run_ctx, pool.profile_iteration_cap(resolved));
            let child_message = if resumed || requeues_used > 0 {
                compose_resume_message(request.wave_channel.is_some())
            } else {
                compose_child_message(
                    &request.task,
                    request.wave_channel.is_some(),
                    iteration_cap,
                    SeatShape::of(request.read_only(), request.direct_write),
                )
            };
            // A seat that writes the parent tree is the only shape the
            // receipt calls un-isolated; a worktree seat or a read-only
            // seat is isolated by construction.
            let seat_writes_parent_tree = request.access.is_write_tier()
                && matches!(&seat, ChildSeat::DirectWrite | ChildSeat::Shared);
            let carried_copied = match seat {
                ChildSeat::Worktree(_, carried) => carried.copied.clone(),
                ChildSeat::Shared | ChildSeat::DirectWrite => Vec::new(),
            };
            // P2: the definition body is a ROLE prelude on the task message —
            // identical for every child of the same type, so per-type
            // variation never touches the stable brief or the tools array.
            let child_message = match (&request.type_instructions, resumed || requeues_used > 0) {
                (Some(instructions), false) => {
                    format!("# Your role for this task\n\n{instructions}\n\n---\n\n{child_message}")
                }
                _ => child_message,
            };
            let child_message = if carried_copied.is_empty() || requeues_used > 0 {
                child_message
            } else {
                format!(
                    "{child_message}\n\nUncommitted files from the parent workspace are \
             already present in your worktree: {}",
                    carried_copied.join(", ")
                )
            };
            // One rule for every seat kind: the per-child arm, then the
            // launch's run-wide stamp, then the run's own Full Access
            // inheritance — all funnel through the same scoped-config rail.
            let sandbox_override =
                child_sandbox_override(run_ctx, request.sandbox_override.clone(), request.access);
            let resolved_access = shared::swarm::ResolvedSeatAccess {
                tier: request.access,
                isolated: !seat_writes_parent_tree,
                full_sandbox: request.access != shared::swarm::SwarmTaskAccess::ReadOnly
                    && sandbox_override.as_deref() == Some("full-access"),
            };
            // Register (or refresh, on a requeue) the seat's roster entry with
            // the EXACT message the child receives plus the bounds this run
            // enforces — the planner reads it back through `swarm_status` after
            // its own context has been compacted.
            self.roster.start(ChildStart {
                child_index: request.child_index,
                wave_index: request.wave_index,
                specialist: resolved,
                session_id: child_session,
                task: &request.task,
                task_message: &child_message,
                iteration_cap,
                wall_clock_seconds: Some(self.config.child_wall_clock_seconds),
                resolved_access,
            });
            // Stamp the seat's tier so a later resume continues the SAME
            // access: a read-only child cannot come back as a writer. The
            // task preview rides the same write so a reloaded thread can
            // still name the child's work (the delegation read serves it).
            // Best effort — a metadata write failure never kills a live child.
            if let Some(memory) = pool.memory_handle() {
                let tier = request.access;
                let task_preview = shared::text::ellipsize(
                    &request.task,
                    shared::swarm::SWARM_CHILD_TASK_PREVIEW_CHARS,
                );
                if let Err(error) = memory
                    .update_session_metadata(&child_session.clone(), move |meta| {
                        meta.metadata.insert(
                            shared::swarm::SWARM_CHILD_ACCESS_KEY.to_string(),
                            serde_json::json!(tier.as_str()),
                        );
                        meta.metadata.insert(
                            shared::swarm::SWARM_CHILD_TASK_KEY.to_string(),
                            serde_json::json!(task_preview),
                        );
                    })
                    .await
                {
                    tracing::warn!(
                        ?error,
                        child = %child_session,
                        "swarm: failed to stamp the child's access tier and task preview"
                    );
                }
            }
            // The scoped config disables every registered builtin the seat does
            // not list, so its disabled set comes from the SAME list the wire
            // surface was built from — never a parallel copy that could drift
            // off the seat's real tools.
            let builtin_tool_names = child_builtin_tools(request.read_only(), request.direct_write);
            let run_future = pool.run_to_trajectory_swarm(
                child_session.clone(),
                &child_run_id,
                &child_message,
                "swarm-task",
                None,
                Some(resolved),
                allowed_tools,
                &command_policy,
                network_policy,
                approval_policy,
                // The bound resolves in tiers — see `child_iteration_cap`; it is
                // the same number the task message named.
                iteration_cap,
                &builtin_tool_names,
                sandbox_override.as_deref(),
                // The whole-run read-only clamp follows the SEAT's access tier,
                // not the seat's shape: a read-only child on a resumed worktree
                // (or a wave seat) writes nothing either, so `shared_tree`
                // under-clamped it to a writable sandbox.
                request.read_only(),
                emitter,
                Some(child_cancel.clone()),
                child_pause,
                request.wave_channel.clone(),
            );
            let seconds = self.config.child_wall_clock_seconds;
            let attempt_result = run_with_child_deadline(run_future, &child_cancel, seconds).await;
            if matches!(&attempt_result, Err(Error::Timeout(message)) if message.starts_with("Grug child exceeded"))
            {
                if let Err(error) = pool
                    .finalize_interrupted_child_row(
                        child_session,
                        &child_run_id,
                        "failed",
                        &format!("Grug child exceeded swarm.child_wall_clock_seconds ({seconds}s)"),
                        "swarm_deadline",
                    )
                    .await
                {
                    tracing::warn!(%error, child = %child_session, "failed to finalize timed-out Grug child");
                }
            }
            let rate_limited = Self::outcome_is_rate_limited(&attempt_result);
            if rate_limited {
                self.flow.on_rate_limited(std::time::Instant::now());
            }
            let requeue = rate_limited
                && requeues_used < self.config.flow_max_requeues
                && run_ctx
                    .cancel_token
                    .as_ref()
                    .is_none_or(|token| !token.is_cancelled());
            if !requeue {
                // The caller's own guard (armed after this returns) owns the
                // ticket from here; this attempt's guard must not fire.
                attempt_ticket_guard.defuse();
                break attempt_result;
            }
            requeues_used += 1;
            self.flow.note_requeue();
            accrued.add(&attempt_result);
            // The suspended attempt's supervisor ticket closes now; the retry
            // registers a fresh one at the top of the loop.
            if let Some(supervisor) = &self.supervisor {
                let _ = supervisor
                    .transition(&child_run_id, RunStatus::Failed)
                    .await;
                let _ = supervisor.remove(&child_run_id).await;
            }
            attempt_ticket_guard.defuse();
            tracing::info!(
                child = %child_session,
                specialist = %resolved,
                requeue = requeues_used,
                "swarm: child rate-limited; suspending and requeueing the same session"
            );
            // Suspend: free the slot for siblings (a suspended child holds no
            // capacity), wait out the shrink cooldown, then re-attempt in resume
            // mode. An operator cancel during the suspend finalizes with the
            // rate-limit failure — the digest's resume_hint still names the
            // session for a later wave.
            drop(_permit);
            let cooldown = std::time::Duration::from_millis(self.config.flow_shrink_cooldown_ms);
            let cancelled = match run_ctx.cancel_token.as_ref() {
                Some(token) => tokio::select! {
                    _ = tokio::time::sleep(cooldown) => false,
                    _ = token.cancelled() => true,
                },
                None => {
                    tokio::time::sleep(cooldown).await;
                    false
                }
            };
            if cancelled {
                break attempt_result;
            }
        };
        Ok(ChildRunOutcome {
            result: run_result,
            child_run_id,
        })
    }
}

async fn run_with_child_deadline<T>(
    future: impl std::future::Future<Output = Result<T>>,
    cancellation: &tokio_util::sync::CancellationToken,
    seconds: u64,
) -> Result<T> {
    let mut future = std::pin::pin!(future);
    match tokio::time::timeout(std::time::Duration::from_secs(seconds), &mut future).await {
        Ok(result) => result,
        Err(_) => {
            cancellation.cancel();
            // Allow the runner to persist and clean up, without trusting it to exit.
            let _ = tokio::time::timeout(std::time::Duration::from_secs(5), future).await;
            Err(Error::Timeout(format!(
                "Grug child exceeded swarm.child_wall_clock_seconds ({seconds}s)"
            )))
        }
    }
}

/// The roster's terminal word when the *clock* ended a child, `None` when the
/// work did. `swarm_status` is the planner's cheap mid-wave read, so a harness
/// kill must not render as an ordinary failure that invites a re-task.
fn deadline_roster_status(error: &Error) -> Option<&'static str> {
    let deadline = error.is_timeout() || error.is_turn_watchdog();
    deadline.then_some("failed (deadline)")
}

/// Salvage writable worktrees after completion, iteration caps, timeouts, or
/// cancellation. Capture is best-effort and a cancelled child's ref is for
/// review, not automatic integration. Non-timeout hard errors still skip.
fn capture_is_worthwhile(
    run_result: &Result<(String, agent::TrajectoryRecord)>,
    read_only: bool,
    has_worktree: bool,
) -> bool {
    has_worktree
        && !read_only
        && (matches!(run_result, Err(error) if error.is_timeout())
            || matches!(
                run_result,
                Ok((_, trajectory))
                    if matches!(trajectory.status.as_str(), "completed" | "max_iterations" | "cancelled")
            ))
}

impl PoolOrchestrator {
    /// Commit the child's work to a durable ref, snapshot the files it
    /// touched, and open the PR when the run's apply policy asks for one —
    /// all of it BEFORE the worktree is disposed, because after that the
    /// work exists only in the transcript.
    async fn capture_child_artifact(
        &self,
        input: ChildCaptureInput<'_>,
    ) -> Result<ChildCaptureOutcome> {
        let ChildCaptureInput {
            pool,
            request,
            seat,
            resolved,
            run_result,
            child_session,
            direct_write_checkpoint,
        } = input;
        let run_ctx = &self.run_context;
        let cancelled =
            matches!(run_result, Ok((_, trajectory)) if trajectory.status == "cancelled");
        let worktree_seat = match seat {
            ChildSeat::Worktree(worktree, _) => Some(worktree),
            ChildSeat::Shared | ChildSeat::DirectWrite => None,
        };
        let capture_eligible =
            capture_is_worthwhile(run_result, request.read_only(), worktree_seat.is_some());
        let mut capture_failure = None;
        let mut captured_changed_files: Option<Vec<String>> = None;
        let mut artifact_summary = if capture_eligible {
            let worktree = worktree_seat
                .as_ref()
                .expect("capture eligibility implies a worktree seat");
            match git::capture_worktree_artifact(
                worktree.source_repo(),
                &worktree.path,
                &worktree.base_revision,
                &run_ctx.swarm_run_id,
                request.child_index,
            )
            .await
            {
                Ok(artifact) => {
                    // The capture COMMITS the changes, so a post-capture
                    // `git status` comes back clean — the artifact's
                    // pre-commit list is the truthful changed-file set for the
                    // wave summary (live evidence: a summary that listed only
                    // `.oxagent` noise while the artifact carried both files).
                    captured_changed_files = Some(artifact.changed_files.clone());
                    // Enrich the child's flight receipt with the full diff,
                    // revisions, and the durable ref. The receipt was written
                    // by `persist_agent_run_audit` inside the child run; this
                    // second upsert layers the artifact data onto it.
                    let finished_run_id = match run_result {
                        Ok((_, trajectory)) => Some(trajectory.run_id.as_str()),
                        Err(_) => None,
                    };
                    if let Err(error) = enrich_child_receipt(
                        pool,
                        child_session,
                        &artifact,
                        run_ctx,
                        request,
                        finished_run_id,
                    )
                    .await
                    {
                        tracing::warn!(
                            ?error,
                            child = %child_session,
                            "swarm: receipt enrichment failed; artifact ref still created"
                        );
                    }
                    Some(shared::swarm::SwarmArtifactSummary {
                        status: match artifact.status {
                            git::ArtifactStatus::Captured => "captured",
                            git::ArtifactStatus::NoChanges => "no_changes",
                        }
                        .to_string(),
                        changed_file_count: artifact.changed_files.len(),
                        insertions: artifact.insertions,
                        deletions: artifact.deletions,
                        // Surface the apply identifiers so the Big Brain can
                        // call swarm_apply to persist this child's work on
                        // explicit user request. For NoChanges there's no
                        // commit/ref.
                        child_index: Some(request.child_index),
                        commit_sha: (artifact.status == git::ArtifactStatus::Captured)
                            .then(|| artifact.commit_sha.clone()),
                        ref_name: (artifact.status == git::ArtifactStatus::Captured)
                            .then(|| artifact.ref_name.clone()),
                        pr_url: None,
                    })
                }
                Err(error) => {
                    tracing::warn!(?error, child = %child_session,
                        worktree = %worktree.path.display(), "swarm: artifact capture failed");
                    capture_failure = Some(format!(
                        "[capture] artifact capture failed; recover edits from {} before orphan cleanup",
                        worktree.path.display()
                    ));
                    None
                }
            }
        } else {
            None
        };

        // Snapshot the changed files for the result. When a capture ran, its
        // pre-commit list is authoritative (the capture commit removes the
        // changes from `git status`, so a fresh snapshot would under-report);
        // read-only and uncaptured children fall through to the live filtered
        // status. A shared-tree child's snapshot stays empty: the operator's
        // uncommitted edits are visible to the child but are not its changes.
        let mut workspace_lost: Option<String> = None;
        let changed_files = match captured_changed_files {
            Some(files) => files,
            None => match &worktree_seat {
                Some(worktree) => match changed_files_in(&worktree.path).await {
                    Ok(files) => files,
                    Err(error) => {
                        // Carry the checkout failure into the result; an empty
                        // list would be indistinguishable from a clean run.
                        tracing::warn!(
                            ?error,
                            child = %child_session,
                            "swarm: child workspace unreadable at snapshot time"
                        );
                        workspace_lost = Some(error.to_string());
                        Vec::new()
                    }
                },
                // A direct-write child's edit set is the shadow-repo diff
                // against its pre-spawn checkpoint — the operator's own
                // dirty files are NOT the child's changes.
                None if direct_write_checkpoint.is_some() => {
                    let (checkpoint_repo, pre_hash) =
                        direct_write_checkpoint.as_ref().expect("checked above");
                    checkpoint_repo
                        .diff_against(pre_hash)
                        .await
                        .map(|outcome| changed_paths_from_diff(&outcome.diff, &outcome.untracked))
                        .unwrap_or_default()
                }
                None => Vec::new(),
            },
        };

        // F-SWARM-12: the GitHub-flow landing path. Under `apply_policy =
        // "pr"` a captured child's work is published immediately — a branch
        // at the capture commit in the parent repo, pushed to `origin`, one
        // `gh` pull request per child — instead of waiting for a
        // `swarm_apply` cherry-pick (which refuses under this policy; the PR
        // is the review surface). Host-side and operator-chosen (the launch
        // pinned the policy). Best-effort + annotated: a publication failure
        // never fails the child — the artifact ref still holds the work and
        // the digest carries the failure note — and a repo without `origin`
        // lands branch-only with the same visibility.
        let mut pr_failure_note: Option<String> = None;
        if run_ctx.apply_policy == "pr" && !cancelled {
            if let Some(artifact) = artifact_summary.as_mut() {
                if artifact.status == "captured" {
                    let status_for_pr = run_result
                        .as_ref()
                        .ok()
                        .map(|(_, trajectory)| trajectory.status.clone())
                        .unwrap_or_else(|| "failed".to_string());
                    let commit_sha = artifact.commit_sha.clone().unwrap_or_default();
                    let pr_repo = worktree_seat
                        .as_ref()
                        .expect("a captured artifact implies a worktree seat")
                        .source_repo();
                    let pr_child = crate::pr::PrChildContext {
                        repo: pr_repo,
                        swarm_run_id: &run_ctx.swarm_run_id,
                        wave_index: request.wave_index,
                        child_index: request.child_index,
                        commit_sha: &commit_sha,
                        task: &request.task,
                        specialist: resolved,
                        status_word: &status_for_pr,
                        changed_files: &changed_files,
                    };
                    match crate::pr::publish_child_pr(&pr_child).await {
                        Ok(publication) => {
                            if let Some(store) = pool.memory_handle() {
                                let state = if publication.pr_url.is_some() {
                                    "pr_open"
                                } else {
                                    "pr_branch"
                                };
                                let _ = store
                                    .update_swarm_child_integration_state(
                                        &run_ctx.swarm_run_id,
                                        request.child_index as i64,
                                        state,
                                    )
                                    .await;
                            }
                            tracing::info!(
                                child = request.child_index,
                                run = %run_ctx.swarm_run_id,
                                branch = %publication.branch,
                                pr_url = ?publication.pr_url,
                                "swarm: child work published for PR review"
                            );
                            artifact.pr_url = publication.pr_url;
                        }
                        Err(error) => {
                            tracing::warn!(
                                ?error,
                                child = request.child_index,
                                run = %run_ctx.swarm_run_id,
                                "swarm: PR publication failed; work stays on the artifact ref"
                            );
                            let ref_name = artifact.ref_name.clone().unwrap_or_default();
                            pr_failure_note = Some(format!(
                                "[pr] publication failed: {error} — the work is captured to \
                             {ref_name}; apply it via the operator review surface or \
                             relaunch with apply_policy \"agent\"."
                            ));
                        }
                    }
                }
            }
        }

        let worktree_seat = if capture_failure.is_some() {
            if let Some(worktree) = worktree_seat {
                worktree.preserve();
            }
            None
        } else {
            worktree_seat
        };
        Ok(ChildCaptureOutcome {
            worktree_seat,
            capture_failure,
            pr_failure_note,
            changed_files,
            artifact_summary,
            workspace_lost,
        })
    }
}

impl PoolOrchestrator {
    /// Construct the orchestrator. `pool` is held weakly; the caller keeps the
    /// strong `Arc<AgentPool>` for the process lifetime. The concurrency gate
    /// is sized from the run context's `worker_count` (clamped to config
    /// bounds) with the launch-frozen AIMD tuning.
    pub fn new(
        pool: Weak<AgentPool>,
        config: Arc<config::SwarmConfig>,
        small_brain_agents: HashSet<String>,
        run_context: SwarmRunContext,
    ) -> Self {
        let flow = flow_gate(&config, run_context.worker_count);
        Self {
            pool,
            config,
            small_brain_agents: Arc::new(small_brain_agents),
            flow,
            event_sink: None,
            activity_sink: None,
            supervisor: None,
            generation_id: 0,
            run_context,
            apply_locks: Arc::new(Mutex::new(std::collections::HashMap::new())),
            agent_types: Arc::new(config::GrugAgentsConfig::default()),
            wave_registry: None,
            child_token_spend: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            background: Arc::new(BackgroundState::new()),
            roster: Arc::new(LiveRoster::new()),
            child_high_water: Arc::default(),
            next_subagent_index: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            child_cancels: Arc::new(Mutex::new(std::collections::HashMap::new())),
            process_flow: false,
        }
    }

    /// Opt this run's children into the process-wide AIMD controller on top
    /// of the launch's own width gate. Chat subagents only — benchmark cells
    /// and CLI runs stay hermetic (see the field's doc).
    pub fn with_process_flow(mut self, enabled: bool) -> Self {
        self.process_flow = enabled;
        self
    }

    /// Attach a progress sink so the orchestrator emits [`SwarmProgressEvent`]s
    /// as children start and finish. Call once at launch, before any wave. The
    /// sink is shared (cloned `Arc`) into every spawned child task.
    pub fn with_event_sink(mut self, sink: Arc<dyn SwarmEventSink>) -> Self {
        self.event_sink = Some(sink);
        self
    }

    /// Attach an activity sink so child tool/milestone events surface in the
    /// parent swarm UI. Each child run gets an emitter built from this sink,
    /// stamped with `SwarmChildRef` so the UI can route events to the right
    /// worker slot.
    pub fn with_activity_sink(mut self, sink: agent::ActivitySink) -> Self {
        self.activity_sink = Some(sink);
        self
    }

    /// Attach the host supervisor so each child is linked to its top-level
    /// Swarm run for lifecycle inspection and cascading cancellation.
    pub fn with_supervisor(
        mut self,
        supervisor: Arc<dyn RunSupervisor>,
        generation_id: u64,
    ) -> Self {
        self.supervisor = Some(supervisor);
        self.generation_id = generation_id;
        self
    }

    /// Attach the shared live-wave registry (owned by the runtime's
    /// `SwarmFactory`). Every wave's board is registered for the wave's
    /// lifetime so the gateway's steering path can post operator notes onto
    /// it mid-wave.
    pub fn with_wave_registry(mut self, registry: Arc<crate::channel::WaveBoardRegistry>) -> Self {
        self.wave_registry = Some(registry);
        self
    }

    /// Attach the config `[grug_agents]` section (type table + roster
    /// cascade defaults). Empty by default so tests and legacy callers
    /// resolve built-ins only.
    pub fn with_agent_types(mut self, agent_types: Arc<config::GrugAgentsConfig>) -> Self {
        self.agent_types = agent_types;
        self
    }

    /// Fill a synthetic child failure with what the child actually did. Its run
    /// future was dropped, so no trajectory came back — but its seat row and its
    /// durable run still hold the session, the tokens, every iteration's tool
    /// call, and the last tool failure. A digest printing "0 steps / 0 tokens"
    /// plus "trajectory not returned" told the planner nothing about a child
    /// that had patched files for fifteen minutes (live: three children killed
    /// at their 900 s ceiling, ~1.7M tokens, a digest with no step, no file, no
    /// cause). Best-effort: with no store or no row the result stays as built,
    /// and the digest says "unknown" rather than inventing zeros.
    async fn backfill_child_usage(&self, child_index: usize, result: &mut GrubRunResult) {
        if !result.steps.is_empty() {
            return;
        }
        let Ok(pool) = self.pool() else {
            return;
        };
        let Some(memory) = pool.memory_handle() else {
            return;
        };
        let Ok(children) = memory
            .list_swarm_children(&self.run_context.swarm_run_id)
            .await
        else {
            return;
        };
        let Some(child) = children
            .iter()
            .find(|child| child.child_index as usize == child_index)
        else {
            return;
        };
        let Ok(runs) = memory
            .list_agent_runs(&child.child_session_id, 1, false)
            .await
        else {
            return;
        };
        let Some(run) = runs.first() else {
            return;
        };
        result.session_id = child.child_session_id.clone();
        result.prompt_tokens = run.prompt_tokens;
        result.completion_tokens = run.completion_tokens;
        result.total_tokens = run.total_tokens;
        result.step_count = run.steps.len();
        // The trail the planner needs to decide "resume, re-delegate smaller,
        // or write this off": the last few calls, and what failed inside them.
        result.steps =
            crate::result::steps_from_durable(&run.steps, crate::result::POSTMORTEM_STEP_WINDOW);
        if let Some(failure) = crate::result::last_tool_failure(&run.steps) {
            result.error = Some(match result.error.take() {
                Some(existing) => format!("{existing} — last tool failure: {failure}"),
                None => format!("last tool failure: {failure}"),
            });
        }
    }

    fn pool(&self) -> Result<Arc<AgentPool>> {
        self.pool.upgrade().ok_or_else(|| {
            Error::Agent(
                "swarm orchestrator: agent pool has been dropped (shutdown race)".to_string(),
            )
        })
    }

    /// Admit a child specialist: a configured Small Brain OR a member of this
    /// run's effective roster (`worker_profiles` — the session's composer
    /// picks, which may name any configured profile). An explicit session
    /// pick outranks the role taxonomy, so the roster is an admission path of
    /// its own, not a filter applied to the smalls.
    fn ensure_worker_profile(&self, specialist: &str) -> Result<()> {
        if self.small_brain_agents.contains(specialist)
            || self
                .run_context
                .worker_profiles
                .iter()
                .any(|profile| profile == specialist)
        {
            return Ok(());
        }
        let mut available: std::collections::BTreeSet<String> =
            self.small_brain_agents.iter().cloned().collect();
        available.extend(self.run_context.worker_profiles.iter().cloned());
        Err(Error::Agent(format!(
            "swarm: specialist '{specialist}' is not a configured Small Brain or a member \
             of this session's subagent roster; available workers: {}",
            available.into_iter().collect::<Vec<_>>().join(", ")
        )))
    }

    /// Resolve a named agent that is NOT a roster member into an
    /// [`AgentType`] (P2). Sources, highest precedence first: a workspace
    /// `.agents/agents/<name>/AGENT.md`, a user `~/.agents/agents/<name>/
    /// AGENT.md`, the config `[grug_agents.named]` table, then the built-ins
    /// (`explore` / `general`). An unknown name is a model-visible error
    /// listing the roster members AND available types, with a did-you-mean
    /// within edit distance 2 (the unknown-tool dialect).
    async fn resolve_agent_type(&self, name: &str) -> Result<AgentType> {
        // Workspace + user definitions resolve against the parent session's
        // project root (best-effort: no recorded root means file discovery
        // is skipped — config + built-ins still resolve).
        if let Some(memory) = self
            .pool()
            .ok()
            .as_ref()
            .and_then(|pool| pool.memory_handle())
        {
            let root = memory
                .get_session_metadata(&self.run_context.parent_session_id)
                .await
                .as_ref()
                .and_then(|meta| meta.metadata.get(shared::types::SESSION_PROJECT_ROOT_KEY))
                .and_then(|value| value.as_str())
                .map(str::to_string);
            if let Some(root) = root {
                let user_home = std::env::var("HOME").ok().map(std::path::PathBuf::from);
                match skills::AgentDefsCatalog::discover(
                    std::path::Path::new(&root),
                    user_home.as_deref(),
                ) {
                    Ok(catalog) => {
                        if let Some(summary) = catalog.get(name) {
                            let document = catalog.load(name)?;
                            return Ok(AgentType {
                                name: summary.name,
                                description: summary.description,
                                access_pin: summary.access.as_deref().and_then(
                                    |access| match access {
                                        "read_only" => Some(SwarmTaskAccess::ReadOnly),
                                        "workspace_write" => Some(SwarmTaskAccess::WorkspaceWrite),
                                        _ => None,
                                    },
                                ),
                                model: summary.model,
                                tools: summary.tools,
                                instructions: Some(document.instructions),
                            });
                        }
                    }
                    Err(error) => {
                        tracing::warn!(
                            ?error,
                            root = %root,
                            "grug agent definitions failed to discover; falling back to config + built-ins"
                        );
                    }
                }
            }
        }
        // Config table (`[grug_agents.named]`).
        if let Some(def) = self.agent_types.named.get(name) {
            return Ok(AgentType {
                name: name.to_string(),
                description: def.description.clone(),
                access_pin: def.access.as_deref().and_then(|access| match access {
                    "read_only" => Some(SwarmTaskAccess::ReadOnly),
                    "workspace_write" => Some(SwarmTaskAccess::WorkspaceWrite),
                    _ => None,
                }),
                model: def.model.clone(),
                tools: def.tools.clone(),
                instructions: (!def.instructions.is_empty()).then(|| def.instructions.clone()),
            });
        }
        // Built-ins (a workspace definition named `explore` above already
        // shadowed it).
        if let Some(built_in) = built_in_agent_types()
            .into_iter()
            .find(|agent_type| agent_type.name == name)
        {
            return Ok(built_in);
        }
        // Unknown: roster members + type names, did-you-mean.
        let mut roster = self.run_context.worker_profiles.clone();
        roster.sort();
        let mut type_names: Vec<String> = built_in_agent_types()
            .iter()
            .map(|t| t.name.clone())
            .collect();
        type_names.extend(self.agent_types.named.keys().cloned());
        type_names.sort();
        type_names.dedup();
        let mut candidates: Vec<String> = roster.iter().chain(type_names.iter()).cloned().collect();
        candidates.sort();
        let suggestion = candidates
            .iter()
            .find(|candidate| roster_edit_distance(name, candidate) <= 2)
            .cloned();
        let listing = format!(
            "roster members: {} · agent types: {}",
            roster.join(", "),
            if type_names.is_empty() {
                "(none)".to_string()
            } else {
                type_names.join(", ")
            }
        );
        match suggestion {
            Some(near) => Err(Error::Agent(format!(
                "grug_agent: '{name}' is not a roster member or agent type; \
                 did you mean '{near}'? {listing}"
            ))),
            None => Err(Error::Agent(format!(
                "grug_agent: '{name}' is not a roster member or agent type. {listing}"
            ))),
        }
    }

    /// Planner-side spend for the budget gate: total tokens of the parent
    /// session's runs started within this launch — the same scoping rule the
    /// terminal rollup uses (`agent_runs` on the launch session, started at
    /// or after the launch). The planner's in-flight turn is not yet counted;
    /// its predecessor turns (the re-billed-input cost the 3-up audit
    /// measured) are. Best-effort: no memory handle or an unreadable run
    /// list degrades to child-only accounting — a cost guard never blocks a
    /// wave on a DB hiccup.
    async fn planner_tokens_in_launch_window(&self, pool: &Arc<AgentPool>) -> u64 {
        let run_ctx = &self.run_context;
        let Some(memory) = pool.memory_handle() else {
            return 0;
        };
        let runs = memory
            .list_agent_runs(&run_ctx.parent_session_id, 10_000, false)
            .await;
        let Ok(runs) = runs else {
            tracing::warn!(
                session = %run_ctx.parent_session_id,
                "swarm budget: planner token read failed; gating on child spend only"
            );
            return 0;
        };
        runs.iter()
            .filter(|run| run.started_at >= run_ctx.started_at)
            .map(|run| run.total_tokens as u64)
            .sum()
    }

    /// Resolve + validate every resume id against the durable session store
    /// and the live pool (F-SWARM-03). The decision itself is the pure
    /// [`validate_resume_target`]; this wires the reads (session metadata,
    /// active-run check) and harvests what the resume needs from the same
    /// metadata row — the declared worktree root and the specialist stamp.
    async fn validate_resume_targets(
        &self,
        pool: &Arc<AgentPool>,
        ids: &[String],
    ) -> Result<Vec<ResumeChild>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let run_ctx = &self.run_context;
        let Some(memory) = pool.memory_handle() else {
            return Err(Error::Agent(
                "swarm_spawn: resume requires the shared memory store".to_string(),
            ));
        };
        let mut seen = HashSet::new();
        let mut targets = Vec::with_capacity(ids.len());
        // Recorded child rows of this run — a resumed child keeps its
        // original row index so the (run_id, child_index) upsert updates its
        // own row instead of overwriting a sibling's.
        let recorded_children = memory
            .list_swarm_children(&run_ctx.swarm_run_id)
            .await
            .unwrap_or_default();
        for id in ids {
            if !seen.insert(id.clone()) {
                return Err(Error::Agent(format!(
                    "swarm_spawn: resume lists '{id}' twice — each interrupted child \
                     resumes once"
                )));
            }
            let meta = memory.get_session_metadata(&id.clone()).await;
            let already_running = pool.active_run(&id.clone()).await.is_some();
            validate_resume_target(
                id,
                meta.as_ref(),
                &run_ctx.parent_session_id,
                already_running,
            )?;
            let meta = meta.expect("validation established the session exists");
            let worktree_root = agent::selected_project_root(Some(&meta))
                .filter(|root| std::path::Path::new(root).is_absolute())
                .map(std::path::PathBuf::from);
            // Route back to the original specialist only when it is still an
            // admissible worker (Small Brain or current roster member);
            // otherwise round-robin (the conversation continues fine on any
            // worker model).
            let specialist = meta
                .metadata
                .get(shared::swarm::SWARM_SPECIALIST_KEY)
                .and_then(|value| value.as_str())
                .filter(|name| {
                    self.small_brain_agents.contains(*name)
                        || run_ctx.worker_profiles.iter().any(|p| p == name)
                })
                .map(str::to_string);
            let child_index = recorded_children
                .iter()
                .find(|child| child.child_session_id == *id)
                .map(|child| child.child_index as usize);
            let access = meta
                .metadata
                .get(shared::swarm::SWARM_CHILD_ACCESS_KEY)
                .and_then(|value| value.as_str())
                .and_then(shared::swarm::SwarmTaskAccess::parse);
            targets.push(ResumeChild {
                session_id: id.clone(),
                worktree_root,
                specialist,
                child_index,
                access,
            });
        }
        tracing::info!(
            parent = %run_ctx.parent_session_id,
            count = targets.len(),
            "swarm_spawn: resume targets validated"
        );
        Ok(targets)
    }

    /// The run-budget gate for a `swarm_spawn` entry: refuse the wave when
    /// planner + child spend has reached the configured limit. Pure over its
    /// inputs (planner tokens fetched by the caller) so the exhaustion
    /// contract is unit-testable without a pool.
    fn check_budget(&self, planner_tokens: u64) -> Result<()> {
        let child_tokens = self
            .child_token_spend
            .load(std::sync::atomic::Ordering::Relaxed);
        let Some(state) = shared::swarm::swarm_budget_state(
            self.config.max_total_tokens,
            planner_tokens,
            child_tokens,
        ) else {
            return Ok(());
        };
        if state.exhausted() {
            tracing::warn!(
                used = state.used,
                limit = state.limit,
                "swarm_spawn: run token budget exhausted; refusing the wave"
            );
            return Err(Error::Agent(state.gate_error()));
        }
        Ok(())
    }

    /// Pre-flight worker liveness probe (`[swarm] worker_probe`, default on —
    /// planner_probe parity for the child roster). Each distinct roster
    /// profile gets one cheap provider health call; probed-dead profiles are
    /// dropped from this wave's round-robin instead of letting their children
    /// die at spawn on a retired slug (live: both wave children 404'd on a
    /// model the discovery catalog still listed). Wave-scoped by design — a
    /// provider that dies mid-run is re-probed before the next wave fans out
    /// onto it. An all-dead roster fails the wave as a tool error so the
    /// planner can wrap up and report instead of billing a dead spawn per
    /// child.
    async fn probe_worker_roster(
        &self,
        pool: &Arc<AgentPool>,
        profiles: &[String],
    ) -> Result<Vec<String>> {
        let mut distinct: Vec<String> = Vec::new();
        for profile in profiles {
            if !distinct.contains(profile) {
                distinct.push(profile.clone());
            }
        }
        let mut probes = tokio::task::JoinSet::new();
        for name in distinct {
            let pool = Arc::clone(pool);
            probes.spawn(async move {
                let alive = match pool.provider_for(&name) {
                    Ok(provider) => tokio::time::timeout(
                        std::time::Duration::from_secs(WORKER_PROBE_TIMEOUT_SECS),
                        provider.health_check(),
                    )
                    .await
                    .unwrap_or(false),
                    Err(_) => false,
                };
                (name, alive)
            });
        }
        let mut probed: Vec<(String, bool)> = Vec::new();
        while let Some(joined) = probes.join_next().await {
            match joined {
                Ok(result) => probed.push(result),
                Err(error) => {
                    // A probe task that fails to join must not silently admit
                    // its profile; count it dead (the real child run is the
                    // retry). The name is unrecoverable from the JoinError.
                    tracing::warn!(%error, "swarm: worker probe task failed");
                    probed.push((String::new(), false));
                }
            }
        }
        let roster = live_worker_roster(profiles, &probed)?;
        let dropped: Vec<String> = probed
            .iter()
            .filter(|(_, alive)| !alive)
            .map(|(name, _)| name.clone())
            .filter(|name| !name.is_empty())
            .collect();
        if dropped.is_empty() {
            tracing::info!(
                live = ?roster,
                "swarm: worker probe cleared the wave roster"
            );
        } else {
            tracing::warn!(
                dropped = ?dropped,
                live = ?roster,
                "swarm: worker probe dropped dead profile(s) from the wave roster"
            );
        }
        Ok(roster)
    }

    /// Emit a wave progress event to the sink, if one is attached. Best-effort:
    /// a missing sink (unit tests, unwired run) is a no-op.
    fn emit(&self, phase: SwarmPhase, ctx: &WaveContext) {
        self.emit_with_artifact(phase, ctx, None, None);
    }

    /// `emit` plus the terminal-only fields: the child's captured-artifact
    /// summary (the persistence sink folds it into the `swarm_children` row —
    /// artifact commit/ref + the honest integration state; the desktop folds
    /// it into the wave card) and the child's OxLoop iteration count (folded
    /// into `swarm_children.steps`, the parallelism metric's input).
    fn emit_with_artifact(
        &self,
        phase: SwarmPhase,
        ctx: &WaveContext,
        artifact: Option<shared::swarm::SwarmArtifactSummary>,
        step_count: Option<u64>,
    ) {
        let Some(sink) = self.event_sink.as_ref() else {
            return;
        };
        sink.emit(SwarmProgressEvent {
            session_id: ctx.parent_session_id.clone(),
            swarm_run_id: ctx.swarm_run_id.clone(),
            wave_index: ctx.wave_index,
            phase,
            child_index: ctx.child_index,
            wave_size: ctx.wave_size,
            specialist: ctx.specialist.clone(),
            task_preview: task_preview(&ctx.task),
            child_session_id: ctx.child_session_id.clone(),
            artifact,
            step_count,
        });
    }

    /// Run a single small-Brain task end to end. Shared by every `swarm_spawn`
    /// entry; called under the concurrency semaphore.
    /// F-SWARM-02: did this child attempt die from provider rate limiting?
    /// The pool wraps provider failures ("All configured providers failed;
    /// …: HTTP error: 429 …"), and a trajectory-shaped failure carries the
    /// provider's error text in `error`. The classifier is deliberately
    /// tight — a missed match keeps the finalize-as-Failed behavior, a false
    /// one suspends work for nothing.
    fn outcome_is_rate_limited(run_result: &Result<(String, agent::TrajectoryRecord)>) -> bool {
        match run_result {
            Err(error) => llm_providers::is_rate_limit_error(&error.to_string()),
            Ok((_, trajectory)) => trajectory
                .error
                .as_deref()
                .is_some_and(llm_providers::is_rate_limit_error),
        }
    }

    async fn run_child(
        &self,
        pool: &Arc<AgentPool>,
        request: ChildRequest,
    ) -> Result<GrubRunResult> {
        // Read the run context once at the top: the swarm_run_id feeds the wave
        // context (so every emitted progress event carries it), the approval
        // policy drives `scoped_swarm_config`, and the parent session id is the
        // activity emitter's `parent_session_id`.
        let run_ctx = &self.run_context;
        let mut wave_ctx = WaveContext {
            parent_session_id: request.parent_session_id.clone(),
            swarm_run_id: run_ctx.swarm_run_id.clone(),
            wave_index: request.wave_index,
            child_index: request.child_index,
            wave_size: request.wave_size,
            specialist: request.specialist.clone(),
            task: request.task.clone(),
            child_session_id: None,
        };

        // Resolve the specialist up front so a bad name fails before we create
        // a worktree or a session.
        let resolved = pool.resolve_name(Some(&request.specialist))?;
        let resolved = resolved.ok_or_else(|| {
            Error::Agent(format!(
                "swarm: specialist '{}' did not resolve to any agent",
                request.specialist
            ))
        })?;
        self.ensure_worker_profile(&resolved)?;

        // Branch from the parent session's selected project, not the worker
        // profile's broad default workspace. The provider controls how the
        // child runs; the parent session controls what repository it may see.
        // Uncommitted changes carry into the worktree: `git worktree add`
        // checks out committed state only, so a plan document the goal
        // references but that was never committed would otherwise be invisible
        // to every child (best-effort — a carry failure logs and moves on).
        let repo = pool
            .session_workspace(&resolved, &request.parent_session_id)
            .await?;
        // Resume vs fresh (F-SWARM-03): a resumed child continues its own
        // session — the transcript (task contract, reads, progress) survives
        // the interruption — on its prior worktree when the directory still
        // exists (same gateway process: the child's uncommitted edits are
        // preserved), else a fresh one (startup recovery prunes swarm
        // worktrees, so post-restart resumes always build fresh; the fresh
        // root is re-stamped so the NEXT resume finds it). A fresh child
        // takes the usual new worktree + new session path — unless it is a
        // shared-tree read-only `grug_agent` child, which runs on the
        // parent's real workspace with no worktree at all (the direction
        // decision: reads are shared, writes are isolated — and a shared
        // tree is made safe by the whole-run read-only sandbox clamp,
        // infrastructure enforcement, not the tool list).
        // P2 direct-write support, held for the WHOLE child run: the solo
        // per-workspace try-lock (a second concurrent direct writer is a
        // busy error) and the shadow-repo checkpoint pinning the pre-spawn
        // tree state (the /undo rollback for the child's entire edit set).
        // Both are fn-level locals so the guard outlives the match arms.
        let _direct_write_guard: Option<tokio::sync::OwnedMutexGuard<()>> = if request.direct_write
        {
            let lock_arc = {
                let mut locks = self.apply_locks.lock().expect("direct-write lock registry");
                Arc::clone(locks.entry(repo.to_path_buf()).or_default())
            };
            // try_lock: a held lock means another direct-write child is
            // already editing this workspace — the solo constraint.
            Some(lock_arc.try_lock_owned().map_err(|_| {
                Error::Agent(format!(
                    "grug_agent: another direct-write child is already editing {} — \
                         wait for it to finish, or drop worktree=false for an isolated \
                         worktree child",
                    repo.display()
                ))
            })?)
        } else {
            None
        };
        let direct_write_checkpoint: Option<(git::ShadowRepo, String)> = if request.direct_write {
            let shadow =
                git::ShadowRepo::open(&repo, &repo.join(".oxagent/checkpoints-git")).await?;
            let snapshot = shadow.snapshot("grug direct-write child pre-spawn").await?;
            Some((shadow, snapshot.hash))
        } else {
            None
        };
        let (child_session, seat, resumed) = self
            .place_child_seat(pool, &request, resolved.clone(), repo.clone(), run_ctx)
            .await?;
        if let ChildSeat::Worktree(_, carried) = &seat {
            if !carried.is_empty() {
                tracing::info!(
                    swarm_run = %run_ctx.swarm_run_id,
                    wave = request.wave_index,
                    child = request.child_index,
                    copied = carried.copied.len(),
                    deleted = carried.deleted.len(),
                    truncated = carried.truncated,
                    "carried uncommitted parent workspace changes into the swarm worktree"
                );
            }
        }
        // Stash the child session id on the wave context so the `started` emit
        // (and the terminal emits below) carry it — the desktop UI maps a
        // progress event to a specific child session for the click-to-expand
        // receipt load, and without this it would have to guess by the
        // alphabetical order of session ids (fragile when a child fails to
        // persist and the rest shift down).
        wave_ctx.child_session_id = Some(child_session.clone());
        // Background wave (F-SWARM-13): the planner learns the session id —
        // its later-`resume` handle — as soon as it exists, not only at
        // completion.
        if let Some(background) = &request.background {
            background.push_started(request.child_index, &resolved, &child_session);
        }

        // Emit `started` AFTER the child session exists so its id is available
        // to subscribers. The UI treats this as "the child has begun" — semantically
        // equivalent to the previous pre-session emit since the child hadn't
        // started running yet either way.
        self.emit(SwarmPhase::Started, &wave_ctx);

        // Run the small Brain to completion and capture its full trajectory.
        let mut allowed_tools = child_tool_surface(
            request.read_only(),
            request.direct_write,
            request.wave_channel.is_some(),
        );
        // P2 per-type allowlist: NARROWING only — a definition can drop tools
        // from its tier surface but never elevate one. Per-type variation is
        // fine; per-child variation is not (the sibling cache invariant).
        if let Some(allowlist) = &request.tool_allowlist {
            allowed_tools.retain(|name| allowlist.contains(name));
        }
        let (command_policy, _network_policy) = pool.execution_policies(&resolved)?;
        // A child's network posture IS its parent's: an operator-armed session
        // hands the child the same reach (the write child that must build a
        // fresh worktree cannot resolve dependencies without it), and a
        // confined parent leaves the child confined — the worker profile's
        // default is never a widening grant.
        let network_policy = child_network_policy(run_ctx.parent_network);
        // Parse the per-run approval policy from the SwarmRunContext. Falls
        // back to Workspace (the config default) if the string is unrecognized.
        let approval_policy = match run_ctx.approval_policy.as_str() {
            "prompt" => config::ApprovalPolicy::Prompt,
            "unattended" => config::ApprovalPolicy::Unattended,
            _ => config::ApprovalPolicy::Workspace,
        };
        // F-SWARM-02 requeue loop: a child whose attempt died from provider
        // rate limiting is suspended and requeued on its own session — the
        // transcript and the worktree (not yet disposed, not yet
        // terminal-emitted) carry its progress, so the retry continues where
        // it left off instead of re-billing a fresh child. Bounded by
        // `[swarm] flow_max_requeues`; every rate-limited death (requeued or
        // not) feeds the AIMD width controller.
        let requeues_used = 0usize;
        let mut accrued = AccruedTokens::default();
        let run_child_outcome = match self
            .run_child_attempts(ChildRunInput {
                request: &request,
                pool,
                resolved: &resolved,
                child_session: &child_session,
                seat: &seat,
                run_ctx,
                command_policy,
                network_policy,
                allowed_tools: &allowed_tools,
                approval_policy,
                resumed,
                requeues_used,
                accrued: &mut accrued,
            })
            .await
        {
            Ok(outcome) => outcome,
            Err(error) => {
                // The seat never produced a digest, but the roster must not
                // keep reporting it live after the planner sees the error.
                self.roster.finish(request.child_index, "failed");
                return Err(error);
            }
        };
        let ChildRunOutcome {
            result: run_result,
            child_run_id,
        } = run_child_outcome;
        // The ticket this run registered is settled by the explicit transition
        // at the end of this function; everything in between — artifact
        // capture, worktree disposal — can return early, and those paths must
        // not leave a live ticket behind a dead child.
        let child_ticket_guard = ChildTicketGuard::arm(self.supervisor.as_ref(), &child_run_id);

        let mut capture = self
            .capture_child_artifact(ChildCaptureInput {
                pool,
                request: &request,
                seat,
                resolved: &resolved,
                run_result: &run_result,
                child_session: &child_session,
                direct_write_checkpoint: &direct_write_checkpoint,
            })
            .await?;
        // operator's real checkout, obviously.
        if let Some(worktree) = capture.worktree_seat.take() {
            if self.config.preserve_worktrees {
                // Debugging keeps the checkout: hand it over without teardown,
                // otherwise the drop guard below undoes the setting.
                worktree.preserve();
            } else if let Err(error) = worktree.dispose().await {
                tracing::warn!(
                    ?error,
                    "swarm: worktree dispose failed; leaving it in place"
                );
            }
        }

        // A child the clock ended reads as `failed (deadline)` in the roster: the
        // planner's cheap status surface must say the harness ended the seat, so a
        // mid-wave read never re-tasks work that a dial already stopped.
        let mut roster_status: Option<&'static str> = None;
        let mut result = match run_result {
            Ok((_selected, trajectory)) => {
                let mut grub = build_grub_run_result(
                    &trajectory,
                    &resolved,
                    &request.task,
                    capture.changed_files,
                    capture.artifact_summary.clone(),
                );
                // A failed PR publication is visible where the planner
                // reports from — appended to the child's final answer, both
                // digest tiers render an answer (compact on wave 2+).
                if let Some(note) = &capture.pr_failure_note {
                    grub.final_response = Some(match grub.final_response.take() {
                        Some(text) => format!("{text}\n\n{note}"),
                        None => note.clone(),
                    });
                }
                // A child whose checkout disappeared did not do the work its
                // transcript describes: it is a failure, not a clean run that
                // happened to change nothing. The planner reads `status` and
                // `error`, so both are set here — before the progress event, so
                // the wave board and the digest agree with the result.
                if let Some(lost) = &capture.workspace_lost {
                    grub.status = shared::swarm::GrubRunStatus::Failed;
                    grub.error = Some(lost.clone());
                    grub.final_response = Some(match grub.final_response.take() {
                        Some(text) => format!("{text}\n\n[lost] {lost}"),
                        None => format!("[lost] {lost}"),
                    });
                }
                self.emit_with_artifact(
                    phase_for(&grub.status),
                    &wave_ctx,
                    capture.artifact_summary,
                    Some(grub.steps.len() as u64),
                );
                Ok(grub)
            }
            Err(error) => {
                // A failed child degrades to a `Failed` result instead of
                // aborting the whole wave. The error (and a short final text)
                // is surfaced to the Big Brain via the result's `error` /
                // `final_response` fields so it can report what went wrong;
                // the siblings' completed work survives. Genuine setup-time
                // failures (bad specialist, worktree/session creation) return
                // `Err` earlier via `?` and never reach this branch.
                tracing::warn!(
                    ?error,
                    child = %child_session,
                    specialist = %resolved,
                    "swarm: child run failed; surfacing as a Failed result"
                );
                let mut grub =
                    build_failed_grub_run_result(&child_session, &resolved, &request.task, &error);
                roster_status = deadline_roster_status(&error);
                // A dropped future carries no trajectory, so this result would
                // otherwise report 0 steps / 0 tokens for a child that ran 30
                // tool calls — the planner read that as "never really started"
                // and told the operator the work did not exist (live
                // 2026-11-28). The child's durable run row still knows.
                self.backfill_child_usage(request.child_index, &mut grub)
                    .await;
                // A deadline failure's tree was captured above; hand the ref to
                // the digest, or the salvage never reaches the only surface the
                // planner reads and `swarm_apply` can never find it.
                if let Some(artifact) = capture.artifact_summary.take() {
                    grub.artifact = Some(artifact);
                }
                if grub.changed_files.is_empty() {
                    grub.changed_files = capture.changed_files.clone();
                }
                let steps = grub.step_count;
                self.emit_with_artifact(
                    SwarmPhase::Failed,
                    &wave_ctx,
                    grub.artifact.clone(),
                    Some(steps as u64),
                );
                Ok(grub)
            }
        };
        // Include the recovery path even when a deadline ended the run without
        // a trajectory. Lead with it so a long answer cannot hide it in a digest.
        if let (Ok(grub), Some(note)) = (&mut result, capture.capture_failure) {
            grub.final_response = Some(match grub.final_response.take() {
                Some(text) => format!("{note}\n\n{text}"),
                None => note,
            });
        }
        // Close the roster entry with the same terminal word the digest reports,
        // so a later `swarm_status` never shows a finished seat as running — and
        // names the clock when the clock is what ended it.
        if let Ok(grub) = &result {
            self.roster.finish(
                request.child_index,
                roster_status.unwrap_or_else(|| grub.status.as_str()),
            );
        }
        if let Some(supervisor) = &self.supervisor {
            let status = match &result {
                Ok(grub) if grub.status == shared::swarm::GrubRunStatus::Completed => {
                    RunStatus::Completed
                }
                Ok(_) | Err(_) => RunStatus::Failed,
            };
            let _ = supervisor.transition(&child_run_id, status).await;
            let _ = supervisor.remove(&child_run_id).await;
        }
        // The ticket is terminal above, so the guard must not fire on the way
        // out — and every earlier return already settled it.
        child_ticket_guard.defuse();
        // Fold the suspended attempts' spend into the final result so the
        // digest, the budget gate, and the rollup bill the full cost of a
        // child that needed more than one attempt.
        if let Ok(grub) = &mut result {
            accrued.apply(grub);
        }
        // If preserve_worktrees was false and we reached here via the error path,
        // the worktree was still disposed above before the `?` returned.
        result
    }
}

/// F-SWARM-02: token spend from suspended attempts, folded into the
/// requeued child's final result so the wave digest, the budget gate, and
/// the rollup bill the full cost of a child that needed more than one
/// attempt. Attempt-shaped `Err` outcomes contribute nothing measurable
/// (their durable `agent_runs` rows still record the spend — the rollup's
/// child totals under-count only these).
#[derive(Default)]
struct AccruedTokens {
    prompt: usize,
    completion: usize,
    total: usize,
}

impl AccruedTokens {
    fn add(&mut self, run_result: &Result<(String, agent::TrajectoryRecord)>) {
        if let Ok((_, trajectory)) = run_result {
            self.prompt += trajectory.prompt_tokens;
            self.completion += trajectory.completion_tokens;
            self.total += trajectory.total_tokens;
        }
    }

    fn apply(&self, result: &mut GrubRunResult) {
        result.prompt_tokens += self.prompt;
        result.completion_tokens += self.completion;
        result.total_tokens += self.total;
    }
}

/// Per-child wave context carried into [`PoolOrchestrator::emit`] so the
/// progress event mirrors the wave the child belongs to. Kept small and owned
/// so it crosses the `tokio::spawn` boundary without borrowing.
struct WaveContext {
    parent_session_id: String,
    /// Swarm run id this wave belongs to. Copied from the run context so every
    /// emitted progress event carries it (the per-run SSE stream filters on it).
    swarm_run_id: String,
    wave_index: i64,
    child_index: usize,
    wave_size: usize,
    specialist: String,
    task: String,
    /// The child session id, set after `create_swarm_session` succeeds and
    /// threaded into the progress events so the UI can resolve a child by id.
    child_session_id: Option<String>,
}

/// Owned params for a single child run. Bundling these into a struct keeps
/// [`PoolOrchestrator::run_child`] under clippy's argument-count limit and
/// makes the call sites read clearly.
pub(crate) struct ChildRequest {
    pub(crate) specialist: String,
    pub(crate) task: String,
    pub(crate) parent_session_id: String,
    pub(crate) wave_index: i64,
    pub(crate) child_index: usize,
    pub(crate) wave_size: usize,
    /// The seat's resolved access tier, after inheritance and any type pin.
    /// The seat's sandbox follows it (see [`child_sandbox_override`]): only a
    /// `FullAccess` seat may hold host exec, so an explicit
    /// `read_only`/`workspace_write` seat stays jailed even inside a Full
    /// Access run whose worker config is itself full-access.
    pub(crate) access: SwarmTaskAccess,
    /// Shared-tree seat (Grug Agents direction decision: reads are shared):
    /// the read-only child runs on the PARENT's real workspace — child
    /// session's project root = the parent's, no worktree, nothing to
    /// capture or apply — with the whole-run read-only sandbox clamp as the
    /// write boundary. Mutually exclusive with fresh worktree creation; a
    /// resume always takes the worktree path.
    pub(crate) shared_tree: bool,
    /// Preflighted commit SHA for a fresh wave seat, or the checkout default.
    pub(crate) base_sha: Option<String>,
    /// A resumed child (F-SWARM-03): continue this existing session instead
    /// of creating one. `None` spawns a fresh child.
    pub(crate) resume: Option<ResumeChild>,
    /// Author-stamped view of the wave's shared board, when `[swarm]
    /// child_channel` is on. `None` keeps the child uninstrumented.
    pub(crate) wave_channel: Option<Arc<dyn WaveChannel>>,
    /// F-SWARM-13: the launch's background stream, when the wave was
    /// launched detached. `run_child` pushes a `Started` update the moment
    /// the child session exists (the earliest the session id is knowable);
    /// the wave's wrapper task pushes `Finished` so the in-flight
    /// accounting happens exactly once per scheduled child.
    pub(crate) background: Option<Arc<BackgroundState>>,
    /// P2 per-type tool allowlist (from an agent definition). NARROWING
    /// only: the access-tier surface is filtered to these names, so the
    /// type can never elevate a tool its tier could not carry. `None` (the
    /// default) keeps the full tier surface; every child of the same type
    /// serializes the identical array (the sibling cache invariant).
    pub(crate) tool_allowlist: Option<Vec<String>>,
    /// P2 role prelude (the definition body) prepended to the child's task
    /// message. `None` for unnamed/roster calls.
    pub(crate) type_instructions: Option<String>,
    /// P2 direct-write seat: `workspace_write` + `worktree: false` on the
    /// armed path — the child works on the parent's real workspace with NO
    /// capture and NO worktree; the parent-session checkpoint pinned before
    /// spawn is the rollback (`/undo`), and the seat is solo-locked. A
    /// full-access child takes this seat too.
    pub(crate) direct_write: bool,
    /// A one-off `grug_agent` seat rather than a wave child. The two number
    /// from different counters, so this is what keeps their generated names
    /// and titles apart (a wave seat 1 and the first subagent both read
    /// `child_index`/`seat` 1).
    pub(crate) subagent: bool,
    /// Per-child sandbox override — set only by a `grug_agent` call that
    /// explicitly asks for the full-access tier. The run-wide
    /// `child_sandbox_mode` stamp and the run's Full Access inheritance
    /// compose alongside it in [`child_sandbox_override`]. The operator
    /// resolved both axes before the call: the roster arm and the Full Access
    /// parent posture.
    pub(crate) sandbox_override: Option<String>,
}

impl ChildRequest {
    /// A read-only seat writes nothing: no mutation tools, no artifact
    /// capture, and the whole-run read-only sandbox clamp.
    pub(crate) fn read_only(&self) -> bool {
        self.access == SwarmTaskAccess::ReadOnly
    }
}

/// A validated resume target (Kimi's `resume_agent_ids`, OxAgent-shaped):
/// the interrupted child's session plus what its metadata recorded. Built by
/// the wave-entry validation; consumed by [`PoolOrchestrator::run_child`].
#[derive(Debug, Clone)]
pub(crate) struct ResumeChild {
    pub(crate) session_id: String,
    /// The child's declared worktree path, when the metadata carried one.
    /// Reused if the directory still exists; otherwise the resume builds a
    /// fresh worktree and re-stamps the session.
    pub(crate) worktree_root: Option<std::path::PathBuf>,
    /// The specialist that ran the child (`oxagent.swarm_specialist`),
    /// when it is still a configured Small Brain — a resume routes back to
    /// the same model rather than the wave's round-robin.
    pub(crate) specialist: Option<String>,
    /// The child's recorded row index in this run's `swarm_children`, when a
    /// row exists — a resume keeps it so one child session stays one row
    /// (and one artifact-ref path) across attempts. `None` when no row is
    /// recorded (the resume takes a fresh monotonic slot instead).
    pub(crate) child_index: Option<usize>,
    /// The tier the child's own spawn stamped
    /// ([`shared::swarm::SWARM_CHILD_ACCESS_KEY`]). A resume continues its own
    /// seat: a read-only child never comes back with write access.
    pub(crate) access: Option<shared::swarm::SwarmTaskAccess>,
}

/// One seat per wave member: a fresh task or a validated resume. The seat
/// order (fresh tasks first, then resumes, in input order) feeds the
/// round-robin specialist rotation; the child INDEX it carries comes from
/// [`PoolOrchestrator::reserve_wave`] and is run-scoped.
#[derive(Debug, Clone)]
enum WaveSeat {
    Fresh(SwarmSpawnTask),
    Resume(ResumeChild),
}

/// Truncate a task for the event preview so a long task body doesn't bloat
/// every progress event. 160 chars is enough to recognize the task in the UI
/// without flooding the event channel.
fn task_preview(task: &str) -> String {
    const MAX: usize = 160;
    let truncated = task.chars().take(MAX).collect::<String>();
    if task.chars().count() > MAX {
        format!("{truncated}…")
    } else {
        truncated
    }
}

/// Workspace-relative paths changed between a direct-write child's pre-spawn
/// checkpoint and its post-run state: tracked paths from the diff headers
/// plus the untracked (new) files the edit created.
fn changed_paths_from_diff(diff: &str, untracked: &[String]) -> Vec<String> {
    let mut files: Vec<String> = diff
        .lines()
        .filter_map(|line| line.strip_prefix("diff --git a/"))
        .map(|rest| rest.split(" b/").next().unwrap_or(rest).to_string())
        .collect();
    files.extend(untracked.iter().cloned());
    files.sort();
    files.dedup();
    files
}

/// Case-insensitive edit distance over ASCII-lowercased names, for the
/// did-you-mean suggestion in `ensure_roster_member`. Unicode chars are
/// distance-1 steps so non-ASCII profile names still compare sanely.
fn roster_edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.to_lowercase().chars().collect();
    let b: Vec<char> = b.to_lowercase().chars().collect();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        current[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let substitute = previous[j] + usize::from(ca != cb);
            current[j + 1] = (previous[j + 1] + 1).min(current[j] + 1).min(substitute);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()]
}

/// A fresh UUID string, for worktree run ids.
fn uuid_str() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Upper bound on one worker liveness probe (`health_check` carries its own
/// ~5s request timeout; this is the belt-and-braces outer bound so a wedged
/// client can never stall a wave spawn).
const WORKER_PROBE_TIMEOUT_SECS: u64 = 10;

/// Fold probe results into the wave roster: probed-dead profiles are dropped,
/// roster order is preserved, and an all-dead roster fails the wave naming
/// the dead entries — a launch whose every worker 404s must stop before it
/// bills a dead child spawn per task. Pure so the drop/fail-fast contract is
/// unit-testable without a pool.
fn live_worker_roster(profiles: &[String], probed: &[(String, bool)]) -> Result<Vec<String>> {
    let dead: Vec<&str> = probed
        .iter()
        .filter(|(_, alive)| !alive)
        .map(|(name, _)| name.as_str())
        .collect();
    let live: Vec<String> = profiles
        .iter()
        .filter(|profile| !dead.contains(&profile.as_str()))
        .cloned()
        .collect();
    if live.is_empty() {
        let mut names = dead.clone();
        names.sort_unstable();
        names.dedup();
        let named = names
            .iter()
            .copied()
            .filter(|name| !name.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(Error::Agent(format!(
            "swarm_spawn: every worker profile probed dead ({named}) — check provider \
             health or set [swarm] worker_probe = false before launching"
        )));
    }
    Ok(live)
}

/// The worker persona: the same text registered as the `runtime/swarm-worker`
/// prompt asset. Children run the default system prompt otherwise — with no
/// role contract they get no signal that the task text is a contract whose
/// implementation detail is theirs, which is the far end of the firehose:
/// the planner over-specifies because it believes the child has no judgment.
const WORKER_PERSONA: &str = include_str!("../../../prompts/swarm-worker.md");

/// What a seat's own workspace is, and therefore what its writes mean. The
/// persona's seat paragraph is chosen from this — one persona with three seat
/// contracts, because the same worker text told a direct-write child it was on
/// a disposable worktree it had never been given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SeatShape {
    /// Read-only on the parent's real tree: reads are shared, nothing is
    /// written, so there is no capture and no apply.
    Investigate,
    /// Write on its own worktree: the output is a captured diff the planner
    /// applies, and the patch pair is how a diff is authored.
    Worktree,
    /// Write on the parent's real tree: the output IS the tree, so the child is
    /// the final editor and edits it like one.
    DirectWrite,
}

impl SeatShape {
    fn of(read_only: bool, direct_write: bool) -> Self {
        if read_only {
            Self::Investigate
        } else if direct_write {
            Self::DirectWrite
        } else {
            Self::Worktree
        }
    }
}

/// The seat paragraph a worktree child gets: its workspace is the checkout
/// taken at spawn, its output is captured, and it holds the patch pair rather
/// than `edit`/`write`.
const WORKTREE_SEAT_CONTRACT: &str = "\
Your workspace IS your worktree: a fresh checkout of the parent repository
taken at spawn. Every tool resolves against it, so use workspace-relative
paths — a `process_exec` `working_dir` outside it is refused, and the parent's
absolute path (which the planner's task text may name) is NOT your workspace.
Leave your changes **uncommitted**: the harness captures the working tree as
the artifact the planner applies, and a commit you make yourself is not what
lands — `git commit`/`git push` here would strand your work in a disposable
checkout. Committing is the planner's job, after review.
Your tool surface is exactly what this run declares: read, grep, glob,
process_exec, skill_load, the repo index (`repo_context`/`repo_symbols`/
`repo_map`) and the web tools everywhere, plus `workspace_patch`/`apply_patch`
and `todo` when the task writes files — there is no `edit` or `write` here, so
patch changes through `workspace_patch`. Locate code with the index before you
walk it with `grep`: one `repo_context` call names files and anchors that a
text search finds only by trial.
Commands run with network off: a dependency fetch or registry-index update will
fail, so build and verify with what is already on disk, and report a
verification you could not run instead of retrying it — unless this session
itself has network, in which case your commands share that posture.";

/// The seat paragraph a read-only child gets: it reads the planner's own tree
/// in place and writes nothing, so there is nothing to capture and no worktree
/// to keep in mind.
const INVESTIGATE_SEAT_CONTRACT: &str = "\
Your workspace is the planner's own checkout, shared with it and read-only for
you: you investigate the real files in place and write nothing — no
`workspace_patch`, no `edit`, no `write`, and no `git` command that changes it.
Use workspace-relative paths; the parent path the planner's task text names IS
this workspace, so resolve it and read from it directly. Locate code with the
repo index (`repo_context`/`repo_symbols`/`repo_map`) before you walk it with
`grep`: one `repo_context` call names the files and anchors a text search finds
only by trial, and your reach is the same repository as the planner's.
When the task asks for
a change, report the change precisely (paths, anchors, the edit you would make)
instead of attempting it — a written report is the deliverable.
Commands run with network off: a dependency fetch or registry-index update will
fail, so verify with what is already on disk and report a check you could not
run instead of retrying it — unless this session itself has network, in which
case your commands share that posture.";

/// The seat paragraph a direct-write child gets: its workspace is the parent's
/// real tree, so nothing stands between its tools and the files the planner
/// reviews, and it edits them with the ordinary pair.
const DIRECT_WRITE_SEAT_CONTRACT: &str = "\
Your workspace is the planner's REAL checkout — the same tree the planner runs
in, with no worktree and no snapshot in between. Whatever you leave on disk IS
the change that lands, so the planner reviews your working tree directly; use
workspace-relative paths and keep your writes to the paths the task names,
because everything else in that tree is someone's live work.
Leave your changes **uncommitted**: `git commit`/`git push` is the planner's
job, after review.
Your tool surface is exactly what this run declares: read, grep, glob,
process_exec, `edit`, `write`, `workspace_patch`/`apply_patch`, the repo index
(`repo_context`/`repo_symbols`/`repo_map`), `todo`, skill_load and the web
tools. Prefer `edit` for a targeted change and `write` for a new file, and
reserve the patch pair for a change whose full context you already hold.
Commands run with network off unless this session has network, in which case
they share that posture — a fetch you do not need still costs a turn, so build
from what is already on disk first.";

fn seat_contract(shape: SeatShape) -> &'static str {
    match shape {
        SeatShape::Investigate => INVESTIGATE_SEAT_CONTRACT,
        SeatShape::Worktree => WORKTREE_SEAT_CONTRACT,
        SeatShape::DirectWrite => DIRECT_WRITE_SEAT_CONTRACT,
    }
}

/// The planner prompt: the same text `swarm_routes.rs` renders with the
/// roster/worker/wave/goal placeholders and registers as the
/// `runtime/swarm-task` prompt asset. Pinned here so the 3-up token
/// discipline (wave budget framing, exploration budget, single-child
/// sanction) cannot silently drop out of the asset the planner actually
/// sees (docs/grug-swarm.md §2b).
#[cfg(test)]
const PLANNER_PROMPT: &str = include_str!("../../../prompts/swarm-task.md");

/// The child task message: the worker persona, then the task text, then the
/// sibling-communication pointer when the wave board is wired. The pointer
/// sets a READ CADENCE, not just a trigger: reading after each significant
/// step and before claiming files is what makes sibling claims and mid-wave
/// operator steers (#737's wave-board join) reach the child in time — reading
/// only "before finalizing" would miss everything posted after the child's
/// single late read.
///
/// **Cache invariant (Phase 5):** this message is the per-child TAIL — the
/// persona and pointer are byte-identical across a wave's siblings and only
/// the task body varies, so the provider's shared prefix cache survives.
/// Anything per-child that varies (task text, worktree path, carried files)
/// must stay here or in the workspace_state tail, never in the stable brief.
/// Pinned by `swarm_children_share_a_byte_identical_stable_prefix`.
/// The resume-validation decision, pure over its inputs so the full matrix
/// is unit-testable without a pool (F-SWARM-03's acceptance: not-a-child,
/// wrong parent, already running — each rejected with a model-visible
/// message naming the id and what to do). `meta` `None` = no such session.
fn validate_resume_target(
    id: &str,
    meta: Option<&shared::types::SessionMetadata>,
    expected_parent: &str,
    already_running: bool,
) -> Result<()> {
    let Some(meta) = meta else {
        return Err(Error::Agent(format!(
            "swarm_spawn: resume id '{id}' is not a known session — pass the child session id \
             from the interrupted wave's result"
        )));
    };
    match &meta.parent_session_id {
        None => Err(Error::Agent(format!(
            "swarm_spawn: resume id '{id}' is not a swarm child session — only children of \
             this swarm can be resumed"
        ))),
        Some(parent) if parent != expected_parent => Err(Error::Agent(format!(
            "swarm_spawn: resume id '{id}' belongs to parent session '{parent}', not this \
             swarm's session '{expected_parent}'"
        ))),
        Some(_) if already_running => Err(Error::Agent(format!(
            "swarm_spawn: resume id '{id}' already has a run in flight — let it finish or \
             cancel it before resuming"
        ))),
        Some(_) => Ok(()),
    }
}

/// The resumed child's continuation message. Lean by design: the child's own
/// history already carries the persona and the task contract — the resume
/// only needs to say that the interruption is over, that prior progress
/// counts, and what to do next. Byte-identical across resumed siblings (no
/// per-child bytes — the cache invariant `compose_child_message` pins).
fn compose_resume_message(wave_channel: bool) -> String {
    let mut out = String::from(
        "Your previous run was interrupted mid-task. This message continues that same \
         task: your conversation history carries the original contract and every step you \
         already took, and your worktree still holds your edits when it survived. Continue \
         from where you left off — do not restart from scratch or re-read what you already \
         know — finish the task, then report per your report contract: done/not-done, the \
         verification result, and files changed.",
    );
    if wave_channel {
        out.push_str(
            "\n\nYou share a wave channel with your sibling workers: call \
             `swarm_channel` (action `post`) to broadcast short coordination notes \
             — file claims, interface contracts, decisions — and (action `read`) \
             after each significant step and before claiming files or finalizing \
             shared interfaces, so sibling notes and mid-wave operator steers \
             reach you in time.",
        );
    }
    out
}

/// A child's terminal status, as the progress stream reports it. `Failed` is for
/// errors; a child that ran out of turns or was stopped says so, because the
/// planner's next move and the operator's row both turn on that difference.
fn phase_for(status: &shared::swarm::GrubRunStatus) -> SwarmPhase {
    match status {
        shared::swarm::GrubRunStatus::Completed => SwarmPhase::Completed,
        shared::swarm::GrubRunStatus::MaxIterations => SwarmPhase::MaxIterations,
        shared::swarm::GrubRunStatus::Cancelled => SwarmPhase::Cancelled,
        shared::swarm::GrubRunStatus::Failed => SwarmPhase::Failed,
    }
}

/// The worker persona — rendered for the child's seat — plus the task, the
/// iteration budget, and the optional sibling channel.
fn compose_child_message(
    task: &str,
    wave_channel: bool,
    iteration_cap: Option<i64>,
    seat: SeatShape,
) -> String {
    // Trim: the asset file ends with a newline, and the persona should sit
    // exactly one blank line above the task body. The seat paragraph is
    // substituted here rather than handed to the model as a placeholder: what
    // "your workspace" means differs per seat, and the wrong paragraph teaches
    // a workspace the child does not have.
    let persona = WORKER_PERSONA
        .trim()
        .replace("{seat_contract}", seat_contract(seat));
    let body = format!("{persona}\n\n{task}");
    let body = match iteration_cap {
        Some(cap) if cap > 0 => format!(
            "{body}\n\nYou have {cap} iterations for this task. That is a budget, not \
             a suggestion: make the decisive edit rather than another orienting read, \
             and finish inside it. If the work genuinely cannot fit, deliver the \
             largest complete piece and say plainly in your final message what is \
             left."
        ),
        _ => body,
    };
    if !wave_channel {
        return body;
    }
    format!(
        "{body}\n\nYou share a wave channel with your sibling workers: call \
         `swarm_channel` (action `post`) to broadcast short coordination notes \
         — file claims, interface contracts, decisions — and (action `read`) \
         after each significant step and before claiming files or finalizing \
         shared interfaces, so sibling notes and mid-wave operator steers \
         reach you in time."
    )
}

#[async_trait]
impl SwarmOrchestrator for PoolOrchestrator {
    fn run_context(&self) -> SwarmRunContext {
        self.run_context.clone()
    }

    fn max_task_chars(&self) -> usize {
        self.config.max_task_chars
    }

    fn background_in_flight(&self) -> usize {
        self.background.in_flight()
    }

    fn drain_background_updates(&self) -> Vec<shared::swarm::BackgroundUpdate> {
        self.background.drain()
    }

    async fn wait_background_updates(&self) -> Vec<shared::swarm::BackgroundUpdate> {
        self.background.wait_updates().await
    }

    fn live_children(&self) -> Vec<shared::swarm::LiveChild> {
        self.roster.snapshot()
    }

    /// Children of EARLIER planner turns on this session that still matter to
    /// the turn reading now.
    ///
    /// Each chat turn is its own swarm run, so a predecessor's seats live under
    /// a different run id: the read walks the session's runs and returns two
    /// kinds of news.
    ///
    /// * **Still working** — a `started` seat whose own child run is live. The
    ///   new planner must see it and must not respawn that work.
    /// * **Finished after this turn began** — a terminal seat of an earlier run
    ///   that ended at or after this run's start, carrying the child's last
    ///   assistant text. That is the turn's inherited result: without it the
    ///   outcome of a wave the planner never launched would land only in the
    ///   operator's board.
    ///
    /// A seat whose child run is gone and which finished before this turn began
    /// is neither — it is history, and the wave grid settles it. No supervisor
    /// means no liveness filter: live rows are reported as they stand rather
    /// than silently dropped.
    async fn adopted_children(&self) -> Vec<shared::swarm::LiveChild> {
        let pool = match self.pool() {
            Ok(pool) => pool,
            Err(_) => return Vec::new(),
        };
        let Some(memory) = pool.memory_handle() else {
            return Vec::new();
        };
        let session = self.run_context.parent_session_id.clone();
        let runs = match memory
            .list_swarm_runs_for_session(&session, ADOPTION_RUN_WINDOW)
            .await
        {
            Ok(runs) => runs,
            Err(_) => return Vec::new(),
        };
        let live_sessions: Option<HashSet<String>> = match &self.supervisor {
            Some(supervisor) => match supervisor.active_runs().await {
                Ok(runs) => Some(
                    runs.into_iter()
                        .filter_map(|run| run.ticket.session_id)
                        .collect(),
                ),
                // An unreadable registry must not invent adoption.
                Err(_) => return Vec::new(),
            },
            None => None,
        };
        let mut adopted = Vec::new();
        for run in runs {
            if run.run_id == self.run_context.swarm_run_id {
                continue;
            }
            let finished_since_turn = run
                .finished_at
                .as_deref()
                .and_then(parse_durable_timestamp)
                .is_some_and(|finished| finished >= self.run_context.started_at);
            if run_is_terminal(&run.status) && !finished_since_turn {
                continue;
            }
            let children = match memory.list_swarm_children(&run.run_id).await {
                Ok(children) => children,
                Err(_) => continue,
            };
            for child in children {
                if child.status == "started" {
                    if let Some(live) = &live_sessions {
                        if !live.contains(&child.child_session_id) {
                            continue;
                        }
                    }
                    let resolved_access =
                        adopted_seat_access(memory, &child.child_session_id).await;
                    adopted.push(shared::swarm::LiveChild {
                        child_index: child.child_index as usize,
                        wave_index: child.wave_index,
                        specialist: child.specialist,
                        session_id: Some(child.child_session_id),
                        status: "running".to_string(),
                        // The durable seat stores the assigned task, not the
                        // composed message — the predecessor's turn, not the
                        // child, owned that text.
                        task_message: child.task.clone(),
                        task: child.task,
                        iteration_cap: None,
                        // An adopted seat comes from a durable row written by a
                        // predecessor turn; no clock was recorded with it, and a
                        // delegated seat never carries one.
                        wall_clock_seconds: None,
                        resolved_access,
                        elapsed_seconds: 0,
                        activity: Vec::new(),
                        tool_calls: child.steps.unwrap_or(0) as usize,
                        final_answer: None,
                    });
                } else if finished_since_turn {
                    let answer = last_assistant_answer(memory, &child.child_session_id).await;
                    let resolved_access =
                        adopted_seat_access(memory, &child.child_session_id).await;
                    adopted.push(shared::swarm::LiveChild {
                        child_index: child.child_index as usize,
                        wave_index: child.wave_index,
                        specialist: child.specialist,
                        session_id: Some(child.child_session_id),
                        status: child.status.clone(),
                        task_message: child.task.clone(),
                        task: child.task,
                        iteration_cap: None,
                        wall_clock_seconds: None,
                        resolved_access,
                        elapsed_seconds: 0,
                        activity: Vec::new(),
                        tool_calls: child.steps.unwrap_or(0) as usize,
                        final_answer: Some(answer),
                    });
                }
            }
        }
        adopted
    }

    /// Post the planner's steer onto this session's live wave board(s). The
    /// board is broadcast by design (every child reads every note), so a
    /// targeted steer carries `@child N:` — the target child sees it at its
    /// next boundary, and its siblings see the plan change too, which is the
    /// coordination the board exists for. A refusal carries the board's own
    /// reason so the planner can fix the note instead of the wave.
    async fn steer_children(
        &self,
        child_index: Option<usize>,
        message: &str,
    ) -> shared::swarm::SteerOutcome {
        let Some(registry) = self.wave_registry.as_ref() else {
            return shared::swarm::SteerOutcome::default();
        };
        let message = match child_index {
            Some(index) => format!("@child {index}: {message}"),
            None => message.to_string(),
        };
        let report = registry
            .post_note_report(
                &self.run_context.parent_session_id,
                crate::channel::PLANNER_STEER_AUTHOR,
                &message,
            )
            .await;
        shared::swarm::SteerOutcome {
            landed: report.landings.len(),
            rejections: report.rejections,
        }
    }

    fn cancel_children(&self, child_index: Option<usize>) -> usize {
        let handles: Vec<tokio_util::sync::CancellationToken> = {
            let registry = self
                .child_cancels
                .lock()
                .expect("child cancel registry poisoned");
            match child_index {
                Some(index) => registry.get(&index).cloned().into_iter().collect(),
                None => registry.values().cloned().collect(),
            }
        };
        for token in &handles {
            token.cancel();
        }
        handles.len()
    }

    fn for_run(&self, ctx: SwarmRunContext) -> Arc<dyn SwarmOrchestrator> {
        Arc::new(Self {
            pool: self.pool.clone(),
            config: Arc::clone(&self.config),
            small_brain_agents: Arc::clone(&self.small_brain_agents),
            flow: flow_gate(&self.config, ctx.worker_count),
            event_sink: self.event_sink.clone(),
            activity_sink: self.activity_sink.clone(),
            supervisor: self.supervisor.clone(),
            generation_id: self.generation_id,
            run_context: ctx,
            apply_locks: Arc::clone(&self.apply_locks),
            agent_types: Arc::clone(&self.agent_types),
            wave_registry: self.wave_registry.clone(),
            // Fresh spend window: the budget covers one launch, not the
            // process.
            child_token_spend: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            background: Arc::new(BackgroundState::new()),
            roster: Arc::new(LiveRoster::new()),
            child_high_water: Arc::default(),
            next_subagent_index: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            // Fresh per run: a child index is meaningful only inside the run
            // that spawned it, so a stop must never reach another run's seat.
            child_cancels: Arc::new(Mutex::new(std::collections::HashMap::new())),
            // Same launch family, same flow scope — a run rebuilt from this
            // orchestrator keeps its hermetic/shared decision.
            process_flow: self.process_flow,
        })
    }

    async fn swarm_spawn(
        &self,
        request: SwarmSpawnRequest,
    ) -> Result<shared::swarm::SwarmSpawnOutcome> {
        let pool = self.pool()?;
        let run_ctx = &self.run_context;
        let parent = run_ctx.parent_session_id.clone();
        // Resumes occupy the same worker slots as fresh tasks — a wave may
        // mix them (re-task two interrupted children, spawn one new).
        let wave_size = request.tasks.len() + request.resume.len();
        if wave_size == 0 {
            return Err(Error::Agent(
                "swarm_spawn: at least one task or resume id is required".to_string(),
            ));
        }
        if wave_size > run_ctx.worker_count {
            return Err(Error::Agent(format!(
                "swarm_spawn: {wave_size} task(s)/resume(s) exceed the {worker_count} worker slot(s)",
                worker_count = run_ctx.worker_count
            )));
        }
        // Resume validation (F-SWARM-03): every id must exist, be a swarm
        // child of THIS parent, and have no run in flight — all checked
        // before anything spawns, so a bad id fails the whole call cleanly
        // instead of stranding half a wave.
        let base_sha = self.resolve_wave_base(&pool, &request).await?;
        let resume_targets = self.validate_resume_targets(&pool, &request.resume).await?;
        // Wave budget (swarm.max_waves): slots bound one wave's concurrency,
        // this bounds the run's total fan-out. The planner prompt advertises
        // the budget, so an over-budget call is a planner mistake worth
        // surfacing as a tool error it can react to (wrap up and report what
        // remains).
        let max_waves = self.config.max_waves;
        if request.wave_index > max_waves as i64 {
            return Err(Error::Agent(format!(
                "swarm_spawn: wave {} exceeds the configured wave budget \
                 (swarm.max_waves = {max_waves}). Wrap up within the remaining \
                 waves and report what remains undone.",
                request.wave_index
            )));
        }
        // The parent `swarm_runs` row is created by the launch ceremony (the
        // gateway's swarm route). Chat runs and benchmark cells delegate
        // without one — and child rows FK-reference it — so create it here,
        // from the run context, before any child can start. The values are the
        // run's own: a row recording one worker while three children run is a
        // lie every board renders.
        if let Some(memory) = pool.memory_handle() {
            if memory.get_swarm_run(&run_ctx.swarm_run_id).await?.is_none() {
                let goal = request
                    .tasks
                    .first()
                    .map(|task| task_preview(&task.task))
                    .or_else(|| {
                        request
                            .resume
                            .first()
                            .map(|id| format!("resume child {id}"))
                    })
                    .unwrap_or_else(|| "delegated wave".to_string());
                memory
                    .upsert_swarm_run(
                        &run_ctx.swarm_run_id,
                        &parent,
                        &goal,
                        "running",
                        run_ctx.worker_count,
                        &run_ctx.approval_policy,
                        &chrono::Utc::now(),
                        None,
                        None,
                        None,
                    )
                    .await?;
                // No launch ceremony will ever finalize this row, so mark it
                // delegated: the delegating run's own terminal settle may close
                // it, and a launch-owned row must never be touched there — that
                // would race `finalize_swarm_run`'s rollup write.
                memory
                    .set_swarm_run_origin(&run_ctx.swarm_run_id, "delegated")
                    .await?;
            }
        }
        // Run-wide token budget (`[swarm] max_total_tokens`): planner spend
        // (durable `agent_runs` in the launch window — the rollup's scoping
        // rule) + this orchestrator's accumulated child spend. At/over the
        // limit the wave is refused with a wrap-up directive — the budget
        // stops the *next* wave; children already billed drain to completion
        // and their work stays applicable. Unset by default: no gate.
        let WaveStaging {
            profiles,
            wave_board,
            wave_registration,
        } = self
            .stage_wave(&pool, &request, run_ctx, &parent, wave_size)
            .await?;
        let config = Arc::clone(&self.config);
        // Children run on their own tasks and report over a channel, never in a
        // `JoinSet`: dropping a `JoinSet` aborts every task inside it, so a
        // superseded planner turn (or any dropped future in the wave) killed
        // children mid-model-call and their work died with them
        // (`interrupted — driving future was dropped before finalizing`). With
        // the channel, a dropped receiver costs only the in-call results: the
        // tasks run to a terminal record, push their `Finished`, and settle
        // their rows. Only the wave's own cancellation stops a child.
        let (result_tx, mut result_rx) =
            tokio::sync::mpsc::unbounded_channel::<Result<GrubRunResult>>();
        let mut scheduled = 0usize;
        // One seat per wave member, in input order: fresh tasks first (the
        // planner's `tasks` array), then the validated resumes. Each seat
        // becomes one child index — the digest, events, and apply contract
        // key off that index regardless of whether the child is fresh or
        // resumed.
        let seats: Vec<WaveSeat> = request
            .tasks
            .into_iter()
            .map(WaveSeat::Fresh)
            .chain(resume_targets.into_iter().map(WaveSeat::Resume))
            .collect();
        let recorded_max = self.recorded_max(&pool).await?;
        let allocated_indices = self.reserve_wave(recorded_max, &seats)?;
        // F-SWARM-13: a background launch (`swarm_spawn { background: true }`)
        // validates exactly like a blocking wave, then detaches — the drain
        // and settle run on their own task, results reach the planner through
        // the background stream (drained + injected at iteration boundaries),
        // and this call returns immediately with the wave's seat manifest.
        let background_mode = request.background;
        // Resolve every seat's access BEFORE anything spawns: an explicit tier
        // wins, an omitted one inherits the session's, and an unarmed
        // escalation is refused here instead of being silently downgraded.
        let resolved_access: Vec<shared::swarm::ResolvedSeatAccess> = seats
            .iter()
            .map(|seat| match seat {
                WaveSeat::Fresh(task) => {
                    resolve_wave_seat_access(task.access, run_ctx.full_access_children)
                }
                WaveSeat::Resume(target) => Ok(resume_seat_access(target.access)),
            })
            .collect::<Result<Vec<_>>>()?;
        let launched: Vec<shared::swarm::LaunchedChild> = seats
            .iter()
            .zip(allocated_indices.iter())
            .zip(resolved_access.iter())
            .enumerate()
            .map(|(idx, ((seat, child_index), access))| {
                let (pinned, preview) = match seat {
                    WaveSeat::Fresh(task) => (None, task_preview(&task.task)),
                    WaveSeat::Resume(target) => (
                        target.specialist.clone(),
                        format!("resume child {}", target.session_id),
                    ),
                };
                let specialist = pinned.unwrap_or_else(|| profiles[idx % profiles.len()].clone());
                shared::swarm::LaunchedChild {
                    child_index: *child_index,
                    specialist,
                    task_preview: preview,
                    resolved_access: *access,
                }
            })
            .collect();
        for (seat_order, ((seat, child_index), resolved)) in seats
            .into_iter()
            .zip(allocated_indices)
            .zip(resolved_access)
            .enumerate()
        {
            // Launch ramp: past the first `ramp_initial` children, each start
            // is spaced `ramp_delay_ms` behind its predecessor so early
            // failures and provider rate limits surface before the full width
            // commits. The semaphore still bounds concurrent width — the ramp
            // only spaces the starts. A cancelled run stops scheduling
            // instead of grinding through the remaining pace ticks;
            // already-spawned children drain through the join loop below.
            if let Some(pause) =
                ramp_pause_for(seat_order, config.ramp_initial, config.ramp_delay_ms)
            {
                if run_ctx
                    .cancel_token
                    .as_ref()
                    .is_some_and(|token| token.is_cancelled())
                {
                    tracing::info!(
                        child_index,
                        "swarm_spawn: run cancelled mid-ramp; remaining children not scheduled"
                    );
                    break;
                }
                tokio::time::sleep(pause).await;
            }
            let pool = Arc::clone(&pool);
            // Host-owned round-robin profile assignment. The model does not
            // choose the specialist — except a resumed child, which routes
            // back to the specialist that ran it (when still configured).
            let (pinned, task, resume) = match seat {
                WaveSeat::Fresh(task) => (None, task.task, None),
                // A resumed seat continues its own confined worktree seat, not
                // the parent's tier: a Full Access session must not escalate a
                // re-run past the boundary its first attempt ran under.
                WaveSeat::Resume(target) => (
                    target.specialist.clone(),
                    format!("resume child {}", target.session_id),
                    Some(target),
                ),
            };
            let specialist =
                pinned.unwrap_or_else(|| profiles[seat_order % profiles.len()].clone());
            let parent = parent.clone();
            // Each child runs on a fresh orchestrator view that shares the
            // concurrency semaphore (the real bound) but owns its own pool
            // upgrade + parent snapshot for the spawned task.
            let this = Arc::new(self.share_state());
            let wave_channel = wave_board.as_ref().map(|board| {
                let view: Arc<dyn WaveChannel> = Arc::new(
                    board.authored(shared::swarm::worker_author_label(child_index, &specialist)),
                );
                view
            });
            // Register before spawn: a fast child can finish during the ramp.
            // Blocking waves return inline and must not drain another wave's notes.
            let background_stream = background_mode.then(|| self.background.register_child());
            let bg_stream = background_stream.clone();
            let specialist_for_error = specialist.clone();
            let task_for_error = task.clone();
            let tx = result_tx.clone();
            let base_sha = base_sha.clone();
            tokio::spawn(async move {
                let outcome = this
                    .run_child(
                        &pool,
                        ChildRequest {
                            specialist,
                            task,
                            parent_session_id: parent,
                            wave_index: request.wave_index,
                            child_index,
                            wave_size,
                            access: resolved.tier,
                            // A wave child is always worktree-isolated — the
                            // shared-tree seat is the `grug_agent` tool's
                            // read-only default, never a wave's.
                            shared_tree: false,
                            base_sha,
                            resume,
                            wave_channel,
                            background: background_stream,
                            tool_allowlist: None,
                            type_instructions: None,
                            // Waves are NEVER direct — sibling disjointness
                            // depends on worktree isolation.
                            direct_write: false,
                            subagent: false,
                            sandbox_override: None,
                        },
                    )
                    .await;
                if let Some(background) = bg_stream {
                    // Exactly one Finished per scheduled child — the wrapper
                    // owns the in-flight accounting (run_child's error paths
                    // return before any result exists to push).
                    match &outcome {
                        Ok(grub) => background.push_finished(grub.clone()),
                        Err(error) => {
                            let mut failed = crate::result::build_failed_grub_run_result(
                                "(unresolved)",
                                &specialist_for_error,
                                &task_for_error,
                                error,
                            );
                            // A dropped future leaves no trajectory, but the
                            // seat and the child's durable run still know what
                            // it burned — fill that in so the digest is not a
                            // pair of zeros that read as "never started".
                            this.backfill_child_usage(child_index, &mut failed).await;
                            background.push_finished(failed)
                        }
                    }
                }
                let _ = tx.send(outcome);
            });
            scheduled += 1;
        }
        // F-SWARM-13: a background wave detaches here. The drain + settle run
        // on their own task (which also owns the wave registration and the
        // board, so the steering join keeps the live board for the wave's
        // real lifetime); results reach the planner through the background
        // stream — each child's wrapper pushed `Finished` — and this call
        // returns immediately with the wave's seat manifest. The task holds
        // the pool only weakly: a gateway shutdown that drops the pool fails
        // the still-running children (startup recovery sweeps the rows)
        // instead of pinning the process open.
        if background_mode {
            let settler = Arc::new(self.share_state());
            let settle_board = wave_board.clone();
            let settle_registration = wave_registration;
            let settle_parent = parent.clone();
            let settle_wave_index = request.wave_index;
            tokio::spawn(async move {
                let (results, first_error) = drain_wave(&mut result_rx, scheduled).await;
                if first_error.is_some() {
                    // A hard child failure dooms the wave: stop the survivors
                    // through their own cancellation tokens — the wave-level
                    // stop. Never a task abort: that leaves a child mid-edit
                    // with no terminal record.
                    settler.cancel_children(None);
                }
                // Hold the registration across the drain so the steering
                // join keeps the live board for the wave's real lifetime.
                let _live = settle_registration;
                settler
                    .settle_wave(
                        settle_board.as_deref(),
                        &settle_parent,
                        settle_wave_index,
                        &results,
                    )
                    .await;
            });
            return Ok(shared::swarm::SwarmSpawnOutcome::Launched { children: launched });
        }
        // drain the wave to completion; the first hard child failure stops the
        // still-running siblings through their own cancellation tokens (the
        // wave-level stop), and the already-completed results are still
        // collected so the Big Brain sees what landed before the stop.
        let _wave_keepalive = wave_registration;
        let (results, first_error) = drain_wave(&mut result_rx, scheduled).await;
        if first_error.is_some() {
            // The wave-level stop: cancel the survivors' own tokens. Their
            // tasks stay alive to finalize, so each still writes a terminal
            // record instead of vanishing with an aborted future.
            self.cancel_children(None);
        }
        self.settle_wave(wave_board.as_deref(), &parent, request.wave_index, &results)
            .await;
        match first_error {
            None => Ok(shared::swarm::SwarmSpawnOutcome::Completed { results }),
            Some(error) => Err(error),
        }
    }

    /// Run ONE named subagent (Grug Agents, P0): the single-child face of
    /// the same orchestrator `swarm_spawn` drives. No wave assembly — no
    /// dedup, no seat list, no board — but every child-run property is the
    /// shared code path: profile validation, roster rotation, budget gate,
    /// worker probe, isolation, digest, resume, background detach.
    ///
    /// Isolation follows access: `read_only` runs on the PARENT's real
    /// workspace (shared-tree seat, whole-run read-only sandbox clamp);
    /// `workspace_write` runs in a fresh worktree with capture + `swarm_apply`
    /// landing — byte-for-byte today's child path.
    async fn grug_agent(
        &self,
        request: shared::swarm::GrugAgentRequest,
    ) -> Result<shared::swarm::GrugAgentOutcome> {
        let (named_type, roster) = self.resolve_agent_target(&request).await?;
        // Access resolution: an explicit tier wins, a read-only type pin caps
        // it, an omitted one inherits the parent's under Full Access, and a
        // resume keeps the confined seat its first attempt ran under.
        let resumed = !request.resume.is_empty();
        let access = inherited_access(
            request.access,
            self.run_context.full_access_children,
            named_type
                .as_ref()
                .and_then(|agent_type| agent_type.access_pin),
            resumed,
        );
        // Full-access arm: the operator's top tier. The parent session's own
        // Full Access posture resolves into `run_context.full_access_children`
        // at the chat binding — a session outside that posture refuses here,
        // before any pool or budget work. Synchronous, fresh-spawn only, and
        // it owns its seat (no `worktree` argument).
        let full_access = access == SwarmTaskAccess::FullAccess;
        if full_access {
            if !self.run_context.full_access_children {
                return Err(Error::Agent(
                    "grug_agent: full-access children need a Full Access session, and this \
                     thread is not one. No child ran and nothing was downgraded. Operator \
                     action: open the composer's permission pill (the shield beside Send, \
                     bottom right) → \"Full Access…\" → confirm; Session Settings → Approval \
                     policy \"unattended\" + Sandbox \"full access\" is the same pair by hand. \
                     Say to them: \"Turn on Full Access for this thread so I can run a \
                     full-access child.\" Then retry. Omit `access` to inherit this seat \
                     (read_only here) and the call works as-is."
                        .to_string(),
                ));
            }
            if resumed {
                return Err(Error::Agent(
                    "grug_agent: a resumed child continues its own seat — \
                     access=\"full_access\" is fresh-spawn only"
                        .to_string(),
                ));
            }
            if request.background {
                return Err(Error::Agent(
                    "grug_agent: a full-access child edits the real tree — it runs \
                     synchronously so the parent never edits alongside it"
                        .to_string(),
                ));
            }
            if request.worktree.is_some() {
                return Err(Error::Agent(
                    "grug_agent: access=\"full_access\" runs on the parent's real \
                     workspace by definition — the worktree argument does not apply"
                        .to_string(),
                ));
            }
        }
        // Direct-write arm (P2): `worktree: false` on a workspace_write call
        // runs ONE synchronous child on the parent's real workspace — only
        // when the operator armed `direct_writes` on the session roster,
        // never in the background, never on a resume (a resume continues its
        // own worktree).
        if request.worktree == Some(false) {
            if access != SwarmTaskAccess::WorkspaceWrite {
                return Err(Error::Agent(
                    "grug_agent: worktree=false only applies to access=\"workspace_write\"                      calls (read_only children already run on the shared tree)"
                        .to_string(),
                ));
            }
            if !request.resume.is_empty() {
                return Err(Error::Agent(
                    "grug_agent: a resumed child continues its own worktree — \
                     worktree=false is fresh-spawn only"
                        .to_string(),
                ));
            }
            if request.background {
                return Err(Error::Agent(
                    "grug_agent: a direct-write child runs synchronously — the parent \
                     must not edit while the child edits (run it blocking, or drop \
                     worktree=false for an isolated background child)"
                        .to_string(),
                ));
            }
            if !self.run_context.direct_writes {
                return Err(Error::Agent(
                    "grug_agent: direct writes are not armed for this session — turn on \
                     \"Direct edits\" in the Grug Roster panel (oxagent.grug_roster.\
                     direct_writes) to let one child write the real tree"
                        .to_string(),
                ));
            }
        }
        let pool = self.pool()?;
        let run_ctx = &self.run_context;
        // Budget gate: the same scoping a wave entry gets (planner spend in
        // the run window + this run's child spend), so a chat run's
        // delegation family respects `[swarm] max_total_tokens` too.
        let planner_tokens = self.planner_tokens_in_launch_window(&pool).await;
        self.check_budget(planner_tokens)?;
        // Validate the resume target (exists, child of THIS session, nothing
        // in flight) before anything spawns.
        let mut validated = self
            .validate_resume_targets(&pool, request.resume.as_slice())
            .await?;
        let resume = validated.pop();
        // Direct-write = all constraints satisfied (validated pre-pool) AND
        // a fresh spawn (a resume continues its own worktree). A full-access
        // child takes the same seat — solo-locked, checkpoint-pinned — plus
        // the per-child sandbox override.
        let direct_write = full_access
            || (access == SwarmTaskAccess::WorkspaceWrite
                && request.worktree == Some(false)
                && resume.is_none());
        let (seat_no, child_index) = self.reserve_single(self.recorded_max(&pool).await?)?;
        // Specialist: the named Small Brain, the type's pinned profile, or
        // roster rotation when omitted (same rule as a wave seat, advanced
        // per call).
        let specialist = match (&request.agent, &named_type) {
            (Some(name), None) => name.clone(),
            (Some(_), Some(agent_type)) => match &agent_type.model {
                Some(profile) => {
                    // A type pinning a profile must aim at an admissible
                    // worker (Small Brain or session-roster member) — an
                    // unknown reference fails here with the live roster
                    // named (did-you-mean dialect).
                    self.ensure_worker_profile(profile)?;
                    profile.clone()
                }
                None => roster[(seat_no as usize) % roster.len()].clone(),
            },
            _ => roster[(seat_no as usize) % roster.len()].clone(),
        };
        // Liveness probe (same `[swarm] worker_probe` default as a wave): a
        // dead specialist fails the call before a child is billed.
        let specialist = if self.config.worker_probe {
            self.probe_worker_roster(&pool, std::slice::from_ref(&specialist))
                .await?
                .into_iter()
                .next()
                .unwrap_or_else(|| specialist.clone())
        } else {
            specialist
        };
        // Isolation follows access (the direction decision): default
        // read_only on the shared tree; a resume always continues on its
        // worktree; write access gets a fresh worktree.
        let read_only = access == SwarmTaskAccess::ReadOnly;
        let shared_tree = read_only && resume.is_none();
        let task = match &resume {
            Some(target) => format!("resume child {}", target.session_id),
            None => request.prompt.clone(),
        };
        if !request.background {
            // The child runs on its OWN task: dropping this future (a
            // superseded turn, a disconnected stream) detaches the child
            // instead of killing it mid-edit. The child's lifetime belongs to
            // the wave, not to the turn that asked for it.
            let child_request = ChildRequest {
                specialist: specialist.clone(),
                task,
                parent_session_id: run_ctx.parent_session_id.clone(),
                wave_index: 1,
                child_index,
                wave_size: 1,
                access,
                shared_tree,
                base_sha: None,
                resume,
                wave_channel: None,
                background: None,
                tool_allowlist: named_type
                    .as_ref()
                    .filter(|agent_type| !agent_type.tools.is_empty())
                    .map(|agent_type| agent_type.tools.clone()),
                type_instructions: named_type
                    .as_ref()
                    .and_then(|agent_type| agent_type.instructions.clone()),
                direct_write,
                subagent: true,
                sandbox_override: full_access.then(|| "full-access".to_string()),
            };
            let this = Arc::new(self.share_state());
            let child_pool = Arc::clone(&pool);
            let result =
                tokio::spawn(async move { this.run_child(&child_pool, child_request).await })
                    .await
                    .map_err(|error| {
                        Error::Agent(format!("grug_agent: the child's task was lost: {error}"))
                    })??;
            // Fold this child's spend into the run-budget ledger — the wave
            // drain does it per wave; a subagent folds per child.
            let spend = result.total_tokens as u64;
            if spend > 0 {
                self.child_token_spend
                    .fetch_add(spend, std::sync::atomic::Ordering::Relaxed);
            }
            return Ok(shared::swarm::GrugAgentOutcome::Completed {
                result: Box::new(result),
            });
        }
        // Background: a 1-wide detached wave. The wrapper owns the Finished
        // push (exactly once per child) and the spend fold; the result
        // reaches the planner through the same background stream the runner
        // drains at iteration boundaries.
        let background = self.background.register_child();
        let this = Arc::new(self.share_state());
        let specialist_for_error = specialist.clone();
        let task_for_error = task.clone();
        let specialist_for_task = specialist.clone();
        let parent_session_id = run_ctx.parent_session_id.clone();
        let tool_allowlist = named_type
            .as_ref()
            .filter(|agent_type| !agent_type.tools.is_empty())
            .map(|agent_type| agent_type.tools.clone());
        let type_instructions = named_type
            .as_ref()
            .and_then(|agent_type| agent_type.instructions.clone());
        tokio::spawn(async move {
            let outcome = this
                .run_child(
                    &pool,
                    ChildRequest {
                        specialist: specialist_for_task,
                        task,
                        parent_session_id,
                        wave_index: 1,
                        child_index,
                        wave_size: 1,
                        access,
                        shared_tree,
                        base_sha: None,
                        resume,
                        wave_channel: None,
                        background: Some(Arc::clone(&background)),
                        tool_allowlist,
                        type_instructions,
                        direct_write,
                        subagent: true,
                        sandbox_override: full_access.then(|| "full-access".to_string()),
                    },
                )
                .await;
            match &outcome {
                Ok(grub) => background.push_finished(grub.clone()),
                Err(error) => {
                    background.push_finished(crate::result::build_failed_grub_run_result(
                        "(unresolved)",
                        &specialist_for_error,
                        &task_for_error,
                        error,
                    ))
                }
            }
            if let Ok(grub) = &outcome {
                let spend = grub.total_tokens as u64;
                if spend > 0 {
                    this.child_token_spend
                        .fetch_add(spend, std::sync::atomic::Ordering::Relaxed);
                }
            }
        });
        Ok(shared::swarm::GrugAgentOutcome::Launched {
            child_index,
            specialist,
            task_preview: task_preview(&request.prompt),
        })
    }

    /// Apply a single child's captured changes onto the Big Brain's workspace.
    /// Resolves the child's commit from its (run-derived) ref name — never
    /// trusting a client-supplied SHA — then runs the same clean-tree →
    /// matching-HEAD → cherry-pick → delete-ref sequence as the REST
    /// `apply_child_artifact` endpoint. The two paths serialize per-workspace
    /// via [`apply_lock_for`](Self::apply_lock_for) so a tool apply and an
    /// operator apply can't race on the same repo.
    ///
    /// Used by the `swarm_apply` tool so the Big Brain can persist a child's
    /// work on explicit user request. Never called automatically.
    async fn apply_child(
        &self,
        workspace: &std::path::Path,
        child_index: usize,
    ) -> Result<shared::swarm::ApplyOutcome> {
        use shared::swarm::ApplyOutcome;

        let run_ctx = &self.run_context;
        let expected_ref = git::ref_name(&run_ctx.swarm_run_id, child_index);

        // Resolve the commit from the run-derived ref. This proves the commit
        // belongs to this run + child before we touch the workspace — a caller
        // can't trick us into cherry-picking an arbitrary SHA.
        let commit = match git::commit_at_ref(workspace, &expected_ref).await {
            Ok(sha) => sha,
            Err(_) => {
                return Ok(ApplyOutcome::Rejected {
                    reason: format!(
                        "child {child_index} has no captured artifact for run {} \
                         (it may have made no changes, or its ref was already applied/discarded)",
                        run_ctx.swarm_run_id
                    ),
                });
            }
        };

        // Per-workspace serial lock so concurrent applies (tool + REST) can't
        // race on the check-and-cherry-pick window.
        let lock = self.apply_lock_for(workspace).await;
        let _guard = lock.lock().await;

        // 1. Clean tree — refuse to clobber uncommitted user work.
        if !git::repo_is_clean(workspace).await? {
            return Ok(ApplyOutcome::Rejected {
                reason:
                    "Target tree has uncommitted changes. Commit or stash them before applying."
                        .to_string(),
            });
        }
        // 2. Snapshot the head we matched against so the cherry-pick (still
        //    under the lock) can't land onto a moved branch. We reuse HEAD as
        //    the expected head — the lock guarantees it can't move between this
        //    read and the cherry-pick.
        let head = git::current_head(workspace).await?;
        // 3. Cherry-pick. On conflict, git aborts internally and leaves the
        //    repo clean.
        match git::cherry_pick(workspace, &commit).await? {
            git::CherryPickResult::Applied { new_head } => {
                // 4. Delete the durable ref so a second apply of the same child
                //    is cleanly rejected above. Best-effort.
                let _ = git::delete_ref(workspace, &expected_ref).await;
                // 5. Flip the durable child row off `pending_review` — the
                //    read-projection behind the run snapshot and the desktop
                //    wave grid must agree with what actually happened on the
                //    tool path, not only on the REST apply path. Best-effort:
                //    a store miss degrades the snapshot, never the apply.
                if let Some(pool) = self.pool.upgrade() {
                    if let Some(store) = pool.memory_handle() {
                        if let Err(error) = store
                            .update_swarm_child_integration_state(
                                &run_ctx.swarm_run_id,
                                child_index as i64,
                                "applied",
                            )
                            .await
                        {
                            tracing::warn!(
                                ?error,
                                child_index,
                                run = %run_ctx.swarm_run_id,
                                "swarm_apply: failed to record applied integration state"
                            );
                        }
                    }
                }
                tracing::info!(
                    child_index,
                    run = %run_ctx.swarm_run_id,
                    new_head = %new_head,
                    was_head = %head,
                    "swarm_apply: child applied"
                );
                Ok(ApplyOutcome::Applied { new_head })
            }
            git::CherryPickResult::Conflict { message } => {
                tracing::warn!(
                    child_index,
                    run = %run_ctx.swarm_run_id,
                    "swarm_apply: child cherry-pick conflicted (repo left clean)"
                );
                if let Some(pool) = self.pool.upgrade() {
                    if let Some(store) = pool.memory_handle() {
                        let _ = store
                            .update_swarm_child_integration_state(
                                &run_ctx.swarm_run_id,
                                child_index as i64,
                                "conflict",
                            )
                            .await;
                    }
                }
                Ok(ApplyOutcome::Conflict { message })
            }
        }
    }
}

impl PoolOrchestrator {
    /// Acquire (or lazily create) the per-workspace serial apply lock. Keyed by
    /// canonicalized workspace path so the tool apply path and the REST apply
    /// endpoint racing on the same repo serialize. The REST endpoint has its
    /// own lock map on transport state; this one covers the tool path and any
    /// concurrent tool invocations.
    async fn apply_lock_for(&self, workspace: &std::path::Path) -> Arc<tokio::sync::Mutex<()>> {
        let key = workspace.to_path_buf();
        let mut map = self.apply_locks.lock().expect("swarm apply_locks poisoned");
        map.entry(key)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    /// Settle a drained wave: AIMD telemetry, durable wave-note persist +
    /// trail retention, the run-budget spend fold, and the F-SWARM-11
    /// progress-ledger append. Shared by the foreground drain and the
    /// background detacher so both paths settle identically. Best-effort
    /// throughout — a dropped pool (background wave outliving shutdown)
    /// logs and skips the memory-backed steps, never the spend fold.
    async fn settle_wave(
        &self,
        board: Option<&SharedWaveChannel>,
        parent: &str,
        wave_index: i64,
        results: &[GrubRunResult],
    ) {
        // F-SWARM-02 telemetry: the launch's AIMD summary after this wave
        // (shrink/grow events, requeues, final width) — the §5 measurement
        // surface. Tracing-only here; the durable per-run record is the
        // finalize-time `SwarmRunRollup` in `swarm_runs.result_json`, which
        // folds this snapshot in via `oxagent.swarm_flow_stats`.
        let flow_stats = self.flow.stats();
        if flow_stats.shrinks > 0 || flow_stats.grows > 0 || flow_stats.requeues > 0 {
            tracing::info!(
                wave = wave_index,
                shrinks = flow_stats.shrinks,
                grows = flow_stats.grows,
                requeues = flow_stats.requeues,
                width = flow_stats.width,
                "swarm flow control summary"
            );
        }
        // Fold the drained wave's child spend into the run budget ledger —
        // the next wave's entry gate reads it. Even on the first-error path
        // the completed children were billed, so their tokens count.
        let wave_spend = wave_token_spend(results);
        if wave_spend > 0 {
            self.child_token_spend
                .fetch_add(wave_spend, std::sync::atomic::Ordering::Relaxed);
        }
        let Some(pool) = self.pool.upgrade() else {
            tracing::debug!("swarm settle: agent pool dropped; memory-backed steps skipped");
            return;
        };
        let Some(memory) = pool.memory_handle() else {
            return;
        };
        // Durable wave notes: persist the board's final state now that the
        // wave has drained (both the success and the first-error-abort path
        // land here), so the coordination trail + operator steers survive the
        // wave and the operator's board read shows them post-run. Best-effort
        // by contract — the wave's result is never failed over a persist.
        if let Some(board) = board {
            let notes = board.notes_since(0);
            if !notes.is_empty() {
                let rows = notes
                    .iter()
                    .map(|note| memory::sqlite::SwarmWaveNoteInput {
                        seq: note.seq,
                        author: note.author.clone(),
                        message: note.message.clone(),
                        at: note.at,
                    })
                    .collect::<Vec<_>>();
                if let Err(error) = memory
                    .replace_swarm_wave_notes(parent, wave_index, rows)
                    .await
                {
                    tracing::warn!(
                        ?error,
                        wave = wave_index,
                        "swarm_spawn: durable wave-note persist failed (best-effort)"
                    );
                }
            }
        }
        // Trail retention (`[swarm] wave_retention`, default 100): bound the
        // per-session durable trail right after the persist — the newest `keep`
        // waves' notes survive, older waves' notes are pruned. Unconditional:
        // a note-less wave must still advance the window. Best-effort by the
        // same contract as the persist above.
        if let Err(error) = memory
            .prune_swarm_wave_notes(parent, self.config.wave_retention)
            .await
        {
            tracing::warn!(
                ?error,
                wave = wave_index,
                "swarm_spawn: wave-note retention prune failed (best-effort)"
            );
        }
        // F-SWARM-11: append the drained wave to the planner session's
        // durable progress ledger. The agent's session brief re-injects it
        // after history while the run is live, so compaction can never shed
        // a wave's outcome the planner still integrates against. Best-effort:
        // a metadata write failure logs and never fails the wave — recorded
        // on the first-error path too (a partial wave is exactly when the
        // planner most needs the record). The board's per-author activity
        // rides along, so collaboration uptake is computable from the
        // persisted record.
        let entry = shared::swarm::SwarmLedgerWave::from_results(
            wave_index,
            results,
            &board
                .map(SharedWaveChannel::channel_activity)
                .unwrap_or_default(),
        );
        let swarm_run_id = self.run_context.swarm_run_id.clone();
        if let Err(error) = memory
            .update_session_metadata(&parent.to_string(), |meta| {
                let _ = shared::swarm::SwarmLedger::record_wave(meta, &swarm_run_id, entry);
            })
            .await
        {
            tracing::warn!(
                ?error,
                wave = wave_index,
                "swarm_spawn: progress-ledger persist failed (best-effort)"
            );
        }
        // F-SWARM-02: the launch's AIMD flow snapshot rides the session
        // metadata so the terminal rollup can read it after this
        // orchestrator is gone (per-launch state — a different run id
        // replaces it). Best-effort by the same contract as the ledger
        // append.
        if let Err(error) = memory
            .update_session_metadata(&parent.to_string(), |meta| {
                let _ = shared::swarm::SwarmFlowStatsSnapshot::record(
                    meta,
                    &swarm_run_id,
                    shared::swarm::SwarmFlowStatsSnapshot {
                        width: flow_stats.width,
                        max_width: flow_stats.max,
                        shrinks: flow_stats.shrinks,
                        grows: flow_stats.grows,
                        requeues: flow_stats.requeues,
                    },
                );
            })
            .await
        {
            tracing::warn!(
                ?error,
                wave = wave_index,
                "swarm_spawn: flow-stats persist failed (best-effort)"
            );
        }
    }

    async fn recorded_max(&self, pool: &AgentPool) -> Result<Option<usize>> {
        let Some(memory) = pool.memory_handle() else {
            return Ok(None);
        };
        let children = memory
            .list_swarm_children(&self.run_context.swarm_run_id)
            .await
            .map_err(|error| Error::Agent(format!("reading recorded children failed: {error}")))?;
        children
            .iter()
            .map(|child| child.child_index)
            .max()
            .map(|index| {
                usize::try_from(index)
                    .map_err(|_| Error::Agent("invalid recorded child index".into()))
            })
            .transpose()
    }

    // Reserve before setup. A failed launch can leave a gap, never a reusable id.
    fn reserve_indices(
        &self,
        recorded_max: Option<usize>,
        count: usize,
    ) -> Result<std::ops::RangeInclusive<usize>> {
        let mut high = self
            .child_high_water
            .lock()
            .map_err(|_| Error::Agent("child index allocator poisoned".into()))?;
        let floor = (*high).max(recorded_max.unwrap_or_default());
        let end = floor
            .checked_add(count)
            .filter(|end| i64::try_from(*end).is_ok())
            .ok_or_else(|| Error::Agent("child index exhausted".into()))?;
        *high = end;
        Ok(floor.saturating_add(1)..=end)
    }

    fn reserve_single(&self, recorded_max: Option<usize>) -> Result<(u64, usize)> {
        let child_index = *self.reserve_indices(recorded_max, 1)?.end();
        let seat_no = self
            .next_subagent_index
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok((seat_no, child_index))
    }

    fn reserve_wave(&self, recorded_max: Option<usize>, seats: &[WaveSeat]) -> Result<Vec<usize>> {
        let existing = |seat: &WaveSeat| match seat {
            WaveSeat::Resume(target) => target.child_index,
            WaveSeat::Fresh(_) => None,
        };
        let floor = seats.iter().filter_map(existing).chain(recorded_max).max();
        let count = seats.iter().filter(|seat| existing(seat).is_none()).count();
        let mut fresh = self.reserve_indices(floor, count)?;
        seats
            .iter()
            .map(|seat| {
                existing(seat)
                    .or_else(|| fresh.next())
                    .ok_or_else(|| Error::Agent("missing child reservation".into()))
            })
            .collect()
    }

    /// A per-child / per-detached-task view sharing every `Arc`ed field of
    /// this orchestrator (the pool stays weak; the run context is per-run
    /// immutable and cheap to clone).
    fn share_state(&self) -> Self {
        Self {
            pool: self.pool.clone(),
            config: Arc::clone(&self.config),
            small_brain_agents: Arc::clone(&self.small_brain_agents),
            flow: Arc::clone(&self.flow),
            event_sink: self.event_sink.clone(),
            activity_sink: self.activity_sink.clone(),
            supervisor: self.supervisor.clone(),
            generation_id: self.generation_id,
            run_context: self.run_context.clone(),
            apply_locks: Arc::clone(&self.apply_locks),
            agent_types: Arc::clone(&self.agent_types),
            wave_registry: self.wave_registry.clone(),
            child_token_spend: Arc::clone(&self.child_token_spend),
            background: Arc::clone(&self.background),
            roster: Arc::clone(&self.roster),
            child_high_water: Arc::clone(&self.child_high_water),
            next_subagent_index: Arc::clone(&self.next_subagent_index),
            child_cancels: Arc::clone(&self.child_cancels),
            process_flow: self.process_flow,
        }
    }
}

impl std::fmt::Debug for PoolOrchestrator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PoolOrchestrator")
            .field("default_workers", &self.config.default_workers)
            .field("max_workers", &self.config.max_workers)
            .field("preserve_worktrees", &self.config.preserve_worktrees)
            .finish()
    }
}

/// The launch ramp's pacing decision: how long to wait before scheduling
/// `child_index` (0-based). The first `ramp_initial` children (and any child
/// once pacing is disabled with a zero delay) start immediately; every child
/// past the initial burst waits one interval, which — with the sequential
/// scheduling loop — spaces starts one interval apart. Split out pure so the
/// schedule contract is unit-testable without a pool.
fn ramp_pause_for(
    child_index: usize,
    ramp_initial: usize,
    ramp_delay_ms: u64,
) -> Option<std::time::Duration> {
    if child_index < ramp_initial.max(1) || ramp_delay_ms == 0 {
        return None;
    }
    Some(std::time::Duration::from_millis(ramp_delay_ms.min(60_000)))
}

/// The access a fresh wave seat actually runs at. An explicit tier wins; an
/// omitted one inherits the session's — a Full Access session (operator armed
/// `full_access_children`) hands the seat its full sandbox, but a wave seat is
/// ALWAYS worktree-isolated, so the inherited grant is the sandbox, never the
/// parent's real tree. An unarmed session's omitted seat stays read-only (the
/// historical wave default), and an explicit escalation on an unarmed session
/// is refused instead of silently downgraded.
fn resolve_wave_seat_access(
    requested: Option<SwarmTaskAccess>,
    full_access_children: bool,
) -> Result<shared::swarm::ResolvedSeatAccess> {
    match requested {
        Some(SwarmTaskAccess::FullAccess) if !full_access_children => Err(Error::Agent(
            "swarm_spawn: access=\"full_access\" needs a Full Access session — turn on Full \
             Access (unattended + full-access sandbox), or omit access to inherit the seat"
                .to_string(),
        )),
        Some(SwarmTaskAccess::FullAccess) => Ok(shared::swarm::ResolvedSeatAccess::full_isolated()),
        Some(SwarmTaskAccess::WorkspaceWrite) => {
            Ok(shared::swarm::ResolvedSeatAccess::workspace_write())
        }
        Some(SwarmTaskAccess::ReadOnly) => Ok(shared::swarm::ResolvedSeatAccess::read_only()),
        None if full_access_children => Ok(shared::swarm::ResolvedSeatAccess::full_isolated()),
        None => Ok(shared::swarm::ResolvedSeatAccess::read_only()),
    }
}

/// The access a RESUMED seat runs at: the tier its own spawn stamped, never a
/// fresh grant. A read-only child cannot come back as a writer; a row that
/// predates the stamp keeps the historical write seat (that is what resume was
/// for — finishing the worktree work it started).
fn resume_seat_access(recorded: Option<SwarmTaskAccess>) -> shared::swarm::ResolvedSeatAccess {
    match recorded {
        Some(SwarmTaskAccess::ReadOnly) => shared::swarm::ResolvedSeatAccess::read_only(),
        Some(SwarmTaskAccess::FullAccess) => shared::swarm::ResolvedSeatAccess::full_isolated(),
        Some(SwarmTaskAccess::WorkspaceWrite) => {
            shared::swarm::ResolvedSeatAccess::workspace_write()
        }
        None => shared::swarm::ResolvedSeatAccess::workspace_write(),
    }
}

/// wins, a read-only type pin caps whatever resolved, and an omitted request
/// inherits the parent's — a Full Access session hands its own reach to every
/// child it spawns, so delegated work never lands in a tighter box than the
/// parent. A pin never raises a tier: an explicit escalation is refused by
/// `resolve_agent_target` before this runs.
///
/// A RESUME is the exception: it continues the seat its first attempt ran
/// under, an isolated worktree, so an omitted request resolves to
/// `workspace_write` instead of inheriting Full Access. A Full Access session
/// would otherwise turn every re-run into a refusal (or, worse, an escalation
/// of a confined child) the moment the seat is continued.
fn inherited_access(
    requested: Option<SwarmTaskAccess>,
    full_access_children: bool,
    pin: Option<SwarmTaskAccess>,
    resumed: bool,
) -> SwarmTaskAccess {
    match requested {
        Some(access) => access,
        None if pin == Some(SwarmTaskAccess::ReadOnly) => SwarmTaskAccess::ReadOnly,
        None if resumed => SwarmTaskAccess::WorkspaceWrite,
        None if full_access_children => SwarmTaskAccess::FullAccess,
        None => SwarmTaskAccess::ReadOnly,
    }
}

/// The network posture a child runs under. A child never exceeds its parent:
/// when the launching run has network the child inherits that grant, and when
/// the parent is confined the child stays confined — the worker profile's own
/// default is a narrower choice, never a wider one, so a profile with network
/// on cannot reach the network through a delegated seat.
fn child_network_policy(
    parent: shared::command_policy::NetworkPolicy,
) -> shared::command_policy::NetworkPolicy {
    parent
}

/// The sandbox mode strings the child scoped-config rail understands.
const SANDBOX_FULL_ACCESS: &str = "full-access";
/// The confined jail: every command sandboxed, writes jailed to the run's
/// workspace roots.
const SANDBOX_ALL: &str = "all";

/// The sandbox a child seat runs under. Precedence: the per-child arm
/// (`grug_agent {access: "full_access"}`), the launch's run-wide stamp, then
/// the seat's own access tier.
///
/// Inheritance is tier-scoped, never blanket. An OMITTED access under a Full
/// Access posture resolves to a `FullAccess` seat, and that seat gets the
/// parent's host-exec sandbox — delegated work never lands in a tighter box
/// than the operator's own session. An explicit `read_only` or
/// `workspace_write` seat is a request for the confined jail, so it resolves
/// to [`SANDBOX_ALL`]: it cannot pick up host exec from the launch stamp or
/// from a worker config whose own `sandbox_mode` is already full-access, and
/// a full-access mode on such a seat is a contradiction, not a grant.
fn child_sandbox_override(
    run_ctx: &SwarmRunContext,
    request_override: Option<String>,
    access: SwarmTaskAccess,
) -> Option<String> {
    let confined = access != SwarmTaskAccess::FullAccess || !run_ctx.full_access_children;
    let explicit = request_override.filter(|mode| !confined || mode != SANDBOX_FULL_ACCESS);
    let stamped = run_ctx
        .child_sandbox_mode
        .clone()
        .filter(|mode| !confined || mode != SANDBOX_FULL_ACCESS);
    let tier_default = match access {
        // Host exec needs the Full Access posture behind the seat, not just
        // the tier: anywhere else the mode is the jail.
        SwarmTaskAccess::FullAccess if run_ctx.full_access_children => SANDBOX_FULL_ACCESS,
        _ => SANDBOX_ALL,
    };
    // Always resolved: an unset override would leave the child on the base
    // config's mode, which is full-access whenever the operator runs Full
    // Access — the leak this rail exists to close.
    Some(
        explicit
            .or(stamped)
            .unwrap_or_else(|| tier_default.to_string()),
    )
}

/// How many of the session's recent swarm runs the adoption read walks. A chat
/// session's runs are one per planner turn, so this covers a long run of turns
/// without scanning the whole table.
const ADOPTION_RUN_WINDOW: i64 = 10;

/// Whether a durable run row's status is terminal — nothing under it can still
/// be working.
fn run_is_terminal(status: &str) -> bool {
    matches!(
        status,
        "completed" | "failed" | "cancelled" | "interrupted" | "timed_out"
    )
}

/// Cap on the inherited answer an adopted finished seat renders. The full text
/// lives on the child's own flight receipt; this is a status line.
const ADOPTED_ANSWER_CHARS: usize = 800;

/// Parse a durable timestamp (ISO 8601 TEXT). An absent or unparseable value is
/// `None` — a legacy row must never read as "finished just now".
fn parse_durable_timestamp(raw: &str) -> Option<shared::types::Timestamp> {
    chrono::DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|parsed| parsed.with_timezone(&chrono::Utc))
}

/// The last assistant text a finished child left — the answer the planner that
/// adopted its seat is owed.
async fn last_assistant_answer(memory: &memory::Memory, child_session: &str) -> String {
    let session = memory::SessionId::from(child_session.to_string());
    let (messages, _total) = memory
        .get_history_page(&session, Some(12), None, None, false)
        .await;
    messages
        .iter()
        .rev()
        .filter(|message| message.role == shared::types::MessageRole::Assistant)
        .find_map(|message| Some(message.content.trim()).filter(|text| !text.is_empty()))
        .map(|text| shared::text::ellipsize(text, ADOPTED_ANSWER_CHARS))
        .unwrap_or_else(|| "(no assistant text — read the child's flight receipt)".to_string())
}

/// The tier a durable child row ran at, from the spawn-time stamp
/// (`SWARM_CHILD_ACCESS_KEY`). A row that predates the stamp keeps the
/// historical write seat — the same rule `resume_seat_access` applies.
async fn adopted_seat_access(
    memory: &memory::Memory,
    child_session: &str,
) -> shared::swarm::ResolvedSeatAccess {
    let recorded = memory
        .get_session_metadata(&memory::SessionId::from(child_session.to_string()))
        .await
        .and_then(|meta| {
            meta.metadata
                .get(shared::swarm::SWARM_CHILD_ACCESS_KEY)
                .and_then(|value| value.as_str())
                .and_then(shared::swarm::SwarmTaskAccess::parse)
        });
    resume_seat_access(recorded)
}

/// Drain every scheduled child's result. Returns the completed results plus the
/// first error, if any — the foreground path fails the call on it; the
/// background path stops the survivors and logs (the planner sees the per-child
/// failures through the stream instead).
async fn drain_wave(
    results_rx: &mut tokio::sync::mpsc::UnboundedReceiver<Result<GrubRunResult>>,
    scheduled: usize,
) -> (Vec<GrubRunResult>, Option<Error>) {
    let mut results = Vec::with_capacity(scheduled);
    let mut first_error: Option<Error> = None;
    for _ in 0..scheduled {
        match results_rx.recv().await {
            Some(Ok(result)) => results.push(result),
            Some(Err(error)) => {
                tracing::warn!(?error, "swarm_spawn: one child failed; stopping siblings");
                first_error = Some(error);
                break;
            }
            None => break,
        }
    }
    (results, first_error)
}

/// A drained wave's child token total — what folds into the run-budget
/// ledger. Pure so the accounting contract is unit-testable without a pool.
fn wave_token_spend(results: &[GrubRunResult]) -> u64 {
    results
        .iter()
        .map(|result| result.total_tokens as u64)
        .sum()
}

/// Build the per-launch AIMD flow gate (F-SWARM-02): width `worker_count`
/// clamped to the configured bounds, tuning launch-frozen from `[swarm]`.
fn flow_gate(config: &config::SwarmConfig, worker_count: usize) -> Arc<SwarmFlow> {
    SwarmFlow::new(
        worker_count.clamp(1, config.max_workers as usize),
        FlowTuning {
            shrink_cooldown: std::time::Duration::from_millis(config.flow_shrink_cooldown_ms),
            quiet_grow: std::time::Duration::from_millis(config.flow_quiet_grow_ms),
        },
    )
}

/// A construct-and-share handle. The launch path (gateway / CLI) builds a
/// `PoolOrchestrator`, wraps it, and binds the orchestrator plus the
/// `swarm_spawn` tool to the runtime generation.
#[derive(Clone)]
pub struct PoolOrchestratorHandle {
    pub orchestrator: Arc<dyn SwarmOrchestrator>,
}

/// A minimal `SwarmRunContext` for the fixture tests below. One definition for
/// every module in this file: the struct carries a dozen fields, and a second
/// copy that missed a new one would not fail — it would quietly build the old
/// shape.
#[cfg(test)]
fn test_run_context() -> SwarmRunContext {
    SwarmRunContext {
        child_channel: true,
        swarm_run_id: "test-run".into(),
        worker_count: 2,
        approval_policy: "workspace".into(),
        worker_profiles: vec!["worker".into()],
        worker_reasoning: std::collections::HashMap::new(),
        direct_writes: false,
        full_access_children: false,
        parent_network: shared::command_policy::NetworkPolicy::default(),
        parent_max_turns: None,
        parent_session_id: "test-session".into(),
        started_at: chrono::Utc::now(),
        child_sandbox_mode: None,
        apply_policy: "agent".to_string(),
        cancel_token: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn child_deadline_cancels_and_reports_timeout_even_if_runner_exits_cleanly() {
        let token = tokio_util::sync::CancellationToken::new();
        let result = run_with_child_deadline(
            async {
                token.cancelled().await;
                Ok(())
            },
            &token,
            1,
        )
        .await;
        assert!(token.is_cancelled());
        assert!(
            matches!(result, Err(Error::Timeout(message)) if message.contains("child_wall_clock_seconds (1s)"))
        );
    }

    #[tokio::test(start_paused = true)]
    async fn child_deadline_bounds_unresponsive_cleanup_and_keeps_normal_results() {
        let token = tokio_util::sync::CancellationToken::new();
        assert_eq!(
            run_with_child_deadline(async { Ok(42) }, &token, 1)
                .await
                .unwrap(),
            42
        );
        assert!(!token.is_cancelled());
        let start = tokio::time::Instant::now();
        let result = run_with_child_deadline(std::future::pending::<Result<()>>(), &token, 1).await;
        assert!(matches!(result, Err(Error::Timeout(_))));
        assert_eq!(start.elapsed(), std::time::Duration::from_secs(6));
    }

    fn seat_base_git(repo: &std::path::Path, args: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .current_dir(repo)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output);
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    async fn seat_base_fixture() -> (
        shared::test_artifacts::TempArtifact,
        Arc<AgentPool>,
        PoolOrchestrator,
    ) {
        let repo = shared::test_artifacts::TempArtifact::workspace("oxagent-agent-fleet-test");
        let checkout = repo.path().join("checkout");
        std::fs::create_dir(&checkout).unwrap();
        git::ensure_repository(&checkout).await.unwrap();
        seat_base_git(&checkout, &["tag", "seat-stale"]);
        seat_base_git(
            &checkout,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "--allow-empty",
                "-m",
                "newer",
            ],
        );
        seat_base_git(&checkout, &["tag", "seat-requested"]);
        seat_base_git(&checkout, &["checkout", "--detach", "seat-stale"]);
        let mut config = config::Config::default();
        config.agent.workspace = checkout.canonicalize().unwrap();
        let memory = memory::Store::open_sqlite(repo.path().join("memory.db"))
            .await
            .unwrap();
        let pool = Arc::new(
            AgentPool::from_config_with_catalog(
                Arc::new(config),
                Arc::clone(&memory),
                Arc::new(tools::ToolCatalogBuilder::new().build()),
            )
            .await
            .unwrap(),
        );
        let mut context = test_run_context();
        memory
            .create_session(
                context.parent_session_id.clone(),
                shared::types::SessionMetadata::new(),
            )
            .await
            .unwrap();
        context.worker_profiles = vec!["local".into()];
        let orchestrator = PoolOrchestrator::new(
            Arc::downgrade(&pool),
            Arc::new(config::SwarmConfig::default()),
            HashSet::from(["local".into()]),
            context,
        );
        (repo, pool, orchestrator)
    }

    #[tokio::test]
    async fn capture_failure_keeps_edits_but_success_releases_the_tree() {
        let (fixture, pool, orchestrator) = seat_base_fixture().await;
        let repo = fixture.path().join("checkout");
        let request = ChildRequest {
            specialist: "local".into(),
            task: "do the thing".into(),
            parent_session_id: orchestrator.run_context.parent_session_id.clone(),
            wave_index: 1,
            child_index: 1,
            wave_size: 1,
            access: SwarmTaskAccess::WorkspaceWrite,
            shared_tree: false,
            base_sha: None,
            resume: None,
            wave_channel: None,
            background: None,
            tool_allowlist: None,
            type_instructions: None,
            direct_write: false,
            subagent: false,
            sandbox_override: None,
        };
        for (status, fault) in [
            ("completed", "index"),
            ("completed", "index.lock"),
            ("cancelled", "index.lock"),
            ("completed", ""),
        ] {
            let session = uuid::Uuid::new_v4().to_string();
            let tree = git::Worktree::create(&repo, &session, None).await.unwrap();
            let path = tree.path.clone();
            std::fs::write(path.join("child.txt"), "recoverable").unwrap();
            // Corrupt only this checkout's index (status fails), or lock it (staging fails).
            let fail = !fault.is_empty();
            if fail {
                let file = seat_base_git(&path, &["rev-parse", "--git-path", fault]);
                std::fs::write(file, "").unwrap();
            }
            let mut trajectory = agent::TrajectoryRecord::new(
                session.clone(),
                "swarm-task",
                None,
                "edit",
                "local",
                None,
            );
            trajectory.status = status.into();
            let mut outcome = orchestrator
                .capture_child_artifact(ChildCaptureInput {
                    pool: &pool,
                    request: &request,
                    seat: ChildSeat::Worktree(tree, git::CarriedChanges::default()),
                    resolved: "local",
                    run_result: &Ok(("local".into(), trajectory)),
                    child_session: &session,
                    direct_write_checkpoint: &None,
                })
                .await
                .unwrap();
            if fail {
                let disposable = outcome.worktree_seat.is_some();
                let recovered = outcome.worktree_seat.take();
                let recovered = match recovered {
                    Some(tree) => tree,
                    None => git::Worktree::attach(&repo, &path).await.unwrap(),
                };
                let bytes = std::fs::read_to_string(path.join("child.txt")).unwrap();
                recovered.dispose().await.unwrap();
                assert!(
                    !disposable,
                    "{status} capture failure sent edits for disposal"
                );
                assert_eq!(bytes, "recoverable");
                assert!(outcome.artifact_summary.is_none());
                assert!(outcome
                    .capture_failure
                    .unwrap()
                    .contains(&path.display().to_string()));
            } else {
                assert!(outcome.capture_failure.is_none());
                outcome.worktree_seat.unwrap().dispose().await.unwrap();
                assert_eq!(outcome.artifact_summary.unwrap().status, "captured");
            }
            assert!(!path.exists());
        }
    }

    async fn assert_seat_base(base_ref: Option<&str>, expected_ref: &str) {
        let (fixture, pool, orchestrator) = seat_base_fixture().await;
        let repo = fixture.path().join("checkout");
        let expected = seat_base_git(&repo, &["rev-parse", expected_ref]);
        let spawn_request = serde_json::from_value(serde_json::json!({
            "tasks": [{"task": "inspect the checkout"}],
            "base_ref": base_ref,
        }))
        .unwrap();
        let base_sha = orchestrator
            .resolve_wave_base(&pool, &spawn_request)
            .await
            .unwrap();
        let request = ChildRequest {
            specialist: "local".into(),
            task: "inspect the checkout".into(),
            parent_session_id: orchestrator.run_context.parent_session_id.clone(),
            wave_index: 1,
            child_index: 1,
            wave_size: 1,
            access: SwarmTaskAccess::ReadOnly,
            shared_tree: false,
            base_sha,
            resume: None,
            wave_channel: None,
            background: None,
            tool_allowlist: None,
            type_instructions: None,
            direct_write: false,
            subagent: false,
            sandbox_override: None,
        };
        let (session, seat, _) = orchestrator
            .place_child_seat(
                &pool,
                &request,
                "local".into(),
                repo.clone(),
                &orchestrator.run_context,
            )
            .await
            .unwrap();
        if base_ref.is_some() {
            assert_ne!(seat_base_git(&repo, &["rev-parse", "HEAD"]), expected);
        }
        let ChildSeat::Worktree(worktree, _) = seat else {
            panic!("expected a worktree seat")
        };
        let metadata = pool
            .memory_handle()
            .unwrap()
            .get_session_metadata(&session)
            .await
            .unwrap();
        assert_eq!(
            metadata
                .metadata
                .get("oxagent.swarm_base_sha")
                .and_then(serde_json::Value::as_str),
            Some(expected.as_str())
        );
        assert_eq!(
            seat_base_git(&worktree.path, &["rev-parse", "HEAD"]),
            expected
        );
        worktree.dispose().await.unwrap();
    }

    #[tokio::test]
    async fn seat_base_requested_ref_matches_record_and_worktree_head() {
        assert_seat_base(Some("seat-requested"), "seat-requested").await;
    }

    #[tokio::test]
    async fn seat_base_default_records_stale_checkout_head() {
        assert_seat_base(None, "seat-stale").await;
    }

    #[tokio::test]
    async fn seat_base_unresolvable_ref_creates_no_seat_or_worktree() {
        let (fixture, pool, orchestrator) = seat_base_fixture().await;
        let repo = fixture.path().join("checkout");
        let before = seat_base_git(&repo, &["worktree", "list", "--porcelain"]);
        let memory = pool.memory_handle().unwrap();
        let sessions_before = memory.sessions().await;
        let request = serde_json::from_value(serde_json::json!({
            "tasks": [{"task": "inspect the checkout"}],
            "base_ref": "no-such-seat-base",
            "background": true,
        }))
        .unwrap();
        let result = orchestrator.swarm_spawn(request).await;
        assert!(
            matches!(result, Err(ref error) if error.to_string().contains("no-such-seat-base")),
            "{result:?}"
        );
        assert!(pool
            .memory_handle()
            .unwrap()
            .list_swarm_children(&orchestrator.run_context.swarm_run_id)
            .await
            .unwrap()
            .is_empty());
        assert_eq!(memory.sessions().await, sessions_before);
        assert_eq!(
            seat_base_git(&repo, &["worktree", "list", "--porcelain"]),
            before
        );
    }

    /// The rust_vst wave: a child killed at its turn ceiling is salvage, not a
    /// discard — its worktree captures exactly like a completed child's, so the
    /// patched files survive as a durable ref. A hard error (the tree may be
    /// inconsistent) and a read-only seat (it never wrote) still do not.
    #[test]
    fn a_deadline_death_reads_as_deadline_in_the_roster() {
        // A seat the clock ended must not read as a plain `failed`, which reads as a
        // broken child: the harness kill has its own word, and an ordinary error
        // keeps the generic one.
        let deadline: Error = Error::Timeout("exceeded max_turn_seconds (900s)".into());
        assert_eq!(deadline_roster_status(&deadline), Some("failed (deadline)"));
        let watchdog: Error = Error::Llm("Turn watchdog fired: model turn exceeded 60s".into());
        assert_eq!(deadline_roster_status(&watchdog), Some("failed (deadline)"));
        let broken: Error = Error::Agent("provider exploded".into());
        assert_eq!(deadline_roster_status(&broken), None);
    }

    #[test]
    fn a_deadline_kill_still_captures_its_worktree() {
        let mut trajectory = agent::TrajectoryRecord::new(
            "child-session".to_string(),
            "swarm-task",
            None,
            "do the thing",
            "test-model",
            None,
        );
        trajectory.status = "completed".to_string();
        let completed: Result<(String, agent::TrajectoryRecord)> = Ok(("grug".into(), trajectory));
        assert!(capture_is_worthwhile(&completed, false, true));
        assert!(
            !capture_is_worthwhile(&completed, true, true),
            "a read-only seat never wrote anything to capture"
        );

        let deadline: Result<(String, agent::TrajectoryRecord)> =
            Err(Error::Timeout("exceeded max_turn_seconds (900s)".into()));
        assert!(
            capture_is_worthwhile(&deadline, false, true),
            "a deadline kill is mid-work salvage, not a discard"
        );
        assert!(!capture_is_worthwhile(&deadline, false, false));

        let broken: Result<(String, agent::TrajectoryRecord)> =
            Err(Error::Agent("provider exploded".into()));
        assert!(
            !capture_is_worthwhile(&broken, false, true),
            "a hard error may have left the tree mid-edit"
        );
    }

    /// A Full Access parent hands its own sandbox to a Full Access seat —
    /// which is what an OMITTED access resolves to under that posture, waves
    /// included, so a wave child's `cargo build` runs on the same host reach as
    /// the parent's identical command instead of a confined sandbox.
    /// An explicit confined seat is the other half of the rule: `read_only`
    /// and `workspace_write` keep the jail, never the inherited host exec.
    #[test]
    fn a_full_access_run_hands_its_sandbox_to_a_full_access_seat_only() {
        use SwarmTaskAccess as Access;
        let mut run_ctx = test_run_context();
        run_ctx.full_access_children = true;
        assert_eq!(
            child_sandbox_override(&run_ctx, None, Access::FullAccess).as_deref(),
            Some("full-access"),
            "the inherited seat reaches a wave child, not only a grug_agent seat"
        );
        for confined in [Access::ReadOnly, Access::WorkspaceWrite] {
            assert_eq!(
                child_sandbox_override(&run_ctx, None, confined).as_deref(),
                Some("all"),
                "{confined:?}: an explicit confined seat never inherits host exec"
            );
            assert_eq!(
                child_sandbox_override(&run_ctx, Some("full-access".to_string()), confined)
                    .as_deref(),
                Some("all"),
                "{confined:?}: a full-access arm on a confined seat is a contradiction, \
                 not a grant"
            );
        }

        // No Full Access posture means no grant at all, whatever the seat
        // claims: the mode is resolved explicitly instead of falling back to
        // the base config, which may itself be full-access.
        run_ctx.full_access_children = false;
        assert_eq!(
            child_sandbox_override(&run_ctx, None, Access::FullAccess).as_deref(),
            Some("all")
        );
        assert_eq!(
            child_sandbox_override(&run_ctx, None, Access::ReadOnly).as_deref(),
            Some("all"),
            "a confined session leaves the child in the jail, never the base config's mode"
        );

        run_ctx.full_access_children = true;
        run_ctx.child_sandbox_mode = Some("full-access".to_string());
        assert_eq!(
            child_sandbox_override(&run_ctx, None, Access::FullAccess).as_deref(),
            Some("full-access"),
            "the launch's run-wide stamp is the operator's explicit choice"
        );
        assert_eq!(
            child_sandbox_override(&run_ctx, None, Access::WorkspaceWrite).as_deref(),
            Some("all"),
            "the stamp never reaches a seat that asked for the jail"
        );

        run_ctx.child_sandbox_mode = None;
        assert_eq!(
            child_sandbox_override(
                &run_ctx,
                Some("full-access".to_string()),
                Access::FullAccess
            )
            .as_deref(),
            Some("full-access"),
            "the per-child arm outranks the inheritance"
        );
    }

    #[test]
    fn child_iteration_cap_inherits_the_parent_when_swarm_cap_is_unset() {
        // Precedence: the operator's override ([swarm] max_iterations), then the
        // model's own configured budget (the worker profile's number), then the
        // spawning session's ceiling. A profile recording no preference (0)
        // falls through rather than uncapping the child.
        let mut config = config::SwarmConfig::default();
        assert_eq!(
            config.max_iterations, None,
            "shipped default has no override"
        );
        let mut run_ctx = test_run_context();
        run_ctx.parent_max_turns = Some(200);

        assert_eq!(
            child_iteration_cap(&config, &run_ctx, 1234),
            Some(1234),
            "the model's own budget outranks the ceiling it borrowed from the parent"
        );
        assert_eq!(
            child_iteration_cap(&config, &run_ctx, 0),
            Some(200),
            "no model preference falls back to the session ceiling"
        );

        config.max_iterations = Some(32);
        assert_eq!(
            child_iteration_cap(&config, &run_ctx, 1234),
            Some(32),
            "the operator's override wins over the model's number"
        );

        config.max_iterations = None;
        run_ctx.parent_max_turns = None;
        assert_eq!(
            child_iteration_cap(&config, &run_ctx, 0),
            None,
            "fleet falls back to the worker profile's cap"
        );
    }

    #[test]
    fn ramp_paces_only_past_the_initial_burst() {
        // The first burst starts immediately; every child after it waits one
        // interval. A zero delay disables pacing entirely, and the initial
        // count never falls below one (the first child always starts now).
        assert_eq!(ramp_pause_for(0, 5, 700), None);
        assert_eq!(ramp_pause_for(4, 5, 700), None);
        assert_eq!(
            ramp_pause_for(5, 5, 700),
            Some(std::time::Duration::from_millis(700))
        );
        assert_eq!(
            ramp_pause_for(9, 5, 700),
            Some(std::time::Duration::from_millis(700))
        );
        assert_eq!(ramp_pause_for(9, 5, 0), None);
        assert_eq!(ramp_pause_for(0, 0, 700), None);
        // An operator-set huge interval is clamped to a sane ceiling.
        assert_eq!(
            ramp_pause_for(5, 5, 600_000),
            Some(std::time::Duration::from_millis(60_000))
        );
    }

    /// An orchestrator over a dead pool handle: enough for the pure gates
    /// (`check_budget`, wave accounting) — they must not need the pool.
    fn budget_orchestrator(max_total_tokens: Option<u64>) -> PoolOrchestrator {
        PoolOrchestrator::new(
            Weak::new(),
            Arc::new(config::SwarmConfig {
                max_total_tokens,
                ..config::SwarmConfig::default()
            }),
            HashSet::from(["worker".to_string()]),
            test_run_context(),
        )
    }

    /// A minimal child result for the budget-accounting tests.
    fn minimal_grub_result() -> GrubRunResult {
        GrubRunResult {
            session_id: "child-1".to_string(),
            specialist: "worker".to_string(),
            task: "do the thing".to_string(),
            status: shared::swarm::GrubRunStatus::Completed,
            final_response: None,
            final_reasoning: None,
            error: None,
            changed_files: Vec::new(),
            artifact: None,
            steps: Vec::new(),
            step_count: 0,
            prompt_tokens: 0,
            completion_tokens: 0,
            total_tokens: 0,
            blocked: None,
        }
    }

    // Exercise the launch gate and background stream without a provider, pool,
    // worktrees or launch pacing. No worker can finish before all hold permits.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "manual wide-wave capacity probe"]
    async fn mock_grug_capacity() {
        for width in [64, 1_000, 2_048] {
            let config = config::SwarmConfig {
                max_workers: width as u32,
                ..Default::default()
            };
            let gate = flow_gate(&config, width);
            for _ in 0..3 {
                tokio::time::timeout(std::time::Duration::from_secs(10), mock_wave(&gate, width))
                    .await
                    .expect("workers could not overlap or drain");
            }
            report_wave_size(width);
        }
    }

    async fn mock_wave(gate: &Arc<SwarmFlow>, width: usize) {
        use shared::swarm::BackgroundUpdate;
        use std::time::Instant;
        let start = Instant::now();
        let state = Arc::new(BackgroundState::new());
        let barrier = Arc::new(tokio::sync::Barrier::new(width + 1));
        let mut tasks = tokio::task::JoinSet::new();
        for index in 1..=width {
            let worker = state.register_child();
            let gate = gate.clone();
            let barrier = barrier.clone();
            tasks.spawn(async move {
                let _permit = gate.acquire(Instant::now()).await.unwrap();
                let mut result = minimal_grub_result();
                result.session_id = format!("child-{index}");
                worker.push_started(index, &result.specialist, &result.session_id);
                barrier.wait().await;
                worker.push_finished(result);
            });
        }
        barrier.wait().await;
        let admitted = start.elapsed();
        while let Some(join) = tasks.join_next().await {
            join.unwrap();
        }
        assert_eq!(state.in_flight(), 0);
        let mut sessions = std::collections::HashSet::new();
        let updates = state.drain();
        assert_eq!(updates.len(), 2 * width);
        for (i, update) in updates.into_iter().enumerate() {
            match update {
                BackgroundUpdate::Started { session_id, .. } => {
                    assert!(i < width && sessions.insert(session_id))
                }
                BackgroundUpdate::Finished { result } => {
                    assert!(i >= width && sessions.remove(&result.session_id))
                }
            }
        }
        assert!(sessions.is_empty());
        eprintln!(
            "overlap={width} admitted={admitted:?} drained={:?}",
            start.elapsed()
        );
    }

    fn report_wave_size(width: usize) {
        use shared::swarm::{
            child_name, SwarmLedger, SwarmLedgerChild, SwarmLedgerWave, SWARM_LEDGER_MAX_BYTES,
        };
        let names: std::collections::HashSet<_> =
            (1..=width).map(|i| child_name("probe", i)).collect();
        let children = (1..=width)
            .map(|child_index| SwarmLedgerChild {
                child_index,
                specialist: "worker".into(),
                task_preview: format!("Review file {child_index}"),
                status: shared::swarm::GrubRunStatus::Completed,
                changed_files: 0,
                total_tokens: 100,
                channel_posts: 0,
                channel_reads: 0,
                channel_automatic_deliveries: 0,
            })
            .collect();
        let mut meta = shared::types::SessionMetadata::new();
        SwarmLedger::record_wave(
            &mut meta,
            "probe",
            SwarmLedgerWave {
                wave_index: 1,
                children,
                total_tokens: (100 * width) as u64,
            },
        )
        .unwrap();
        let bytes = serde_json::to_vec(&SwarmLedger::load(&meta).unwrap())
            .unwrap()
            .len();
        eprintln!(
            "unique names={}/{width} ledger={bytes}/{SWARM_LEDGER_MAX_BYTES} bytes",
            names.len()
        );
    }

    // ---- F-SWARM-02: AIMD flow control ----

    #[test]
    fn rate_limited_child_outcomes_are_classified_for_flow_control() {
        // The classifier bridges the provider's error text (as the pool wraps
        // it) to the flow controller's signal: only rate-shaped failures
        // suspend + requeue; everything else finalizes exactly as before.
        let err = |msg: &str| Err(Error::Agent(msg.to_string()));
        assert!(PoolOrchestrator::outcome_is_rate_limited(&err(
            "All configured providers failed; last failure from 'glm-big': \
             HTTP error: 429 Too Many Requests: requests per minute exceeded"
        )));
        assert!(PoolOrchestrator::outcome_is_rate_limited(&err(
            "rate limit exceeded"
        )));
        assert!(!PoolOrchestrator::outcome_is_rate_limited(&err(
            "All configured providers failed; last failure from 'glm-big': \
             HTTP error: 500 Internal Server Error"
        )));

        // The trajectory-shaped surface: a failed run carries the provider
        // error in `error`.
        let mut trajectory = agent::TrajectoryRecord::new(
            "child-1".to_string(),
            "swarm-task",
            None,
            "do the thing",
            "test-model",
            None,
        );
        trajectory.error = Some("HTTP error: 429 Too Many Requests".to_string());
        assert!(PoolOrchestrator::outcome_is_rate_limited(&Ok((
            "glm-big".to_string(),
            trajectory.clone()
        ))));
        trajectory.error = Some("HTTP error: 503 Service Unavailable".to_string());
        assert!(!PoolOrchestrator::outcome_is_rate_limited(&Ok((
            "glm-big".to_string(),
            trajectory
        ))));
    }

    #[test]
    fn suspended_attempt_tokens_fold_into_the_requeued_result() {
        // "A child's accumulated progress survives requeue" has a billing
        // half: the requeued child's final result totals include the
        // suspended attempts' spend, so the digest, the budget gate, and the
        // rollup see the full cost. An attempt-shaped `Err` carries no
        // trajectory and contributes nothing measurable.
        let mut trajectory = agent::TrajectoryRecord::new(
            "child-1".to_string(),
            "swarm-task",
            None,
            "do the thing",
            "test-model",
            None,
        );
        trajectory.prompt_tokens = 1_000;
        trajectory.completion_tokens = 200;
        trajectory.total_tokens = 1_200;
        let mut accrued = AccruedTokens::default();
        accrued.add(&Ok(("glm-big".to_string(), trajectory)));
        accrued.add(&Err(Error::Agent("HTTP error: 429".to_string())));
        assert_eq!(
            (accrued.prompt, accrued.completion, accrued.total),
            (1_000, 200, 1_200)
        );

        let mut result = minimal_grub_result();
        result.prompt_tokens = 3_000;
        result.completion_tokens = 400;
        result.total_tokens = 3_400;
        accrued.apply(&mut result);
        assert_eq!(result.prompt_tokens, 4_000);
        assert_eq!(result.completion_tokens, 600);
        assert_eq!(result.total_tokens, 4_600);
    }

    #[test]
    fn flow_gate_sizes_from_worker_count_and_tuning() {
        // The per-launch gate: width = worker_count clamped to max_workers,
        // tuning launch-frozen from `[swarm]`.
        let config = config::SwarmConfig {
            max_workers: 4,
            flow_shrink_cooldown_ms: 5_000,
            flow_quiet_grow_ms: 60_000,
            ..config::SwarmConfig::default()
        };
        let flow = flow_gate(&config, 16);
        let stats = flow.stats();
        assert_eq!(stats.width, 4, "clamped to max_workers");
        assert_eq!(stats.max, 4);
        // Tuning is observable through the controller's behavior: a 429
        // halves immediately, and the quiet grow lands on the configured
        // 60 s interval (not the 180 s default).
        let t0 = std::time::Instant::now();
        flow.on_rate_limited(t0);
        assert_eq!(flow.stats().width, 2);
        flow.advance(t0 + std::time::Duration::from_secs(59));
        assert_eq!(flow.stats().width, 2);
        flow.advance(t0 + std::time::Duration::from_secs(60));
        assert_eq!(flow.stats().width, 3);
    }

    // ---- F-SWARM-03: resumable children ----

    fn resume_meta(parent: Option<&str>) -> shared::types::SessionMetadata {
        let mut meta = shared::types::SessionMetadata::new();
        meta.parent_session_id = parent.map(str::to_string);
        meta
    }

    #[test]
    fn resume_validation_matrix_rejects_each_bad_target_with_a_model_visible_message() {
        // F-SWARM-03 acceptance: the full validation matrix — unknown id,
        // not-a-child, wrong parent, already running — each rejected with an
        // error that names the id and tells the planner what to do, plus the
        // happy path through.
        let parent = "test-session";

        // Unknown id.
        let error = validate_resume_target("ghost-1", None, parent, false)
            .expect_err("unknown session")
            .to_string();
        assert!(error.contains("ghost-1"), "{error}");
        assert!(error.contains("not a known session"), "{error}");

        // Not a swarm child (no parent link).
        let error = validate_resume_target("plain-1", Some(&resume_meta(None)), parent, false)
            .expect_err("not a child")
            .to_string();
        assert!(error.contains("plain-1"), "{error}");
        assert!(error.contains("not a swarm child session"), "{error}");

        // A child of a different parent.
        let error = validate_resume_target(
            "foreign-1",
            Some(&resume_meta(Some("other-parent"))),
            parent,
            false,
        )
        .expect_err("wrong parent")
        .to_string();
        assert!(error.contains("foreign-1"), "{error}");
        assert!(error.contains("other-parent"), "{error}");
        assert!(error.contains("not this swarm's session"), "{error}");

        // A live child of this parent — resuming a running child would
        // double-drive one session.
        let error =
            validate_resume_target("live-1", Some(&resume_meta(Some(parent))), parent, true)
                .expect_err("already running")
                .to_string();
        assert!(error.contains("live-1"), "{error}");
        assert!(error.contains("already has a run in flight"), "{error}");

        // The happy path: an interrupted child of this parent, nothing in
        // flight.
        validate_resume_target("child-1", Some(&resume_meta(Some(parent))), parent, false)
            .expect("valid resume target");
    }

    #[test]
    fn resume_message_directs_continuation_and_stays_sibling_stable() {
        // The continuation message leans on the child's own history (the
        // contract is already there), forbids the restart-from-scratch
        // failure mode, and restates the report contract. The channel
        // pointer rides only when the board is wired, and the message is
        // byte-identical across resumed siblings (the cache invariant — no
        // per-child bytes).
        let bare = compose_resume_message(false);
        assert!(bare.contains("interrupted"), "{bare}");
        assert!(bare.contains("do not restart from scratch"), "{bare}");
        assert!(bare.contains("done/not-done"), "{bare}");
        assert!(!bare.contains("swarm_channel"));

        let wired = compose_resume_message(true);
        assert!(wired.contains("swarm_channel"), "{wired}");
        assert_eq!(compose_resume_message(false), bare);
        assert_eq!(compose_resume_message(true), wired);
    }

    #[test]
    fn budget_gate_refuses_waves_once_planner_plus_children_reach_the_limit() {
        // F-SWARM-06 acceptance: budget exhaustion stops further waves. The
        // planner's rebilled input is the dominant spend (3-up audit), so it
        // counts alongside the children; the refusal directs the planner to
        // wrap up and integrate instead of spawning another wave.
        let orchestrator = budget_orchestrator(Some(1_000_000));

        // Under the limit: the wave proceeds.
        orchestrator
            .child_token_spend
            .store(350_000, std::sync::atomic::Ordering::Relaxed);
        orchestrator.check_budget(600_000).expect("under limit");

        // At/over the limit (planner alone can exhaust it): refused, with the
        // wrap-up directive the planner can act on.
        orchestrator
            .child_token_spend
            .store(450_000, std::sync::atomic::Ordering::Relaxed);
        let error = orchestrator
            .check_budget(600_000)
            .expect_err("at the limit the next wave is refused");
        let message = error.to_string();
        assert!(message.contains("budget exhausted"), "{message}");
        assert!(message.contains("swarm_apply"), "{message}");
    }

    #[test]
    fn budget_gate_is_inert_without_a_configured_limit() {
        // The default (unset) budget never refuses a wave — the per-child
        // caps and max_waves stay the structural bounds.
        let orchestrator = budget_orchestrator(None);
        orchestrator
            .child_token_spend
            .store(u64::MAX / 2, std::sync::atomic::Ordering::Relaxed);
        orchestrator
            .check_budget(u64::MAX / 2)
            .expect("no limit configured: unbudgeted run");
    }

    #[test]
    fn wave_spend_folds_every_child_result_into_the_run_ledger() {
        // The accounting half of the gate: a drained wave's results (the
        // completed children — including degraded `Failed` ones, which were
        // still billed) sum into the accumulator the next gate reads.
        let child = |total: usize| GrubRunResult {
            total_tokens: total,
            ..minimal_grub_result()
        };
        assert_eq!(wave_token_spend(&[]), 0);
        assert_eq!(
            wave_token_spend(&[child(150_000), child(120_000), child(0)]),
            270_000
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn drain_wave_keeps_completed_siblings_when_a_peer_fails() {
        // The first-error stop loses no finished child: `settle_wave` records
        // whatever `drain_wave` returned, so a partial wave's budget fold and
        // durable ledger entry depend on the completed results surviving it.
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Result<GrubRunResult>>();
        let _ = tx.send(Ok(minimal_grub_result()));
        let _ = tx.send(Err(Error::Agent("child blew up".to_string())));
        let (results, first_error) = drain_wave(&mut rx, 3).await;

        assert_eq!(
            results.len(),
            1,
            "the completed child survives its sibling's failure"
        );
        assert_eq!(results[0].session_id, "child-1");
        let error = first_error.expect("the failure is surfaced to the call");
        assert!(error.to_string().contains("child blew up"), "{error}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn drain_wave_returns_when_a_child_ends_without_a_result() {
        // A child task that ends without reporting closes its sender; the drain
        // returns instead of waiting out the rest of the wave.
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Result<GrubRunResult>>();
        drop(tx);
        let (results, first_error) = drain_wave(&mut rx, 3).await;
        assert!(results.is_empty());
        assert!(first_error.is_none());
    }

    #[test]
    fn a_child_inherits_network_only_from_an_armed_parent() {
        let on = shared::command_policy::NetworkPolicy { enabled: true };
        let off = shared::command_policy::NetworkPolicy::default();
        assert!(
            child_network_policy(on).enabled,
            "a parent with network grants its children the same reach"
        );
        assert!(
            !child_network_policy(off).enabled,
            "a confined parent leaves its children confined — a profile default is never a grant"
        );
        let mut full_access = test_run_context();
        full_access.full_access_children = true;
        assert_eq!(
            child_sandbox_override(&full_access, None, SwarmTaskAccess::ReadOnly).as_deref(),
            Some("all"),
            "a read-only seat never inherits the Full Access sandbox"
        );
        assert_eq!(
            child_sandbox_override(&full_access, None, SwarmTaskAccess::FullAccess).as_deref(),
            Some("full-access"),
            "a Full Access seat still inherits it"
        );
    }

    #[test]
    fn task_preview_truncates_long_tasks() {
        let short = "do the thing";
        assert_eq!(task_preview(short), "do the thing");

        let long = "x".repeat(500);
        let preview = task_preview(&long);
        assert!(preview.ends_with('…'));
        // 160 chars of content + the ellipsis.
        assert_eq!(preview.chars().count(), 161);
    }

    #[test]
    fn worker_probe_drops_dead_profiles_preserving_roster_order() {
        let roster = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        let probed = vec![
            ("a".to_string(), true),
            ("b".to_string(), false),
            ("c".to_string(), true),
        ];
        assert_eq!(
            live_worker_roster(&roster, &probed).unwrap(),
            vec!["a".to_string(), "c".to_string()]
        );
    }

    #[test]
    fn worker_probe_fails_fast_when_every_roster_profile_is_dead() {
        // Duplicate entries of one dead slug collapse to the same verdict —
        // the all-dead error names the slug once.
        let roster = vec!["dead-slug".to_string(), "dead-slug".to_string()];
        let probed = vec![("dead-slug".to_string(), false)];
        let error = live_worker_roster(&roster, &probed).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("every worker profile probed dead"),
            "{error}"
        );
        assert!(error.to_string().contains("dead-slug"), "{error}");
    }

    #[test]
    fn child_message_names_the_iteration_budget_without_a_deadline() {
        let bounded = compose_child_message("do the thing", false, Some(200), SeatShape::Worktree);
        assert!(
            bounded.contains("You have 200 iterations for this task"),
            "{bounded}"
        );
        assert!(!bounded.contains("wall clock"));
        assert!(bounded.contains("do the thing"), "the task body survives");

        let unbounded = compose_child_message("do the thing", false, None, SeatShape::Worktree);
        assert!(!unbounded.contains("iterations for this task"));
        assert!(!unbounded.contains("wall clock"));

        // `0` is the profile's "no preference" marker, not a zero-turn budget.
        let zero = compose_child_message("do the thing", false, Some(0), SeatShape::Worktree);
        assert!(!zero.contains("iterations for this task"));
        assert!(!zero.contains("wall clock"));
    }

    #[test]
    fn child_message_channel_pointer_sets_a_poll_cadence() {
        // The persona leads, the task body follows; with no board the message
        // is persona + task and nothing else.
        let bare = compose_child_message("do the thing", false, Some(200), SeatShape::Worktree);
        assert!(bare.starts_with("You are a Grug worker"), "persona leads");
        assert!(
            bare.contains("integration.\n\ndo the thing"),
            "task body follows the persona after one blank line"
        );
        assert!(!bare.contains("swarm_channel"));

        let with_channel =
            compose_child_message("do the thing", true, Some(200), SeatShape::Worktree);
        assert!(
            with_channel.starts_with("You are a Grug worker"),
            "the persona still leads"
        );
        assert!(
            with_channel.contains("do the thing"),
            "the task body is present"
        );
        assert!(
            with_channel.contains("swarm_channel"),
            "the pointer names the tool"
        );
        // The cadence — the reach lever for #737's mid-wave steers: reading
        // must happen after each significant step and before claiming files,
        // not only at finalization, and the child must know steers land
        // there.
        assert!(with_channel.contains("after each significant step"));
        assert!(with_channel.contains("before claiming files"));
        assert!(with_channel.contains("operator steers"));
    }

    #[test]
    fn worker_persona_pins_contract_escalation_and_report_shape() {
        // The persona is the other end of the planner's contract-style task
        // shape: the worker must know it OWNS implementation detail inside
        // the binding contract, and must report rather than silently
        // substitute a different design when the task is unachievable.
        assert!(WORKER_PERSONA.contains("You are a Grug worker"));
        assert!(WORKER_PERSONA.contains("contract"));
        assert!(WORKER_PERSONA.contains("yours to decide"));
        assert!(WORKER_PERSONA.contains("Do not redesign the architecture"));
        assert!(WORKER_PERSONA.contains("say so in your report"));
        // The seat paragraph is the one part of the persona that varies, so the
        // asset must keep its placeholder and every seat must fill it: a
        // renamed placeholder ships a literal `{seat_contract}` to the model,
        // and a dropped one ships no workspace contract at all.
        assert!(
            WORKER_PERSONA.contains("{seat_contract}"),
            "the persona asset must carry the seat placeholder"
        );
        // The blocked protocol is the escalation bridge's child-side half:
        // the persona must teach the exact marker the orchestrator parses
        // (parse_blocked_report) and why it matters.
        assert!(WORKER_PERSONA.contains("BLOCKED —"));
        assert!(WORKER_PERSONA.contains("finished:"));
        assert!(WORKER_PERSONA.contains("remaining:"));
        assert!(WORKER_PERSONA.contains("next:"));
        assert!(WORKER_PERSONA.contains("re-delegates"));
        // Small models narrate; the wave digest's compact tier depends on a
        // tight final answer. The persona must state the report contract:
        // the planner sees ONLY the final report, so it leads with
        // done/not-done, the verification result, and changed files.
        assert!(WORKER_PERSONA.contains("final report is the only thing the planner sees"));
        assert!(WORKER_PERSONA.contains("done/not-done"));
        assert!(WORKER_PERSONA.contains("verification"));
        assert!(WORKER_PERSONA.contains("files changed"));
        assert!(WORKER_PERSONA.contains("~30"));
    }

    #[test]
    fn each_seat_is_told_the_workspace_it_actually_has() {
        // The live failure this pins: a full-access child editing the parent's
        // REAL tree was still told "Your workspace IS your worktree" and that
        // "the harness captures the working tree as the artifact the planner
        // applies" — so it opened with `git status` in the primary checkout and
        // spent a turn recovering from a workspace it had never been given.
        let worktree = compose_child_message("t", false, None, SeatShape::Worktree);
        assert!(worktree.contains("Your workspace IS your worktree"));
        assert!(worktree.contains("`working_dir` outside it is refused"));
        assert!(worktree.contains("Leave your changes **uncommitted**"));
        assert!(worktree.contains("no `edit` or `write` here"));
        assert!(worktree.contains("repo_context"));
        assert!(!worktree.contains("{seat_contract}"));

        let direct = compose_child_message("t", false, None, SeatShape::DirectWrite);
        assert!(direct.contains("REAL checkout"));
        assert!(direct.contains("Leave your changes **uncommitted**"));
        assert!(direct.contains("`edit`"));
        assert!(direct.contains("`write`"));
        assert!(direct.contains("`repo_context`"));
        // The worktree story must not survive into a seat that has no worktree
        // and no capture step.
        assert!(!direct.contains("Your workspace IS your worktree"));
        assert!(!direct.contains("no `edit` or `write` here"));
        assert!(!direct.contains("{seat_contract}"));

        let investigate = compose_child_message("t", false, None, SeatShape::Investigate);
        assert!(investigate.contains("shared with it and read-only"));
        assert!(investigate.contains("write nothing"));
        assert!(investigate.contains("repo_context"));
        assert!(!investigate.contains("Your workspace IS your worktree"));
        assert!(!investigate.contains("{seat_contract}"));
    }

    #[test]
    fn every_seat_locates_code_with_the_index_and_only_direct_write_edits() {
        // A seat's surface follows what its output IS: a worktree seat's output
        // is a captured diff (patch pair), a direct-write seat's output is the
        // tree itself (edit/write). The repo index rides EVERY seat, because
        // the bounded thing is the task, not the tree: the one way a small
        // model burns its whole budget is answering "where is this written" by
        // walking `grep` one text match at a time.
        const INDEX: [&str; 3] = ["repo_context", "repo_symbols", "repo_map"];

        let worktree = child_tool_surface(false, false, false);
        assert!(worktree.contains(&"workspace_patch".to_string()));
        assert!(!worktree.contains(&"edit".to_string()));
        assert!(!worktree.contains(&"write".to_string()));
        for name in INDEX {
            assert!(
                worktree.contains(&name.to_string()),
                "{name} locates code on a worktree seat: {worktree:?}"
            );
        }

        let direct = child_tool_surface(false, true, false);
        for name in ["edit", "write"] {
            assert!(
                direct.contains(&name.to_string()),
                "{name} rides a direct-write seat: {direct:?}"
            );
        }
        // Write access never loses what the worktree tier carried.
        for name in [
            "read",
            "grep",
            "glob",
            "workspace_patch",
            "apply_patch",
            "process_exec",
            "process_control",
            "todo",
        ] {
            assert!(
                direct.contains(&name.to_string()),
                "{name} must survive on a direct-write seat: {direct:?}"
            );
        }
        for name in INDEX {
            assert!(
                direct.contains(&name.to_string()),
                "{name} must survive on a direct-write seat: {direct:?}"
            );
        }

        let investigate = child_tool_surface(true, false, false);
        assert!(!investigate.contains(&"workspace_patch".to_string()));
        assert!(!investigate.contains(&"edit".to_string()));
        assert!(investigate.contains(&"read".to_string()));
        for name in INDEX {
            assert!(
                investigate.contains(&name.to_string()),
                "{name} is the read-only seat's core tool: {investigate:?}"
            );
        }
        // A read-only seat is never upgraded by the direct-write flag.
        let both = child_tool_surface(true, true, false);
        assert_eq!(investigate, both, "read_only wins over direct_write");
    }

    #[test]
    fn the_seat_surface_and_the_scoped_disabled_set_share_one_list() {
        // `run_to_trajectory_swarm` disables every registered builtin the seat
        // does not name and filters the catalog to the wire surface. Both read
        // `child_builtin_tools`, so no name can ride the wire while the config
        // disables it (a tool the model can call and the runner refuses), nor
        // be disabled while it rides.
        for (read_only, direct_write) in [(true, false), (false, false), (false, true)] {
            let builtin = child_builtin_tools(read_only, direct_write);
            let surface = child_tool_surface(read_only, direct_write, false);
            for name in &surface {
                assert!(
                    builtin.contains(&name.as_str()),
                    "{name} rides the wire but is outside the seat's builtin list"
                );
            }
            let with_channel = child_tool_surface(read_only, direct_write, true);
            assert_eq!(with_channel.len(), surface.len() + 1);
            assert!(with_channel.contains(&"swarm_channel".to_string()));
        }
    }

    #[test]
    fn planner_prompt_names_the_roster_wave_budget_and_delegation_rules() {
        // The 3-up framing: the prompt budgets 2–3 children per wave, prefers
        // a second wave over a fat first wave, and carries the exploration
        // budget (the planner's own reads are re-billed on every wave). The
        // host-rendered placeholders must keep their exact names —
        // `swarm_routes.rs` replaces them by string match; a renamed
        // placeholder silently renders literal `{foo}`.
        for placeholder in ["{roster}", "{worker_count}", "{max_waves}", "{goal}"] {
            assert!(
                PLANNER_PROMPT.contains(placeholder),
                "placeholder {placeholder} must stay: {}",
                PLANNER_PROMPT
            );
        }
        assert!(PLANNER_PROMPT.contains("2–3 children per wave"));
        assert!(PLANNER_PROMPT.contains("second wave over a fat first wave"));
        assert!(
            PLANNER_PROMPT.contains("read_only` investigation child"),
            "the exploration budget delegates deep reads: {PLANNER_PROMPT}"
        );
        assert!(
            PLANNER_PROMPT.contains("re-billed on every"),
            "the re-billing rationale is the lever that makes the budget stick"
        );
        // The small-task gate's prompt half (Phase 4): a one-bounded-unit goal
        // must not open empty slots — the planner answers directly or
        // delegates exactly one child.
        assert!(PLANNER_PROMPT.contains("one bounded unit"));
        assert!(PLANNER_PROMPT.contains("exactly one** child"));
        assert!(PLANNER_PROMPT.contains("do not open empty slots"));
        // F-SWARM-09 acceptance: explicit partition-disjointness guidance —
        // Kimi's "avoid duplicate or conflicting assignments", grounded here
        // in worktree isolation (children cannot see each other's edits, so
        // overlapping tasks collide at apply time) — plus the planner-facing
        // half of the resume affordance: what a `resume_hint` in a child
        // digest means and what to do with it.
        assert!(
            PLANNER_PROMPT.contains("avoid duplicate or conflicting assignments"),
            "the disjointness directive: {PLANNER_PROMPT}"
        );
        assert!(
            PLANNER_PROMPT.contains("collide at apply time"),
            "the isolation-grounded why: {PLANNER_PROMPT}"
        );
        assert!(
            PLANNER_PROMPT.contains("exactly one owner"),
            "the partition rule: {PLANNER_PROMPT}"
        );
        assert!(
            PLANNER_PROMPT.contains("resume_hint"),
            "the digest's resume affordance is explained: {PLANNER_PROMPT}"
        );
    }

    #[test]
    fn swarm_children_share_a_byte_identical_stable_prefix() {
        // Phase 5 pin (mirrors the consult crate's
        // `consult_child_sessions_share_a_byte_identical_prefix`): the
        // provider's disk prefix cache keys on exact tokens from token 0, so
        // every child of a wave must carry byte-identical stable text — the
        // persona before the task, the channel pointer after it — with the
        // task body the ONLY per-child bytes in between.
        let tasks = [
            "create notes.txt with one line",
            "implement the retry helper in src/retry.rs with jittered backoff",
        ];
        for wave_channel in [false, true] {
            let a = compose_child_message(tasks[0], wave_channel, Some(400), SeatShape::Worktree);
            let b = compose_child_message(tasks[1], wave_channel, Some(400), SeatShape::Worktree);
            let (a_head, a_rest) = a.split_once(tasks[0]).expect("task body present verbatim");
            let (b_head, b_rest) = b.split_once(tasks[1]).expect("task body present verbatim");
            assert_eq!(
                a_head, b_head,
                "wave_channel={wave_channel}: the stable pre-task prefix must be byte-identical"
            );
            assert_eq!(
                a_rest, b_rest,
                "wave_channel={wave_channel}: the post-task tail must be byte-identical"
            );
            assert!(
                a_head.contains("You are a Grug worker"),
                "the persona (the stable contract) is inside the shared prefix"
            );
        }
    }

    #[test]
    fn child_tool_surface_is_identical_across_wave_siblings() {
        // Phase 5 pin: the wire `tools` array feeds the cached prefix, so
        // every child of a wave serializes the same surface for the same
        // access tier + channel state — differing ONLY when the access tier
        // genuinely differs (read_only vs mutating).
        let mutating: Vec<String> = child_tool_surface(false, false, true);
        let read_only: Vec<String> = child_tool_surface(true, true, true);
        // Deterministic across calls (what sibling identity means here).
        assert_eq!(mutating, child_tool_surface(false, false, true));
        assert_eq!(read_only, child_tool_surface(true, true, true));
        // The tiers differ in mutation tools, never in order drift.
        assert!(mutating.contains(&"workspace_patch".to_string()));
        assert!(!read_only.contains(&"workspace_patch".to_string()));
        // The channel tool rides the surface exactly when the board is wired.
        assert!(mutating.contains(&"swarm_channel".to_string()));
        assert!(!child_tool_surface(false, false, false)
            .iter()
            .any(|tool| tool == "swarm_channel"));
        // The read-only web tools ride BOTH tiers: a research child without
        // sanctioned fetch improvises `curl` through process_exec (one
        // approval per call), which is strictly
        // riskier than the in-process read-only fetch.
        for surface in [&mutating, &read_only] {
            for web_tool in ["web_search", "web_fetch"] {
                assert!(
                    surface.iter().any(|tool| tool == web_tool),
                    "{web_tool} must be on every child surface"
                );
            }
        }
        // Delegation tools never reach a child (one level only).
        for surface in [&mutating, &read_only] {
            for forbidden in ["swarm_spawn", "swarm_apply"] {
                assert!(
                    !surface.iter().any(|tool| tool == forbidden),
                    "{forbidden} must never appear on a child surface"
                );
            }
        }
    }

    #[test]
    fn second_wave_indices_never_reuse_recorded_rows() {
        // Wave 2's seats numbered 1..wave_size, so a resumed child lands on
        // child_index 1 and the OR REPLACE upsert
        // deletes a completed wave-1 sibling's row — its history survives only
        // in the transcript. Indices are run-monotonic past every recorded row.
        let seats = vec![
            WaveSeat::Fresh(SwarmSpawnTask {
                task: "fresh investigation".to_string(),
                access: Some(SwarmTaskAccess::ReadOnly),
            }),
            WaveSeat::Resume(ResumeChild {
                session_id: "child-3".to_string(),
                worktree_root: None,
                specialist: None,
                child_index: None,
                access: Some(SwarmTaskAccess::WorkspaceWrite),
            }),
        ];
        // Wave 1 recorded children at 1..=3.
        let indices = budget_orchestrator(None)
            .reserve_wave(Some(3), &seats)
            .unwrap();
        assert_eq!(
            indices,
            vec![4, 5],
            "both seats must clear the recorded max"
        );
    }

    #[test]
    fn resumed_child_keeps_its_original_row_index() {
        let seats = vec![
            WaveSeat::Resume(ResumeChild {
                session_id: "child-3".to_string(),
                worktree_root: None,
                specialist: None,
                child_index: Some(3),
                access: Some(SwarmTaskAccess::WorkspaceWrite),
            }),
            WaveSeat::Fresh(SwarmSpawnTask {
                task: "a new sibling".to_string(),
                access: Some(SwarmTaskAccess::ReadOnly),
            }),
        ];
        let indices = budget_orchestrator(None)
            .reserve_wave(Some(3), &seats)
            .unwrap();
        assert_eq!(
            indices,
            vec![3, 4],
            "one child session stays one row (and one artifact-ref path); the \
             fresh sibling takes the next monotonic slot"
        );
    }

    fn fresh_seat() -> WaveSeat {
        WaveSeat::Fresh(SwarmSpawnTask {
            task: "read".to_string(),
            access: Some(SwarmTaskAccess::ReadOnly),
        })
    }

    #[test]
    fn mixed_reservations_share_identity_not_rotation() {
        let run = budget_orchestrator(None);
        assert_eq!(run.reserve_wave(None, &[fresh_seat()]).unwrap(), [1]);
        assert_eq!(run.share_state().reserve_single(None).unwrap(), (0, 2));
        assert_eq!(run.reserve_wave(None, &[fresh_seat()]).unwrap(), [3]);
        assert_eq!(run.reserve_single(Some(20)).unwrap(), (1, 21));
        assert_eq!(run.reserve_wave(Some(1), &[fresh_seat()]).unwrap(), [22]);
    }

    #[test]
    fn mixed_reservations_separate_refs_and_stop_targets() {
        let run = budget_orchestrator(None);
        let single = run.reserve_single(None).unwrap().1;
        let wave = run.reserve_wave(None, &[fresh_seat()]).unwrap()[0];
        assert_ne!(
            git::ref_name("fixture", single),
            git::ref_name("fixture", wave)
        );
        let first = tokio_util::sync::CancellationToken::new();
        let second = tokio_util::sync::CancellationToken::new();
        let _single = ChildCancelGuard::register(run.child_cancels.clone(), single, first.clone());
        let _wave = ChildCancelGuard::register(run.child_cancels.clone(), wave, second.clone());
        assert_eq!(run.cancel_children(Some(single)), 1);
        assert!(first.is_cancelled());
        assert!(!second.is_cancelled());
        assert!(run.reserve_single(Some(usize::MAX)).is_err());
        assert_eq!(run.reserve_single(None).unwrap().1, 3);
    }

    #[test]
    fn mixed_reservations_concurrent_before_persistence() {
        let run = budget_orchestrator(None);
        let mut ids = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|i| {
                    let child = run.share_state();
                    scope.spawn(move || {
                        if i % 2 == 0 {
                            vec![child.reserve_single(Some(7)).unwrap().1]
                        } else {
                            child
                                .reserve_wave(Some(7), &[fresh_seat(), fresh_seat()])
                                .unwrap()
                        }
                    })
                })
                .collect();
            handles
                .into_iter()
                .flat_map(|h| h.join().unwrap())
                .collect::<Vec<_>>()
        });
        ids.sort_unstable();
        assert_eq!(ids, (8..=19).collect::<Vec<_>>());
    }

    #[test]
    fn first_wave_without_recorded_rows_starts_at_one() {
        let seats = vec![WaveSeat::Fresh(SwarmSpawnTask {
            task: "a".to_string(),
            access: Some(SwarmTaskAccess::ReadOnly),
        })];
        assert_eq!(
            budget_orchestrator(None)
                .reserve_wave(None, &seats)
                .unwrap(),
            vec![1]
        );
    }

    #[test]
    fn swarm_phase_serializes_snake_case() {
        // The on-wire phase names are part of the event contract the UI parses.
        assert_eq!(
            serde_json::to_string(&SwarmPhase::Started).unwrap(),
            "\"started\""
        );
        assert_eq!(
            serde_json::to_string(&SwarmPhase::Completed).unwrap(),
            "\"completed\""
        );
        assert_eq!(
            serde_json::to_string(&SwarmPhase::Failed).unwrap(),
            "\"failed\""
        );
        assert_eq!(
            serde_json::to_string(&SwarmPhase::MaxIterations).unwrap(),
            "\"max_iterations\""
        );
        assert_eq!(
            serde_json::to_string(&SwarmPhase::Cancelled).unwrap(),
            "\"cancelled\""
        );
    }

    #[test]
    fn phase_for_keeps_out_of_turns_apart_from_failure() {
        // A child out of turns and a child that errored call for different
        // planner moves, so the progress stream must not fold them together.
        use shared::swarm::GrubRunStatus;
        assert_eq!(phase_for(&GrubRunStatus::Completed), SwarmPhase::Completed);
        assert_eq!(
            phase_for(&GrubRunStatus::MaxIterations),
            SwarmPhase::MaxIterations
        );
        assert_eq!(phase_for(&GrubRunStatus::Cancelled), SwarmPhase::Cancelled);
        assert_eq!(phase_for(&GrubRunStatus::Failed), SwarmPhase::Failed);
    }

    #[test]
    fn specialist_admits_smalls_and_session_roster_members() {
        // The composer's subagent picks name any configured profile; an
        // explicit session pick outranks the role taxonomy, so the roster is
        // an admission path of its own alongside the configured smalls.
        let mut roster_context = test_run_context();
        roster_context.worker_profiles = vec!["glm-pick".to_string()];
        let orchestrator = PoolOrchestrator::new(
            Weak::new(),
            Arc::new(config::SwarmConfig::default()),
            HashSet::from(["worker".to_string()]),
            roster_context,
        );
        assert!(orchestrator.ensure_worker_profile("worker").is_ok());
        assert!(orchestrator.ensure_worker_profile("glm-pick").is_ok());
        let error = orchestrator
            .ensure_worker_profile("planner")
            .expect_err("a profile outside smalls and the roster cannot take child work")
            .to_string();
        assert!(error.contains("worker"));
        assert!(error.contains("glm-pick"));
        assert!(error.contains("not a configured Small Brain"));
    }

    #[test]
    fn an_omitted_access_inherits_the_parent_seat() {
        // A Full Access session hands its own tier down: the planner does not
        // have to remember `access: "full_access"` for its subagents to reach
        // the host. A confined session keeps the read-only default, an
        // explicit tier always wins, and a type's read-only pin caps the
        // inherited tier without failing the call.
        use SwarmTaskAccess as Access;
        assert_eq!(
            inherited_access(None, true, None, false),
            Access::FullAccess
        );
        assert_eq!(inherited_access(None, false, None, false), Access::ReadOnly);
        assert_eq!(
            inherited_access(Some(Access::WorkspaceWrite), true, None, false),
            Access::WorkspaceWrite
        );
        assert_eq!(
            inherited_access(None, true, Some(Access::ReadOnly), false),
            Access::ReadOnly
        );
        assert_eq!(
            inherited_access(Some(Access::ReadOnly), true, None, false),
            Access::ReadOnly
        );
    }

    #[test]
    fn a_resumed_seat_never_inherits_the_full_access_tier() {
        // A resume continues the isolated worktree its first attempt ran in,
        // so an omitted access resolves to `workspace_write`: inheriting Full
        // Access would either refuse every re-run in a Full Access session or
        // escalate a seat that first ran confined. An explicit tier still
        // wins, and a read-only pin still caps it.
        use SwarmTaskAccess as Access;
        assert_eq!(
            inherited_access(None, true, None, true),
            Access::WorkspaceWrite
        );
        assert_eq!(
            inherited_access(None, false, None, true),
            Access::WorkspaceWrite
        );
        assert_eq!(
            inherited_access(None, true, Some(Access::ReadOnly), true),
            Access::ReadOnly
        );
        assert_eq!(
            inherited_access(Some(Access::ReadOnly), true, None, true),
            Access::ReadOnly
        );
    }

    fn armed_grug_orchestrator() -> PoolOrchestrator {
        let mut context = test_run_context();
        context.full_access_children = true;
        PoolOrchestrator::new(
            Weak::new(),
            Arc::new(config::SwarmConfig::default()),
            HashSet::from(["worker".to_string()]),
            context,
        )
    }

    fn full_access_request() -> shared::swarm::GrugAgentRequest {
        shared::swarm::GrugAgentRequest {
            agent: Some("worker".to_string()),
            prompt: "write the report".to_string(),
            access: Some(SwarmTaskAccess::FullAccess),
            background: false,
            worktree: None,
            resume: Vec::new(),
        }
    }

    #[tokio::test]
    async fn grug_agent_full_access_refusals_precede_any_pool_work() {
        // Unarmed session: the call names the arm and the posture gate.
        let mut unarmed_context = test_run_context();
        unarmed_context.full_access_children = false;
        let unarmed = PoolOrchestrator::new(
            Weak::new(),
            Arc::new(config::SwarmConfig::default()),
            HashSet::from(["worker".to_string()]),
            unarmed_context,
        );
        let error = unarmed
            .grug_agent(full_access_request())
            .await
            .expect_err("an unarmed session refuses the full-access tier")
            .to_string();
        assert!(error.contains("need a Full Access session"), "{error}");

        // Armed session: the seat rules refuse background, resume, and the
        // worktree argument — all before the pool is ever needed.
        let armed = armed_grug_orchestrator();
        let mut request = full_access_request();
        request.background = true;
        let error = armed
            .grug_agent(request)
            .await
            .expect_err("a full-access child is synchronous")
            .to_string();
        assert!(error.contains("synchronously"));

        let mut request = full_access_request();
        request.resume = vec!["child-9".to_string()];
        let error = armed
            .grug_agent(request)
            .await
            .expect_err("a resumed child never takes the full-access seat")
            .to_string();
        assert!(error.contains("fresh-spawn"));

        let mut request = full_access_request();
        request.worktree = Some(false);
        let error = armed
            .grug_agent(request)
            .await
            .expect_err("the worktree argument does not apply to the full-access seat")
            .to_string();
        assert!(error.contains("does not apply"));
    }

    #[tokio::test]
    async fn grug_agent_read_only_pinned_type_refuses_full_access() {
        // A pinned read-only type (the built-in `explore`) caps the access
        // class: both write tiers are tool errors, never silent downgrades.
        let armed = armed_grug_orchestrator();
        for access in [SwarmTaskAccess::FullAccess, SwarmTaskAccess::WorkspaceWrite] {
            let mut request = full_access_request();
            request.agent = Some("explore".to_string());
            request.access = Some(access);
            let error = armed
                .grug_agent(request)
                .await
                .expect_err("the read-only pin refuses every write tier")
                .to_string();
            assert!(
                error.contains("is read-only"),
                "the pin error names the type's cap: {error}"
            );
        }
    }

    /// Phase-4 reproducer: two orchestrators with different run contexts
    /// must remain isolated, and the per-run constructor (`for_run`) must
    /// produce that independent context without sharing mutable state with
    /// its template.
    ///
    /// The old design used one process-wide `PoolOrchestrator` with a single
    /// `Mutex<Option<SwarmRunContext>>` slot — `set_run_context` overwrote it
    /// unconditionally, so two swarms on different sessions could clobber each
    /// other's context. Now each run gets its own orchestrator via `for_run`,
    /// and the context is immutable at construction.
    #[test]
    fn shared_run_context_is_not_overwritten_across_sessions() {
        // Session A's orchestrator; session B's run derives its own through
        // `for_run` — the production path — with its own immutable context.
        let ctx_a = SwarmRunContext {
            child_sandbox_mode: None,
            apply_policy: "agent".to_string(),
            child_channel: true,
            swarm_run_id: "run-a".into(),
            worker_count: 2,
            approval_policy: "workspace".into(),
            worker_profiles: vec!["worker-a".into()],
            worker_reasoning: std::collections::HashMap::new(),
            direct_writes: false,
            full_access_children: false,
            parent_network: shared::command_policy::NetworkPolicy::default(),
            parent_max_turns: None,
            parent_session_id: "session-a".into(),
            started_at: chrono::Utc::now(),
            cancel_token: None,
        };
        let orch_a = PoolOrchestrator::new(
            Weak::new(),
            Arc::new(config::SwarmConfig::default()),
            HashSet::from(["worker".into()]),
            ctx_a,
        );

        let ctx_b = SwarmRunContext {
            child_sandbox_mode: None,
            apply_policy: "agent".to_string(),
            child_channel: true,
            swarm_run_id: "run-b".into(),
            worker_count: 4,
            approval_policy: "unattended".into(),
            worker_profiles: vec!["worker-b".into()],
            worker_reasoning: std::collections::HashMap::new(),
            direct_writes: false,
            full_access_children: false,
            parent_network: shared::command_policy::NetworkPolicy::default(),
            parent_max_turns: None,
            parent_session_id: "session-b".into(),
            started_at: chrono::Utc::now(),
            cancel_token: None,
        };
        let orch_b = orch_a.for_run(ctx_b);

        // The template retains its original context; the per-run orchestrator
        // carries the new one — no cross-contamination in either direction.
        assert_eq!(orch_a.run_context().swarm_run_id, "run-a");
        assert_eq!(orch_a.run_context().parent_session_id, "session-a");
        assert_eq!(orch_a.run_context().approval_policy, "workspace");
        assert_eq!(orch_a.run_context().worker_count, 2);
        assert_eq!(
            orch_a.run_context().worker_profiles,
            vec!["worker-a".to_string()]
        );

        assert_eq!(orch_b.run_context().swarm_run_id, "run-b");
        assert_eq!(orch_b.run_context().parent_session_id, "session-b");
        assert_eq!(orch_b.run_context().approval_policy, "unattended");
        assert_eq!(orch_b.run_context().worker_count, 4);
        assert_eq!(
            orch_b.run_context().worker_profiles,
            vec!["worker-b".to_string()]
        );
    }

    #[test]
    fn flow_scope_defaults_hermetic_and_opts_in_per_launch_family() {
        // Hermetic by default: a constructed orchestrator's children acquire
        // only the launch's own width gate; the chat path's builder call is
        // the only opt-in. A run rebuilt from an opting-in family inherits
        // the scope — `for_run` copies the field (per launch family, never
        // per wave), and the E0063 initializer guard keeps that copy from
        // silently disappearing.
        let hermetic = PoolOrchestrator::new(
            Weak::new(),
            Arc::new(config::SwarmConfig::default()),
            HashSet::from(["worker".into()]),
            test_run_context(),
        );
        assert!(!hermetic.process_flow, "default must stay hermetic");
        let opted_in = hermetic.with_process_flow(true);
        assert!(opted_in.process_flow);
    }
}

#[cfg(test)]
mod child_tool_allowlist_tests {
    use super::*;

    /// Children may track multi-step work and reach what they launch: `todo`,
    /// the live-job handle (`process_control`) and the context tools ride BOTH
    /// tiers (none of them touch the workspace), while the delegation tools
    /// never appear (a child must not recurse) and only the mutating tier gets
    /// the write pair.
    #[test]
    fn child_allowlist_carries_bookkeeping_and_job_control_but_never_delegation() {
        for list in [CHILD_BUILTIN_TOOLS, INVESTIGATE_BUILTIN_TOOLS] {
            for name in [
                "todo",
                "process_control",
                "get_context_remaining",
                "compact_context",
            ] {
                assert!(
                    list.contains(&name),
                    "`{name}` must ride every child tier — a child that can act on \
                     its own run must be able to see and clean up after it"
                );
            }
            assert!(!list.contains(&"swarm_spawn"));
            assert!(!list.contains(&"swarm_apply"));
            assert!(!list.contains(&"swarm_channel"));
            assert!(!list.contains(&"grug_agent"));
        }
        // Only the mutating tier carries the write pair.
        assert!(CHILD_BUILTIN_TOOLS.contains(&"workspace_patch"));
        assert!(!INVESTIGATE_BUILTIN_TOOLS.contains(&"workspace_patch"));
        assert!(!INVESTIGATE_BUILTIN_TOOLS.contains(&"apply_patch"));
    }
}

#[cfg(test)]
mod grug_agent_entry_tests {
    use super::*;

    fn entry(prompt: &str) -> shared::swarm::GrugAgentRequest {
        shared::swarm::GrugAgentRequest {
            agent: None,
            prompt: prompt.to_string(),
            access: Some(shared::swarm::SwarmTaskAccess::ReadOnly),
            background: false,
            resume: Vec::new(),
            worktree: None,
        }
    }

    #[tokio::test]
    async fn grug_agent_rejects_multi_resume_before_any_pool_work() {
        // Resuming several children in one call is a wave's job. The
        // rejection is pure — it fires before the pool upgrade (and any DB
        // work), so a dead-pool orchestrator exercises it.
        let orchestrator = PoolOrchestrator::new(
            Weak::new(),
            Arc::new(config::SwarmConfig::default()),
            HashSet::from(["worker".to_string()]),
            test_run_context(),
        );
        let request = shared::swarm::GrugAgentRequest {
            resume: vec!["child-1".to_string(), "child-2".to_string()],
            ..entry("continue")
        };
        let error = SwarmOrchestrator::grug_agent(&orchestrator, request)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("ONE"), "{error}");
        assert!(error.contains("swarm_spawn"), "{error}");
    }

    #[tokio::test]
    async fn grug_agent_refuses_an_empty_roster_up_front() {
        // No effective roster on the run context → a clear refusal naming
        // the fix surface, before any pool/budget work.
        let mut ctx = test_run_context();
        ctx.worker_profiles = Vec::new();
        let orchestrator = PoolOrchestrator::new(
            Weak::new(),
            Arc::new(config::SwarmConfig::default()),
            HashSet::new(),
            ctx,
        );
        let error = SwarmOrchestrator::grug_agent(&orchestrator, entry("investigate"))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("no subagent profiles available"), "{error}");
    }

    #[tokio::test]
    async fn grug_agent_refusal_names_the_exact_place_to_arm_full_access() {
        // W18: the model asked for full access, got "turn on Full Access", and had
        // no way to act — the refusal named the posture but not the control. One
        // call must either work or hand the operator a reachable instruction.
        let orchestrator = PoolOrchestrator::new(
            Weak::new(),
            Arc::new(config::SwarmConfig::default()),
            HashSet::from(["worker".to_string()]),
            test_run_context(),
        );
        let request = shared::swarm::GrugAgentRequest {
            access: Some(shared::swarm::SwarmTaskAccess::FullAccess),
            ..entry("go")
        };
        let error = SwarmOrchestrator::grug_agent(&orchestrator, request)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("permission pill"), "{error}");
        assert!(error.contains("Full Access…"), "{error}");
        assert!(
            error.contains("Session Settings") && error.contains("unattended"),
            "the by-hand path is named too: {error}"
        );
        assert!(
            error.contains("Say to them:"),
            "the operator sentence is copyable: {error}"
        );
        assert!(
            error.contains("nothing was downgraded"),
            "no silent tier downgrade: {error}"
        );
        assert!(
            SwarmOrchestrator::live_children(&orchestrator).is_empty(),
            "a refused call launches nothing"
        );
    }

    #[tokio::test]
    async fn grug_agent_direct_write_validations_are_pure() {
        // The direct-write guardrails fire before any pool work, so a
        // dead-pool orchestrator exercises them: solo, synchronous, armed —
        // in that order of specificity.
        let orchestrator = PoolOrchestrator::new(
            Weak::new(),
            Arc::new(config::SwarmConfig::default()),
            HashSet::from(["worker".to_string()]),
            test_run_context(),
        );
        // Direct-write on a read_only call: wrong axis entirely.
        let request = shared::swarm::GrugAgentRequest {
            access: Some(shared::swarm::SwarmTaskAccess::ReadOnly),
            worktree: Some(false),
            ..entry("go")
        };
        let error = SwarmOrchestrator::grug_agent(&orchestrator, request)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("only applies to"), "{error}");
        // Direct-write on a resume: a resume continues its own worktree.
        let request = shared::swarm::GrugAgentRequest {
            access: Some(shared::swarm::SwarmTaskAccess::WorkspaceWrite),
            resume: vec!["child-1".to_string()],
            worktree: Some(false),
            ..entry("go")
        };
        let error = SwarmOrchestrator::grug_agent(&orchestrator, request)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("fresh-spawn only"), "{error}");
        // Background + direct: the parent must not edit while the child edits.
        let request = shared::swarm::GrugAgentRequest {
            access: Some(shared::swarm::SwarmTaskAccess::WorkspaceWrite),
            background: true,
            worktree: Some(false),
            ..entry("go")
        };
        let error = SwarmOrchestrator::grug_agent(&orchestrator, request)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("synchronously"), "{error}");
        // Blocking + workspace_write + worktree:false, but NOT armed: refused.
        let request = shared::swarm::GrugAgentRequest {
            access: Some(shared::swarm::SwarmTaskAccess::WorkspaceWrite),
            worktree: Some(false),
            ..entry("go")
        };
        let error = SwarmOrchestrator::grug_agent(&orchestrator, request)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("not armed"), "{error}");
    }

    #[tokio::test]
    async fn grug_agent_armed_direct_write_passes_the_pure_gates() {
        // With direct_writes armed and every constraint satisfied, the call
        // proceeds past the pure gates into pool work — which fails on the
        // dead pool, proving the refusal came from the shutdown race and not
        // from a guardrail.
        let mut ctx = test_run_context();
        ctx.direct_writes = true;
        let orchestrator = PoolOrchestrator::new(
            Weak::new(),
            Arc::new(config::SwarmConfig::default()),
            HashSet::from(["worker".to_string()]),
            ctx,
        );
        let request = shared::swarm::GrugAgentRequest {
            access: Some(shared::swarm::SwarmTaskAccess::WorkspaceWrite),
            worktree: Some(false),
            ..entry("edit the tree directly")
        };
        let error = SwarmOrchestrator::grug_agent(&orchestrator, request)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("pool has been dropped"), "{error}");
    }

    #[tokio::test]
    async fn grug_agent_explore_pin_refuses_workspace_write() {
        // Access pinning is structural: the built-in explore type called
        // with workspace_write is a tool error stating the type is
        // read-only — never a silent downgrade or an honored escalation.
        let orchestrator = PoolOrchestrator::new(
            Weak::new(),
            Arc::new(config::SwarmConfig::default()),
            HashSet::from(["worker".to_string()]),
            test_run_context(),
        );
        let request = shared::swarm::GrugAgentRequest {
            agent: Some("explore".to_string()),
            access: Some(shared::swarm::SwarmTaskAccess::WorkspaceWrite),
            ..entry("map the module")
        };
        let error = SwarmOrchestrator::grug_agent(&orchestrator, request)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("read-only"), "{error}");
        // `general` accepts either access per call: with the same pure-gate
        // logic it passes the pin check (and lands in the dead-pool error).
        let request = shared::swarm::GrugAgentRequest {
            agent: Some("general".to_string()),
            access: Some(shared::swarm::SwarmTaskAccess::WorkspaceWrite),
            ..entry("fix it")
        };
        let error = SwarmOrchestrator::grug_agent(&orchestrator, request)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("pool has been dropped"), "{error}");
    }

    #[tokio::test]
    async fn grug_agent_unknown_type_lists_roster_and_types() {
        // A name that is neither a roster member nor a defined type gets the
        // combined listing — the model can always see its options.
        let orchestrator = PoolOrchestrator::new(
            Weak::new(),
            Arc::new(config::SwarmConfig::default()),
            HashSet::from(["worker".to_string()]),
            test_run_context(),
        );
        let request = shared::swarm::GrugAgentRequest {
            agent: Some("nosuch".to_string()),
            ..entry("go")
        };
        let error = SwarmOrchestrator::grug_agent(&orchestrator, request)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("explore"), "{error}");
        assert!(error.contains("general"), "{error}");
        assert!(error.contains("worker"), "{error}");
    }

    #[tokio::test]
    async fn grug_agent_resolves_named_agents_against_the_session_roster() {
        // P1: the named agent resolves against the session's EFFECTIVE
        // roster (`oxagent.grug_roster` live-resolved), not the global
        // profile table. The refusal is pure — it fires before the pool
        // upgrade — so a dead-pool orchestrator exercises it, and a name
        // within edit distance 2 gets the did-you-mean.
        let orchestrator = PoolOrchestrator::new(
            Weak::new(),
            Arc::new(config::SwarmConfig::default()),
            HashSet::from(["worker".to_string(), "coder".to_string()]),
            {
                let mut ctx = test_run_context();
                ctx.worker_profiles = vec!["worker".to_string()];
                ctx
            },
        );
        // Globally configured but off-roster: refused, roster named.
        let request = shared::swarm::GrugAgentRequest {
            agent: Some("coder".to_string()),
            ..entry("go")
        };
        let error = SwarmOrchestrator::grug_agent(&orchestrator, request)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("roster"), "{error}");
        assert!(error.contains("worker"), "{error}");
        assert!(error.contains("coder"), "{error}");
        // A near-miss of a roster member gets the correction.
        let request = shared::swarm::GrugAgentRequest {
            agent: Some("wrker".to_string()),
            ..entry("go")
        };
        let error = SwarmOrchestrator::grug_agent(&orchestrator, request)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("did you mean 'worker'"), "{error}");
        // An unrelated name gets the bare listing.
        let request = shared::swarm::GrugAgentRequest {
            agent: Some("zzzz".to_string()),
            ..entry("go")
        };
        let error = SwarmOrchestrator::grug_agent(&orchestrator, request)
            .await
            .unwrap_err()
            .to_string();
        assert!(!error.contains("did you mean"), "{error}");
        assert!(error.contains("worker"), "{error}");
    }
}

#[cfg(test)]
mod wave_access_resolution_tests {
    use super::{resolve_wave_seat_access, resume_seat_access};
    use shared::swarm::{ResolvedSeatAccess, SwarmSpawnTask, SwarmTaskAccess};

    #[test]
    fn omitted_wave_access_inherits_the_session_tier() {
        let unarmed = resolve_wave_seat_access(None, false).expect("unarmed omission");
        assert_eq!(unarmed, ResolvedSeatAccess::read_only());
        let armed = resolve_wave_seat_access(None, true).expect("armed omission");
        assert_eq!(armed.tier, SwarmTaskAccess::FullAccess);
        assert!(
            armed.full_sandbox,
            "the armed seat inherits the full sandbox"
        );
        assert!(
            armed.isolated,
            "a wave seat is never the parent's real tree"
        );
        assert_eq!(armed.label(), "full_access (isolated worktree)");
    }

    #[test]
    fn explicit_wave_tiers_win_over_the_inheritance() {
        for armed in [false, true] {
            let read_only =
                resolve_wave_seat_access(Some(SwarmTaskAccess::ReadOnly), armed).unwrap();
            assert_eq!(read_only, ResolvedSeatAccess::read_only());
        }
        let write = resolve_wave_seat_access(Some(SwarmTaskAccess::WorkspaceWrite), true).unwrap();
        assert_eq!(write, ResolvedSeatAccess::workspace_write());
        assert!(
            resolve_wave_seat_access(Some(SwarmTaskAccess::FullAccess), false).is_err(),
            "an unarmed escalation is refused, never downgraded"
        );
    }

    #[test]
    fn omitted_wave_access_deserializes_as_an_inheritance() {
        let omitted: SwarmSpawnTask =
            serde_json::from_value(serde_json::json!({"task": "audit"})).unwrap();
        assert_eq!(omitted.access, None);
        let explicit: SwarmSpawnTask =
            serde_json::from_value(serde_json::json!({"task": "audit", "access": "read_only"}))
                .unwrap();
        assert_eq!(explicit.access, Some(SwarmTaskAccess::ReadOnly));
    }

    #[test]
    fn a_resumed_seat_never_gains_access_it_was_not_stamped_with() {
        assert_eq!(
            resume_seat_access(Some(SwarmTaskAccess::ReadOnly)),
            ResolvedSeatAccess::read_only()
        );
        let unknown = resume_seat_access(None);
        assert_ne!(unknown.tier, SwarmTaskAccess::FullAccess);
        let full = resume_seat_access(Some(SwarmTaskAccess::FullAccess));
        assert!(full.full_sandbox && full.isolated);
    }
}

#[cfg(test)]
mod seat_cancel_wiring_tests {
    use super::*;
    use shared::supervisor::{RunPauseSignal, RunSnapshot, RunStatus, RunTicket};
    use std::time::Duration;

    /// A supervisor with one token per registered run — the shape the host
    /// registry has, and the handle a seat's runner has to listen to.
    #[derive(Debug, Default)]
    struct TokenSupervisor {
        tokens: Mutex<std::collections::HashMap<String, tokio_util::sync::CancellationToken>>,
    }

    #[async_trait]
    impl RunSupervisor for TokenSupervisor {
        async fn register(&self, ticket: RunTicket) -> Result<()> {
            self.tokens
                .lock()
                .unwrap()
                .insert(ticket.run_id, tokio_util::sync::CancellationToken::new());
            Ok(())
        }

        async fn transition(&self, _run_id: &str, _status: RunStatus) -> Result<()> {
            Ok(())
        }

        async fn cancel(&self, run_id: &str, _expected_generation: Option<u64>) -> Result<()> {
            if let Some(token) = self.tokens.lock().unwrap().get(run_id) {
                token.cancel();
            }
            Ok(())
        }

        async fn pause(&self, _run_id: &str) -> Result<()> {
            Ok(())
        }

        async fn resume(&self, _run_id: &str) -> Result<()> {
            Ok(())
        }

        async fn pause_signal(&self, _run_id: &str) -> Option<RunPauseSignal> {
            None
        }

        async fn cancellation_token(
            &self,
            run_id: &str,
        ) -> Option<tokio_util::sync::CancellationToken> {
            self.tokens.lock().unwrap().get(run_id).cloned()
        }

        async fn snapshot(&self, _run_id: &str) -> Result<Option<RunSnapshot>> {
            Ok(None)
        }

        async fn active_runs(&self) -> Result<Vec<RunSnapshot>> {
            Ok(Vec::new())
        }

        async fn session_runs(&self, _session_id: &str) -> Result<Vec<RunSnapshot>> {
            Ok(Vec::new())
        }

        async fn remove(&self, run_id: &str) -> Result<()> {
            self.tokens.lock().unwrap().remove(run_id);
            Ok(())
        }

        async fn drain(&self, _timeout: Duration) -> Result<usize> {
            Ok(0)
        }
    }

    async fn registered_supervisor() -> Arc<dyn RunSupervisor> {
        let supervisor: Arc<dyn RunSupervisor> = Arc::new(TokenSupervisor::default());
        supervisor
            .register(RunTicket {
                run_id: "child-1".to_string(),
                session_id: Some("seat-session".to_string()),
                kind: RunKind::SwarmChild,
                parent_run_id: Some("parent-run".to_string()),
                generation_id: 1,
                created_at: chrono::Utc::now(),
            })
            .await
            .unwrap();
        supervisor
    }

    /// The defect this wiring exists for: a guarded Stop — and the session
    /// cascade that reuses it — fires the supervisor's per-run token. A seat
    /// bound to any other handle reports the stop and keeps working.
    #[tokio::test]
    async fn a_guarded_stop_reaches_the_seat_it_names() {
        let supervisor = registered_supervisor().await;
        let seat = seat_cancel_token(Some(&supervisor), "child-1", None).await;
        assert!(!seat.is_cancelled());
        supervisor.cancel("child-1", Some(1)).await.unwrap();
        assert!(
            seat.is_cancelled(),
            "the supervisor's stop must reach the seat's own token"
        );
    }

    /// The wave token is the other caller: a superseded planner turn cancels
    /// it, and that still has to stop the seats that turn launched.
    #[tokio::test]
    async fn a_wave_cancel_still_stops_its_seats() {
        let supervisor = registered_supervisor().await;
        let wave = tokio_util::sync::CancellationToken::new();
        let seat = seat_cancel_token(Some(&supervisor), "child-1", Some(&wave)).await;
        wave.cancel();
        tokio::time::timeout(Duration::from_secs(1), seat.cancelled())
            .await
            .expect("a wave cancel reaches the seat through the watcher");
    }

    /// No host registry (hermetic launchers, tests): the wave token is the
    /// whole handle, and the seat still gets a live token of its own.
    #[tokio::test]
    async fn without_a_supervisor_the_wave_token_is_the_handle() {
        let wave = tokio_util::sync::CancellationToken::new();
        let seat = seat_cancel_token(None, "child-1", Some(&wave)).await;
        wave.cancel();
        tokio::time::timeout(Duration::from_secs(1), seat.cancelled())
            .await
            .expect("the wave cancel reaches an unsupervised seat");
    }

    /// A run the host does not know still gets a live handle rather than a
    /// permanently-cancelled one.
    #[tokio::test]
    async fn an_unregistered_run_falls_back_to_a_live_token() {
        let supervisor = registered_supervisor().await;
        let seat = seat_cancel_token(Some(&supervisor), "child-unknown", None).await;
        assert!(!seat.is_cancelled());
    }
}
