//! Grug Swarm types — protocol shapes for hierarchical delegation.
//!
//! These are the wire types that cross the `tools ↔ swarm` crate boundary:
//! the `SwarmOrchestrator` trait (defined in `crates/tools`) takes a
//! [`SwarmSpawnRequest`] (backed by a [`SwarmRunContext`]) and returns
//! [`GrubRunResult`]. They live here in `shared` so neither `crates/tools`
//! (which defines the trait and threads it through [`ToolContext`]) nor
//! `crates/agent` (which builds the context) needs a dependency on
//! `crates/swarm` — the impl lives in swarm, the shapes live here.
//!
//! [`ToolContext`]: ../../tools/tool_context/struct.ToolContext.html
//!
//! Terminology: a **small Brain** (also called a **Grug**) is the worker child
//! agent a Big Brain spawns via `swarm_spawn`. We use "small Brain" / "Grug" in
//! identifiers and docs — never the misnomer "GRUB".

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use crate::types::Timestamp;

/// One progress event emitted by a Grug Swarm wave, surfaced to the UI as
/// children start and finish. Lets the gateway broadcast live wave progress
/// even though the wave runs synchronously inside the Big-Brain OxLoop turn
/// (the chat-completions tool-call/result contract is synchronous, so the turn
/// must await the wave — but the operator still watches live progress).
///
/// Emitted through [`SwarmEventSink`], which the gateway wires into
/// `PoolOrchestrator` at launch.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwarmProgressEvent {
    /// The Big-Brain session id whose wave is progressing.
    pub session_id: String,
    /// The swarm run id this event belongs to. Lets the per-run SSE stream
    /// (`GET .../swarm/runs/:run_id/events`) filter to one launch even when a
    /// session hosts multiple sequential runs. Matches `SwarmRunContext::swarm_run_id`.
    pub swarm_run_id: String,
    /// Which fan-out wave this is (1-based; mirrors `SwarmSpawnRequest::wave_index`).
    pub wave_index: i64,
    /// `started` when a child begins, `completed` when one finishes, `failed`
    /// when one errors out before producing a trajectory.
    pub phase: SwarmPhase,
    /// 1-based index of the child within the wave, and the wave's total size.
    pub child_index: usize,
    pub wave_size: usize,
    /// The specialist agent profile this child is running on.
    pub specialist: String,
    /// The task text (truncated by the orchestrator to keep events small).
    pub task_preview: String,
    /// The small-Brain (Grug) child session id this event describes. The
    /// orchestrator emits `started` AFTER creating the child session, so this
    /// is always populated in practice. Lets the desktop UI map a progress
    /// event to a specific child session authoritatively (for the click-to-
    /// expand receipt load) instead of guessing by alphabetical order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_session_id: Option<String>,
    /// The child's captured-artifact summary. Present only on the terminal
    /// `completed`/`failed` emission: `None` means nothing was captured
    /// (read-only child, denied write, failed run, or a clean worktree) —
    /// the honest integration state is then `no_changes`, not
    /// `pending_review`. The persistence sink folds this into the
    /// `swarm_children` row; the desktop folds it into the wave card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<SwarmArtifactSummary>,
    /// The child's OxLoop iteration count. Present only on the terminal
    /// emission (the count exists once the trajectory is final); the
    /// persistence sink folds it into `swarm_children.steps`, which the
    /// terminal rollup reads to compute the run's parallelism-quality
    /// metric (F-SWARM-08: critical path + parallel efficiency).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_count: Option<u64>,
}

/// Phase of a single child within a wave.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SwarmPhase {
    Started,
    Completed,
    /// The child stopped because its iteration budget ran out, not because it
    /// failed. Distinct from `Failed` because the planner's move differs —
    /// re-spawn narrower, raise the budget, or take the work itself — and the
    /// operator's row must not read "Failed" for a child that was doing the
    /// work when the wall arrived.
    MaxIterations,
    /// The child was stopped (operator cancel, pause-and-kill, or a parent
    /// cancel). Also not a failure: nothing about the work was wrong.
    Cancelled,
    Failed,
}

/// Sink the orchestrator emits [`SwarmProgressEvent`]s through. Implemented by
/// the gateway (broadcasts over the existing event channel) and by tests (a
/// collecting sink). Lives here in `shared` so `crates/swarm` can call it
/// without depending on `crates/gateway`.
pub trait SwarmEventSink: Send + Sync + std::fmt::Debug {
    fn emit(&self, event: SwarmProgressEvent);
}

/// Summary of one step a small Brain took while working on a delegated task.
///
/// Mirrors the shape of `agent::TrajectoryStep` without taking a dependency on
/// the agent crate. The orchestrator builds these from the trajectory the pool
/// returns so the Big Brain sees the child's full tool-call / tool-result
/// history, not just the final text.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrajectoryStepSummary {
    /// OxLoop iteration index (1-based).
    pub iteration: usize,
    /// Raw model content for this step (assistant text before/around tool calls).
    pub llm_content: String,
    /// Provider-reported finish reason (`stop`, `tool_calls`, ...).
    pub finish_reason: Option<String>,
    /// Tool calls the model issued this step, serialized as JSON objects.
    pub tool_calls: Vec<serde_json::Value>,
    /// Tool results returned this step, serialized as JSON objects.
    pub tool_results: Vec<serde_json::Value>,
    /// Chain-of-thought / reasoning text, when the provider exposes one.
    pub llm_reasoning: Option<String>,
    /// Prompt tokens billed for this step.
    pub prompt_tokens: usize,
    /// Completion tokens billed for this step.
    pub completion_tokens: usize,
    /// prompt + completion.
    pub total_tokens: usize,
}

/// Terminal status of a small-Brain (Grug) run.
///
/// Mirrors `RunStatus` but is a plain string-carrying enum so shared doesn't
/// need to know the agent's run-status type. Values match the strings the agent
/// stamps on `TrajectoryRecord.status` (`"completed"`, `"max_iterations"`,
/// `"cancelled"`, `"failed"`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GrubRunStatus {
    Completed,
    MaxIterations,
    Cancelled,
    Failed,
}

impl GrubRunStatus {
    /// The snake_case status word the digest, the wave card, and the live
    /// roster all use.
    pub fn as_str(&self) -> &'static str {
        match self {
            GrubRunStatus::Completed => "completed",
            GrubRunStatus::MaxIterations => "max_iterations",
            GrubRunStatus::Cancelled => "cancelled",
            GrubRunStatus::Failed => "failed",
        }
    }

    /// Map a `TrajectoryRecord.status` string into the typed enum. Unknown
    /// strings (including the transient `"running"`) collapse to [`Failed`].
    pub fn from_trajectory_status(raw: &str) -> Self {
        match raw {
            "completed" => GrubRunStatus::Completed,
            "max_iterations" => GrubRunStatus::MaxIterations,
            "cancelled" => GrubRunStatus::Cancelled,
            _ => GrubRunStatus::Failed,
        }
    }
}

/// Map a terminal agent-run status onto `swarm_runs.status`'s CHECK vocabulary
/// (`queued | running | completed | failed | cancelled | interrupted`), or
/// `None` for a status the wave table cannot express. A delegated wave row is
/// settled by the run that created it — at that run's own finalize, and again
/// when its last child finishes after the turn already ended — so both sites
/// read the same mapping.
pub fn wave_status_for_run(status: &str) -> Option<&'static str> {
    match status {
        "completed" | "succeeded" => Some("completed"),
        "canceled" | "cancelled" => Some("cancelled"),
        "interrupted" => Some("interrupted"),
        "failed" | "llm_error" | "tool_error" | "max_iterations" | "blocked" => Some("failed"),
        _ => None,
    }
}

/// Full result of a single small-Brain (Grug) run, returned to the Big Brain.
///
/// A small, non-secret summary of the durable artifact captured from a
/// `workspace_write` child's worktree. This is what the Big Brain sees in the
/// `swarm_spawn` tool result — NOT the full diff. The full diff lives on the
/// child's flight receipt for the operator's review/apply flow.
///
/// The `child_index`, `commit_sha`, and `ref_name` ARE surfaced here so the
/// Big Brain can call the `swarm_apply` tool to persist a specific child's
/// changes onto the main workspace (on explicit user request). Without them,
/// the apply tool would have no way to identify which child to apply.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwarmArtifactSummary {
    /// `"captured"` (changes were committed + a durable ref was created) or
    /// `"no_changes"` (the child made no workspace changes).
    pub status: String,
    /// Number of files changed in the worktree.
    pub changed_file_count: usize,
    /// Total lines added.
    pub insertions: usize,
    /// Total lines removed.
    pub deletions: usize,
    /// The 1-based child index within the run — the key the `swarm_apply`
    /// tool takes to identify this child. Populated for every summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_index: Option<usize>,
    /// The captured commit SHA. `None` for `no_changes` (no commit was made).
    /// The Big Brain passes this to `swarm_apply`, which validates it matches
    /// the expected ref before cherry-picking.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_sha: Option<String>,
    /// The full durable ref name (`refs/oxagent/swarm/<run_id>/<child>`).
    /// `None` for `no_changes`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ref_name: Option<String>,
    /// The pull request the child's work was published under
    /// (`apply_policy = "pr"` — F-SWARM-12). `None` when the run didn't use
    /// PR fan-out, the child produced no changes, or publication failed (the
    /// failure is annotated on the child's report instead).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr_url: Option<String>,
}

/// Outcome of applying a child's captured changes to the Big Brain's workspace.
/// Returned by the `SwarmOrchestrator::apply_child` seam and surfaced to the
/// Big Brain through the `swarm_apply` tool.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ApplyOutcome {
    /// The cherry-pick landed. `new_head` is the resulting HEAD sha.
    Applied { new_head: String },
    /// The cherry-pick conflicted. The target repo is left clean (the
    /// cherry-pick was aborted) — `message` carries git's diagnostic.
    Conflict { message: String },
    /// The apply was rejected before any git write: dirty tree, moved HEAD,
    /// missing artifact, or unknown child index. `reason` explains why.
    Rejected { reason: String },
}

/// Carries the child's final text plus every step (tool calls + results + token
/// counts) so the parent can integrate the whole trajectory. Built by
/// `crates/swarm::PoolOrchestrator` from the `agent::TrajectoryRecord` the pool
/// returns plus a `git::dirty_files` snapshot of the worktree.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GrubRunResult {
    /// Session id of the small-Brain session (channel `"swarm-task"`).
    pub session_id: String,
    /// Agent profile name the Big Brain delegated to.
    pub specialist: String,
    /// The task text the Big Brain handed the child.
    pub task: String,
    /// Terminal status of the child run.
    pub status: GrubRunStatus,
    /// Final assistant text the child produced (may be empty on failure).
    pub final_response: Option<String>,
    /// Final reasoning text, when the provider exposes chain-of-thought.
    pub final_reasoning: Option<String>,
    /// Error string, set only on `Failed` runs.
    pub error: Option<String>,
    /// Files the child modified in its worktree (workspace-relative paths),
    /// captured from `git status --porcelain` before the worktree is torn down.
    pub changed_files: Vec<String>,
    /// Durable artifact summary for `workspace_write` children whose changes
    /// were captured before worktree disposal. `None` for `read_only` children,
    /// failed runs, or when capture failed. The Big Brain uses this to report
    /// what changed without seeing the full diff.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<SwarmArtifactSummary>,
    /// One entry per OxLoop iteration the child executed.
    pub steps: Vec<TrajectoryStepSummary>,
    /// Iterations the child's durable run recorded when the trajectory itself
    /// could not be returned — an interrupted child's result is synthetic, and
    /// its `steps` vector is empty while the run row still knows what it did.
    /// The digest reports `max(steps.len(), step_count)`, so a child that
    /// burned 13 iterations never renders as "0 steps". `0` means "unknown".
    #[serde(default)]
    pub step_count: usize,
    /// Run-total prompt tokens.
    pub prompt_tokens: usize,
    /// Run-total completion tokens.
    pub completion_tokens: usize,
    /// Run-total tokens (prompt + completion).
    pub total_tokens: usize,
    /// Structured blocked state parsed from the child's final answer (the
    /// `BLOCKED —` protocol), present only when the child ended blocked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<GrubBlockedReport>,
}

/// A child's structured blocked state — the escalation bridge's record half.
/// A Grug child that runs out of iterations (or hits an uncrossable wall)
/// ends its final answer with the `BLOCKED —` protocol (prompts/swarm-worker.md);
/// the orchestrator parses that line into this report so the planner can
/// re-delegate precisely instead of treating the run as a generic failure.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GrubBlockedReport {
    /// What the child completed before blocking.
    pub finished: String,
    /// What remains undone.
    pub remaining: String,
    /// The child's suggested next step for the planner.
    pub next_step: String,
}

/// The marker a Grug child ends a blocked final answer with (see
/// `prompts/swarm-worker.md`): `BLOCKED — finished: … | remaining: … |
/// next: …`. The last marker in the text wins (a child may quote the
/// protocol when explaining it).
pub const BLOCKED_MARKER: &str = "BLOCKED —";

/// Per-segment cap for a parsed blocked report — a recognition aid, not a
/// transcript; a blocked child that over-explains loses the tail, not the
/// record.
const BLOCKED_SEGMENT_CAP: usize = 200;

/// Parse the blocked protocol out of a child's final answer. Segments split
/// on `|` and are matched by their `finished:` / `remaining:` / `next:`
/// prefixes; each is trimmed and hard-capped. `None` when there is no
/// marker or any segment is missing — a malformed protocol degrades to "no
/// blocked report", the same as a child that never sent one.
pub fn parse_blocked_report(final_response: Option<&str>) -> Option<GrubBlockedReport> {
    fn cap(value: &str) -> String {
        if value.chars().count() <= BLOCKED_SEGMENT_CAP {
            value.to_string()
        } else {
            format!(
                "{}…",
                value.chars().take(BLOCKED_SEGMENT_CAP).collect::<String>()
            )
        }
    }

    let text = final_response?;
    let marker_pos = text.rfind(BLOCKED_MARKER)?;
    let tail = text[marker_pos + BLOCKED_MARKER.len()..].trim();
    let mut finished = None;
    let mut remaining = None;
    let mut next_step = None;
    for segment in tail.split('|') {
        let segment = segment.trim();
        if let Some(value) = segment.strip_prefix("finished:").map(str::trim) {
            finished = Some(cap(value));
        } else if let Some(value) = segment.strip_prefix("remaining:").map(str::trim) {
            remaining = Some(cap(value));
        } else if let Some(value) = segment.strip_prefix("next:").map(str::trim) {
            next_step = Some(cap(value));
        }
    }
    Some(GrubBlockedReport {
        finished: finished?,
        remaining: remaining?,
        next_step: next_step?,
    })
}

/// Immutable snapshot of a swarm run's launch options. Built once at launch
/// from the request + config; the orchestrator reads only from this — never
/// from mutable global config mid-run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwarmRunContext {
    /// Unique id for this swarm run. Shared by every child.
    pub swarm_run_id: String,
    /// Immutable per-run worker slot count. Both the number of visible worker
    /// slots and the maximum simultaneous children. More tasks than slots is a
    /// clear tool error, never truncation.
    pub worker_count: usize,
    /// Per-run approval mode (`prompt` | `workspace` | `unattended`). Bounded
    /// by the operator's `command_policy` in every mode — `unattended` skips
    /// the approval stop but never expands the command allowlist.
    pub approval_policy: String,
    /// Validated small-brain profile ids the host round-robins across. The
    /// model does not invent profile ids; these are host-assigned.
    pub worker_profiles: Vec<String>,
    /// Big-Brain session that launched this swarm.
    pub parent_session_id: String,
    /// Per-run child sandbox override — the operator's yolo dial (P2a). The
    /// ONLY accepted value is `"full-access"`, and the launch path rejects it
    /// unless `approval_policy == "unattended"` (the chat Full Access
    /// composition: skip approval stops AND run host-exec). `None` keeps the
    /// operator's configured `sandbox_mode`. Never model-facing on its own:
    /// a launch stamps it run-wide, while a chat `grug_agent {access:
    /// "full_access"}` call resolves it per child under the
    /// `full_access_children` arm — escalation always lives on the
    /// operator's axes.
    pub child_sandbox_mode: Option<String>,
    /// Host-owned apply policy (P2b): `"agent"` (default) lets the planner
    /// call `swarm_apply` per the prompt guidance; `"manual"` makes the tool
    /// itself refuse — the operator will apply artifacts by hand. Prompt and
    /// mechanism then agree instead of safety-by-prose. `"pr"` (F-SWARM-12)
    /// publishes each captured child's work automatically as its own branch
    /// plus `gh` pull request; `swarm_apply` refuses under it too — the PR
    /// is the review surface.
    #[serde(default = "default_apply_policy")]
    pub apply_policy: String,
    /// When the swarm was launched.
    pub started_at: Timestamp,
    /// Sibling communication for this wave: when `true`, each child run is
    /// wired with a wave-scoped note board and the `swarm_channel` tool, so
    /// workers can coordinate (file claims, interface contracts) while they
    /// work. Stamped from `[swarm] child_channel` at launch.
    pub child_channel: bool,
    /// Operator cancellation token for the whole swarm run.
    /// The gateway creates one per swarm launch and cancels it on operator
    /// cancel; the orchestrator derives a child token per `run_child` so a
    /// cancelled parent interrupts in-flight children within one iteration
    /// instead of letting them run to completion. `None` only in tests/legacy
    /// paths that don't wire cancellation.
    #[serde(skip)]
    pub cancel_token: Option<tokio_util::sync::CancellationToken>,
    /// Per-worker outbound thinking level (Crew payloads): specialist profile
    /// id → effort. The launch path validates the ids against the resolved
    /// roster; the orchestrator stamps each child session's
    /// `oxagent.reasoning_effort` metadata at creation so the child's provider
    /// requests carry the level. Absent (or a profile missing from the map)
    /// means the profile/connection default — unchanged behavior.
    #[serde(default)]
    pub worker_reasoning: std::collections::HashMap<String, crate::types::ReasoningEffort>,
    /// The session's direct-writes arm (`oxagent.grug_roster.direct_writes`,
    /// default `false`). When `true`, a `grug_agent {access:
    /// "workspace_write", worktree: false}` call may run ONE synchronous
    /// child directly on the parent's real workspace (checkpoint-pinned,
    /// solo-locked); when `false` the argument is rejected. Waves are never
    /// direct regardless of this flag.
    #[serde(default)]
    pub direct_writes: bool,
    /// Whether this run's children inherit its Full Access posture
    /// (`oxagent.grug_roster.full_access_children`), resolved at the chat
    /// binding to `parent session is Full Access (unattended + full-access
    /// sandbox)` — the operator's own tier is the grant, so a Full Access run
    /// hands the same reach to every child it spawns: waves and `grug_agent`
    /// subagents alike run the parent's sandbox, keep its network, and see its
    /// credentials, so a delegated `cargo build` behaves exactly like the
    /// parent's own. The roster may veto the hand-down with
    /// `full_access_children = false`, and plan mode always vetoes it (its
    /// read-only hold would otherwise leak through delegation). A `grug_agent`
    /// call with no explicit access then runs ONE synchronous child on the
    /// parent's real workspace with the parent's Full Access posture. The
    /// child never exceeds the parent's tier: a non-Full-Access session
    /// resolves this to `false` no matter what the roster stores.
    #[serde(default)]
    pub full_access_children: bool,
    /// The launching run's own network posture (`[security] network_policy`,
    /// resolved for the session that spawned the wave). A child never exceeds
    /// its parent: when this is enabled a child's `process_exec` inherits the
    /// parent's network — a write child that must build a fresh worktree needs
    /// it to resolve dependencies — and when it is disabled the worker
    /// profile's own policy stands. Inheritance can only grant what the
    /// operator already granted the parent session.
    #[serde(default)]
    pub parent_network: crate::command_policy::NetworkPolicy,
    /// The spawning session's own turn ceiling (`[agent.loop] max_turns`,
    /// stamped by the launch's swarm factory). `[swarm] max_iterations`
    /// unset means the child inherits this — a child doing the parent's
    /// delegated work must not hit a tighter wall than the parent — and the
    /// worker profile's own cap remains the fleet's last-resort backstop
    /// when both are unknown. `None` only before the factory stamps it (or
    /// in tests); serialized default keeps older snapshots loadable.
    #[serde(default)]
    pub parent_max_turns: Option<u64>,
}

/// One task in a `swarm_spawn` request. The Big Brain decomposes the goal into
/// independent tasks; the host assigns each to a worker slot and profile.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwarmSpawnTask {
    /// The focused task for the child.
    pub task: String,
    /// Access level: `"workspace_write"` (can create/edit files, run authorized
    /// commands) or `"read_only"` (investigation only — no `workspace_patch`).
    /// Omitted inherits the session's tier: a Full Access session (operator
    /// armed, `full_access_children`) hands the seat its full sandbox, but a
    /// wave seat stays worktree-isolated — never the parent's real tree — and
    /// an unarmed session's seat stays read-only. See
    /// [`crate::swarm::ResolvedSeatAccess`] for what a launch receipt reports.
    #[serde(default)]
    pub access: Option<SwarmTaskAccess>,
}

/// Access level for a swarm task.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SwarmTaskAccess {
    /// Child may use `workspace_patch` and run authorized commands.
    WorkspaceWrite,
    /// Child is read-only: `workspace` (read/list/search) + `process_exec` only.
    /// `workspace_patch` is structurally excluded regardless of approval mode.
    #[default]
    ReadOnly,
    /// Child runs with the parent's Full Access posture (unattended +
    /// full-access sandbox, network on) applied to one child seat: edits the
    /// parent's REAL workspace directly, no worktree, no `swarm_apply`.
    /// The parent session's own Full Access posture is the grant — a Grug
    /// roster may veto it with `full_access_children = false` — so the child
    /// never exceeds the parent's tier. Approvals, masked-state denial, and
    /// the land gate still apply.
    FullAccess,
}

impl SwarmTaskAccess {
    /// Whether this tier may write files, isolated or in place.
    pub fn is_write_tier(self) -> bool {
        !matches!(self, Self::ReadOnly)
    }

    /// The wire spelling (`snake_case`) — receipts and session metadata.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WorkspaceWrite => "workspace_write",
            Self::ReadOnly => "read_only",
            Self::FullAccess => "full_access",
        }
    }

    /// Parse the stored spelling; an unknown value is `None` (an older or
    /// hand-written stamp never becomes a silent escalation).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "workspace_write" => Some(Self::WorkspaceWrite),
            "read_only" => Some(Self::ReadOnly),
            "full_access" => Some(Self::FullAccess),
            _ => None,
        }
    }
}

/// What a seat's launch receipt reports after access resolution: the tier it
/// ran at, whether it wrote an isolated worktree, and whether its sandbox ran
/// `full-access`. Resolution is host-owned (operator arms + explicit tiers),
/// so the receipt states the outcome instead of leaving the planner to guess.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedSeatAccess {
    /// The tier the child ran at.
    pub tier: SwarmTaskAccess,
    /// `true` when the child wrote its own worktree, `false` when it wrote the
    /// parent's real tree.
    pub isolated: bool,
    /// `true` when the child's sandbox ran `full-access` (host exec, network
    /// on) — only ever set from the operator's own Full Access posture.
    pub full_sandbox: bool,
}

impl ResolvedSeatAccess {
    /// A read-only seat (no writes; investigation tools only).
    pub fn read_only() -> Self {
        Self {
            tier: SwarmTaskAccess::ReadOnly,
            isolated: true,
            full_sandbox: false,
        }
    }

    /// A write seat on its own worktree, confirmation sandbox.
    pub fn workspace_write() -> Self {
        Self {
            tier: SwarmTaskAccess::WorkspaceWrite,
            isolated: true,
            full_sandbox: false,
        }
    }

    /// A write seat with the operator's full sandbox, still worktree-isolated.
    pub fn full_isolated() -> Self {
        Self {
            tier: SwarmTaskAccess::FullAccess,
            isolated: true,
            full_sandbox: true,
        }
    }

    /// A write seat with the operator's full sandbox on the parent's real tree.
    pub fn full_direct() -> Self {
        Self {
            tier: SwarmTaskAccess::FullAccess,
            isolated: false,
            full_sandbox: true,
        }
    }

    /// Receipt label: the tier, plus the seat shape when it is not the plain
    /// isolated write case.
    pub fn label(&self) -> String {
        match (self.tier, self.isolated, self.full_sandbox) {
            (tier, _, false) if tier != SwarmTaskAccess::FullAccess => tier.as_str().to_string(),
            (SwarmTaskAccess::FullAccess, true, _) => "full_access (isolated worktree)".to_string(),
            (SwarmTaskAccess::FullAccess, false, _) => {
                "full_access (parent's real tree)".to_string()
            }
            _ => self.tier.as_str().to_string(),
        }
    }
}

/// Request body for `swarm_spawn` — fan out independent tasks to Small Brain
/// specialists. The tasks are already decomposed by the Big Brain; this only
/// executes them. Profile assignment, wave numbering, and worker-slot
/// enforcement are host-owned.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwarmSpawnRequest {
    /// Git ref for fresh seats; omitted uses the local checkout HEAD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_ref: Option<String>,
    /// The tasks to fan out. Length must not exceed `ctx.worker_count`.
    pub tasks: Vec<SwarmSpawnTask>,
    /// Interrupted child session ids to resume instead of spawning fresh
    /// children (Kimi's `resume_agent_ids`). Validated before anything
    /// spawns: each id must exist, be a swarm child, belong to this parent
    /// session, and have no run in flight. A resumed child continues its own
    /// conversation (its transcript survives), on its prior worktree when it
    /// still exists or a fresh one otherwise. Counts against the same worker
    /// slots as new tasks; may be combined with `tasks` in one call.
    #[serde(default)]
    pub resume: Vec<String>,
    /// Wave index this fan-out belongs to (recorded on each child session).
    /// Defaults to 1 if the caller doesn't specify.
    #[serde(default = "default_wave_index")]
    pub wave_index: i64,
    /// Background launch (F-SWARM-13): when `true` the wave returns immediately
    /// validation and the children run detached — the planner keeps
    /// planning while wave N executes. Completions surface as
    /// [`BackgroundUpdate`]s the runner injects at tool-iteration
    /// boundaries, and the runner waits for in-flight children (bounded)
    /// before a final answer terminalizes the run. Defaults to `false` —
    /// the historical blocking wave.
    #[serde(default)]
    pub background: bool,
}

/// What a `swarm_spawn` call actually did. A blocking wave returns
/// [`SwarmSpawnOutcome::Completed`] with one result per seat; a background
/// launch returns [`SwarmSpawnOutcome::Launched`] immediately — the results
/// arrive later as [`BackgroundUpdate`]s.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum SwarmSpawnOutcome {
    /// The wave drained inside the call — the historical behavior.
    Completed { results: Vec<GrubRunResult> },
    /// The wave was validated and detached; children are running. `children`
    /// mirrors the wave's seats (index + round-robin specialist + task
    /// preview) so the planner knows what is in flight.
    Launched { children: Vec<LaunchedChild> },
}

/// One seat of a launched background wave, as the launch response renders it.
/// The child's session id is not yet known at launch (sessions are created by
/// the detached runs) and surfaces in the `Started` update instead.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LaunchedChild {
    pub child_index: usize,
    pub specialist: String,
    /// Whitespace-collapsed task preview (≤ 120 chars) — recognition only.
    pub task_preview: String,
    /// The access this seat actually resolved to (explicit tier or the
    /// session-tier inheritance), so the launch receipt states the seat shape
    /// instead of echoing what the planner asked for.
    pub resolved_access: ResolvedSeatAccess,
}

/// One child seat as the planner's own `swarm_status` reports it — the seat's
/// identity, the exact first message the host handed the child, the bounds the
/// host enforces on it, and its most recent activity.
///
/// The task text lives here for one reason: the planner's only other copy is
/// its own transcript, and compaction rewrites that. A planner asked "what did
/// I actually tell child 2, and what wall clock does it have?" must be able to
/// answer from host state, not from memory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveChild {
    /// 1-based child index — the same key `swarm_steer`, `swarm_apply`, and
    /// the child digests use.
    pub child_index: usize,
    /// Which fan-out wave launched this seat.
    pub wave_index: i64,
    /// The specialist profile the child runs on.
    pub specialist: String,
    /// The child's session id — `None` until the session exists (a detached
    /// seat before its run starts) and its `resume` handle afterwards.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// `running`, or the terminal status the child ended with
    /// (`completed` / `max_iterations` / `cancelled` / `failed`).
    pub status: String,
    /// The task body the planner assigned — its own words, unabridged.
    pub task: String,
    /// The full message the child actually received: worker persona, the task,
    /// its iteration budget, and the wave-channel pointer. This is what the
    /// child's reasoning was grounded in.
    pub task_message: String,
    /// The iteration cap resolved for this seat, when one was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iteration_cap: Option<i64>,
    /// The seat's own wall-clock seconds, when the host armed one. Absent means
    /// unbounded: a delegated seat never inherits the parent's model-turn
    /// watchdog (`agent.loop.max_turn_seconds`), so the receipt says "none"
    /// rather than leaving the planner to assume a clock it does not have.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wall_clock_seconds: Option<u64>,
    /// The access this seat actually resolved to — the same resolution the
    /// launch receipts report, so a roster row states the seat shape instead
    /// of echoing the request. Rows that predate the stamp read as the
    /// conservative read-only seat.
    #[serde(default = "ResolvedSeatAccess::read_only")]
    pub resolved_access: ResolvedSeatAccess,
    /// Seconds since the seat started (frozen at the finish for a terminal
    /// seat).
    pub elapsed_seconds: u64,
    /// Recent activity, oldest first, one line per milestone — tool calls by
    /// their host summary, failed tools by their error, plus any approval the
    /// child is parked on.
    pub activity: Vec<String>,
    /// Tool calls the child has issued so far (a live work-rate signal).
    pub tool_calls: usize,
    /// The final answer of a seat that already finished (bounded). Set for an
    /// adopted seat whose result landed after the reading turn began — the
    /// planner gets the outcome, not just the row — and `None` while a seat is
    /// running or when the child left no assistant text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_answer: Option<String>,
}

/// Request body for `grug_agent` — ONE named subagent call (the single-child
/// face of the same orchestrator `swarm_spawn` drives). The wave machinery
/// (dedup, seat assembly, boards) is bypassed; the child lifecycle (profile
/// resolution, isolation, budget, digest, resume, background detach) is the
/// shared code path.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GrugAgentRequest {
    /// Small Brain profile to run the child on. `None` → the host round-robins
    /// the run's roster (the same rule a wave seat uses, advanced per call so
    /// repeated calls rotate). A name that is not a configured Small Brain is
    /// a tool error naming the roster, never a silent fallback.
    #[serde(default)]
    pub agent: Option<String>,
    /// The child's contract: goal, constraints, verification ("done when").
    /// Self-contained by design — the child starts with a fresh context and
    /// sees nothing of the parent's conversation.
    pub prompt: String,
    /// `read_only` (default) runs the child on the PARENT's real workspace
    /// with its sandbox clamped read-only for the whole child run — it sees
    /// the operator's uncommitted edits and cannot write the tree.
    /// `workspace_write` runs the child in a fresh isolated worktree with its
    /// changes captured to a ref `swarm_apply` can land.
    /// `full_access` runs ONE synchronous child on the parent's real
    /// workspace with the parent's Full Access posture (network on, sandbox
    /// unconfined) — granted whenever the parent session itself is Full
    /// Access (unattended + full-access sandbox). The session's Grug roster
    /// may veto the hand-down with `full_access_children = false`. Blocking,
    /// fresh-spawn only.
    ///
    /// Omitted inherits the parent's tier: `full_access` under a Full Access
    /// session, `read_only` otherwise. An explicit value always wins, and a
    /// type's read-only pin caps whatever resolves.
    #[serde(default)]
    pub access: Option<SwarmTaskAccess>,
    /// Detach: return immediately and deliver the result as a system note at
    /// a later iteration boundary (a 1-wide background wave — the runner's
    /// drain machinery is the same). Defaults to blocking.
    #[serde(default)]
    pub background: bool,
    /// Direct-write arm (P2): `Some(false)` on a `workspace_write` call runs
    /// the child on the parent's real workspace instead of a worktree — only
    /// when the operator armed `direct_writes` on the session roster. Solo
    /// (one direct writer at a time per workspace), synchronous only, and a
    /// parent-session checkpoint pins the pre-spawn tree state so `/undo`
    /// reverts the child's whole edit set. `None`/`Some(true)` is the
    /// isolated worktree (the default); `swarm_spawn` waves are never direct.
    #[serde(default)]
    pub worktree: Option<bool>,
    /// Interrupted child session id to resume instead of spawning fresh.
    /// One id per call — resuming several is a wave (`swarm_spawn`).
    #[serde(default)]
    pub resume: Vec<String>,
}

/// What a `grug_agent` call actually did. Mirrors [`SwarmSpawnOutcome`] at
/// width 1: a blocking call returns the child's full result; a background
/// call detaches and the result arrives as a [`BackgroundUpdate`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum GrugAgentOutcome {
    /// The child ran to a terminal state inside the call.
    Completed { result: Box<GrubRunResult> },
    /// The call detached; the child is running. `child_index` is the
    /// per-run subagent index (the `swarm_apply`/resume key space) and
    /// `specialist`/`task_preview` mirror a wave seat manifest.
    Launched {
        child_index: usize,
        specialist: String,
        task_preview: String,
    },
}

/// One completion-stream event from a background wave, drained by the runner
/// at tool-iteration boundaries and injected into the planner's context.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BackgroundUpdate {
    /// A child's session now exists (created by the detached run) — the
    /// planner learns the session id for later `resume` calls before the
    /// child finishes.
    Started {
        child_index: usize,
        specialist: String,
        session_id: String,
    },
    /// A child reached a terminal state; the full result rides along
    /// (boxed — the variant carries a large payload next to a small one).
    Finished { result: Box<GrubRunResult> },
}

/// Session-metadata key stamped at child-session creation with the Small
/// Brain profile that ran the child, so a later resume can route back to the
/// same specialist (falling back to round-robin when the profile is gone or
/// the row predates the key).
pub const SWARM_SPECIALIST_KEY: &str = "oxagent.swarm_specialist";

/// Full commit SHA at the base of the child's current worktree.
pub const SWARM_BASE_SHA_KEY: &str = "oxagent.swarm_base_sha";

/// Session-metadata key stamped at child-session creation with the tier the
/// seat ran at (`SwarmTaskAccess::as_str`). A resume reads it back so a
/// read-only child cannot come back as a writer: an absent or unknown stamp
/// resolves read-only, never write.
pub const SWARM_CHILD_ACCESS_KEY: &str = "oxagent.swarm_child_access";

/// Session-metadata key stamped at child-session creation with a bounded
/// preview of the task the child was handed. The delegation read
/// (`GET /api/v1/sessions/:id/delegations`) serves it, so a reloaded thread
/// can name each child's work instead of only its seat — the task body itself
/// lives in the child's own transcript.
pub const SWARM_CHILD_TASK_KEY: &str = "oxagent.swarm_child_task";

/// Character cap on that preview: enough to recognize the task on a child
/// card, far short of storing the contract a second time.
pub const SWARM_CHILD_TASK_PREVIEW_CHARS: usize = 200;

/// Session-metadata key (on the planner session) carrying the run's durable
/// progress ledger — the per-wave record of what was planned, what each child
/// did, and what it cost. The orchestrator appends one entry per drained
/// wave; the agent's session brief re-injects the ledger after history so the
/// planner keeps wave outcomes even after compaction sheds the wave digests
/// from its transcript window.
pub const SWARM_LEDGER_KEY: &str = "oxagent.swarm_ledger";

/// Waves retained in the ledger. A wave entry is a handful of lines, so the
/// cap bounds the injected block long before it threatens context; the
/// render path additionally drops oldest waves until the block fits its
/// char budget, so the newest wave is always present. Matches the default
/// `[swarm] max_waves` (64) so a default-budget run keeps every wave row.
pub const SWARM_LEDGER_MAX_WAVES: usize = 64;

/// Serialized-size ceiling for the stored ledger value, which lives in one
/// session-metadata row. The wave-count cap alone does not bound that row —
/// a wide wave (8 children) is ~2.4 KB of JSON — so `record_wave` also drops
/// oldest waves until the ledger fits here, always keeping the newest wave.
pub const SWARM_LEDGER_MAX_BYTES: usize = 512 * 1024;

/// Default character cap on one child task body (`swarm_spawn`) and one
/// subagent prompt (`grug_agent`) at the input boundary. A longer "task" is
/// a transcript, not a contract — and it re-bills on the child's every turn
/// while crowding the wave digest. The shipped `[swarm] max_task_chars`
/// default; operators may raise it, and the cap's purpose (bound the child
/// prompt + the wave digest echo) survives at any value.
pub const DEFAULT_MAX_TASK_CHARS: usize = 8000;

/// The wave-board author label bound into one child's channel view. One
/// function for both bind time (the orchestrator's view) and drain time
/// (the ledger's uptake lookup) so the two spellings can never drift.
pub fn worker_author_label(child_index: usize, specialist: &str) -> String {
    format!("worker {} ({})", child_index, specialist)
}

/// The name bank swarm children draw their generated names from. A child is
/// named at spawn so the operator reads `w1 · Ada` instead of `w1 · child 3`,
/// and the name survives a resume or a retry: the pick is a pure function of
/// the parent session and the slot, never of a run id that a retry replaces.
///
/// Wave call signs. A session-specific offset rotates the starting name.
pub const CHILD_NAME_BANK: [&str; 128] = [
    "Ada",
    "Bolt",
    "Cedar",
    "Delta",
    "Ember",
    "Flint",
    "Garnet",
    "Hazel",
    "Indigo",
    "Juno",
    "Kestrel",
    "Lumen",
    "Mica",
    "Nova",
    "Onyx",
    "Piper",
    "Quartz",
    "Rio",
    "Sage",
    "Tess",
    "Umber",
    "Vesta",
    "Wren",
    "Xen",
    "Yara",
    "Zephyr",
    "Ash",
    "Birch",
    "Dune",
    "Echo",
    "Fern",
    "Gale",
    "云雀",
    "青梧",
    "归鸿",
    "苍岚",
    "玄墨",
    "星河",
    "听澜",
    "拾光",
    "长庚",
    "白露",
    "疏桐",
    "惊蛰",
    "砚青",
    "竹影",
    "溪客",
    "拂晓",
    "山矾",
    "空青",
    "雪见",
    "兰桡",
    "暮野",
    "沉霜",
    "玉衡",
    "鹧鸪",
    "停云",
    "秋声",
    "灯花",
    "浮槎",
    "问山",
    "拾翠",
    "白榆",
    "青云",
    "Meilin",
    "Priscilla",
    "Zihan",
    "Florence",
    "Yuchen",
    "Beatrice",
    "Xiaoyu",
    "Walter",
    "Minghao",
    "Eleanor",
    "Yuexin",
    "Arthur",
    "Jingyi",
    "Dorothy",
    "Haoran",
    "Edgar",
    "Ruoxi",
    "Mabel",
    "Yifan",
    "Theodore",
    "Xinyi",
    "Agnes",
    "Zixuan",
    "Alfred",
    "Jiayi",
    "Esther",
    "Tianyu",
    "Harold",
    "Wenxin",
    "Evelyn",
    "Chengyu",
    "Ernest",
    "Xiaoran",
    "Lydia",
    "Yutong",
    "Clarence",
    "Qinghe",
    "Josephine",
    "Junhao",
    "Otis",
    "Shiyu",
    "Pearl",
    "Yixuan",
    "Edith",
    "Ziyue",
    "Frederick",
    "Yunfei",
    "Winifred",
    "Xiaolin",
    "Hugo",
    "Jiahao",
    "Millicent",
    "Yuxin",
    "Oscar",
    "Ruihan",
    "Ethel",
    "Yiming",
    "Cecilia",
    "Zhenyu",
    "Alma",
    "Anran",
    "Silas",
    "Mingyue",
    "Lucille",
];

/// FNV-1a over the parent session id: one stable offset into the name bank per
/// session, so every wave of one swarm draws from the same stretch of it and a
/// child keeps its name across a resume (the session id is the one identity a
/// retry does not change).
fn child_name_offset(parent_session_id: &str) -> usize {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in parent_session_id.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    (hash % CHILD_NAME_BANK.len() as u64) as usize
}

/// Keep later rotations distinct without changing the first rotation's spelling.
fn seat_call_sign(bank: &[&str], parent: &str, index: usize) -> String {
    let slot = index.saturating_sub(1);
    let name = bank[(child_name_offset(parent) + slot % bank.len()) % bank.len()];
    match slot / bank.len() {
        0 => name.to_string(),
        cycle => format!("{name}-{}", cycle + 1),
    }
}

/// The generated name for one child slot. `child_index` is 1-based — the
/// `swarm_apply` / resume key space — and consecutive slots take consecutive
/// bank entries, so a wave never names two children alike.
pub fn child_name(parent_session_id: &str, child_index: usize) -> String {
    seat_call_sign(&CHILD_NAME_BANK, parent_session_id, child_index)
}

/// Which seat a spawned child occupies. The three seats read differently in
/// the rail (a wave seat wears its wave number, a one-off subagent never
/// does), but the title they persist is one contract with `render/nav.js`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildSeatKind {
    /// A `swarm_spawn` wave seat, isolated in its own worktree.
    Wave,
    /// A one-off `grug_agent` seat running on the parent's tree.
    Subagent,
    /// A `grug_agent` seat holding the direct-write arm: the operator's tree,
    /// solo, under a pre-spawn checkpoint.
    DirectWrite,
}

impl ChildSeatKind {
    /// The title prefix the rail recognizes for this seat.
    fn title_prefix(self) -> &'static str {
        match self {
            Self::Wave => "swarm child",
            Self::Subagent => "grug agent",
            Self::DirectWrite => "grug direct-write",
        }
    }

    /// The seat's own name bank, keyed by the 1-based seat index.
    fn seat_name(self, parent_session_id: &str, child_index: usize) -> String {
        match self {
            Self::Wave => child_name(parent_session_id, child_index),
            Self::Subagent | Self::DirectWrite => subagent_name(parent_session_id, child_index),
        }
    }
}

/// The child session's title: the generated name, then the specialist profile
/// that actually routes the child. `render/nav.js` parses this exact shape, so
/// the spellings are one contract — `swarm child: Ada · grug`,
/// `grug agent: Ada · grug`, `grug direct-write: Ada · grug`.
///
/// Every seat writes its title through here. A seat that hand-writes its own
/// string lands a nameless row in the rail (`grug · child 1`), which is what
/// the shared-tree and direct-write branches did before this took the kind.
pub fn child_session_title(
    parent_session_id: &str,
    child_index: usize,
    specialist: &str,
    seat: ChildSeatKind,
) -> String {
    format!(
        "{}: {} · {}",
        seat.title_prefix(),
        seat.seat_name(parent_session_id, child_index),
        specialist
    )
}

/// The name bank a single-shot subagent seat draws from. Disjoint from
/// [`CHILD_NAME_BANK`] on purpose: a wave seat and a `grug_agent` seat number
/// from two different counters (the wave's `child_index`, the subagent
/// rotation), so one shared bank put two identically titled sessions under a
/// single planner — a 2026-11-28 wave seat 1 and the day's first subagent both
/// read `Kestrel · mimo_v2_6_flash_big`.
///
/// Both banks use the same rotation and suffix rules.
pub const SUBAGENT_NAME_BANK: [&str; CHILD_NAME_BANK.len()] = [
    "Argo",
    "Basalt",
    "Cinder",
    "Drift",
    "Fable",
    "Grit",
    "Harbor",
    "Iris",
    "Jasper",
    "Kelvin",
    "Lark",
    "Marlin",
    "Nimbus",
    "Orchid",
    "Pike",
    "Quill",
    "Rook",
    "Sable",
    "Thistle",
    "Ursa",
    "Vale",
    "Willow",
    "Yew",
    "Zinc",
    "Alder",
    "Bram",
    "Clove",
    "Dell",
    "Elm",
    "Fox",
    "Comet",
    "Fathom",
    "知舟",
    "观澜",
    "执衡",
    "尺素",
    "算筹",
    "圭表",
    "罗盘",
    "墨斗",
    "陶钧",
    "青锋",
    "素问",
    "悬壶",
    "抱朴",
    "问津",
    "采薇",
    "归舟",
    "听雪",
    "拾贝",
    "凿井",
    "结绳",
    "织锦",
    "冶铜",
    "试玉",
    "量山",
    "问鼎",
    "燃灯",
    "磨镜",
    "补天",
    "立雪",
    "传习",
    "点石",
    "破晓",
    "Linyu",
    "Adelaide",
    "Zirui",
    "Albert",
    "Xiaomei",
    "Clara",
    "Junjie",
    "Basil",
    "Xiangyu",
    "Louisa",
    "Xiaoxue",
    "Hattie",
    "Wenbo",
    "George",
    "Peiyu",
    "Matilda",
    "Zeyu",
    "Hester",
    "Jingwen",
    "Louis",
    "Yiran",
    "Constance",
    "Tianle",
    "Chester",
    "Yuqing",
    "Irene",
    "Haoyu",
    "Augustus",
    "Xinyue",
    "Frances",
    "Mingze",
    "Elmer",
    "Jiaqi",
    "Harriet",
    "Shihan",
    "Leonard",
    "Yuxuan",
    "Opal",
    "Jianing",
    "Felix",
    "Hanqing",
    "Gertrude",
    "Xiaoyan",
    "Ruth",
    "Yunxi",
    "Gilbert",
    "Zijun",
    "Nellie",
    "Yilin",
    "Percival",
    "Zhiyuan",
    "Viola",
    "Shuqi",
    "Clement",
    "Huimin",
    "Ingrid",
    "Lingyun",
    "Bertie",
    "Yaochen",
    "Margaret",
    "Jinghao",
    "Wilfred",
    "Meiyu",
    "Doris",
];

/// The generated name for one subagent seat. `seat` is 1-based — the
/// `grug_agent` rotation counter — and the parent-session offset is the same
/// one wave seats use, so a session's subagents are as stable as its wave.
pub fn subagent_name(parent_session_id: &str, seat: usize) -> String {
    seat_call_sign(&SUBAGENT_NAME_BANK, parent_session_id, seat)
}

/// Per-author wave-channel activity, snapshotted by the board at wave drain
/// and folded into the ledger's per-child lines.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelActivity {
    /// Notes this author posted.
    pub posts: u32,
    /// Reads this author chose (the `swarm_channel` tool paths).
    pub reads: u32,
    /// Boundary polls that carried notes — a caught-up poll delivers nothing
    /// and is not counted.
    pub automatic_deliveries: u32,
}

/// One child's line in the run ledger.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SwarmLedgerChild {
    /// The 1-based child index within its wave (the `swarm_apply` /
    /// `resume` key space).
    pub child_index: usize,
    /// The specialist profile that ran the child.
    pub specialist: String,
    /// Task preview (whitespace-collapsed, hard-capped) — recognition, not
    /// rereading; the full contract lives in the planner's transcript.
    pub task_preview: String,
    /// Terminal status of the child run.
    pub status: GrubRunStatus,
    /// Files the child changed (count only — paths re-bill).
    pub changed_files: usize,
    /// Run-total tokens (prompt + completion).
    pub total_tokens: u64,
    /// Wave-channel posts the child made (author-keyed board counters).
    #[serde(default)]
    pub channel_posts: u32,
    /// Wave-channel reads the child chose (the `swarm_channel` tool). The
    /// host's automatic iteration-boundary deliveries never count here —
    /// uptake telemetry measures what the model did, not what the host did
    /// for it.
    #[serde(default)]
    pub channel_reads: u32,
    /// Wave notes the host delivered automatically at iteration boundaries
    /// (a boundary that carried none is not a delivery). Record-only context
    /// (a precondition for collaboration, not uptake).
    #[serde(default)]
    pub channel_automatic_deliveries: u32,
}

/// One drained wave's ledger entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SwarmLedgerWave {
    /// The wave index the fan-out belonged to.
    pub wave_index: i64,
    /// One entry per child seat, input order.
    pub children: Vec<SwarmLedgerChild>,
    /// The wave's child token spend (Σ child totals).
    pub total_tokens: u64,
}

impl SwarmLedgerWave {
    /// Build a wave entry from the drained child results plus the wave
    /// board's per-author activity snapshot. Pure so the orchestrator's
    /// write path and the tests feed the same shapes.
    pub fn from_results(
        wave_index: i64,
        results: &[GrubRunResult],
        channel_activity: &std::collections::HashMap<String, ChannelActivity>,
    ) -> Self {
        let children = results
            .iter()
            .enumerate()
            .map(|(idx, result)| {
                let child_index = result
                    .artifact
                    .as_ref()
                    .and_then(|artifact| artifact.child_index)
                    .unwrap_or(idx + 1);
                let activity = channel_activity
                    .get(&worker_author_label(child_index, &result.specialist))
                    .copied()
                    .unwrap_or_default();
                SwarmLedgerChild {
                    child_index,
                    specialist: result.specialist.clone(),
                    task_preview: collapse_preview(&result.task, 80),
                    status: result.status.clone(),
                    changed_files: result.changed_files.len(),
                    total_tokens: result.total_tokens as u64,
                    channel_posts: activity.posts,
                    channel_reads: activity.reads,
                    channel_automatic_deliveries: activity.automatic_deliveries,
                }
            })
            .collect();
        SwarmLedgerWave {
            wave_index,
            children,
            total_tokens: results.iter().map(|r| r.total_tokens as u64).sum(),
        }
    }
}

/// Whitespace-collapsed, char-capped task preview (the ledger lines are
/// recognition aids; a wrapped body would bloat every later injection).
fn collapse_preview(task: &str, cap: usize) -> String {
    let collapsed = task.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= cap {
        return collapsed;
    }
    format!("{}…", collapsed.chars().take(cap).collect::<String>())
}

/// Cap-proof, full-run uptake and outcome totals. The wave list is capped
/// (`SWARM_LEDGER_MAX_WAVES`) and drops oldest-first, so any metric summed
/// over `waves` silently loses dropped waves; these totals accumulate at
/// `record_wave` time and survive the cap. Reset when a first wave of a
/// different run arrives (the ledger is per-launch state).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwarmLedgerRunTotals {
    /// Child seats recorded across the whole run.
    pub children: u32,
    /// Children that posted at least one wave-board note.
    pub children_posted: u32,
    pub channel_posts: u32,
    pub channel_reads: u32,
    pub channel_automatic_deliveries: u32,
    pub completed: u32,
    pub max_iterations: u32,
    pub cancelled: u32,
    pub failed: u32,
}

impl SwarmLedgerRunTotals {
    fn absorb(&mut self, wave: &SwarmLedgerWave) {
        for child in &wave.children {
            self.children += 1;
            self.channel_posts += child.channel_posts;
            self.channel_reads += child.channel_reads;
            self.channel_automatic_deliveries += child.channel_automatic_deliveries;
            if child.channel_posts > 0 {
                self.children_posted += 1;
            }
            match child.status {
                GrubRunStatus::Completed => self.completed += 1,
                GrubRunStatus::MaxIterations => self.max_iterations += 1,
                GrubRunStatus::Cancelled => self.cancelled += 1,
                GrubRunStatus::Failed => self.failed += 1,
            }
        }
    }
}

/// The durable per-run progress ledger (F-SWARM-11, Magentic-One's ledger
/// shape): what each wave planned, what each child did, and what it cost —
/// recorded by the orchestrator as waves drain and re-injected into the
/// planner's session brief after history, so compaction can never shed a
/// wave's outcome the planner still needs to integrate against.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SwarmLedger {
    /// The swarm run this ledger belongs to. A first wave of a different run
    /// replaces the stored ledger (the ledger is per-launch state).
    pub run_id: String,
    /// When the last wave was recorded.
    pub updated_at: Timestamp,
    /// Wave entries in drain order (oldest first).
    pub waves: Vec<SwarmLedgerWave>,
    /// Full-run uptake and outcome totals, accumulated at record time —
    /// cap-proof where `waves` is not (see [`SwarmLedgerRunTotals`]).
    #[serde(default)]
    pub run_totals: SwarmLedgerRunTotals,
}

impl SwarmLedger {
    /// Record one drained wave: a wave of a different run replaces the
    /// stored ledger; waves beyond the cap drop oldest-first. Pure over the
    /// metadata map so the orchestrator's updater and tests share one path.
    /// Errors only on the (practically unreachable) serialize failure — the
    /// caller decides whether to log.
    pub fn record_wave(
        meta: &mut crate::types::SessionMetadata,
        run_id: &str,
        wave: SwarmLedgerWave,
    ) -> Result<(), serde_json::Error> {
        let mut ledger = Self::load(meta).unwrap_or_else(|| Self {
            run_id: run_id.to_string(),
            updated_at: chrono::Utc::now(),
            waves: Vec::new(),
            run_totals: SwarmLedgerRunTotals::default(),
        });
        if ledger.run_id != run_id {
            ledger = Self {
                run_id: run_id.to_string(),
                updated_at: chrono::Utc::now(),
                waves: Vec::new(),
                run_totals: SwarmLedgerRunTotals::default(),
            };
        }
        ledger.run_totals.absorb(&wave);
        ledger.waves.push(wave);
        let excess = ledger.waves.len().saturating_sub(SWARM_LEDGER_MAX_WAVES);
        ledger.waves.drain(..excess);
        ledger.updated_at = chrono::Utc::now();
        let mut value = serde_json::to_value(&ledger)?;
        // The count cap does not bound the metadata row when waves are wide;
        // drop oldest waves until the stored value fits the byte budget. The
        // newest wave is always kept.
        while ledger.waves.len() > 1
            && serde_json::to_string(&value)?.len() > SWARM_LEDGER_MAX_BYTES
        {
            ledger.waves.remove(0);
            value = serde_json::to_value(&ledger)?;
        }
        meta.metadata.insert(SWARM_LEDGER_KEY.to_string(), value);
        Ok(())
    }

    /// Load the ledger from session metadata. `None` when absent or
    /// unreadable (an old/foreign value under the key is skipped, never a
    /// failure).
    pub fn load(meta: &crate::types::SessionMetadata) -> Option<Self> {
        meta.metadata
            .get(SWARM_LEDGER_KEY)
            .and_then(|value| serde_json::from_value(value.clone()).ok())
    }

    /// Collaboration-uptake metric over the whole run: children with at
    /// least one board post, out of all recorded children. Posts are the
    /// chosen collaboration act; reads stay record-only (a child that only
    /// polls the board has not coordinated with anyone yet). The cap-proof
    /// `run_totals` are the source of truth once any wave has been
    /// recorded; retained-wave sums keep pre-upgrade ledgers (serde-default
    /// totals) rendering their visible waves.
    pub fn collaboration_uptake(&self) -> (usize, usize) {
        if self.run_totals.children > 0 {
            return (
                self.run_totals.children_posted as usize,
                self.run_totals.children as usize,
            );
        }
        let total: usize = self.waves.iter().map(|wave| wave.children.len()).sum();
        let posted: usize = self
            .waves
            .iter()
            .map(|wave| {
                wave.children
                    .iter()
                    .filter(|child| child.channel_posts > 0)
                    .count()
            })
            .sum();
        (posted, total)
    }

    /// The model-facing context block. Rendered oldest-wave first; when the
    /// block would exceed its 4 KiB budget, oldest waves are dropped until it
    /// fits — the newest wave is always rendered.
    pub fn render_context_block(&self) -> String {
        let run_short: String = self.run_id.chars().take(12).collect();
        let uptake = self.collaboration_uptake();
        let header = if uptake.1 == 0 {
            format!(
                "Swarm progress ledger (durable, survives compaction) — run {run_short}, {} \
                 wave(s) so far:",
                self.waves.len()
            )
        } else {
            format!(
                "Swarm progress ledger (durable, survives compaction) — run {run_short}, {} \
                 wave(s) so far, {}/{} child runs posted to the wave board:",
                self.waves.len(),
                uptake.0,
                uptake.1
            )
        };
        let mut shown = self.waves.len();
        let body = loop {
            let text = self.render_waves(&self.waves[self.waves.len() - shown..], &header);
            if text.chars().count() <= 4096 || shown <= 1 {
                break text;
            }
            shown -= 1;
        };
        body
    }

    fn render_waves(&self, waves: &[SwarmLedgerWave], header: &str) -> String {
        let mut out = header.to_string();
        for wave in waves {
            out.push_str(&format!("\n- wave {}:", wave.wave_index));
            for child in &wave.children {
                out.push_str(&format!(
                    "\n  - child {} [{}] {} — {} file(s), tok {}{} — \"{}\"",
                    child.child_index,
                    child.specialist,
                    status_word(&child.status),
                    child.changed_files,
                    child.total_tokens,
                    board_activity_suffix(child),
                    child.task_preview
                ));
            }
        }
        out
    }
}

/// Compact per-child board-activity suffix for the ledger render. Children
/// with no channel activity stay silent (absent = zero), keeping the block
/// small while uptake is still the exception; automatic deliveries are
/// record-only and never rendered.
fn board_activity_suffix(child: &SwarmLedgerChild) -> String {
    if child.channel_posts == 0 && child.channel_reads == 0 {
        return String::new();
    }
    format!(
        ", board {} posts, {} reads",
        child.channel_posts, child.channel_reads
    )
}

fn status_word(status: &GrubRunStatus) -> &'static str {
    match status {
        GrubRunStatus::Completed => "completed",
        GrubRunStatus::MaxIterations => "max_iterations",
        GrubRunStatus::Cancelled => "cancelled",
        GrubRunStatus::Failed => "failed",
    }
}

fn default_apply_policy() -> String {
    "agent".to_string()
}

fn default_wave_index() -> i64 {
    1
}

/// Session-metadata key carrying a swarm run's last-recorded AIMD flow
/// snapshot (F-SWARM-02), written by the orchestrator at wave settle so the
/// terminal rollup can read it after the orchestrator is gone. Per-launch
/// state: a different run id invalidates the stored snapshot.
pub const SWARM_FLOW_STATS_KEY: &str = "oxagent.swarm_flow_stats";

/// The AIMD flow counters (`crates/swarm/src/flow.rs::FlowStats`), mirrored
/// as a serde snapshot: the flow engine lives and dies with the orchestrator,
/// and the durable record must not.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwarmFlowStatsSnapshot {
    pub width: usize,
    pub max_width: usize,
    pub shrinks: u64,
    pub grows: u64,
    pub requeues: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct SwarmFlowStatsRecord {
    run_id: String,
    stats: SwarmFlowStatsSnapshot,
}

impl SwarmFlowStatsSnapshot {
    /// Store the snapshot under the run's key. Errors only on the
    /// (practically unreachable) serialize failure — the caller decides
    /// whether to log.
    pub fn record(
        meta: &mut crate::types::SessionMetadata,
        run_id: &str,
        snapshot: Self,
    ) -> Result<(), serde_json::Error> {
        let value = serde_json::to_value(SwarmFlowStatsRecord {
            run_id: run_id.to_string(),
            stats: snapshot,
        })?;
        meta.metadata
            .insert(SWARM_FLOW_STATS_KEY.to_string(), value);
        Ok(())
    }

    /// Load the snapshot recorded for this run. `None` when absent,
    /// unreadable, or recorded by a different run — an older launch's flow
    /// counters must not leak into the next launch's rollup.
    pub fn load(meta: &crate::types::SessionMetadata, run_id: &str) -> Option<Self> {
        let value = meta.metadata.get(SWARM_FLOW_STATS_KEY)?;
        let record: SwarmFlowStatsRecord = serde_json::from_value(value.clone()).ok()?;
        (record.run_id == run_id).then_some(record.stats)
    }
}

/// Run-wide token budget state for a swarm launch (`[swarm]
/// max_total_tokens`). Built from the same planner+child token totals the
/// durable rollup computes; shared by the live `swarm_spawn` gate (which
/// refuses further waves once the run is at/over the limit) and the terminal
/// rollup annotation (which records the outcome for the cost audit), so the
/// two surfaces cannot disagree about what "exhausted" means.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwarmBudgetState {
    /// Configured ceiling, planner + children combined.
    pub limit: u64,
    /// Tokens spent so far, planner + children combined.
    pub used: u64,
}

impl SwarmBudgetState {
    pub fn exhausted(&self) -> bool {
        self.used >= self.limit
    }

    /// The model-visible directive returned when a further wave is refused.
    /// The planner must wrap up and integrate what already ran — the spent
    /// tokens are sunk either way, so the budget's job is to stop the *next*
    /// wave, not to abort the current one.
    pub fn gate_error(&self) -> String {
        format!(
            "swarm_spawn: total token budget exhausted ({} of {} used across planner + \
             children; swarm.max_total_tokens). Wrap up within this turn: integrate the \
             completed children (swarm_apply) and report what remains undone.",
            self.used, self.limit
        )
    }
}

/// Fold the configured limit plus spent planner and child tokens into budget
/// state. `None` (no limit configured) means the run is unbudgeted — no
/// spawn gate, no rollup annotation.
pub fn swarm_budget_state(
    limit: Option<u64>,
    planner_tokens: u64,
    child_tokens: u64,
) -> Option<SwarmBudgetState> {
    limit.map(|limit| SwarmBudgetState {
        limit,
        used: planner_tokens.saturating_add(child_tokens),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_run_statuses_map_into_the_wave_vocabulary() {
        assert_eq!(wave_status_for_run("completed"), Some("completed"));
        assert_eq!(wave_status_for_run("succeeded"), Some("completed"));
        assert_eq!(wave_status_for_run("max_iterations"), Some("failed"));
        assert_eq!(wave_status_for_run("llm_error"), Some("failed"));
        assert_eq!(wave_status_for_run("cancelled"), Some("cancelled"));
        assert_eq!(wave_status_for_run("interrupted"), Some("interrupted"));
        // A non-terminal status never settles the wave row.
        assert_eq!(wave_status_for_run("running"), None);
        assert_eq!(wave_status_for_run("queued"), None);
    }

    #[test]
    fn grub_run_status_maps_known_trajectory_strings() {
        assert_eq!(
            GrubRunStatus::from_trajectory_status("completed"),
            GrubRunStatus::Completed
        );
        assert_eq!(
            GrubRunStatus::from_trajectory_status("max_iterations"),
            GrubRunStatus::MaxIterations
        );
        assert_eq!(
            GrubRunStatus::from_trajectory_status("cancelled"),
            GrubRunStatus::Cancelled
        );
    }

    #[test]
    fn grub_run_status_collapses_unknown_to_failed() {
        // The transient "running" and any future/unknown status read as Failed
        // — a child's trajectory only crosses the wire when terminal.
        assert_eq!(
            GrubRunStatus::from_trajectory_status("running"),
            GrubRunStatus::Failed
        );
        assert_eq!(
            GrubRunStatus::from_trajectory_status(""),
            GrubRunStatus::Failed
        );
    }

    #[test]
    fn grub_run_status_serializes_snake_case() {
        // The on-wire shape is part of the tool-result contract the Big Brain
        // parses, so lock it.
        let json = serde_json::to_string(&GrubRunStatus::MaxIterations).unwrap();
        assert_eq!(json, "\"max_iterations\"");
        let back: GrubRunStatus = serde_json::from_str("\"max_iterations\"").unwrap();
        assert_eq!(back, GrubRunStatus::MaxIterations);
    }

    #[test]
    fn budget_state_is_none_without_a_limit() {
        // No configured limit = unbudgeted run: no gate, no annotation.
        assert_eq!(swarm_budget_state(None, 500_000, 500_000), None);
    }

    #[test]
    fn budget_state_sums_planner_and_child_spend() {
        let state = swarm_budget_state(Some(1_000_000), 600_000, 350_000).unwrap();
        assert_eq!(state.used, 950_000);
        assert!(!state.exhausted(), "under the limit keeps spawning waves");
        let state = swarm_budget_state(Some(1_000_000), 600_000, 400_000).unwrap();
        assert_eq!(state.used, 1_000_000);
        assert!(state.exhausted(), "at the limit counts as exhausted");
    }

    #[test]
    fn budget_gate_error_directs_the_planner_to_wrap_up() {
        // The refusal must tell the planner what to do next — integrate what
        // ran and report — and carry the numbers so the wrap-up is informed.
        let state = swarm_budget_state(Some(1_000_000), 600_000, 450_000).unwrap();
        let error = state.gate_error();
        assert!(error.contains("swarm_spawn"), "{error}");
        assert!(error.contains("1050000 of 1000000"), "{error}");
        assert!(error.contains("swarm.max_total_tokens"), "{error}");
        assert!(error.contains("swarm_apply"), "{error}");
        assert!(error.contains("report what remains undone"), "{error}");
    }

    #[test]
    fn budget_state_serializes_into_the_rollup_shape() {
        // The annotation rides `swarm_runs.result_json` — the persisted shape
        // must round-trip and old rows (without the field) must still parse.
        let state = swarm_budget_state(Some(100), 60, 30).unwrap();
        let json = serde_json::to_string(&state).unwrap();
        assert!(json.contains("\"limit\":100"), "{json}");
        assert!(json.contains("\"used\":90"), "{json}");
        let back: SwarmBudgetState = serde_json::from_str(&json).unwrap();
        assert_eq!(back, state);
    }

    // ---- F-SWARM-11: the planner progress ledger ----

    fn ledger_result(
        specialist: &str,
        task: &str,
        status: GrubRunStatus,
        tokens: usize,
    ) -> GrubRunResult {
        GrubRunResult {
            session_id: "child".to_string(),
            specialist: specialist.to_string(),
            task: task.to_string(),
            status,
            final_response: None,
            final_reasoning: None,
            error: None,
            changed_files: vec!["src/a.rs".to_string()],
            artifact: None,
            steps: Vec::new(),
            step_count: 0,
            prompt_tokens: tokens / 2,
            completion_tokens: tokens - tokens / 2,
            total_tokens: tokens,
            blocked: None,
        }
    }

    #[test]
    fn ledger_records_waves_resets_per_run_and_caps_history() {
        // F-SWARM-11 acceptance (writer half): a wave appends; the first wave
        // of a NEW run replaces the previous run's ledger; history is capped
        // oldest-first; the whole ledger round-trips through session
        // metadata.
        let mut meta = crate::types::SessionMetadata::new();
        let no_activity = std::collections::HashMap::new();
        let wave1 = SwarmLedgerWave::from_results(
            1,
            &[
                ledger_result(
                    "worker-a",
                    "implement the retry helper",
                    GrubRunStatus::Completed,
                    450,
                ),
                ledger_result(
                    "worker-b",
                    "audit the config loader",
                    GrubRunStatus::MaxIterations,
                    1200,
                ),
            ],
            &no_activity,
        );
        SwarmLedger::record_wave(&mut meta, "run-1", wave1.clone()).unwrap();
        let wave2 = SwarmLedgerWave::from_results(
            2,
            &[ledger_result(
                "worker-a",
                "integrate wave 1",
                GrubRunStatus::Completed,
                300,
            )],
            &no_activity,
        );
        SwarmLedger::record_wave(&mut meta, "run-1", wave2).unwrap();

        let ledger = SwarmLedger::load(&meta).expect("ledger stored");
        assert_eq!(ledger.run_id, "run-1");
        assert_eq!(ledger.waves.len(), 2);
        assert_eq!(ledger.waves[0].children.len(), 2);
        assert_eq!(ledger.waves[0].total_tokens, 1650);
        assert_eq!(ledger.waves[0].children[0].changed_files, 1);

        // A different run resets the ledger — it is per-launch state.
        SwarmLedger::record_wave(
            &mut meta,
            "run-2",
            SwarmLedgerWave::from_results(1, &[], &no_activity),
        )
        .unwrap();
        let ledger = SwarmLedger::load(&meta).unwrap();
        assert_eq!(ledger.run_id, "run-2");
        assert_eq!(ledger.waves.len(), 1);

        // The cap drops oldest-first.
        let mut meta = crate::types::SessionMetadata::new();
        for i in 0..(SWARM_LEDGER_MAX_WAVES + 4) {
            SwarmLedger::record_wave(
                &mut meta,
                "run-3",
                SwarmLedgerWave::from_results(i as i64 + 1, &[], &no_activity),
            )
            .unwrap();
        }
        let ledger = SwarmLedger::load(&meta).unwrap();
        assert_eq!(ledger.waves.len(), SWARM_LEDGER_MAX_WAVES);
        assert_eq!(ledger.waves[0].wave_index, 5, "oldest waves dropped");
    }

    #[test]
    fn ledger_render_is_compact_and_keeps_the_newest_wave_under_budget() {
        let mut meta = crate::types::SessionMetadata::new();
        let no_activity = std::collections::HashMap::new();
        for i in 0..(SWARM_LEDGER_MAX_WAVES + 4) {
            SwarmLedger::record_wave(
                &mut meta,
                "run-abc123def",
                SwarmLedgerWave::from_results(
                    i as i64 + 1,
                    &[ledger_result(
                        "worker-a",
                        "implement the retry helper with a long winding task body \
                         that would bloat the brief if echoed in full",
                        GrubRunStatus::Completed,
                        450,
                    )],
                    &no_activity,
                ),
            )
            .unwrap();
        }
        let ledger = SwarmLedger::load(&meta).unwrap();
        let block = ledger.render_context_block();
        assert!(
            block.chars().count() <= 4096,
            "render stays under the budget, was {}",
            block.chars().count()
        );
        assert!(block.contains("run-abc123"), "{block}");
        assert!(
            block.contains(&format!("wave {}", SWARM_LEDGER_MAX_WAVES + 4)),
            "newest wave survives: {block}"
        );
        assert!(
            !block.contains("echoed in full"),
            "task preview is capped, not echoed in full: {block}"
        );
        assert!(
            block.contains("task body that would bloat"),
            "the collapsed head of the preview renders: {block}"
        );
        assert!(block.contains("worker-a"), "{block}");
        assert!(block.contains("completed"), "{block}");
        // Wave 1 was dropped by the budget trim — the oldest-first contract.
        let first_rendered = block.lines().find_map(|line| {
            line.trim()
                .strip_prefix("- wave ")
                .and_then(|rest| rest.split(':').next().and_then(|n| n.parse::<i64>().ok()))
        });
        assert!(first_rendered.is_some_and(|wave| wave > 1), "{block}");
    }

    #[test]
    fn ledger_load_skips_foreign_values() {
        let mut meta = crate::types::SessionMetadata::new();
        meta.metadata
            .insert(SWARM_LEDGER_KEY.to_string(), serde_json::json!("junk"));
        assert!(SwarmLedger::load(&meta).is_none());
        assert!(SwarmLedger::load(&crate::types::SessionMetadata::new()).is_none());
    }

    #[test]
    fn from_results_maps_board_activity_by_worker_label() {
        // The drain path keys the board snapshot on the same author label the
        // bind path stamped the child's view with; a specialist that never
        // touched the board records zeros.
        let activity: std::collections::HashMap<String, ChannelActivity> = [
            (
                worker_author_label(1, "worker-a"),
                ChannelActivity {
                    posts: 2,
                    reads: 1,
                    automatic_deliveries: 3,
                },
            ),
            // An operator steer shares the board but never a worker label.
            (
                "operator (steer)".to_string(),
                ChannelActivity {
                    posts: 1,
                    reads: 0,
                    automatic_deliveries: 0,
                },
            ),
        ]
        .into_iter()
        .collect();
        let wave = SwarmLedgerWave::from_results(
            1,
            &[
                ledger_result("worker-a", "first task", GrubRunStatus::Completed, 100),
                ledger_result("worker-b", "second task", GrubRunStatus::Completed, 100),
            ],
            &activity,
        );
        assert_eq!(wave.children[0].channel_posts, 2);
        assert_eq!(wave.children[0].channel_reads, 1);
        assert_eq!(wave.children[0].channel_automatic_deliveries, 3);
        assert_eq!(wave.children[1].channel_posts, 0);
        assert_eq!(wave.children[1].channel_reads, 0);

        let ledger = SwarmLedger {
            run_id: "run-uptake".to_string(),
            updated_at: chrono::Utc::now(),
            waves: vec![wave],
            run_totals: SwarmLedgerRunTotals::default(),
        };
        assert_eq!(ledger.collaboration_uptake(), (1, 2));
        let block = ledger.render_context_block();
        assert!(
            block.contains("1/2 child runs posted to the wave board"),
            "{block}"
        );
        assert!(
            block.contains("board 2 posts, 1 reads"),
            "the active child's line carries its uptake: {block}"
        );
        assert!(
            !block.contains("automatic"),
            "automatic deliveries are record-only, never rendered: {block}"
        );
    }

    #[test]
    fn ledger_child_channel_fields_default_when_absent() {
        // An in-flight session's ledger predates the uptake fields; loading
        // it must not discard the planner's durable record (a failed
        // deserialize makes `SwarmLedger::load` return None and the run
        // loses every wave so far).
        let old = r#"{"child_index":1,"specialist":"worker-a","task_preview":"t","status":"completed","changed_files":1,"total_tokens":10}"#;
        let child: SwarmLedgerChild = serde_json::from_str(old).unwrap();
        assert_eq!(child.channel_posts, 0);
        assert_eq!(child.channel_reads, 0);
        assert_eq!(child.channel_automatic_deliveries, 0);
    }

    #[test]
    fn ledger_child_serializes_every_field_with_stable_keys() {
        // The ledger rides `SessionMetadata`, which the CLI, the desktop and
        // the gateway's run snapshot all read back from persisted JSON. A
        // renamed key, or a field that starts being skipped when zero, would
        // silently reshape that record for every reader — so the wire keys
        // are pinned here instead of inferred from the struct.
        let child = SwarmLedgerChild {
            child_index: 2,
            specialist: "worker-a".to_string(),
            task_preview: "t".to_string(),
            status: GrubRunStatus::Completed,
            changed_files: 3,
            total_tokens: 42,
            channel_posts: 1,
            channel_reads: 2,
            channel_automatic_deliveries: 0,
        };
        let value = serde_json::to_value(&child).unwrap();
        let object = value.as_object().expect("a ledger child is a JSON object");
        let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            vec![
                "changed_files",
                "channel_automatic_deliveries",
                "channel_posts",
                "channel_reads",
                "child_index",
                "specialist",
                "status",
                "task_preview",
                "total_tokens",
            ],
        );
        assert_eq!(object["status"].as_str(), Some("completed"));
        assert_eq!(
            object["channel_automatic_deliveries"].as_u64(),
            Some(0),
            "a record-only zero is still written — readers key on its presence"
        );
        let round_trip: SwarmLedgerChild = serde_json::from_value(value).unwrap();
        assert_eq!(round_trip, child);
    }

    #[test]
    fn child_names_are_generated_per_session_and_slot() {
        // Deterministic: the same session + slot always yields the same name, so
        // a resumed (or retried) child keeps the handle the operator already saw.
        assert_eq!(child_name("session-abc", 1), child_name("session-abc", 1));
        assert!(CHILD_NAME_BANK.contains(&child_name("session-abc", 1).as_str()));
        // Siblings never collide: a wave's slots walk consecutive bank entries.
        let names: std::collections::HashSet<String> = (1..=16)
            .map(|slot| child_name("session-abc", slot))
            .collect();
        assert_eq!(names.len(), 16, "one wave names every slot distinctly");
    }

    #[test]
    fn child_session_title_carries_the_name_and_the_specialist() {
        // render/nav.js parses this exact shape, so the separator is a contract.
        let title = child_session_title("session-abc", 3, "grug", ChildSeatKind::Wave);
        assert_eq!(
            title,
            format!("swarm child: {} · grug", child_name("session-abc", 3))
        );
        let (name, specialist) = title
            .strip_prefix("swarm child: ")
            .and_then(|tail| tail.split_once(" · "))
            .unwrap();
        assert_eq!(name, child_name("session-abc", 3));
        assert_eq!(specialist, "grug");
    }

    #[test]
    fn every_seat_kind_titles_its_child_with_a_generated_name() {
        // The rail renders `name || "child N"`, so a seat that titles itself
        // with the bare specialist reads as a nameless row (`grug · child 1`).
        // All three seats go through one function for exactly that reason.
        let parent = "session-abc";
        let cases = [
            (ChildSeatKind::Wave, "swarm child: "),
            (ChildSeatKind::Subagent, "grug agent: "),
            (ChildSeatKind::DirectWrite, "grug direct-write: "),
        ];
        for (seat, prefix) in cases {
            let title = child_session_title(parent, 2, "grug", seat);
            assert!(title.starts_with(prefix), "{seat:?} titles as {title}");
            let (name, specialist) = title
                .strip_prefix(prefix)
                .and_then(|tail| tail.split_once(" · "))
                .expect("every title carries `name · specialist`");
            assert_eq!(name, seat.seat_name(parent, 2));
            assert!(!name.is_empty(), "{seat:?} left the name blank");
            assert_eq!(specialist, "grug");
        }
    }

    #[test]
    fn a_subagent_seat_never_reuses_a_wave_seats_name_or_title() {
        // A wave seat and the day's first `grug_agent` seat both number from 1,
        // so they share one index but must never share a name or a title: the
        // two sessions sit under one planner and read as one thread.
        let parent = "session-b6cc6f60";
        for slot in 1..=16 {
            let wave = child_name(parent, slot);
            let subagent = subagent_name(parent, slot);
            assert_ne!(wave, subagent, "slot {slot} collides across the two seats");
            assert!(SUBAGENT_NAME_BANK.contains(&subagent.as_str()));
            assert!(!CHILD_NAME_BANK.contains(&subagent.as_str()));
        }
        let wave_title = child_session_title(parent, 1, "mimo_v2_6_flash_big", ChildSeatKind::Wave);
        let subagent_title =
            child_session_title(parent, 1, "mimo_v2_6_flash_big", ChildSeatKind::Subagent);
        assert_ne!(wave_title, subagent_title);
        assert!(subagent_title.starts_with("grug agent: "));
        let (name, specialist) = subagent_title
            .strip_prefix("grug agent: ")
            .and_then(|tail| tail.split_once(" · "))
            .unwrap();
        assert_eq!(name, subagent_name(parent, 1));
        assert_eq!(specialist, "mimo_v2_6_flash_big");
    }

    #[test]
    fn call_signs_stay_unique_across_rotations_and_seat_types() {
        let mut names = std::collections::HashSet::new();
        for index in 1..=1000 {
            assert!(names.insert(child_name("parent", index)));
            assert!(names.insert(subagent_name("parent", index)));
        }
        for name in ["Priscilla", "Meilin", "云雀", "Ada"] {
            assert!(names.contains(name));
        }
    }

    #[test]
    fn name_banks_span_the_fleet_ceiling_and_stay_parseable() {
        // `[swarm] max_workers` is hard-capped at 64, so one wave can seat 64
        // children: a shorter bank would hand slots 33+ the names slots 1–32
        // already wear in the same wave.
        const CEILING: usize = 64;
        for bank in [&CHILD_NAME_BANK[..], &SUBAGENT_NAME_BANK[..]] {
            assert!(
                bank.len() >= CEILING,
                "bank is shorter than the fleet ceiling"
            );
            let unique: std::collections::HashSet<&str> = bank.iter().copied().collect();
            assert_eq!(unique.len(), bank.len(), "a bank entry repeats");
            // The rail splits `name · specialist` on these separators, so a
            // name carrying one would eat half of itself into the specialist.
            for name in bank {
                assert!(!name.is_empty(), "bank holds a blank name");
                assert!(!name.contains('·'), "{name} carries the title separator");
                assert!(!name.contains(':'), "{name} carries the title colon");
                assert!(
                    !name.contains(char::is_whitespace),
                    "{name} carries whitespace"
                );
            }
            assert!(
                bank.iter().any(|name| !name.is_ascii()),
                "the bank ships no non-ASCII call signs"
            );
        }
        let wave: std::collections::HashSet<&str> = CHILD_NAME_BANK.iter().copied().collect();
        assert!(
            SUBAGENT_NAME_BANK.iter().all(|name| !wave.contains(name)),
            "the wave and subagent banks must stay disjoint"
        );
        for parent in ["session-abc", "session-b6cc6f60", ""] {
            let names: std::collections::HashSet<String> =
                (1..=CEILING).map(|slot| child_name(parent, slot)).collect();
            assert_eq!(names.len(), CEILING, "a full-width wave repeats a name");
            let seats: std::collections::HashSet<String> = (1..=CEILING)
                .map(|seat| subagent_name(parent, seat))
                .collect();
            assert_eq!(seats.len(), CEILING, "a full rotation repeats a name");
        }
    }

    #[test]
    fn run_totals_accumulate_survive_the_cap_and_reset_per_run() {
        let activity: std::collections::HashMap<String, ChannelActivity> = [(
            worker_author_label(1, "worker-a"),
            ChannelActivity {
                posts: 2,
                reads: 5,
                automatic_deliveries: 7,
            },
        )]
        .into_iter()
        .collect();
        let mut meta = crate::types::SessionMetadata::new();
        let wave = |status| {
            SwarmLedgerWave::from_results(
                1,
                &[
                    ledger_result("worker-a", "task", status, 100),
                    ledger_result("worker-b", "task", GrubRunStatus::Failed, 100),
                ],
                &activity,
            )
        };
        // One completed+posting child and one failed child per wave; more
        // waves than the cap, so retention drops some — totals must not.
        for _ in 0..(SWARM_LEDGER_MAX_WAVES + 3) {
            SwarmLedger::record_wave(&mut meta, "run-totals", wave(GrubRunStatus::Completed))
                .unwrap();
        }
        let ledger = SwarmLedger::load(&meta).unwrap();
        assert_eq!(ledger.waves.len(), SWARM_LEDGER_MAX_WAVES);
        let totals = &ledger.run_totals;
        let recorded = (SWARM_LEDGER_MAX_WAVES + 3) as u32 * 2;
        assert_eq!(totals.children, recorded, "totals survive the cap");
        assert_eq!(totals.children_posted, recorded / 2);
        assert_eq!(totals.channel_posts, recorded / 2 * 2);
        assert_eq!(totals.channel_reads, recorded / 2 * 5);
        assert_eq!(totals.completed, recorded / 2);
        assert_eq!(totals.failed, recorded / 2);
        // The uptake metric reads the cap-proof totals.
        assert_eq!(
            ledger.collaboration_uptake(),
            ((recorded / 2) as usize, recorded as usize)
        );

        // A first wave of a different run resets the totals.
        SwarmLedger::record_wave(
            &mut meta,
            "run-totals-2",
            SwarmLedgerWave::from_results(1, &[], &std::collections::HashMap::new()),
        )
        .unwrap();
        let ledger = SwarmLedger::load(&meta).unwrap();
        assert_eq!(ledger.run_totals.children, 0);
    }

    #[test]
    fn collaboration_uptake_falls_back_to_retained_waves_for_old_ledgers() {
        // A pre-upgrade ledger (totals serde-defaulted to zeros) still
        // renders its retained waves' uptake.
        let ledger = SwarmLedger {
            run_id: "run-old".to_string(),
            updated_at: chrono::Utc::now(),
            waves: vec![SwarmLedgerWave {
                wave_index: 1,
                children: vec![SwarmLedgerChild {
                    child_index: 1,
                    specialist: "worker-a".to_string(),
                    task_preview: "t".to_string(),
                    status: GrubRunStatus::Completed,
                    changed_files: 1,
                    total_tokens: 10,
                    channel_posts: 1,
                    channel_reads: 0,
                    channel_automatic_deliveries: 0,
                }],
                total_tokens: 10,
            }],
            run_totals: SwarmLedgerRunTotals::default(),
        };
        assert_eq!(ledger.collaboration_uptake(), (1, 1));
    }

    #[test]
    fn flow_stats_snapshot_round_trips_per_run() {
        let mut meta = crate::types::SessionMetadata::new();
        let snapshot = SwarmFlowStatsSnapshot {
            width: 3,
            max_width: 5,
            shrinks: 1,
            grows: 2,
            requeues: 0,
        };
        SwarmFlowStatsSnapshot::record(&mut meta, "run-flow", snapshot).unwrap();
        assert_eq!(
            SwarmFlowStatsSnapshot::load(&meta, "run-flow"),
            Some(snapshot)
        );
        // A different run must not read the previous launch's counters.
        assert_eq!(SwarmFlowStatsSnapshot::load(&meta, "run-other"), None);
        // An absent key is None, never an error.
        assert_eq!(
            SwarmFlowStatsSnapshot::load(&crate::types::SessionMetadata::new(), "run-flow"),
            None
        );
    }

    #[test]
    fn parse_blocked_report_reads_the_full_protocol() {
        let response = "Got the module wired and green.\n\nBLOCKED — finished: helper + \
                        tests done | remaining: the docs pass | next: one docs-only child";
        let report = parse_blocked_report(Some(response)).expect("protocol parsed");
        assert_eq!(report.finished, "helper + tests done");
        assert_eq!(report.remaining, "the docs pass");
        assert_eq!(report.next_step, "one docs-only child");
    }

    #[test]
    fn parse_blocked_report_is_none_without_a_marker_or_a_segment() {
        assert_eq!(parse_blocked_report(Some("all done, no marker")), None);
        assert_eq!(parse_blocked_report(None), None);
        // A marker with a missing segment degrades to no report.
        assert_eq!(
            parse_blocked_report(Some("BLOCKED — finished: half done only")),
            None
        );
    }

    #[test]
    fn parse_blocked_report_takes_the_last_marker_and_caps_segments() {
        let quoted = "the protocol line is: BLOCKED — finished: a | remaining: b | next: c";
        let response = format!(
            "{quoted}\n\nBLOCKED — finished: {} | remaining: short | next: redo docs",
            "x".repeat(400)
        );
        let report = parse_blocked_report(Some(&response)).expect("parsed");
        // The last marker wins over a quoted protocol line.
        assert_eq!(report.remaining, "short");
        // Segments cap at 200 chars with an ellipsis.
        assert_eq!(report.finished.chars().count(), 201);
        assert!(report.finished.ends_with('…'));
    }

    #[test]
    fn background_defaults_false_and_outcomes_round_trip() {
        // F-SWARM-13: `background` must default off (the historical blocking
        // wave is the wire default — old callers and old prompts keep
        // working), and the outcome/update shapes must survive serde.
        let request: SwarmSpawnRequest = serde_json::from_str(r#"{"tasks":[]}"#).unwrap();
        assert!(!request.background);
        let request: SwarmSpawnRequest =
            serde_json::from_str(r#"{"tasks":[],"background":true}"#).unwrap();
        assert!(request.background);

        let launched = SwarmSpawnOutcome::Launched {
            children: vec![LaunchedChild {
                child_index: 1,
                specialist: "grug".to_string(),
                task_preview: "audit the loader".to_string(),
                resolved_access: ResolvedSeatAccess::read_only(),
            }],
        };
        let json = serde_json::to_string(&launched).unwrap();
        assert!(json.contains("\"mode\":\"launched\""), "{json}");
        let back: SwarmSpawnOutcome = serde_json::from_str(&json).unwrap();
        assert!(
            matches!(&back, SwarmSpawnOutcome::Launched { children } if children.len() == 1),
            "{back:?}"
        );
        // The receipt reports the RESOLVED seat, so a planner reads what the
        // child actually ran at rather than what it asked for.
        assert!(json.contains("resolved_access"), "{json}");
        assert!(json.contains("read_only"), "{json}");

        let completed = SwarmSpawnOutcome::Completed { results: vec![] };
        let json = serde_json::to_string(&completed).unwrap();
        assert!(json.contains("\"mode\":\"completed\""), "{json}");

        let update = BackgroundUpdate::Finished {
            result: Box::new(ledger_result(
                "grug",
                "audit the loader",
                GrubRunStatus::Completed,
                450,
            )),
        };
        let json = serde_json::to_string(&update).unwrap();
        assert!(json.contains("\"kind\":\"finished\""), "{json}");
        let back: BackgroundUpdate = serde_json::from_str(&json).unwrap();
        assert!(
            matches!(back, BackgroundUpdate::Finished { .. }),
            "{back:?}"
        );
    }

    #[test]
    fn apply_policy_pr_is_a_validated_choice() {
        // F-SWARM-12: the GitHub-flow landing path is a first-class policy —
        // accepted by the preset/Crew validation (and the launch route that
        // mirrors it), not a typo'd free-form string.
        let payload = |policy: &str| SwarmPresetPayload {
            workers: Vec::new(),
            worker_reasoning: HashMap::new(),
            worker_count: 3,
            approval_policy: "workspace".to_string(),
            child_sandbox: None,
            apply_policy: policy.to_string(),
            child_channel: true,
        };
        payload("pr").validate().expect("pr accepted");
        payload("agent").validate().expect("agent accepted");
        payload("manual").validate().expect("manual accepted");
        let err = payload("rebase").validate().unwrap_err().to_string();
        assert!(err.contains("\"pr\""), "{err}");
    }

    #[test]
    fn artifact_summary_pr_url_round_trips_and_old_rows_still_parse() {
        // The PR url rides receipts + `swarm_children` JSON: new rows carry
        // it, rows written before F-SWARM-12 (no field) must still parse.
        let with_pr = SwarmArtifactSummary {
            status: "captured".to_string(),
            changed_file_count: 1,
            insertions: 3,
            deletions: 1,
            child_index: Some(1),
            commit_sha: Some("abc".to_string()),
            ref_name: Some("refs/oxagent/swarm/r/1".to_string()),
            pr_url: Some("https://github.com/o/r/pull/9".to_string()),
        };
        let json = serde_json::to_string(&with_pr).unwrap();
        assert!(json.contains("pull/9"), "{json}");
        let legacy = r#"{"status":"captured","changed_file_count":1,"insertions":3,
            "deletions":1,"child_index":1,"commit_sha":"abc",
            "ref_name":"refs/oxagent/swarm/r/1"}"#;
        let parsed: SwarmArtifactSummary = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.pr_url, None);
    }

    #[test]
    fn serialized_ledger_stays_under_the_metadata_bound() {
        // The ledger lives in one session-metadata row, so the worst case a
        // wide wave can produce — 40 children, max-length previews, saturated
        // activity counters — must stay under the byte budget even when the
        // run records the full wave cap's worth of them: the byte budget
        // drops oldest waves and always keeps the newest.
        let mut meta = crate::types::SessionMetadata::new();
        for wave_index in 1..=SWARM_LEDGER_MAX_WAVES as i64 {
            let children = (0..40)
                .map(|i| SwarmLedgerChild {
                    child_index: i + 1,
                    specialist: "worker 7 (deepseek/deepseek-chat)".to_string(),
                    task_preview: "x".repeat(80),
                    status: GrubRunStatus::Completed,
                    changed_files: 12,
                    total_tokens: 999_999,
                    channel_posts: 9,
                    channel_reads: 9,
                    channel_automatic_deliveries: 9,
                })
                .collect();
            SwarmLedger::record_wave(
                &mut meta,
                "run-size-bound",
                SwarmLedgerWave {
                    wave_index,
                    children,
                    total_tokens: 39_999_960,
                },
            )
            .unwrap();
        }
        let ledger = SwarmLedger::load(&meta).expect("ledger recorded");
        assert!(
            ledger.waves.len() >= 32 && ledger.waves.len() < SWARM_LEDGER_MAX_WAVES,
            "the byte budget trimmed the wide waves"
        );
        assert_eq!(
            ledger.waves.last().unwrap().wave_index,
            SWARM_LEDGER_MAX_WAVES as i64
        );
        let json = serde_json::to_string(&ledger).unwrap();
        println!(
            "wide ledger ({} waves retained) serializes to {} bytes",
            ledger.waves.len(),
            json.len()
        );
        assert!(
            json.len() <= SWARM_LEDGER_MAX_BYTES,
            "the capped ledger serialized to {} bytes",
            json.len()
        );
    }

    #[test]
    fn a_default_budget_run_of_narrow_waves_keeps_every_wave() {
        // Typical waves (2 children, short previews) fit the byte budget at
        // the full count cap, so a default-budget run keeps every wave row.
        let mut meta = crate::types::SessionMetadata::new();
        for wave_index in 1..=SWARM_LEDGER_MAX_WAVES as i64 {
            let children = (0..2)
                .map(|i| SwarmLedgerChild {
                    child_index: i + 1,
                    specialist: "worker".to_string(),
                    task_preview: "task".to_string(),
                    status: GrubRunStatus::Completed,
                    changed_files: 2,
                    total_tokens: 50_000,
                    channel_posts: 1,
                    channel_reads: 1,
                    channel_automatic_deliveries: 1,
                })
                .collect();
            SwarmLedger::record_wave(
                &mut meta,
                "run-narrow",
                SwarmLedgerWave {
                    wave_index,
                    children,
                    total_tokens: 100_000,
                },
            )
            .unwrap();
        }
        let ledger = SwarmLedger::load(&meta).expect("ledger recorded");
        assert_eq!(ledger.waves.len(), SWARM_LEDGER_MAX_WAVES);
        assert_eq!(ledger.waves[0].wave_index, 1);
    }
}

/// A saved Crew: a named swarm launch configuration — the worker roster with
/// per-worker thinking levels, worker slots, and the launch dials the swarm
/// modal owns. The planner (Big Brain) is deliberately NOT frozen — it
/// resolves live at launch (session agent → first Big Brain) so a Crew
/// survives a deleted or replaced profile; the worker roster is filtered to
/// still-existing profiles at load time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SwarmPresetPayload {
    /// Small-Brain profile ids (the roster). Empty means "every configured
    /// Small Brain" — the same semantics as a launch without `workers`.
    #[serde(default)]
    pub workers: Vec<String>,
    /// Per-worker thinking level; keys must be a subset of `workers`.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub worker_reasoning: HashMap<String, crate::types::ReasoningEffort>,
    /// Worker slot count (visible slots + max simultaneous children).
    #[serde(default)]
    pub worker_count: usize,
    /// `"prompt"` | `"workspace"` | `"unattended"`.
    pub approval_policy: String,
    /// `None` (configured default) or `"full-access"`.
    #[serde(default)]
    pub child_sandbox: Option<String>,
    /// `"agent"` (default) | `"manual"` | `"pr"`.
    #[serde(default = "default_apply_policy")]
    pub apply_policy: String,
    /// Wave-channel participation for children (`[swarm] child_channel`).
    #[serde(default = "default_true")]
    pub child_channel: bool,
}

impl SwarmPresetPayload {
    /// Cross-field validation: the full-access child sandbox composes ONLY
    /// with `unattended` (the same rule the launch route enforces — a Crew
    /// that saves an invalid pair is rejected at SAVE time with the same
    /// message, not at launch), thinking keys must name roster members, and
    /// the roster may not hold empty ids.
    pub fn validate(&self) -> Result<(), crate::error::Error> {
        if !matches!(
            self.approval_policy.as_str(),
            "prompt" | "workspace" | "unattended"
        ) {
            return Err(crate::error::Error::Config(format!(
                "approval_policy must be \"prompt\", \"workspace\", or \"unattended\", got '{}'",
                self.approval_policy
            )));
        }
        if self.child_sandbox.as_deref() == Some("full-access")
            && self.approval_policy != "unattended"
        {
            return Err(crate::error::Error::Config(
                "sandbox_mode = full-access requires approval_policy = unattended \
                 (full-access children skip per-action approvals — both dials or none)"
                    .to_string(),
            ));
        }
        if self.child_sandbox.is_some() && self.child_sandbox.as_deref() != Some("full-access") {
            return Err(crate::error::Error::Config(
                "child_sandbox must be \"full-access\" or null".to_string(),
            ));
        }
        if !matches!(self.apply_policy.as_str(), "agent" | "manual" | "pr") {
            return Err(crate::error::Error::Config(format!(
                "apply_policy must be \"agent\", \"manual\", or \"pr\", got '{}'",
                self.apply_policy
            )));
        }
        if self.workers.iter().any(|id| id.trim().is_empty()) {
            return Err(crate::error::Error::Config(
                "worker roster ids must be non-empty".to_string(),
            ));
        }
        for key in self.worker_reasoning.keys() {
            if !self.workers.contains(key) {
                return Err(crate::error::Error::Config(format!(
                    "worker_reasoning names '{key}', which is not in the roster"
                )));
            }
        }
        Ok(())
    }
}

fn default_true() -> bool {
    true
}

/// Outcome of one planner steer note across the session's live wave boards:
/// how many accepted it, and the reason each live board refused. Empty
/// `rejections` with `landed == 0` means no wave is live — a refusal is a
/// live board the planner can still steer (shorten the note, or point the
/// children at a file).
#[derive(Debug, Clone, Default)]
pub struct SteerOutcome {
    pub landed: usize,
    pub rejections: Vec<String>,
}
