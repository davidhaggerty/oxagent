//! Tool execution context - provides runtime information to tools.

use serde::{Deserialize, Serialize};
use shared::error::Result;
use shared::types::{AgentCommandApproval, SessionId, Timestamp, UserId};
use std::path::PathBuf;
use std::sync::Arc;

#[async_trait::async_trait]
pub trait ToolApprovalBroker: Send + Sync + std::fmt::Debug {
    async fn request_command_approval(
        &self,
        approval: AgentCommandApproval,
    ) -> Result<AgentCommandApproval>;

    /// Request a one-time human decision, never an unattended auto-approval.
    async fn request_operator_approval(
        &self,
        approval: AgentCommandApproval,
    ) -> Result<AgentCommandApproval> {
        self.request_command_approval(approval).await
    }

    /// Request several approvals at once (one per batched question).
    /// The default impl requests and awaits them one at a time —
    /// correct for every broker. The DB-poll broker overrides this so all
    /// pending rows are created and surfaced (N floater cards) before any of
    /// them blocks on an answer.
    async fn request_command_approvals(
        &self,
        approvals: Vec<AgentCommandApproval>,
    ) -> Result<Vec<AgentCommandApproval>> {
        let mut resolved = Vec::with_capacity(approvals.len());
        for approval in approvals {
            resolved.push(self.request_command_approval(approval).await?);
        }
        Ok(resolved)
    }
}

/// Big-Brain side of Grug Swarm delegation. The `swarm_spawn` tool (impl in
/// `crates/swarm`) calls through this trait to spawn small-Brain (Grug) child
/// agents on isolated git worktrees.
///
/// Defined here in `crates/tools` (next to [`ToolApprovalBroker`]) and threaded
/// through [`ToolContext::orchestrator`] so the agent crate never needs a
/// dependency on `crates/swarm` — the impl lives in swarm, the trait + the
/// request/result shapes (in `shared::swarm`) live in the leaf crates. This
/// mirrors the existing `ToolApprovalBroker` seam and keeps the agent crate a
/// leaf.
#[async_trait::async_trait]
pub trait SwarmOrchestrator: Send + Sync + std::fmt::Debug {
    /// Get the [`SwarmRunContext`] for the current run. The orchestrator holds
    /// this from construction; the tool reads it to enforce worker-slot limits
    /// and pass the profile roster to the model's result.
    fn run_context(&self) -> shared::swarm::SwarmRunContext;

    /// The character cap on one child task body (`swarm_spawn`) / subagent
    /// prompt (`grug_agent`), from `[swarm] max_task_chars`. The default is
    /// the shipped config default, so mock orchestrators keep compiling
    /// untouched; the real `PoolOrchestrator` reads its resolved config.
    fn max_task_chars(&self) -> usize {
        shared::swarm::DEFAULT_MAX_TASK_CHARS
    }

    /// Create a per-run orchestrator instance with the given run context.
    ///
    /// The returned orchestrator shares the same pool, config, and infrastructure
    /// (event sink, activity sink, apply locks) as the original, but has an
    /// **immutable** context for the specific run. This replaces the old
    /// `set_run_context` pattern where a single process-wide orchestrator was
    /// mutated before each launch — two concurrent runs on different sessions
    /// could clobber each other's context.
    ///
    /// The default implementation returns `Arc::clone(self)` which is correct
    /// for mock/test orchestrators whose context is already immutable at
    /// construction. The real `PoolOrchestrator` impl creates a new instance
    /// with the fresh context and a resized concurrency semaphore.
    fn for_run(&self, ctx: shared::swarm::SwarmRunContext) -> Arc<dyn SwarmOrchestrator>;

    /// Fan out independent tasks to Small Brain specialists. Profile
    /// assignment, wave numbering, and the worker-slot semaphore are
    /// host-owned. A blocking wave returns [`SwarmSpawnOutcome::Completed`]
    /// with one result per seat, in input order; a background launch
    /// (F-SWARM-13) returns [`SwarmSpawnOutcome::Launched`] immediately and
    /// the results arrive via [`Self::drain_background_updates`].
    async fn swarm_spawn(
        &self,
        request: shared::swarm::SwarmSpawnRequest,
    ) -> Result<shared::swarm::SwarmSpawnOutcome>;

    /// Run ONE named subagent (Grug Agents): the single-child face of the
    /// same orchestrator [`Self::swarm_spawn`] drives. The model names the
    /// agent (or omits it for roster rotation) and one child runs with a
    /// fresh context on the requested access tier — `read_only` on the
    /// parent's real workspace (sandbox-clamped), `workspace_write` in an
    /// isolated worktree. A blocking call returns the child's full result;
    /// a background call detaches and the result arrives via
    /// [`Self::drain_background_updates`].
    async fn grug_agent(
        &self,
        request: shared::swarm::GrugAgentRequest,
    ) -> Result<shared::swarm::GrugAgentOutcome>;

    /// How many background children are still running (F-SWARM-13). The
    /// runner consults this before letting a final answer terminalize the
    /// planner's run; `0` (the default) means nothing is in flight.
    fn background_in_flight(&self) -> usize {
        0
    }

    /// Drain completed background-wave events (F-SWARM-13) — `Started`
    /// (the child session now exists) and `Finished` (the full result) —
    /// oldest first. Draining consumes the events; the runner injects them
    /// as system notes at tool-iteration boundaries. The default is an
    /// empty drain (no background machinery), so mock orchestrators keep
    /// compiling untouched.
    fn drain_background_updates(&self) -> Vec<shared::swarm::BackgroundUpdate> {
        Vec::new()
    }

    /// Consume queued updates, or wait for an update or an idle wave. The
    /// caller owns timeout and cancellation. Implementations with detached
    /// children must override this and leave updates queued if dropped while
    /// waiting. An idle orchestrator has nothing to wait for.
    async fn wait_background_updates(&self) -> Vec<shared::swarm::BackgroundUpdate> {
        self.drain_background_updates()
    }

    /// The planner's own view of the children this run launched: the exact
    /// first message each seat received, the bounds the host enforces on it,
    /// and its recent activity (tool calls by host summary, failed tools by
    /// error, approvals it is parked on). Live seats report while they run;
    /// finished seats keep their entry, so a planner whose context was
    /// compacted can still say what it asked for. The default is an empty
    /// roster (mock orchestrators, non-swarm runs).
    fn live_children(&self) -> Vec<shared::swarm::LiveChild> {
        Vec::new()
    }

    /// Children launched by an EARLIER planner turn on this session that are
    /// still running — the adoption read. Child lifetime belongs to the wave,
    /// so a planner turn's death leaves its children working and their durable
    /// seats `started`; the turn that follows must see that wave instead of an
    /// empty board it would respawn from zero. The default adopts nothing
    /// (mock orchestrators, non-swarm runs).
    async fn adopted_children(&self) -> Vec<shared::swarm::LiveChild> {
        Vec::new()
    }

    /// Post the planner's steer note onto the run's live wave board(s) — the
    /// Big Brain reaching into running children, which read unread notes at
    /// every iteration boundary. `child_index` prefixes the note with its
    /// target; the board is broadcast by design, so siblings see the note
    /// too (that is the coordination the board exists for). The outcome
    /// separates the two ways a note does not land: no live board, or a live
    /// board that refused it (its caps) — the second is steerable, the first
    /// is a finished wave. The default posts nothing (no board machinery).
    async fn steer_children(
        &self,
        child_index: Option<usize>,
        message: &str,
    ) -> shared::swarm::SteerOutcome {
        let _ = (child_index, message);
        shared::swarm::SteerOutcome::default()
    }

    /// Cancel running children: the one at 1-based `child_index`, or every
    /// live child with `None`. Returns how many child runs the cancel
    /// reached — `0` when none matched, which is not an error (the seat may
    /// have finished a moment ago). The default reaches nothing.
    fn cancel_children(&self, child_index: Option<usize>) -> usize {
        let _ = child_index;
        0
    }

    /// Apply a single child's captured changes onto the Big Brain's workspace.
    /// `child_index` is the 1-based index within the run. The orchestrator
    /// resolves the child's commit/ref from the run context (NOT client-trusted),
    /// enforces a clean tree + matching HEAD, cherry-picks, and deletes the
    /// durable ref. Used by the `swarm_apply` tool so the Big Brain can persist
    /// a child's work on explicit user request — never automatically.
    async fn apply_child(
        &self,
        workspace: &std::path::Path,
        child_index: usize,
    ) -> Result<shared::swarm::ApplyOutcome>;
}

/// One note on a swarm wave's shared channel — a sibling worker's broadcast to
/// the rest of the wave.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WaveNote {
    /// Monotonic per-wave sequence (1-based). `read(since_seq)` returns notes
    /// with `seq > since_seq`, so a child can poll incrementally.
    pub seq: u64,
    /// Human-readable author label (the child's worker slot/profile).
    pub author: String,
    /// When the note was posted.
    pub at: Timestamp,
    /// The note body.
    pub message: String,
}

/// Sibling-communication seam for Grug Swarm waves. A wave-scoped board the
/// orchestrator creates before fanning out children and binds into each child
/// run via [`ToolContext::wave_channel`]; the `swarm_channel` tool reads it.
/// Defined here in `crates/tools` next to [`SwarmOrchestrator`] so the agent
/// crate stays a leaf; the impl lives in `crates/swarm`.
///
/// Broadcast-only by design: every note is visible to every child in the wave
/// (including its own), which keeps contracts auditable and avoids the
/// bookkeeping of addressing. Bounded by the impl (note count + size caps).
#[async_trait::async_trait]
pub trait WaveChannel: Send + Sync + std::fmt::Debug {
    /// Post a note to the wave. Returns the stored note (with its assigned
    /// sequence number). Errors when the wave board is full or the message
    /// exceeds the size cap — never truncates silently.
    async fn post(&self, author: String, message: String) -> Result<WaveNote>;

    /// Read notes posted after `since_seq` (0 = all), oldest first.
    async fn read(&self, since_seq: u64) -> Result<Vec<WaveNote>>;

    /// Read this view's undelivered notes and mark them delivered, oldest
    /// first. Cursor-carrying views (one per child) deliver each note exactly
    /// once across every caller that shares the view — the `swarm_channel`
    /// bare `read` and the runner's iteration-boundary injection — so a small
    /// model that never polls still receives sibling notes and operator
    /// steers without the host resending what the model already saw.
    /// Stateless views deliver the full board.
    async fn read_unread(&self) -> Result<Vec<WaveNote>> {
        self.read(0).await
    }

    /// Host-initiated delivery of this view's undelivered notes — the
    /// runner's iteration-boundary injection, not a model-chosen read.
    /// Cursor semantics are identical to [`WaveChannel::read_unread`]; the
    /// split exists so collaboration telemetry counts what the model chose
    /// to do, not what the host did for it.
    async fn read_unread_automatic(&self) -> Result<Vec<WaveNote>> {
        self.read_unread().await
    }

    /// Total notes currently on the board, for "N new (M total)" readouts.
    /// Best-effort context only; a stateless impl may report 0.
    fn note_count(&self) -> usize {
        0
    }

    /// Distinct worker authors that have posted at least one note on the
    /// board (the operator's steer label excluded). The `swarm_channel`
    /// read output surfaces this so a child that consults the board sees
    /// sibling presence, not just note bodies — a small model that reads an
    /// empty-feeling board stops coordinating. Stateless impls report 0;
    /// the read surface renders nothing for 0.
    fn posting_authors(&self) -> usize {
        0
    }
}

/// Small-Brain side of consult (upward delegation). The `consult` tool (impl
/// in `crates/consult`) calls through this trait to run a Big-Brain agent on
/// the Small Brain's behalf — the inverse direction of [`SwarmOrchestrator`].
///
/// Defined here in `crates/tools` (next to [`SwarmOrchestrator`] and
/// [`ToolApprovalBroker`]) and threaded through [`ToolContext::consult_broker`]
/// so the agent crate never needs a dependency on `crates/consult` — the impl
/// lives in consult, the trait + the request/result shapes (in
/// `shared::consult`) live in the leaf crates. Mirrors the swarm seam exactly,
/// with the polarity flipped: consult attaches to Small-Brain agents and
/// reaches *up*, swarm attaches to Big-Brain agents and reaches *down*.
///
/// Unlike [`SwarmOrchestrator`], this trait has no `set_run_context` step.
/// The per-call context ([`shared::consult::ConsultSession`]) is passed into
/// [`consult`](Self::consult) directly — the tool builds it from its
/// `ToolContext` (parent session id, effective approval policy), so there's no
/// per-turn stamp on the gateway's message-send hot path. The Big-Brain
/// profile, access level, and iteration cap are fixed at wiring time.
#[async_trait::async_trait]
pub trait ConsultBroker: Send + Sync + std::fmt::Debug {
    /// Run the configured Big-Brain profile on the Small Brain's question and
    /// return the full trajectory. The broker creates a child session on the
    /// Big-Brain's shared memory (inheriting the parent's project root), scopes
    /// the Big Brain's builtin tools to the configured access level, runs the
    /// full OxLoop to completion (multiple turns up to the configured cap), and
    /// returns the final text + every step. Profile selection, tool
    /// allowlisting, and the iteration cap are host-owned — the model never
    /// invents them.
    async fn consult(
        &self,
        session: shared::consult::ConsultSession,
        request: shared::consult::ConsultRequest,
    ) -> Result<shared::consult::ConsultResult>;

    /// The live per-turn reach-up budget for a Small-Brain OxLoop run (the
    /// run id the `consult` tool passes as `ctx.run_id`). `None` when the cap
    /// is unset, the run is unknown, or no consult has been charged yet.
    /// Pure read of the broker's in-memory ledger — the operator-facing
    /// sibling of the budget footer the model sees.
    fn turn_budget(&self, run_id: &str) -> Option<shared::consult::ConsultBudget>;
}

/// Benchmark analytics broker. The `benchmark_query` tool (impl in
/// `crates/bench_query`) calls through this trait to pivot the benchmark DB —
/// group task runs by a dimension, reduce each group to a metric. It is the
/// chat-side mirror of the gateway's `/benchmark-analytics/pivot` endpoint:
/// both reduce through the same pure `benchmarks::pivot`, so the two surfaces
/// can never drift on aggregation logic.
///
/// Defined here in `crates/tools` (next to [`ConsultBroker`] and
/// [`SwarmOrchestrator`]) and threaded through [`ToolContext::benchmark_broker`]
/// so the agent crate never needs a dependency on `crates/bench_query` — the
/// impl + the `benchmark_query` tool live in `bench_query`, the request/result
/// shapes live in `shared::api`. Mirrors the consult/swarm seam exactly.
///
/// Unlike [`ConsultBroker`], this broker is a pure read: it pivots existing
/// run data via the shared `Memory` store, spawns no child agent, owns no
/// worktree, and mutates nothing — so there is no approval gate and no
/// supervisor registration.
#[async_trait::async_trait]
pub trait BenchmarkQueryBroker: Send + Sync + std::fmt::Debug {
    /// Pivot the benchmark runs for the given query. Returns one row per group
    /// key, reduced to the requested metric. The broker reuses the gateway's
    /// `compute_pivot` orchestration (recover abandoned runs → list → pivot),
    /// so a chat query sees the same data the explorer does.
    async fn pivot(
        &self,
        query: shared::api::BenchmarkPivotQuery,
    ) -> Result<shared::api::BenchmarkPivotResponse>;

    /// Full analytics report over the same run window a pivot would consider
    /// (same filters, same limit semantics; `group_by`/`metric` are ignored).
    /// The chat-side counterpart of the dashboard's aggregate bundle:
    /// leaderboard, trend, failures, tokens, and per-benchmark model
    /// comparisons — for "give me the state of benchmarking here" questions
    /// that no single pivot answers.
    async fn report(
        &self,
        query: shared::api::BenchmarkPivotQuery,
    ) -> Result<shared::api::BenchmarkReport>;
}

/// Benchmark control broker. The `benchmark_control` and `benchmark_inspect`
/// tools (impl in `crates/tools::benchmark_control`) call through this trait to
/// create, run, observe, and cancel benchmarks — the chat-side mirror of the
/// gateway's `/api/v1/benchmarks*` surface and the `oxagent benchmark` CLI.
///
/// Defined here in `crates/tools` (next to [`BenchmarkQueryBroker`]) and
/// threaded through [`ToolContext::benchmark_control`] so the agent crate never
/// needs a dependency on the broker impl (which lives in `crates/runtime`,
/// where `BenchmarkService` + the execution machinery live — the same reason
/// the pty broker impl lives in runtime). The request/result shapes live in
/// `memory` (already a `tools` dependency) and [`crate::benchmark_control`].
///
/// Splits cleanly along the mutation boundary the two tools enforce:
/// create/run/cancel/delete/label mutate state (approval-gated, serial,
/// plan-mode-excluded); list/get/scorecard/targets/authoring are pure reads.
#[async_trait::async_trait]
pub trait BenchmarkControlBroker: Send + Sync + std::fmt::Debug {
    /// Create or replace a benchmark definition from a template id, a full
    /// definition, or a scaffold spec. Returns the authoritative stored row.
    async fn create_benchmark(
        &self,
        request: crate::benchmark_control::BenchmarkCreateRequest,
    ) -> Result<memory::BenchmarkDefinition>;

    /// Materialize a fixture into the configured workspace so a task can
    /// reference it via `fixture_kind: "workspace"` + the returned
    /// `fixture_ref`. Two modes: a preset scaffold by `kind` (mirrors the
    /// gateway's `POST /api/v1/benchmark-authoring/fixture` route — both
    /// reduce through the same `benchmarks::materialize_fixture`), or a
    /// CUSTOM fixture by inline `files` written under `fixture_ref` (an
    /// agent-steered authoring session usually cannot write the agent
    /// workspace root itself — its own workspace is the session directory —
    /// so the tool must be able to place the files).
    async fn create_fixture(
        &self,
        kind: String,
        path: Option<String>,
        files: Vec<crate::benchmark_control::FixtureFile>,
        fixture_ref: Option<String>,
    ) -> Result<crate::benchmark_control::BenchmarkFixtureInfo>;

    /// Delete a benchmark definition (cancels in-flight runs first).
    async fn delete_definition(&self, benchmark_id: String) -> Result<()>;

    /// Queue a run of `benchmark_id` against the request's targets. Seeds a
    /// `queued` run; the runtime's benchmark drain worker executes it (always
    /// running in the gateway/desktop). Returns the seeded run.
    async fn start_run(
        &self,
        benchmark_id: String,
        request: shared::api::CreateBenchmarkRunRequest,
    ) -> Result<memory::BenchmarkRun>;

    /// Cancel a queued/running benchmark run. Returns the updated run, or
    /// `None` if no run matches.
    async fn cancel_run(&self, run_id: String) -> Result<Option<memory::BenchmarkRun>>;

    /// Delete a benchmark run row (cancels first).
    async fn delete_run(&self, run_id: String) -> Result<()>;

    /// Set or clear a run's label. Returns the updated run, or `None`.
    async fn label_run(
        &self,
        run_id: String,
        label: Option<String>,
    ) -> Result<Option<memory::BenchmarkRun>>;

    /// List all stored benchmark definitions.
    async fn list_definitions(&self) -> Result<Vec<memory::BenchmarkDefinition>>;

    /// Fetch one stored benchmark definition by id — the depth read behind
    /// `list_definitions`' summary rows. `None` when no definition matches.
    async fn get_definition(
        &self,
        benchmark_id: String,
    ) -> Result<Option<memory::BenchmarkDefinition>>;

    /// Validate a definition against the authoring contract WITHOUT
    /// persisting. Accepts the same create intents as `create_benchmark`
    /// (template / definition / scaffold) so any input the model can create
    /// with, it can dry-run first. Returns the full per-task error list
    /// (empty = valid).
    async fn validate_benchmark(
        &self,
        request: crate::benchmark_control::BenchmarkCreateRequest,
    ) -> Result<Vec<String>>;

    /// Insert or replace one task (matched by `task_id`) in a stored
    /// definition and persist the whole row — the incremental-authoring path
    /// that keeps a 30-task benchmark off the single-firehose-`create` call.
    /// The definition's immutability-once-run and version-bump semantics are
    /// the store's (`upsert_benchmark`). Returns the authoritative stored row.
    async fn upsert_task(
        &self,
        benchmark_id: String,
        task: memory::BenchmarkTask,
    ) -> Result<memory::BenchmarkDefinition>;

    /// List runs matching the query (newest first).
    async fn list_runs(
        &self,
        query: memory::BenchmarkRunQuery,
    ) -> Result<Vec<memory::BenchmarkRun>>;

    /// Get a single run. When `wait_seconds` is set, block-poll until the run
    /// reaches a terminal state or the timeout elapses, then return it.
    async fn get_run(
        &self,
        run_id: String,
        wait_seconds: Option<u32>,
    ) -> Result<Option<memory::BenchmarkRun>>;

    /// Render a run's scorecard (`"markdown"` or `"json"`). `None` when no
    /// scorecard exists for the run yet.
    async fn scorecard(
        &self,
        run_id: String,
        format: String,
    ) -> Result<Option<memory::BenchmarkScorecard>>;

    /// The configured target agents (provider profiles) the model can name in a
    /// run, including `auto`.
    async fn list_targets(&self) -> Result<Vec<crate::benchmark_control::BenchmarkTargetInfo>>;

    /// Authoring metadata: available templates, fixture kinds, scoring presets,
    /// harness features, and complete example tasks.
    async fn authoring(&self) -> Result<serde_json::Value>;

    /// The short authoring section index — the default `benchmark_inspect
    /// authoring` view. The full payload is large (a 30-task build's docs once
    /// serialized past the tool budget and truncated identically on every
    /// call), so the tool serves this index first and fetches one section per
    /// call — the summary-rows + get_definition pattern, applied to docs.
    fn authoring_section_index(&self) -> serde_json::Value;

    /// One section of the authoring docs by index id (or the full payload for
    /// "all"). `None` for an unknown id — the tool surfaces the valid set.
    fn authoring_section(&self, section: &str) -> Option<serde_json::Value>;
}

use crate::process_jobs::ProcessJobRegistry;

/// Context provided when a tool is executed
#[derive(Debug, Clone)]
pub struct ToolContext {
    /// Session ID that initiated the tool call
    pub session_id: SessionId,
    /// User ID that initiated the tool call (if known)
    pub user_id: Option<UserId>,
    /// Channel name that the message came from
    pub channel: String,
    /// Workspace directory path
    pub workspace: PathBuf,
    /// Configuration access (read-only).
    ///
    /// Held behind an `Arc` because the agent owns the single live `Config` for
    /// a run as `Arc<Config>` and a tool-execution turn may fan out several
    /// tool calls — each call would otherwise deep-clone the entire `Config` (system
    /// prompt, provider roster, swarm config, prefix lists). The `Arc` bumps a
    /// refcount (~10 ns) instead of copying every owned `String`/`Vec`/`HashMap`
    /// in the struct (~2 µs for the default config, more for real configs).
    /// Tools only ever *read* `ctx.config`; mutation happens at the config
    /// source, so shared ownership is safe.
    pub config: Arc<config::Config>,
    /// Current OxLoop run id, when a tool is executing inside OxLoop.
    pub run_id: Option<String>,
    /// Current model-issued tool call id.
    pub tool_call_id: Option<String>,
    /// Optional approval broker for interactive command execution.
    pub approval_broker: Option<Arc<dyn ToolApprovalBroker>>,
    /// Runtime command prefixes approved for the current OxLoop process.
    pub approved_command_prefixes: Vec<String>,
    /// Optional per-task command policy that overrides the global config.
    pub command_policy: Option<shared::command_policy::CommandPolicy>,
    /// Optional Grug Swarm orchestrator. Present only on Big-Brain runs that
    /// were wired with a `PoolOrchestrator` at launch; the `swarm_spawn` tool
    /// reads this and surfaces a clear error when it is `None` (swarm not
    /// configured for this run).
    pub orchestrator: Option<Arc<dyn SwarmOrchestrator>>,
    /// Optional consult broker. Present only on Small-Brain runs that were
    /// wired with a `Broker` at launch; the `consult` tool reads this and
    /// surfaces a clear error when it is `None` (consult not configured for
    /// this run). The inverse-direction sibling of [`orchestrator`](Self::orchestrator):
    /// swarm lets a Big Brain reach *down*; consult lets a Small Brain reach *up*.
    pub consult_broker: Option<Arc<dyn ConsultBroker>>,
    /// Optional live-router probe broker. Present on runs that were wired with
    /// a `brain_router::RouterProbe` at launch (the benchmark harness feature
    /// `"router_probe"`, or any run with `[brain_router] enabled`); the
    /// `router_probe` tool reads this and surfaces a clear error when it is
    /// `None` (no live engine available for this run). Read-only — routes a
    /// message through the production engine and returns its decision.
    pub router_probe: Option<Arc<dyn shared::brain_router::RouterProbeBroker>>,
    /// Optional benchmark-query broker. Present on runs that were wired with a
    /// `bench_query::Broker` at launch; the `benchmark_query` tool reads this
    /// and surfaces a clear error when it is `None` (the feature was disabled
    /// or no store is available). Read-only — pivots existing run data.
    pub benchmark_broker: Option<Arc<dyn BenchmarkQueryBroker>>,
    /// Optional benchmark-control broker. Present on runs that were wired with
    /// a control `Broker` at launch; the `benchmark_control` (mutation) and
    /// `benchmark_inspect` (read) tools read this and surface a clear error
    /// when it is `None` (`[benchmark_control]` disabled, or no store/pool).
    pub benchmark_control: Option<Arc<dyn BenchmarkControlBroker>>,
    /// Optional wave channel. Present only on swarm child runs whose wave was
    /// created with `[swarm] child_channel` on; the `swarm_channel` tool reads
    /// this and surfaces a clear error when it is `None` (not a swarm child
    /// run, or sibling communication disabled for the wave).
    pub wave_channel: Option<Arc<dyn WaveChannel>>,
    /// Optional per-session approval-policy override. When `Some`, the
    /// [`enforce_execution_approval`](crate::builtin::enforce_execution_approval)
    /// and [`enforce_patch_approval`](crate::builtin::enforce_patch_approval)
    /// gates switch on this instead of `config.security.approval_policy`, so a
    /// dogfooding session can dial its own policy (e.g. `Unattended` on a
    /// worktree) without touching global config. Populated once at tool-context
    /// construction by parsing `oxagent.approval_policy` session metadata; the
    /// enforcers pay no per-call cost for it. `None` means "use the configured
    /// policy".
    pub approval_policy_override: Option<config::ApprovalPolicy>,
    /// Optional per-session sandbox-mode override. When `Some`, the process-exec
    /// sandbox builder (`build_guarded_command`) and the `full-access`
    /// `ExecPlan` branch switch on this instead of
    /// `config.security.sandbox_mode`, so a dogfooding session can run
    /// `full-access` (host git/ssh/auth, direct exec) without loosening the
    /// global default for every other session. Populated once at tool-context
    /// construction by parsing `oxagent.sandbox_mode` session metadata; the
    /// sandbox builder pays no per-call cost for it. `None` means "use the
    /// configured mode". Mirrors
    /// [`approval_policy_override`](Self::approval_policy_override).
    pub sandbox_mode_override: Option<config::SandboxMode>,
    /// Declared additional writable roots for this session. The write jail
    /// ([`sandbox_write_path`](crate::builtin)) and the `process_exec` working
    /// directory accept these in addition to the workspace; the sandbox
    /// profiles grant matching mounts when the command may write. Populated
    /// once at tool-context construction: the
    /// `oxagent.additional_workspaces` session metadata override when set,
    /// else the configured `[agent] additional_workspaces`, normalized by
    /// `config::normalize_additional_workspaces`. Empty means "workspace
    /// only".
    pub additional_workspaces: Vec<PathBuf>,
    /// Live context-window snapshot for the current run, populated by the
    /// OxLoop runner from its per-iteration telemetry (as of the last
    /// iteration boundary). The `get_context_remaining` tool renders this as a
    /// model-visible budget; `None` outside a running OxLoop turn.
    pub context_window: Option<ContextWindowStatus>,
    /// Live context-pressure tier for the current tool call, read by tools
    /// that scale their output to how full the context window already is
    /// (the native repo-index family is the first). Populated per call by the
    /// OxLoop runner from the same meter the compaction trigger and the
    /// desktop pressure ring read, at the same thresholds. `Normal` outside a
    /// live run, so a bare harness gets full-size output.
    pub context_pressure: shared::compaction::ContextPressure,
    /// Whether the OxLoop plan-mode hold is active for this call. Plan mode does
    /// not remove tools from the model's surface; enforcement lives in the
    /// sandbox: `process_exec` reads this to clamp its
    /// workspace mount to read-only (and never take the full-access host path)
    /// and to append plan guidance when a command dies on a sandbox write
    /// denial. File-mutation tools stay name-blocked at the runner's execute
    /// gate, not here. `false` outside a plan-mode run.
    pub plan_mode: bool,
    /// This session worker's background-job registry
    /// ([`ProcessJobRegistry`]). Present on live OxLoop runs wired by the
    /// agent runner; `None` in bare tool harnesses. `process_exec` reads it
    /// to launch `background: true` jobs, `process_control` to drive them;
    /// its `Drop` group-kills anything still running when the worker goes
    /// away.
    pub process_jobs: Option<std::sync::Arc<ProcessJobRegistry>>,
}

/// A point-in-time view of the model-facing context budget, for tools that
/// render it (e.g. `get_context_remaining`).
#[derive(Debug, Clone, Copy)]
pub struct ContextWindowStatus {
    /// Estimated tokens of the full prompt as last built (chars/4 estimate).
    pub estimated_prompt_tokens: usize,
    /// The token count the auto-compaction trigger actually compares against
    /// the budget: the full
    /// estimate under `Total`, or the marginal body (estimate minus the
    /// provider's cached prefix) under `BodyAfterPrefix`.
    pub scope_estimated_tokens: usize,
    /// Auto-compaction budget = `context_window_tokens * compression_threshold`.
    pub budget_tokens: usize,
    /// The configured model window in tokens.
    pub model_window_tokens: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `ToolContext.config` is shared (`Arc<Config>`) rather than owned so a
    /// tool-execution turn can fan out many tool calls without deep-cloning
    /// the live `Config` (system prompt, provider roster, swarm config, prefix
    /// lists) per call. This test pins that decision: if the field type ever
    /// regresses to an owned `Config` (which would silently restore the
    /// ~2 µs-per-call clone), the `Arc::strong_count` probe stops compiling.
    #[test]
    fn config_field_is_arc_shared() {
        let ctx = ToolContext {
            session_id: "s".to_string(),
            user_id: None,
            channel: "c".to_string(),
            workspace: std::path::PathBuf::from("/tmp"),
            config: Arc::new(config::Config::default()),
            run_id: None,
            tool_call_id: None,
            approval_broker: None,
            approved_command_prefixes: Vec::new(),
            command_policy: None,
            orchestrator: None,
            consult_broker: None,
            router_probe: None,
            benchmark_broker: None,
            benchmark_control: None,
            wave_channel: None,
            approval_policy_override: None,
            sandbox_mode_override: None,
            additional_workspaces: Vec::new(),
            context_window: None,
            context_pressure: Default::default(),
            plan_mode: false,
            process_jobs: None,
        };
        // A second Arc to the same allocation bumps the strong count to 2,
        // proving the config is reference-counted (not cloned per handle).
        let _shared = Arc::clone(&ctx.config);
        assert_eq!(Arc::strong_count(&ctx.config), 2);
        // Field access still derefs transparently to `&Config` for tool reads.
        assert_eq!(
            ctx.config.gateway.port,
            config::Config::default().gateway.port
        );
    }
}
