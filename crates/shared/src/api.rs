//! Gateway HTTP API contract — request/response DTOs shared by the gateway
//! handlers and the CLI client.
//!
//! These types are the **single source of truth** for the wire shape of every
//! gateway endpoint that both surfaces (desktop UI, CLI) consume. Handlers
//! `Json<...>`-deserialize them; the CLI serializes them. Keeping them here
//! means a request shape change is a one-file edit, not a two-surface hunt.
//!
//! ## Scope rules
//!
//! - **Request DTOs live here** when they only reference types already in
//!   `shared`, `memory`, or `benchmarks` (which both the gateway and CLI
//!   already depend on).
//! - **Entity types stay where they are.** `memory::{BenchmarkRun,
//!   FlightReceipt, ...}`, `skills::SkillSummary`, and
//!   `shared::SessionMetadata` already derive `Serialize + Deserialize` and are
//!   wire-compatible; the CLI references them directly. Moving them here is
//!   churn with no wire benefit.
//! - **DTOs that depend on `llm-providers` or `config`** (provider config,
//!   gateway settings) stay in the gateway crate — `shared` has no dependency
//!   on those crates, and adding one would invert the dependency direction.
//!   Those DTOs are `pub` so the CLI references them via the `gateway` dep.
//! - **No response envelope.** Handlers return bare objects or ad-hoc
//!   `{key: value}` wrappers; the CLI deserializes typed structs from the
//!   relevant JSON field.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Sessions
// ---------------------------------------------------------------------------

/// `POST /api/v1/sessions` body. All fields optional: a bare `{}` creates a
/// default-titled session; `metadata` lets the client seed keys like pinned
/// state or a project root hint.
///
/// `project_root` (with `create_project_root`) lets the client create a
/// "project" session bound to an explicit workspace folder at create time
/// rather than having the gateway auto-derive one from the title. This is the
/// backend of the desktop app's "New Project" flow: point at an existing repo
/// or name a new folder to create under the default workspace. An empty
/// explicit project folder is initialized with a baseline Git commit so swarm
/// worktrees are immediately available. Both fields default to absent so
/// existing callers (`{title}` only) keep their current behavior.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreateSessionRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<HashMap<String, serde_json::Value>>,
    /// Optional explicit workspace path. When present, must be absolute. When
    /// absent, the gateway auto-derives a per-session subfolder under the
    /// configured default workspace (the legacy behavior).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_root: Option<String>,
    /// When true and `project_root` points at a path that doesn't exist yet,
    /// `fs::create_dir_all` it before binding. Lets the desktop app offer a
    /// "create new folder" path. Ignored when `project_root` is absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub create_project_root: Option<bool>,
    /// Optional per-session approval-policy override. Accepts the wire format
    /// of `config::ApprovalPolicy` (`"prompt"` / `"workspace"` / `"unattended"`).
    /// Lets a session dial a looser or tighter policy than the global default
    /// without touching config. The handler validates it deserializes before
    /// stamping it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_policy: Option<String>,
}

/// `PATCH /api/v1/sessions/:id` body. Either field is optional; `title` is the
/// common rename path.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateSessionRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<HashMap<String, serde_json::Value>>,
}

/// `PATCH /api/v1/sessions/:id/agent` body. `agent` and `agent_id` are aliases
/// — the UI sends `agent_id`, the runtime accepts both.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionAgentRequest {
    #[serde(default, alias = "agent_id", skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

/// `PATCH /api/v1/sessions/:id/project` body. Sets or clears the session's
/// workspace project root.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionProjectRequest {
    #[serde(
        default,
        alias = "project_root",
        skip_serializing_if = "Option::is_none"
    )]
    pub project_root: Option<String>,
}

/// `PATCH /api/v1/sessions/:id/approval-policy` body. Sets or clears the
/// per-session approval-policy override (`oxagent.approval_policy`). The value
/// is a lowercase policy name — `"prompt"` / `"workspace"` / `"unattended"` —
/// the wire format of `config::ApprovalPolicy`. `None` (or an empty string)
/// clears the override so the session falls back to
/// `config.security.approval_policy`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionApprovalPolicyRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_policy: Option<String>,
}

/// `PATCH /api/v1/sessions/:id/loop-posture` body. Sets or clears the
/// session's per-session loop-posture override (`oxagent.loop_posture`).
/// `None` or `null` clears the override so the session falls back to
/// `[agent.loop] posture`. An unknown posture name is rejected with a 400
/// (the same enum-strict rule the config file follows).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionLoopPostureRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loop_posture: Option<String>,
}

/// `PATCH /api/v1/sessions/:id/sandbox` body. Sets or clears the session's
/// per-session sandbox-mode override (`oxagent.sandbox_mode`). `None` or `null`
/// clears the override so the session falls back to
/// `config.security.sandbox_mode`. An invalid mode name is rejected with a 400.
/// A `full-access` override additionally requires
/// `security.network_policy.enabled = true` (enforced at resolve time in the
/// runner, which logs and falls back rather than erroring the run).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionSandboxModeRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox_mode: Option<String>,
}

/// `PATCH /api/v1/sessions/:id/temperature` body. Sets or clears the session's
/// per-session generation-temperature override (`oxagent.temperature`). `None`
/// or `null` clears the override; an out-of-range value (outside `[0.0, 2.0]`)
/// is rejected with a 400.
/// `PATCH /api/v1/sessions/:id/system-prompt` body — the per-session
/// system-prompt override. `null` clears the override.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionSystemPromptRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionTemperatureRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
}

/// `PATCH /api/v1/sessions/:id/autonomous` body. Arms or disarms the
/// session's autonomous failover mode (`oxagent.autonomous`): unattended
/// operation where the dispatch ladder may reorder for availability and a
/// tripped primary moves behind healthy roster members. `null`/omitted
/// disarms.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionAutonomousRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autonomous: Option<bool>,
}

/// `PATCH /api/v1/sessions/:id/roster` body. Sets or clears the session's
/// autonomous failover roster (`oxagent.roster`); `null`/omitted clears. An
/// armed session with a roster replaces the selected profile's configured
/// `fallback_providers` chain with this list for its dispatch ladder. Every
/// entry must name a configured provider profile — a typo'd roster is a 400,
/// not a silently shorter ladder.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionRosterRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roster: Option<Vec<String>>,
}

/// `PATCH /api/v1/sessions/:id/reasoning-effort` body. Sets or clears the
/// session's per-session reasoning-effort override (`off|minimal|low|medium|
/// high`); `None`/`null` clears so the session falls back to the selected
/// agent's configured default.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionReasoningEffortRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<crate::types::ReasoningEffort>,
}

/// `PATCH /api/v1/sessions/:id/send-reasoning` body. Sets or clears the
/// session's per-session `send_reasoning_in_history` override. `None`/`null`
/// clears it so the session falls back to the agent default.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionSendReasoningRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_reasoning_in_history: Option<bool>,
}

/// `PATCH /api/v1/sessions/:id/reasoning-replay-window` body. Sets or clears
/// the per-session reasoning-replay window (the LAST N assistant turns whose
/// chain-of-thought is re-sent; `0` replays nothing).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionReasoningReplayWindowRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_replay_window: Option<usize>,
}

/// `PATCH /api/v1/sessions/:id/compression-threshold` body. Sets or clears the
/// per-session auto-compaction level: the share of the effective window the
/// projected prompt may reach before compaction fires. `None`/`null` clears it
/// so the session falls back to `[agent.loop] compression_threshold`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionCompressionThresholdRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compression_threshold: Option<f32>,
}

/// `PATCH /api/v1/sessions/:id/compact-mode` body. Sets or clears the
/// session's per-session `compact_mode` override. `None`/`null` clears it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionCompactModeRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compact_mode: Option<bool>,
}

/// `PATCH /api/v1/sessions/:id/plan-mode` body. Sets or clears the session's
/// per-session plan-mode override (`oxagent.plan_mode`). `Some(true)` enables
/// plan mode (read-only until the plan is approved); `Some(false)` or `None`
/// clears it. The plan-approval gate itself clears this key on approval.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionPlanModeRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_mode: Option<bool>,
}

/// `PATCH /api/v1/sessions/:id/swarm-tools` body. Sets or clears the session's
/// per-session swarm-tools override (`oxagent.swarm_tools`). `Some(true)` admits
/// `swarm_spawn`/`swarm_apply` into the run's tool surface; `Some(false)` or
/// `None` holds them out (the default — a normal chat's prefix never carries
/// the swarm schemas). The swarm launch stamps this key automatically.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionSwarmToolsRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swarm_tools: Option<bool>,
}

/// `PATCH /api/v1/sessions/:id/domain-tools` body. Sets or clears the
/// session's admitted domain-tool list (`oxagent.domain_tools`): `Some(list)`
/// admits exactly those tools (unknown names are rejected with a 400 naming
/// them), `None`/null or an empty array clears the admissions so the domain
/// gate falls back to keyword admission.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionDomainToolsRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain_tools: Option<Vec<String>>,
}

/// `PATCH /api/v1/sessions/:id/grug-roster` body. Sets or clears the
/// session's Grug Agents roster (`oxagent.grug_roster`): `Some(roster)`
/// replaces the payload wholesale (partial objects set just the axes they
/// carry), `None`/null or an empty object clears every axis. Members and
/// thinking levels are validated against the live provider config at the
/// route; `GrugRoster`'s own shape is the shared wire type.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionGrugRosterRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roster: Option<crate::types::GrugRoster>,
}

/// `PATCH /api/v1/sessions/:id/max-history-window` body. Sets or clears the
/// session's per-session `max_history_window` override. `None`/`null` clears it;
/// a value `< 1` is rejected with a 400.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionMaxHistoryWindowRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_history_window: Option<usize>,
}

/// `PATCH /api/v1/sessions/:id/max-tool-output-chars` body. Sets or clears the
/// session's per-session `max_tool_output_chars` override. `None`/`null` clears
/// it; a value `< 128` is rejected with a 400.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionMaxToolOutputCharsRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tool_output_chars: Option<usize>,
}

/// `PATCH /api/v1/sessions/:id/objective` body. `null` (or an empty string)
/// clears the pinned objective; a non-empty string sets (and locks) it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionObjectiveRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub objective: Option<String>,
}

/// `POST /api/v1/sessions/:id/message` body.
///
/// `attachments` carries uploads the gateway materializes into the workspace;
/// `attachment_paths` carries workspace-relative paths for files already on
/// disk. Both are optional and independently empty.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SendMessageRequest {
    #[serde(default)]
    pub message: String,
    #[serde(default, alias = "agent_id", skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    /// Send provenance the client declares for transcript portrayal:
    /// `Some("continue")` marks a client-initiated continuation nudge (a
    /// Continue button / retry fallback), which persists on the row so a
    /// transcript renders it as a nudge chip instead of a bubble wearing the
    /// operator's words. `None` = the operator's own send.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentUpload>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachment_paths: Vec<String>,
    /// When set, remove this message and every later message in the session
    /// before sending the replacement. The desktop uses the zero-based
    /// persisted-history index because the public history shape intentionally
    /// does not expose SQLite row ids.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edit_message_index: Option<usize>,
    /// Delivery mode for a message sent while a run is active.
    /// `"inject"` = mid-run steering: the message is appended to
    /// the session transcript and the active run's next iteration boundary
    /// picks it up (history is re-read per build); if the run ends first, the
    /// next run sees it. Any other value (or `None`) keeps the historical
    /// single-active-run 409 rejection. Text-only — attachments are rejected
    /// in inject mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<String>,
    /// Queue without running now: requires `delivery: "followup"`, skips the
    /// single-active-run guard entirely, seeds the session inbox, arms the
    /// followup waiter (waits out any active run, then drains serially), and
    /// acks `{queued: true}` immediately. The overnight queue's contract —
    /// posting N tasks must never block on a run and never 409.
    #[serde(default)]
    pub enqueue_only: bool,
}

/// One element of `SendMessageRequest::attachments`. `text_excerpt` is an
/// optional pre-extracted text body supplied alongside an image upload, so the
/// agent can read additional context without re-parsing the file.
///
/// Distinct from `shared::MessageAttachment`: that is the *persisted* form
/// (resolved kind, name, mime); this is the *upload* form (raw path + excerpt)
/// before the handler resolves it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AttachmentUpload {
    #[serde(default)]
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_excerpt: Option<String>,
}

/// `POST /api/v1/sessions/:id/run` body.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RunSessionRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_run: Option<bool>,
}

/// `POST /api/v1/sessions/:id/oxloop/approvals/:approval_id` body. Approving
/// may optionally carry a tightened `approved_prefix` the runtime records for
/// this approval resolution. `always` (the desktop "Always allow" button)
/// promotes the approval to a session-wide grant: the gateway derives the
/// command's arity prefix server-side and records it in RuntimeServices.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ResolveOxLoopApprovalRequest {
    pub approved: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub always: Option<bool>,
    /// Also save this command line as a profile-wide approval prefix. Operator only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub save_prefix: Option<bool>,
    /// Ask-card escalation: approve AND widen the session's approval policy in
    /// one operator motion (`"workspace"` / `"unattended"`). The gateway
    /// writes the same session-metadata override the approval-policy PATCH
    /// route writes, so the parked run's next tool call — which re-reads the
    /// override per call — resumes under the widened policy. Widening only:
    /// a target below the session's effective policy is refused. Operator
    /// token only, like `always`; meaningless on a denial.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalate: Option<String>,
    /// The operator's free-text answer to a `question` approval — a
    /// dedicated payload slot (gateway-audit P9): it merges into the row's
    /// `arguments_json` ("answer" key) while `resolved_by` keeps the actor
    /// label. Legacy clients that send the answer as `resolved_by` on a
    /// question row are handled by the route (it moves the text into the
    /// slot and stamps the actor).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
}

/// `GET /api/v1/sessions` query.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionListQuery {
    #[serde(default)]
    pub archived: Option<bool>,
}

/// Session row in `GET /api/v1/sessions` and `GET /api/v1/sessions/:id`.
/// Constructed by the gateway from message summaries + session metadata; the
/// CLI deserializes it for display. All fields are plain scalars/Options.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionInfo {
    pub session_id: String,
    pub title: String,
    pub preview: String,
    pub message_count: usize,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    pub pinned: bool,
    pub archived: bool,
    pub pending_work_count: usize,
    pub agent_id: Option<String>,
    pub project_root: Option<String>,
    /// Grug Swarm hierarchy link. Set only on swarm-task child sessions; absent
    /// on all other rows. `skip_serializing_if` keeps non-swarm rows byte-for-
    /// byte unchanged on the wire. Lets the desktop UI match a run's children
    /// authoritatively instead of scanning the orchestrator's title prefix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<String>,
    /// Which wave of the parent run spawned this small-Brain session. Paired
    /// with `parent_session_id`; absent on non-swarm rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wave_index: Option<i64>,
    /// Fork lineage link: the source session's id. Set only on sessions
    /// created by the fork surface (`POST /sessions/:id/fork`, CLI `fork`,
    /// desktop Fork); absent on all other rows. `skip_serializing_if` keeps
    /// non-forked rows byte-for-byte unchanged on the wire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<String>,
    /// Title snapshot of the fork source, taken at fork time — survives
    /// renames of either thread. Paired with `forked_from`; absent when the
    /// source was untitled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from_title: Option<String>,
    /// Whether a run is live on this session right now (the supervisor's
    /// in-process truth). Absent (= false) on idle rows so the wire shape
    /// only changes for running sessions; the desktop thread rail renders a
    /// live "running" badge from it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub active: bool,
    /// The session's most recent terminal run status (`completed`, `failed`,
    /// `interrupted`, `cancelled`, …), recorded by the run's own settle. Absent
    /// on a session that has never finished a run. The desktop reads it for a
    /// swarm child's quiet status, so a settled row says Done / Failed / Stopped
    /// instead of spinning on a stale launch record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_status: Option<String>,
}

// ---------------------------------------------------------------------------
// Benchmarks
// ---------------------------------------------------------------------------

/// `POST /api/v1/benchmarks/:benchmark/runs` body. `agents` is the list of
/// target agents to evaluate; `temperature` optionally overrides each
/// provider's configured temperature for this run only.
///
/// Note: `POST /api/v1/benchmarks` (create from template/scaffold/benchmark)
/// and `CreateBenchmarkRequest`/`BenchmarkScaffoldRequest` reference
/// `memory::BenchmarkDefinition` and `benchmarks::ScaffoldTask`, which `shared`
/// does not depend on (it is the bottom layer). Those DTOs live in the gateway
/// crate as `pub` types instead.
///
/// `deny_unknown_fields`: a misspelled or stale field (e.g. `targets` from a
/// pre-`agents` client) must fail the request loudly — silently ignoring it
/// would queue a run against the *default* agent and corrupt the measurement.
/// Ceiling on a run's cell fan-out. A benchmark definition's own default and a
/// launch-time override are both bounded by it: fan-out buys wall clock with
/// CPU and provider contention, and past four the cells contend more than they
/// gain. It lives here rather than in `config` because the definition validator
/// in `benchmarks` — which cannot name `config` — enforces the same bound.
pub const MAX_BENCHMARK_CELL_CONCURRENCY: usize = 4;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateBenchmarkRunRequest {
    #[serde(default)]
    pub agents: Vec<String>,
    /// Optional per-run temperature override. When present and within
    /// `[0.0, 2.0]`, shadows every target provider's configured temperature
    /// for the tasks in this run only. `None` (field omitted) means "use each
    /// target provider's configured temperature" (fresh configs default 0.0).
    #[serde(default)]
    pub temperature: Option<f32>,
    /// Optional per-run reasoning-effort override
    /// (`off|minimal|low|medium|high|max`). Pier targets have their configured
    /// `--ak reasoning_effort` pin replaced for this run; in-process pool
    /// targets ignore it (their provider profiles own the pin). `None` (field
    /// omitted) means "use each target's configured effort".
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    /// Number of executions per task cell. Defaults to the configured
    /// `[gateway.runtime] benchmark_default_samples` (3 — the samples-3
    /// measurement standard). Values above one use maj@k voting.
    #[serde(default)]
    pub samples: Option<u32>,
    /// Optional per-run max-turns override. When present (≥ 1), shadows each
    /// task's own `max_iterations` for this run only. `None` (field omitted)
    /// means "use the per-task default" — 2 turns for reasoning tasks, 4 for
    /// coding tasks in OxMark-14.
    #[serde(default)]
    pub max_turns: Option<u32>,
    /// Optional per-run cell fan-out (1–4). When present it outranks the
    /// benchmark definition's own default; when omitted the run uses the
    /// definition's default, else the configured
    /// `[gateway.runtime] benchmark_cell_concurrency`. Fan-out buys wall clock
    /// with CPU and provider contention: duration and tokens/sec are not
    /// comparable across runs at different widths, which is why the run stamps
    /// the value it used.
    #[serde(default)]
    pub cell_concurrency: Option<u32>,
}

/// `PATCH /api/v1/benchmark-runs/:run_id` body. Only `label` is mutable via
/// PATCH today; an empty/whitespace string clears the label back to `None`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateBenchmarkRunRequest {
    #[serde(default)]
    pub label: Option<String>,
}

/// `GET /api/v1/benchmark-runs` query. `offset` enables pagination past the
/// most-recent window for the analytics explorer.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct BenchmarkRunListQuery {
    #[serde(default)]
    pub benchmark_id: Option<String>,
    #[serde(default)]
    pub target_agent: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: Option<usize>,
}

/// `GET /api/v1/benchmark-results` query.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct BenchmarkResultsQuery {
    #[serde(default)]
    pub benchmark_id: Option<String>,
    #[serde(default)]
    pub target_agent: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub include_scorecards: bool,
}

/// `GET /api/v1/benchmark-analytics` query. `limit` bounds how many of the
/// most recent runs feed the aggregates (the dashboard is a recent-window
/// view, not a full-table scan).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct BenchmarkAnalyticsQuery {
    #[serde(default)]
    pub benchmark_id: Option<String>,
    #[serde(default)]
    pub target_agent: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

// ---------------------------------------------------------------------------
// Analytics response rows (promoted from private gateway types so the CLI can
// deserialize typed responses).
// ---------------------------------------------------------------------------

/// One point on the score-over-time trend. `target_agent` is the first target
/// of the run (runs can target several; the trend plots one series per agent).
///
/// `ci_low`/`ci_high`/`samples` carry the run's own uncertainty when it was
/// measured with repetition: the bootstrap CI over task cells and the per-cell
/// sample count (`None` for runs that predate the metadata or whose sample
/// count is unknown — renderers fall back to the bare point score). `samples`
/// is `Some(1)` for single-execution runs so surfaces can print the explicit
/// "n=1, no confidence interval" caveat instead of a silently absent CI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalyticsTrendPoint {
    pub run_id: String,
    pub benchmark_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub target_agent: String,
    pub started_at: chrono::DateTime<chrono::Utc>,
    pub score: f64,
    /// Bootstrap 95% CI over task cells, when the run's metadata carries it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ci_low: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ci_high: Option<f64>,
    /// Executions per task cell (the run's `metadata["samples"]`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub samples: Option<u64>,
    /// The definition version the run executed (schema v42's
    /// `benchmark_runs.definition_version`). A trend crossing a version
    /// boundary mixes non-comparable task sets — v6's seven-task suite and
    /// v7's nine-task suite are not one line — so renderers can segment or
    /// annotate instead of presenting definition drift as model drift (F16).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub definition_version: Option<i64>,
}

/// A row in the model leaderboard, aggregated across task runs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalyticsLeaderboardRow {
    pub model: String,
    pub run_count: usize,
    pub task_count: usize,
    pub avg_score: f64,
    pub pass_rate: f64,
    pub avg_tokens: f64,
    pub total_tokens: u64,
    /// Wilson score 95% confidence interval for the pass rate: `[ci_low, ci_high]`.
    /// Unlike the per-run bootstrap CI, this is a closed-form Wilson interval
    /// suitable for the leaderboard's cross-run aggregation.
    #[serde(default)]
    pub ci_low: f64,
    #[serde(default)]
    pub ci_high: f64,
}

/// A slice of the failure-category donut.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalyticsFailureSlice {
    pub category: String,
    pub count: usize,
}

/// A bar in the token-usage chart, one per run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalyticsTokenBar {
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub benchmark_id: String,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
}

// ---------------------------------------------------------------------------
// Pivot analytics (exploratory group-by/metric)
// ---------------------------------------------------------------------------

/// One axis the pivot can group task runs by. Each maps to a column on
/// `benchmark_task_runs` (or its parent `benchmark_runs` for `benchmark`).
///
/// Kept as a plain `String` on the wire (not an enum) so an unknown value
/// surfaces as a clear 400 from the handler rather than a serde rejection —
/// the aggregator validates it and returns the accepted set on mismatch.
pub const PIVOT_DIMENSIONS: &[&str] = &[
    "model",
    "agent",
    "provider",
    "status",
    "failure_category",
    "task",
    "benchmark",
    // The ablation arm a run was labelled with (`benchmark_runs.arm_name`,
    // written by `benchmark ablation`). This is how a lever comparison is read
    // in the explorer: group by arm, then read pass rate and tokens_per_pass
    // per arm. Cells from runs with no arm label group as `(unlabeled)` — an
    // un-ablated suite is disclosed, never silently mixed into an arm.
    "arm",
    // The UTC calendar day (YYYY-MM-DD) of the run's `started_at`. Bucketing
    // by day is what makes trend / regression analysis answerable from the
    // pivot — "model X pass_rate over time", "are failures rising week over
    // week". Coarser than per-run but fine-grained enough to spot drift without
    // producing one row per run.
    "started_at_day",
];

/// One metric the pivot can reduce each group to. `pass_rate` and `avg_score`
/// are proportions in `0.0..=1.0`; the token/duration/count metrics are raw.
/// `tokens_per_pass` is a ratio in token units (tokens per passing task), not a
/// proportion — it renders raw, like the token metrics it divides.
pub const PIVOT_METRICS: &[&str] = &[
    "pass_rate",
    "avg_score",
    "total_tokens",
    "avg_tokens",
    "avg_duration_ms",
    "tool_calls",
    "task_count",
    // First-class failure count so "where are failures concentrated?" is one
    // pivot rather than a `status=failed` + `task_count` workaround. Equals
    // `count - passed` for each group.
    "failure_count",
    // Sum of cells' frozen `estimated_cost_usd` (priced cells only). The row's
    // `unpriced` field discloses how many tokened cells had no frozen price —
    // the value is a floor, never a complete total while that count is > 0.
    "cost_usd",
    // Tokens spent per task that passed: the efficiency read an arm's cost has
    // to be judged through, because `total_tokens` alone rewards an arm for
    // failing faster. A group with no passes has no per-pass figure, so its
    // whole burn is charged against one pass — a passless arm sorts expensive,
    // never free.
    "tokens_per_pass",
];

/// Template ids the built-in create surfaces instantiate. Lives in `shared`
/// rather than `benchmarks` because the `benchmark_control` tool schema
/// advertises this enum and the architecture spine forbids `tools →
/// benchmarks` — the same constraint that put [`PIVOT_DIMENSIONS`] here.
/// Locked to the builders by `template_catalog_and_resolver_agree` in the
/// benchmarks crate (the C4-A lesson: a hand-written enum whose owning list
/// moves WILL go stale — the fixture enum right next to this one did).
pub const BENCHMARK_TEMPLATE_IDS: &[&str] = &[
    "oxmark-14",
    "long-horizon-agentic",
    "jade-pagoda-garden",
    "clockwork-cascade",
    "abyssal-bloom",
    "harmonic-wonderland",
];

/// Fixture scaffold ids `create_fixture` can materialize. Same shared-home
/// rationale as [`BENCHMARK_TEMPLATE_IDS`]; locked to
/// `benchmarks::FIXTURE_SCAFFOLDS` by that crate's lockstep test.
pub const FIXTURE_SCAFFOLD_IDS: &[&str] = &[
    "python-coding-project",
    "rust-coding-project",
    "long-horizon-agentic",
    "jade-pagoda-garden",
    "clockwork-cascade",
    "abyssal-bloom",
    "harmonic-wonderland",
    "harmonic-wonderland-v2",
    "harmonic-wonderland-v3",
];

/// `POST /api/v1/benchmark-analytics/pivot` body — and the shape the chat-side
/// `benchmark_query` tool sends through its broker. The two surfaces share this
/// one request type so the pure aggregator behind them can't drift.
///
/// `benchmark_id` / `target_agent` / `status` are SQL-level filters applied by
/// `list_benchmark_runs` (the same tuple the list/analytics endpoints accept).
/// `model` / `provider` are task-run-level filters the aggregator applies
/// in-process (there is no normalized column for them on `benchmark_runs`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BenchmarkPivotQuery {
    /// Dimension to group by. One of [`PIVOT_DIMENSIONS`].
    pub group_by: String,
    /// Metric to reduce each group to. One of [`PIVOT_METRICS`].
    pub metric: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub benchmark_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// In-process filter on the task run's `model` column. `None` = all models.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// In-process filter on the task run's `provider_type` column.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Bounds how many of the most recent runs feed the pivot. The handler
    /// clamps this to `BENCHMARK_RUN_PAGE_MAX` (250); the store re-clamps to
    /// `1..=500`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

/// One row of a pivot result: a group key (e.g. a model name) and its reduced
/// metric value, plus how many task runs fell into the group and — for
/// `pass_rate` only — a Wilson 95% confidence interval.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkPivotRow {
    /// The group key. For `task`/`benchmark` dimensions this is the id; the
    /// caller resolves a human name if it wants one.
    pub key: String,
    /// The reduced metric value. Units depend on `metric`.
    pub value: f64,
    /// How many task runs contributed to this row.
    pub count: usize,
    /// Wilson 95% CI lower bound. `None` except for `pass_rate`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ci_low: Option<f64>,
    /// Wilson 95% CI upper bound. `None` except for `pass_rate`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ci_high: Option<f64>,
    /// Tokened cells in this group with no frozen price (`cost_usd` metric
    /// only). `None` on every other metric; `Some(0)` means `value` is a
    /// complete cost, not a floor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unpriced: Option<usize>,
}

/// `POST /api/v1/benchmark-analytics/pivot` response. Rows are sorted by
/// descending `value` (ties break by key for a stable order) so the strongest
/// group tops the chart.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkPivotResponse {
    pub group_by: String,
    pub metric: String,
    pub rows: Vec<BenchmarkPivotRow>,
    /// How many runs fed the pivot (after SQL-level filtering).
    pub run_count: usize,
    /// How many task runs fed the pivot (after in-process model/provider
    /// filtering). Differs from `run_count` because a run carries many tasks.
    pub task_run_count: usize,
}

/// One per-benchmark model comparison row in a [`BenchmarkReport`]. A
/// field-for-field mirror of `benchmarks::ModelComparison`; it lives here in
/// `shared` because the chat-side broker trait is defined in `crates/tools`,
/// which cannot depend on `crates/benchmarks`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BenchmarkModelComparison {
    pub benchmark_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub model: String,
    pub passed: usize,
    /// Task cells this model produced for this benchmark.
    pub total: usize,
    /// `passed / total` in `0.0..=1.0`. Zero when there were no cells.
    pub pass_rate: f64,
}

/// One scoring rule that decided a cell's verdict, with the number of
/// cells it failed. The name is the scoring-rule key the task definitions
/// are written in (`expected_contains`, `expected_tools`, …), so the
/// breakdown aggregates the same vocabulary a task is authored in.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BenchmarkRuleFailure {
    pub rule: String,
    pub cells: usize,
}

/// One cause of a failed tool call, with the number of calls and the
/// number of failed cells that carry it. The cause is the vocabulary the
/// scorer records on the cell (`model_error`, `environment_refusal`,
/// `work_failed`, `unknown`), so the breakdown aggregates the same names
/// the cell carries.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BenchmarkToolFailureCause {
    pub cause: String,
    /// The failed tool calls of that cause.
    pub calls: usize,
    /// The failed cells that carry at least one failure of that cause.
    pub cells: usize,
}

/// The calibration band's thresholds — the band is a published measurement
/// (the report, the tool prompt and the runtime contracts all state it), so
/// the numbers live here once and every prose copy is rendered from them.
pub const BAND_DEAD_MAX_PASS_RATE: f64 = 0.0;
/// The floor band's exclusive upper bound: under this rate a suite that
/// measured the model is a `floor`; at or above it, the band is `signal` or
/// `saturated`.
pub const BAND_FLOOR_MAX_PASS_RATE: f64 = 0.05;
/// The saturated band's inclusive lower bound.
pub const BAND_SATURATED_MIN_PASS_RATE: f64 = 0.95;

/// The calibration bands as the prose states them — one form, rendered from
/// the thresholds, so a shipped copy cannot drift from the numbers.
pub fn band_summary() -> String {
    format!(
        "`signal` {}–<{}%, `dead` {}%, `floor` under {}%, `saturated` {}%+, `unranked` — \
         no cell reached the model",
        percent(BAND_FLOOR_MAX_PASS_RATE),
        percent(BAND_SATURATED_MIN_PASS_RATE),
        percent(BAND_DEAD_MAX_PASS_RATE),
        percent(BAND_FLOOR_MAX_PASS_RATE),
        percent(BAND_SATURATED_MIN_PASS_RATE),
    )
}

/// A pass rate as the prose states it: a whole percentage.
fn percent(rate: f64) -> i64 {
    (rate * 100.0).round() as i64
}

/// What changed between a stored suite and the repo's built-in template.
///
/// A stored definition is immutable once runs exist, so the operator's
/// suite can sit many versions behind the repo's. The report names the
/// versions; this names the *difference* — the tasks the built-in
/// replaced and the graders that moved — so "what would change if I
/// refreshed" is one question instead of a side-by-side read.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct BenchmarkDefinitionDifference {
    /// The stored suite's task names the current template does not have.
    pub removed_tasks: Vec<String>,
    /// The current template's task names the stored suite lacks.
    pub added_tasks: Vec<String>,
    /// The tasks in both whose scoring rules differ.
    pub changed_rules: Vec<BenchmarkRuleChange>,
}

impl BenchmarkDefinitionDifference {
    /// Whether the two definitions differ at all — an empty difference is
    /// no difference, and the report carries nothing for it.
    pub fn is_empty(&self) -> bool {
        self.removed_tasks.is_empty()
            && self.added_tasks.is_empty()
            && self.changed_rules.is_empty()
    }
}

/// One scoring rule that differs between a stored suite and the repo's
/// built-in template.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BenchmarkRuleChange {
    /// The task the rule belongs to.
    pub task: String,
    /// The scoring-rule key that changed.
    pub rule: String,
    /// The stored suite's value for the rule (a plain string unquoted; an
    /// absent rule reads "(absent)").
    pub before: String,
    /// The current template's value for the rule.
    pub after: String,
}

/// One task's cost inside a suite: the cells that ran, the tokens they
/// spent, the calls they made and how long they took.
///
/// A suite whose pass rate cannot separate two models is still separated by
/// what it cost to run them: the free-tier ladder's cost column is the
/// signal a saturated suite still gives, and a report that names only the
/// pass rate hides it.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct BenchmarkTaskCost {
    /// The task's id (`suite:task`).
    pub task_id: String,
    /// The cells that ran in the window.
    pub cells: usize,
    /// The tokens the cells spent.
    pub total_tokens: u64,
    /// The tool calls the cells made.
    pub tool_calls: u64,
    /// The wall time the cells took.
    pub duration_ms: u64,
    /// The cells' frozen `estimated_cost_usd` (priced cells only).
    pub cost_usd: f64,
    /// The cells that produced a model verdict — the denominator the
    /// verdict-scoped pass rate uses, so a task's row says the same thing
    /// the suite's does.
    pub verdict_cells: usize,
    /// The cells that passed.
    pub passed_cells: usize,
    /// The turns the deepest cell worked. The receipt's counter includes
    /// the loop's recovery turn, so a cell that ran past its cap is
    /// counted without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turns_used: Option<u32>,
    /// The task's turn budget (`max_iterations`) as the run's own
    /// definition snapshot recorded it. A verdict without the budget that
    /// produced it is half a verdict: the same corpus and the same
    /// pattern pass at twelve turns and fail at six.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_cap: Option<u32>,
    /// A cell of this task ran past its cap: the loop's recovery turn
    /// produced the answer, so the budget — not only the model — decided
    /// the cell.
    #[serde(default)]
    pub cut_short: bool,
}

/// A cell whose answer did not say what the task wanted, with the reason.
///
/// The reason carries both halves: what the task expected, and the answer
/// that came back. A mismatch is the commonest verdict in a benchmark and
/// the least legible — "response missing 'ERR_LINES=37'" says what was
/// wanted, and the answer that came back is the other half of the story.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct BenchmarkCellMismatch {
    /// The task's id (`suite:task`).
    pub task_id: String,
    /// The content rule that failed (`expected_contains` and its forms).
    pub rule: String,
    /// The reason: what was wanted, and the answer that came back.
    pub detail: String,
}

/// One suite's calibration view: did the suite measure the model at all,
/// and what band does its verdict pass rate land in?
///
/// The counts come from the attribution every cell records
/// (`scoring_details.failure_origin`): `verdict_cells` produced a model
/// verdict, `harness_blocked` cells could not be executed, `timed_out`
/// cells ran past their deadline, and `unattributed` cells are rows
/// written before the attribution existed.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BenchmarkSuiteHealth {
    pub benchmark_id: String,
    /// Every scored task cell the suite produced in the window. A cell
    /// awaiting a human verdict is not a measurement yet and is left out.
    pub cells: usize,
    /// Cells that produced a model verdict.
    pub verdict_cells: usize,
    /// Cells the harness could not execute.
    pub harness_blocked: usize,
    /// Cells that ran past their deadline.
    pub timed_out: usize,
    /// Cells with no recorded attribution (rows written before the marker).
    pub unattributed: usize,
    /// Cells that passed.
    pub passed: usize,
    /// `passed / cells` over every cell — the headline pass rate.
    pub pass_rate: f64,
    /// `passed / verdict_cells` over the cells that measured the model.
    /// `None` when no cell produced a model verdict.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict_pass_rate: Option<f64>,
    /// The calibration band: `signal`, `dead`, `floor`, `saturated` or
    /// `unranked` (no cell measured the model, so the suite ranks nothing).
    /// The thresholds are the exported `BAND_*` constants, and the prose
    /// that states them is `shared::api::band_summary()` — one definition,
    /// quoted by the report, the tool prompt and the runtime contracts.
    pub band: String,
    /// Failed cells with no failure category.
    pub blank_categories: usize,
    /// Sum of the cells' frozen `estimated_cost_usd` (priced cells only).
    pub cost_usd: f64,
    /// Tasks every measured agent failed (`floor`): they measure nothing —
    /// no model passes them, so they rank no one. Empty when no cell
    /// produced a model verdict, because a task nobody was asked about is
    /// not a dead task.
    #[serde(default)]
    pub dead_tasks: Vec<String>,
    /// Tasks every measured agent passed (`ceiling`): they cannot separate
    /// the models, so they rank no one either.
    #[serde(default)]
    pub saturated_tasks: Vec<String>,
    /// Tasks the measured agents disagreed on — the ones that discriminate.
    pub discriminating_tasks: usize,
    /// Tasks fewer than two agents measured: not classifiable yet.
    pub unclassified_tasks: usize,
    /// The oldest definition version the window's cells were measured
    /// against — the conservative answer to "are these numbers
    /// comparable?". `None` when the runs carry no version.
    #[serde(default)]
    pub oldest_definition_version: Option<i64>,
    /// The stored suite's version now. A definition is immutable once runs
    /// exist, so a stored suite can sit far behind the repo's built-in one
    /// while the numbers keep describing the old one.
    #[serde(default)]
    pub current_definition_version: Option<i64>,
    /// The repo's built-in template version for this suite, when it has one.
    #[serde(default)]
    pub builtin_definition_version: Option<i64>,
    /// The scoring rules that decided the suite's model-failed cells, with
    /// the number of cells each rule failed — the breakdown that answers
    /// "which rule does this model keep missing?". Empty when no failed
    /// cell carries a named rule (rows written before the rule names were
    /// recorded).
    #[serde(default)]
    pub failed_rule_counts: Vec<BenchmarkRuleFailure>,
    /// What each task of the suite cost in the window, dearest first: the
    /// cells that ran, their tokens, their calls and their time. A suite
    /// whose pass rate separates nobody is still separated by what it cost
    /// to run the models on it — the free-tier ladder's cost column is the
    /// signal its saturated pass rate is not.
    #[serde(default)]
    pub task_costs: Vec<BenchmarkTaskCost>,
    /// The cells that measured the model and failed: the denominator the
    /// rule breakdown speaks for.
    pub model_failed_cells: usize,
    /// Of those, the cells that carry a named rule. `named_rule_cells` of
    /// `model_failed_cells` — the rest are rows written before the rule
    /// names were recorded, and the view never guesses a rule it did not
    /// observe fail.
    pub named_rule_cells: usize,
    /// The causes of the failed tool calls in the suite's failed cells —
    /// the breakdown that answers "was this failure my model's or my
    /// setup's?". Empty when no failed cell carries a recorded cause (rows
    /// written before the causes were recorded).
    #[serde(default)]
    pub tool_failure_causes: Vec<BenchmarkToolFailureCause>,
    /// The cells whose answer did not say what the task wanted, with the
    /// reason — which carries what the model answered. A mismatch is the
    /// commonest verdict in a benchmark and the least legible: the report
    /// that says only "response missing X" leaves the operator opening a
    /// receipt by hand to learn what came back.
    #[serde(default)]
    pub mismatched_cells: Vec<BenchmarkCellMismatch>,
    /// The most recent harness-blocked cell's failure reason in the window:
    /// the harness's own words ("pier exited with … ; harness output: …").
    /// `None` when no cell in the window was blocked by the harness — a
    /// count of blocked cells says how many; this says why.
    #[serde(default)]
    pub harness_failure_reason: Option<String>,
    /// What changed between the stored suite and the repo's built-in
    /// template — the tasks the built-in replaced and the graders that
    /// moved. `None` when the two agree (or when the repo ships no
    /// template for the suite).
    #[serde(default)]
    pub definition_difference: Option<BenchmarkDefinitionDifference>,
}

/// The full analytics report the chat-side `benchmark_query` tool returns in
/// report mode (both `group_by` and `metric` omitted): the dashboard's
/// aggregate bundle — score-over-time trend, model leaderboard,
/// failure-category breakdown, token usage — plus per-benchmark model
/// comparisons and the per-suite calibration view. Built from the same pure
/// `benchmarks` aggregates the gateway's analytics endpoints and the desktop
/// Analytics tab render.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkReport {
    /// Score-over-time, terminal runs oldest-first.
    pub trend: Vec<AnalyticsTrendPoint>,
    /// Per-model aggregates sorted by descending avg score.
    pub leaderboard: Vec<AnalyticsLeaderboardRow>,
    /// Failure-category counts sorted by descending count.
    pub failures: Vec<AnalyticsFailureSlice>,
    /// Token usage per run (terminal runs only), most tokens first.
    pub tokens: Vec<AnalyticsTokenBar>,
    /// Per-benchmark model pass-rate comparisons.
    pub model_comparisons: Vec<BenchmarkModelComparison>,
    /// Per-suite calibration view: which suites measured the model, and the
    /// band their verdict pass rate lands in. The suites that rank nothing
    /// are named here, so "how did the benchmark do?" answers itself.
    #[serde(default)]
    pub suite_health: Vec<BenchmarkSuiteHealth>,
    /// How many runs fed the aggregates.
    pub run_count: usize,
    /// How many task runs fed the aggregates.
    pub task_run_count: usize,
}

// ---------------------------------------------------------------------------
// Interactive run analytics
// ---------------------------------------------------------------------------

/// `GET /api/v1/agent-analytics` query. The limit is the recent run window
/// used for the dashboard; the aggregation keeps every durable child event in
/// that window so retries and tool activity are not lost.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AgentAnalyticsQuery {
    #[serde(default)]
    pub limit: Option<usize>,
}

/// A model/profile slice in interactive-run analytics.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentAnalyticsModelRow {
    pub agent: Option<String>,
    pub model: String,
    pub run_count: usize,
    pub successful_runs: usize,
    pub failed_runs: usize,
    /// Cancelled/interrupted runs for this model — terminal but not failures.
    pub cancelled_runs: usize,
    /// Runs for this model still in flight — no outcome yet, so neither a
    /// success nor a failure. The row's buckets must add up to its
    /// `run_count`, so the in-flight runs need a bucket of their own.
    #[serde(default)]
    pub active_runs: usize,
    pub total_tokens: u64,
    pub reported_reasoning_tokens: u64,
    /// Whether every one of this model's runs reported a complete
    /// reasoning count. A false here means the reported total covers only
    /// part of the model's reasoning.
    pub reasoning_tokens_complete: bool,
    /// This model's runs whose provider reported a complete reasoning
    /// count. The reported-reasoning total covers only these runs — a run
    /// whose provider never sent the field contributes a partial count,
    /// not a measurement. `None` when the payload predates the counter.
    #[serde(default)]
    pub reasoning_complete_runs: Option<usize>,
    pub estimated_reasoning_tokens: u64,
    /// The provenance fold over this model's runs: "provider_reported",
    /// "provider_components", "unknown" (the provider never reported usage)
    /// or "mixed".
    pub usage_source: String,
    /// This model's runs whose provider reported usage. The token total
    /// covers only these runs — a run whose provider never sent the
    /// terminal usage chunk contributes a zero, not a measurement. `None`
    /// when the payload predates the counter.
    #[serde(default)]
    pub usage_reported_runs: Option<usize>,
    pub total_tool_calls: usize,
    pub retry_events: usize,
    /// Provider HTTP retries, or `None` when one or more turns in the run did
    /// not expose attempt metadata. This is distinct from `retry_events`.
    pub provider_retry_count: Option<usize>,
    pub average_duration_ms: f64,
    /// This model's provider response-time distribution, or `None` when no
    /// step on this model carried a measured first token — surfaces render
    /// "n/a", never a fabricated zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_latency: Option<ProviderLatencyStats>,
}

/// A channel slice, such as chat, consult, or swarm.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentAnalyticsSlice {
    pub key: String,
    pub run_count: usize,
    pub total_tokens: u64,
    /// This slice's runs whose provider reported usage. The token total
    /// covers only these runs — a run whose provider never sent the
    /// terminal usage chunk contributes a zero, not a measurement. `None`
    /// when the payload predates the counter.
    #[serde(default)]
    pub usage_reported_runs: Option<usize>,
    pub retry_events: usize,
    /// Provider HTTP retries; `None` means the slice is not fully observed.
    pub provider_retry_count: Option<usize>,
}

/// A durable event slice. Event names are kept intact so the dashboard can
/// distinguish empty-response retries, tool-argument retries, recovery nudges,
/// consult activity, and future event families without a schema migration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentAnalyticsEventRow {
    pub name: String,
    pub count: usize,
    pub run_count: usize,
}

/// Provider response-time telemetry rolled up from per-step stream timings
/// (request → first token, connect window, decode window). Every figure is
/// coverage-gated: a step without a measured first token (whole-turn
/// responses, rows written before v83) is excluded from the distributions,
/// never counted as 0 ms — read `steps_measured` / `decode_steps` before
/// presenting any number as a measurement.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProviderLatencyStats {
    /// Steps observed in the window, measured or not.
    pub steps: usize,
    /// Steps carrying a first-token measurement — the latency distributions'
    /// basis. `0` means "unmeasured", not "instant".
    pub steps_measured: usize,
    /// Mean request → first streamed token (ms) over measured steps.
    pub first_token_avg_ms: f64,
    /// Median request → first streamed token (ms), nearest-rank.
    pub first_token_p50_ms: f64,
    /// p95 request → first streamed token (ms), nearest-rank.
    pub first_token_p95_ms: f64,
    /// Worst observed request → first streamed token (ms).
    pub first_token_max_ms: f64,
    /// Mean connect + pre-stream retry ladder (ms) over steps that measured
    /// it — the phase before the first token arrives.
    pub stream_open_avg_ms: f64,
    /// p95 connect + pre-stream retry ladder (ms), nearest-rank.
    pub stream_open_p95_ms: f64,
    /// Sustained decode throughput: completion tokens ÷ decode seconds across
    /// `decode_steps`. `None` when no step measured a decode window — the
    /// absence of a measurement, never a measured zero. A reader that
    /// forgets the difference renders "0 tok/s" for a cohort nobody timed.
    pub decode_tokens_per_second: Option<f64>,
    /// Steps with a non-zero decode window feeding the throughput figure.
    pub decode_steps: usize,
    /// Steps that measured a decode window but whose usage was never counted.
    /// They join no rate (a zero numerator over a real window is a fabricated
    /// speed), and their count is the absence a surface names when there is
    /// no rate at all.
    pub usage_less_steps: usize,
}

/// One recent interactive run with its durable telemetry rolled up.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentAnalyticsRunRow {
    pub run_id: String,
    /// The session (thread) the run executed in, so surfaces can attribute the
    /// run to a named conversation instead of the opaque run id.
    pub session_id: String,
    /// The session's operator-visible title, when the session exists and has
    /// one — `None` for untitled sessions, missing sessions (deleted since the
    /// run), and embedded stores without SQLite.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_title: Option<String>,
    pub channel: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_agent: Option<String>,
    pub status: String,
    /// Whether the agent itself lost this run — the runtime's own
    /// classification, the same one the aggregate's `failed_runs` counts.
    /// A surface that classifies statuses on its own disagrees with the
    /// success rate the moment a status it does not know arrives.
    #[serde(default)]
    pub failed: bool,
    pub started_at: chrono::DateTime<chrono::Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<chrono::DateTime<chrono::Utc>>,
    pub duration_ms: Option<i64>,
    pub total_tool_calls: usize,
    pub prompt_tokens: usize,
    pub completion_tokens: usize,
    pub total_tokens: usize,
    pub retry_events: usize,
    pub recovery_events: usize,
    pub reported_reasoning_tokens: u64,
    pub reasoning_tokens_complete: bool,
    pub estimated_reasoning_tokens: u64,
    pub usage_source: String,
    /// Provider HTTP retries, when the run's attempts were fully observed.
    pub provider_retry_count: Option<usize>,
}

/// Rich analytics for the interactive agent surface. Benchmark quality
/// remains under `/api/v1/benchmark-analytics`; this companion dataset makes
/// ordinary chat, Consult, and Swarm runs measurable without pretending they
/// are benchmark score rows.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentAnalytics {
    pub run_count: usize,
    pub successful_runs: usize,
    pub failed_runs: usize,
    /// Runs cancelled by the operator or interrupted by a crash — terminal,
    /// but NOT a model failure. Kept distinct from `failed_runs` so surfaces
    /// can show "cancelled/interrupted" instead of labeling them failed
    /// (the schema's own contract: `30_agent_runs.sql` marks interrupted
    /// "distinct from a genuine 'failed' run").
    pub cancelled_runs: usize,
    pub active_runs: usize,
    pub total_prompt_tokens: u64,
    pub total_completion_tokens: u64,
    pub total_tokens: u64,
    pub total_tool_calls: usize,
    pub retry_events: usize,
    pub recovery_events: usize,
    /// Sum of explicit provider reasoning counts. This is partial when a run
    /// did not expose reasoning counts; see `reported_reasoning_complete_runs`.
    pub reported_reasoning_tokens: u64,
    pub reported_reasoning_complete_runs: usize,
    /// chars/4 estimate of visible provider-emitted reasoning text only.
    pub estimated_reasoning_tokens: u64,
    /// The window's runs whose provider reported usage. The token totals
    /// cover only these runs: a run whose provider never sent the terminal
    /// usage chunk contributes a zero, not a measurement, so a total that
    /// reads over more runs than this is a partial bill. `None` when the
    /// payload predates the counter.
    #[serde(default)]
    pub usage_reported_runs: Option<usize>,
    /// Provider HTTP retries observed on successful provider responses. This
    /// aggregate is partial when `provider_retry_complete_runs < run_count`.
    pub provider_retry_count: usize,
    /// Number of runs whose provider retry count was fully observed. The
    /// aggregate retry total is partial whenever this is below `run_count`.
    pub provider_retry_complete_runs: usize,
    pub average_duration_ms: f64,
    pub p95_duration_ms: f64,
    /// Provider response-time distributions (first token, connect, decode
    /// throughput) over the window's steps. Present on every aggregate;
    /// `steps_measured == 0` marks the figures unmeasured.
    #[serde(default)]
    pub provider_latency: ProviderLatencyStats,
    pub models: Vec<AgentAnalyticsModelRow>,
    pub channels: Vec<AgentAnalyticsSlice>,
    pub events: Vec<AgentAnalyticsEventRow>,
    pub recent_runs: Vec<AgentAnalyticsRunRow>,
}

// ---------------------------------------------------------------------------
// Usage stats (operator spend rollup)
// ---------------------------------------------------------------------------

/// `GET /api/v1/usage-stats` query. Both bounds are inclusive UTC calendar
/// dates (`YYYY-MM-DD`); `None` is unbounded on that side.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct UsageStatsQuery {
    pub since: Option<String>,
    pub until: Option<String>,
}

/// One model's contribution to a surface's usage totals. The cache quad keeps
/// the per-session `session_stats` semantics: the hit rate is coverage-gated
/// — `Some` only when at least one provider call on this model reported a
/// breakdown, `None` renders "n/a", and a reported zero is a measured 0%.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UsageModelRow {
    pub model: String,
    pub run_count: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    pub cached_tokens: u64,
    pub cache_write_tokens: u64,
    pub cache_miss_tokens: u64,
    /// LLM calls whose usage carried a provider-reported cache breakdown.
    pub cache_reported_calls: u64,
    /// cached ÷ prompt in basis points (0–10000), coverage-gated: `Some` only
    /// when at least one provider call on this model reported a breakdown AND
    /// the cached total fits inside the prompt (see
    /// [`cache_hit_rate_bps`]). `None` renders "n/a".
    pub cache_hit_rate_bps: Option<u16>,
    /// Estimated USD for this model's rows at the resolved list price
    /// (read-time pricing: `[cost]` override → catalog). `None` = the model
    /// is unpriced — surfaces render "unknown", never a zero.
    #[serde(default)]
    pub estimated_cost_usd: Option<f64>,
}

/// Usage totals for one surface (interactive or benchmark), with the per-model
/// breakdown. All-time unless the query windowed the request.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SurfaceUsage {
    /// Interactive surface: terminal run count. Benchmark surface: terminal
    /// task-cell count (task × target executions), not benchmark runs.
    pub run_count: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    pub cached_tokens: u64,
    pub cache_write_tokens: u64,
    pub cache_miss_tokens: u64,
    pub cache_reported_calls: u64,
    /// cached ÷ prompt in basis points (0–10000), coverage-gated: `Some` only
    /// when at least one provider call on this surface reported a breakdown
    /// AND the cached total fits inside the prompt (see
    /// [`cache_hit_rate_bps`]). `None` renders "n/a", never a faked 0% or a
    /// clamped 100%.
    pub cache_hit_rate_bps: Option<u16>,
    /// Terminal-run counts by status (interactive surface only; the benchmark
    /// surface leaves this empty). Failed/interrupted runs' tokens count in
    /// the totals — they were really burned — so this disclosure keeps a
    /// total from being misread as "successful spend".
    #[serde(default)]
    pub runs_by_status: std::collections::BTreeMap<String, u64>,
    /// Sum over PRICED model rows only. Always paired with
    /// `unpriced_tokens`: a nonzero remainder means this figure is a floor,
    /// not a total — surfaces must disclose both together.
    #[serde(default)]
    pub estimated_cost_usd: f64,
    /// Tokens belonging to models with no resolved price. Quantifies what
    /// `estimated_cost_usd` could not see — "0 unpriced" makes the sum
    /// complete; anything else renders the priced figure as a floor.
    #[serde(default)]
    pub unpriced_tokens: u64,
    /// Per-model rows sorted by descending total tokens.
    pub models: Vec<UsageModelRow>,
    /// Benchmark surface only: the most recent terminal runs' own spend —
    /// run identity (operator label, else the raw id), suite name, cells,
    /// tokens, cost, and terminal recency — so the surface answers "which
    /// run spent it", not just which model. Empty on the interactive
    /// surface (whose run rows live in agent-analytics).
    #[serde(default)]
    pub recent_runs: Vec<UsageBenchmarkRunRow>,
}

/// One terminal benchmark run's own spend row (the benchmark surface's
/// recent-runs list). A run's cells may span models, so `cost_usd` sums the
/// cells' stored estimates and stays `None` when nothing resolved a price —
/// `—`, never a faked `$0.00`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UsageBenchmarkRunRow {
    pub run_id: String,
    /// The operator's label, else `None` (the client falls back to the raw
    /// run id — the shared run identity).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub benchmark_id: String,
    /// The suite's name from the definitions table; absent when the
    /// definition has been deleted (the client falls back to the id).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub benchmark_name: Option<String>,
    pub cells: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    /// Sum of the cells' stored cost estimates; `None` when nothing on the
    /// run resolved a price.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    /// Terminal time (finished_at, else updated_at), RFC3339.
    pub finished_at: String,
}

/// One active UTC day's contribution to both surfaces — the row behind the
/// daily-activity calendar. The desktop renders missing days as empty.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UsageDay {
    /// UTC calendar date, `YYYY-MM-DD`.
    pub date: String,
    pub interactive_runs: u64,
    pub interactive_tokens: u64,
    /// Benchmark task cells on this day (not benchmark runs).
    pub benchmark_runs: u64,
    pub benchmark_tokens: u64,
}

/// The operator usage-stats rollup (`GET /api/v1/usage-stats`): how much the
/// operator actually spent across the interactive surface (chat / coding
/// agent / consult / swarm) and the benchmark surface, per model, with the
/// user-level cache-hit ratio (coverage-honest) and the day-bucketed activity
/// series behind a GitHub-style calendar. Deliberately a sibling of
/// `agent-analytics` — that is run-quality telemetry, this is operator spend.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UsageStats {
    /// Inclusive UTC date bounds actually applied; `None` = unbounded.
    pub since: Option<String>,
    pub until: Option<String>,
    pub interactive: SurfaceUsage,
    pub benchmark: SurfaceUsage,
    /// One entry per active UTC day (either surface), ascending by date.
    pub days: Vec<UsageDay>,
    /// Endpoint-resolved interactive spend: one row per (inference provider
    /// host, model), attributed through the run's serving profile's
    /// connection — never through the model string. Empty on a store or
    /// payload that predates the field.
    #[serde(default)]
    pub providers: Vec<UsageProviderRow>,
    /// Rolling-window peaks of counted model turns over the interactive
    /// surface (the plan-sizing numbers: how many requests / tokens any
    /// 1-hour, 5-hour and 24-hour window carried). `None` when no step
    /// carried a parseable timestamp.
    #[serde(default)]
    pub peaks: Option<UsagePeaks>,
}

/// One (inference provider, model) row of the endpoint-resolved usage
/// rollup. `provider` is the endpoint host's label ("OpenRouter", "Z.ai",
/// "DeepSeek", "OpenCode", "ChatGPT", "Local" or the bare host); `host` is
/// the bare endpoint host, `None` when the serving profile was deleted after
/// the run (the row then carries the run's model under the label
/// "(profile removed)"). `uncached_input_tokens` is prompt minus cached,
/// floored at zero. Percentages are for the client to derive from the rows.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UsageProviderRow {
    pub provider: String,
    pub host: Option<String>,
    pub model: String,
    pub runs: u64,
    pub completed_runs: u64,
    /// Sum of provider-reported HTTP attempts over runs that reported them.
    pub attempts: u64,
    /// Runs that reported an attempt count; zero means `attempts` is
    /// unmeasured, not zero.
    pub attempts_reported_runs: u64,
    pub prompt_tokens: u64,
    pub uncached_input_tokens: u64,
    pub cached_input_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
}

/// The rolling-window peaks of counted model turns: for each window length,
/// the most requests any window of that length held and — independently —
/// the most tokens any window held, with the UTC instant each peak window
/// ended. Request and token peaks are separate windows on purpose: the busiest
/// request window is rarely the biggest-token one.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UsagePeaks {
    /// Window length in seconds: 3600, 18000, 86400.
    pub windows: Vec<UsagePeakWindow>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UsagePeakWindow {
    pub seconds: u64,
    pub max_requests: u64,
    pub max_requests_window_end: String,
    pub max_tokens: u64,
    pub max_tokens_window_end: String,
}

/// The cache-hit rate both usage surfaces report, as basis points of the
/// prompt it was measured against — the single definition behind
/// `UsageModelRow::cache_hit_rate_bps` / `SurfaceUsage::cache_hit_rate_bps`
/// and the per-session `session_stats` figure, so the surfaces cannot
/// disagree.
///
/// `None` (renders "n/a") in two cases that are both *not* a measured zero:
/// no prompt to divide by or no provider call reported a breakdown, and —
/// because a cache hit is a subset of the prompt — a cached total that does
/// not fit inside its prompt. The last case means the stored row sums two
/// different call sets (`agent_runs.cached_input_tokens` must never exceed
/// `prompt_tokens`; the startup repair enforces that), and a rate computed
/// from it would read above 100%: reporting "n/a" states that the numbers
/// disagree instead of clamping them into a fabricated 100%.
pub fn cache_hit_rate_bps(cached: u64, prompt: u64, reported_calls: u64) -> Option<u16> {
    (prompt > 0 && reported_calls > 0 && cached <= prompt)
        .then(|| (cached.saturating_mul(10_000) / prompt) as u16)
}

/// The decode-throughput rate (completion tokens per second) a usage surface
/// reports, measured over the steps that carried a real decode window — the
/// single definition behind the per-session `session_stats` figure and every
/// reader of it (the `/stats` surfaces and the Context float's usage line).
///
/// `None` (renders "n/a") when nothing was measured: a provider that answers
/// the whole turn at once (no observable chunk boundaries), a row predating
/// the timing columns, and a zero-length window all leave `measured_steps`
/// and `decode_ms` at zero. That is not 0 tok/s — a rate there would invent
/// the speed of a response nobody timed. Numerator and denominator both come
/// from the measured cohort, so a partially measured session's rate describes
/// the part it covers, which is why callers disclose the coverage counts.
///
/// The caller's cohort must be the one [`usage_counted`] describes: a step
/// whose usage was never counted carries a zero token count, and a zero
/// numerator over a real window is a fabricated speed, not a slow one. The
/// aggregate this backs (`session_decode_totals`) applies the same rule in
/// SQL, so the two figures describe the same cohort.
pub fn decode_tokens_per_second(
    decode_tokens: u64,
    decode_ms: u64,
    measured_steps: u64,
) -> Option<f64> {
    (measured_steps > 0 && decode_ms > 0)
        .then(|| decode_tokens as f64 / (decode_ms as f64 / 1000.0))
}

/// Whether a step's usage was actually counted, from its usage provenance
/// (`provider_reported` | `provider_components` | `unknown`).
///
/// The one rule for "this call's tokens are a real count": a step whose
/// provider never sent the terminal usage chunk persists `unknown` and a
/// ZERO token count, and a zero numerator over a real decode window is a
/// fabricated speed. Such a step cannot join a rate's cohort.
///
/// The SQL aggregate (`session_decode_totals`) spells the same rule as
/// `usage_source != 'unknown'` — SQL blocks are text, so the two spellings
/// live side by side and this function is the named one.
pub fn usage_counted(usage_source: &str) -> bool {
    usage_source != "unknown"
}

// ---------------------------------------------------------------------------
// Skills
// ---------------------------------------------------------------------------

/// `POST /api/v1/skills/import` body. `path` is an absolute or
/// workspace-relative directory to scan for skill packages.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ImportSkillsRequest {
    pub path: std::path::PathBuf,
    #[serde(default)]
    pub force: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A rate exists only when the cached total fits inside the prompt it was
    /// measured against: a cache hit is a subset of the prompt, so a row
    /// summing more cached than prompt tokens (two different call sets) has no
    /// computable rate — "n/a", never a clamped, fabricated 100%.
    #[test]
    fn cache_hit_rate_is_absent_when_the_stored_sets_disagree() {
        assert_eq!(cache_hit_rate_bps(0, 0, 3), None, "no prompt to divide by");
        assert_eq!(
            cache_hit_rate_bps(50, 100, 0),
            None,
            "no breakdown reported"
        );
        assert_eq!(cache_hit_rate_bps(150, 100, 2), None, "cached over prompt");
        assert_eq!(cache_hit_rate_bps(0, 100, 1), Some(0), "a measured zero");
        assert_eq!(cache_hit_rate_bps(100, 100, 1), Some(10_000), "a full hit");
        assert_eq!(cache_hit_rate_bps(987, 1000, 3), Some(9870));
    }

    /// The rate a usage surface reports is measured over the steps that
    /// carried a real window: an unmeasured cohort yields no rate at all,
    /// because 0 tok/s would claim a response was timed when it was not.
    #[test]
    fn decode_throughput_needs_a_measured_cohort() {
        assert_eq!(
            decode_tokens_per_second(0, 0, 0),
            None,
            "nothing measured at all"
        );
        assert_eq!(
            decode_tokens_per_second(500, 5_000, 0),
            None,
            "window and tokens without a measured step"
        );
        assert_eq!(
            decode_tokens_per_second(500, 0, 2),
            None,
            "a zero-length window has no throughput meaning"
        );
        // 1200 completion tokens over 24s → 50 tok/s.
        assert_eq!(decode_tokens_per_second(1_200, 24_000, 3), Some(50.0));
    }

    #[test]
    fn plan_mode_request_round_trips() {
        // `true` enables plan mode; `null`/absent clears it (mirrors the other
        // bool override requests). The desktop's setPlanMode sends
        // `{ plan_mode: true }` to enable and `{ plan_mode: null }` to clear.
        let enable: SessionPlanModeRequest =
            serde_json::from_value(serde_json::json!({ "plan_mode": true })).unwrap();
        assert_eq!(enable.plan_mode, Some(true));
        let clear: SessionPlanModeRequest =
            serde_json::from_value(serde_json::json!({ "plan_mode": null })).unwrap();
        assert_eq!(clear.plan_mode, None);

        // A bare `{}` defaults to None (clears), matching the serde default.
        let empty: SessionPlanModeRequest = serde_json::from_value(serde_json::json!({})).unwrap();
        assert_eq!(empty.plan_mode, None);
    }

    #[test]
    fn swarm_tools_request_round_trips() {
        // `true` admits the swarm tools into the session surface; `null`/absent
        // holds them out (the default).
        let enable: SessionSwarmToolsRequest =
            serde_json::from_value(serde_json::json!({ "swarm_tools": true })).unwrap();
        assert_eq!(enable.swarm_tools, Some(true));
        let clear: SessionSwarmToolsRequest =
            serde_json::from_value(serde_json::json!({ "swarm_tools": null })).unwrap();
        assert_eq!(clear.swarm_tools, None);
        let empty: SessionSwarmToolsRequest =
            serde_json::from_value(serde_json::json!({})).unwrap();
        assert_eq!(empty.swarm_tools, None);
    }

    #[test]
    fn benchmark_run_request_rejects_unknown_fields() {
        // A stale/misspelled field (e.g. the pre-`agents` name `targets`) must
        // fail loudly — silently ignoring it would queue a run against the
        // Default agent and corrupt the measurement.
        let err = serde_json::from_value::<CreateBenchmarkRunRequest>(
            serde_json::json!({ "targets": ["ds_v4_pro"], "samples": 1 }),
        )
        .unwrap_err();
        assert!(err.to_string().contains("unknown field `targets`"));

        // The canonical body still parses.
        let parsed: CreateBenchmarkRunRequest = serde_json::from_value(serde_json::json!({
            "agents": ["ds_v4_pro"],
            "samples": 1,
            "temperature": 0.0,
            "max_turns": 4,
            "reasoning_effort": "high"
        }))
        .unwrap();
        assert_eq!(parsed.agents, vec!["ds_v4_pro".to_string()]);
        assert_eq!(parsed.samples, Some(1));
        assert_eq!(parsed.reasoning_effort.as_deref(), Some("high"));
    }

    #[test]
    fn session_override_requests_reject_wrong_keys() {
        // `PATCH /sessions/:id/sandbox` with `{"sandbox": ...}`
        // (the real key is `sandbox_mode`) silently no-oped and answered
        // `updated: true` — a success shape for a write that didn't happen.
        // Every per-session override request now denies unknown fields so a
        // wrong key fails loudly at the parse boundary, naming the field.
        let err = serde_json::from_value::<SessionSandboxModeRequest>(
            serde_json::json!({ "sandbox": "full-access" }),
        )
        .unwrap_err();
        assert!(err.to_string().contains("unknown field `sandbox`"), "{err}");

        // The same class of mistake on a sibling route.
        let err = serde_json::from_value::<SessionApprovalPolicyRequest>(
            serde_json::json!({ "approval-policy": "unattended" }),
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("unknown field `approval-policy`"),
            "{err}"
        );

        // Clearing semantics survive: the canonical key with `null` (and a
        // bare `{}`) still parses to None.
        let clear: SessionSandboxModeRequest =
            serde_json::from_value(serde_json::json!({ "sandbox_mode": null })).unwrap();
        assert_eq!(clear.sandbox_mode, None);
        let empty: SessionSandboxModeRequest =
            serde_json::from_value(serde_json::json!({})).unwrap();
        assert_eq!(empty.sandbox_mode, None);

        // The agent route's `agent_id` alias keeps working (the UI sends it).
        let aliased: SessionAgentRequest =
            serde_json::from_value(serde_json::json!({ "agent_id": "local" })).unwrap();
        assert_eq!(aliased.agent.as_deref(), Some("local"));
    }

    #[test]
    fn send_message_aliases_agent_id_and_defaults_empty() {
        // A bare `{}` should deserialize cleanly into the message body.
        let empty: SendMessageRequest = serde_json::from_value(serde_json::json!({})).unwrap();
        assert!(empty.attachments.is_empty());
        assert!(empty.attachment_paths.is_empty());
        assert!(empty.message.is_empty());
        assert!(empty.edit_message_index.is_none());

        let body = serde_json::json!({
            "message": "hi",
            "agent_id": "cloud",
            "edit_message_index": 2,
            "attachments": [{ "path": "a.png" }]
        });
        let parsed: SendMessageRequest = serde_json::from_value(body).unwrap();
        assert_eq!(parsed.message, "hi");
        assert_eq!(parsed.agent.as_deref(), Some("cloud"));
        assert_eq!(parsed.attachments.len(), 1);
        assert_eq!(parsed.attachments[0].path, "a.png");
        assert_eq!(parsed.edit_message_index, Some(2));
    }

    #[test]
    fn analytics_rows_roundtrip() {
        // Promoted analytics types must deserialize from their own serialized
        // form — confirms the Deserialize derive is wired (these were
        // Serialize-only before promotion).
        let trend = AnalyticsTrendPoint {
            run_id: "r1".into(),
            benchmark_id: "b1".into(),
            label: None,
            target_agent: "local".into(),
            started_at: chrono::Utc::now(),
            score: 0.75,
            ci_low: Some(0.4),
            ci_high: Some(0.9),
            samples: Some(3),
            definition_version: Some(7),
        };
        let json = serde_json::to_value(&trend).unwrap();
        // The uncertainty fields are optional: a point without them must still
        // round-trip (old run rows / forward compat).
        assert!(json.get("ci_low").is_some());
        assert_eq!(json.get("samples").and_then(|v| v.as_u64()), Some(3));
        assert_eq!(
            json.get("definition_version").and_then(|v| v.as_i64()),
            Some(7)
        );
        let back: AnalyticsTrendPoint = serde_json::from_value(json).unwrap();
        assert!((back.score - 0.75).abs() < f64::EPSILON);
        assert_eq!(back.samples, Some(3));
        assert_eq!(back.definition_version, Some(7));
        let bare: AnalyticsTrendPoint = serde_json::from_value(serde_json::json!({
            "run_id": "r1",
            "benchmark_id": "b1",
            "target_agent": "local",
            "started_at": chrono::Utc::now(),
            "score": 0.5,
        }))
        .unwrap();
        assert!(bare.ci_low.is_none() && bare.samples.is_none());
    }
}
