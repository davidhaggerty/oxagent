//! Memory storage system for OxAgent and the OxAgent runtime.
//! Provides persistent SQLite-backed storage for conversation history and session metadata.
//!
//! Storage features:
//! - SQLite persistence with schema migrations
//! - Incremental persistence for live runtime updates
//! - Session expiry and history pruning
//! - Storage compaction utility for aggressive footprint reduction

mod agent_runs;
mod benchmarks;
mod canvas;
mod catalogs;
mod devices;
mod goal;
mod history;
pub mod prompt_assets;
mod push_subscriptions;
pub mod recovery_profiles;
pub mod retention;
mod router_runs;
mod session_records;
pub mod sqlite;
pub mod storage_compaction;
mod usage;

pub use prompt_assets::PromptAssetInput;
pub use query::{rollup, rollup_names, run_rollup, Rollup, ROLLUPS};
pub use sqlite::RouterDecisionSearchHit;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::task::spawn_blocking;
use tracing::{debug, warn};

pub use shared::types::{
    AgentCommandApproval, AgentCommandApprovalStatus, AttachmentKind, ChecklistItem,
    ChecklistStatus, ContextCheckpoint, ContextCheckpointDetails, FeedbackRating, InboxItem,
    InboxStatus, Message, MessageAttachment, MessageFeedback, MessageRole, MessageSearchHit,
    PromptDraft, PromptDraftInput, SessionFeedback, SessionId, SessionMetadata, Timestamp,
    ToolCall, ToolResult, WorkerStatus,
};
pub use shared::{ScheduledTask, ScheduledTaskDelivery, SessionGuidance, SessionWorkState};

use shared::command_policy::{CommandPolicy, NetworkPolicy};
use shared::error::{Error, Result};

const WORK_STATE_KEY: &str = "oxagent.work_state";

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AgentRunStepRecord {
    pub iteration: usize,
    pub llm_content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub llm_reasoning: Option<String>,
    pub finish_reason: Option<String>,
    pub tool_calls: Vec<ToolCall>,
    pub tool_results: Vec<ToolResult>,
    pub started_at: Timestamp,
    pub finished_at: Option<Timestamp>,
    #[serde(default)]
    pub prompt_tokens: usize,
    #[serde(default)]
    pub completion_tokens: usize,
    #[serde(default)]
    pub total_tokens: usize,
    /// Provider-reported reasoning tokens for this exact LLM turn. `None`
    /// means the provider did not expose a count; it is never inferred here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
    /// A chars/4 estimate of the visible provider-emitted reasoning text only.
    /// This is explicitly not a measurement of hidden reasoning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens_estimate: Option<u64>,
    /// Provenance of the total token count for this turn.
    #[serde(default)]
    pub usage_source: String,
    /// HTTP request attempts, when the provider reports them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_attempts: Option<usize>,
    /// Stream phase windows (ms) for the model turn behind this step, from
    /// the loop's streaming path. `None` on whole-turn responses and on rows
    /// written before v83. Durations, not rates: tok/s is derived as
    /// `completion_tokens / (stream_decode_ms / 1000)` by readers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_open_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_token_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_decode_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_decode_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_decode_ms: Option<u64>,
}

/// Lean per-step provider response telemetry for the analytics aggregate:
/// the stream-timing columns plus the decode denominator. Never carries
/// content, reasoning, or tool text — the grouped read exists so the
/// dashboard can compute latency percentiles without materializing step rows.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AgentStepStreamTiming {
    pub run_id: String,
    /// Connect + pre-stream retry ladder (ms); `None` on whole-turn
    /// responses and on rows written before v83.
    pub stream_open_ms: Option<u64>,
    /// Request → first streamed token (ms). `None` means unmeasured — the
    /// reader must count coverage, never treat it as zero.
    pub first_token_ms: Option<u64>,
    /// First-token → stream end (ms); the tok/s denominator.
    pub stream_decode_ms: Option<u64>,
    /// First → last reasoning delta (ms); the reasoning phase's own window.
    pub reasoning_decode_ms: Option<u64>,
    /// First → last content delta (ms); the content phase's own window.
    pub content_decode_ms: Option<u64>,
    /// Completion tokens behind this step's decode window.
    pub completion_tokens: usize,
    /// Reasoning tokens the provider reported for this step; `0` when it
    /// reported none. A rate's numerator holds the tokens of the calls whose
    /// windows form its denominator, so the reasoning phase's tokens travel
    /// with the step that measured the reasoning phase's window.
    pub reasoning_tokens: usize,
    /// The step's usage provenance (`provider_reported` | `provider_components`
    /// | `unknown`). A step whose usage was never counted carries a zero
    /// token count, so it cannot join a rate's numerator: a zero numerator
    /// over a real window is a fabricated speed, not a slow one.
    pub usage_source: String,
}

/// Lean per-call provider-usage frame: the usage the loop captured for one
/// provider call, with the stream windows a rate's cohort is measured over
/// and the coverage flags a run row's own totals are summed with.
///
/// The frame — not the step row — is the per-call ground truth. A run that
/// failed mid-flight writes few or no step rows, and a reconciliation turn
/// reports usage without writing one, so a line reduced from the steps
/// disagrees with the line the operator watched, and its coverage clause
/// would change when the run ends. The run row's own totals are summed from
/// the same frames, so the durable bill and the line read one set of calls.
/// Never carries content or tool text: the grouped read exists so the line
/// can name its cohort without materializing event payloads.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AgentUsageCaptureFrame {
    pub run_id: String,
    /// The call's provider-reported prompt tokens.
    pub prompt_tokens: usize,
    /// The call's provider-reported total tokens.
    pub total_tokens: usize,
    /// Completion tokens behind this call's decode window — the blended
    /// rate's numerator.
    pub completion_tokens: usize,
    /// Reasoning tokens the provider reported for this call; the reasoning
    /// phase's numerator rides with the call that measured its window.
    pub reasoning_tokens: usize,
    /// Provider-reported cache-hit input tokens for this call.
    pub cached_input_tokens: usize,
    /// Provider-reported cache-write input tokens for this call.
    pub cache_write_tokens: usize,
    /// Provider attempts beyond the first, for this call.
    pub provider_retry_count: usize,
    /// The call's usage provenance (`provider_reported` |
    /// `provider_components` | `unknown`). A call whose usage was never
    /// counted carries zero tokens, so it cannot join a rate's cohort.
    pub usage_source: String,
    /// Connect + pre-stream retry ladder (ms); `None` when the call
    /// measured no connect window.
    pub stream_open_ms: Option<u64>,
    /// Request → first streamed token (ms). `None` means unmeasured.
    pub first_token_ms: Option<u64>,
    /// First-token → stream end (ms); the tok/s denominator.
    pub stream_decode_ms: Option<u64>,
    /// First → last reasoning delta (ms); the reasoning phase's own window.
    pub reasoning_decode_ms: Option<u64>,
    /// First → last content delta (ms); the content phase's own window.
    pub content_decode_ms: Option<u64>,
    /// Provider attempts for this call, when the provider reported them.
    /// `None` means unreported — the run row's attempt count is then
    /// unknown, not zero.
    pub provider_attempts: Option<u64>,
    /// Provider-reported cache-miss input tokens for this call.
    pub cache_miss_tokens: usize,
    /// The visible reasoning text's token estimate for this call — the
    /// estimate the run row carries beside the provider's own count.
    pub visible_reasoning_tokens_estimate: usize,
    /// Whether the provider reported a reasoning-token count for this call.
    pub reasoning_reported: bool,
    /// Whether the provider reported any cache breakdown for this call.
    pub cache_breakdown_reported: bool,
}

/// One prompt-section size line item on a run row: the durable
/// per-run answer to "which injected section was large". Mirrors the live
/// report's per-section rows (agent-side `BriefSectionUsage`) in the
/// memory-owned shape the run row persists.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RunSectionSize {
    pub name: String,
    pub serialized_chars: usize,
    pub estimated_tokens: usize,
    /// `stable` (cached-prefix half) or `volatile` (post-history tail).
    pub cache_hint: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AgentRunRecord {
    pub run_id: String,
    pub session_id: SessionId,
    pub channel: String,
    pub user_id: Option<String>,
    pub model: String,
    pub thread_id: SessionId,
    pub route_mode: Option<String>,
    pub requested_agent: Option<String>,
    pub selected_agent: Option<String>,
    pub status: String,
    pub started_at: Timestamp,
    pub finished_at: Option<Timestamp>,
    pub final_response: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_reasoning: Option<String>,
    pub error: Option<String>,
    pub total_tool_calls: usize,
    /// The `harness_snapshots` row this run executed under — the effective
    /// loop config (posture, gate pins, engine, sandbox …), deduped by hash,
    /// stamped at audit persist. NULL on rows written before v76 or when the
    /// snapshot write failed (the audit still lands).
    #[serde(default)]
    pub harness_snapshot_id: Option<i64>,
    pub steps: Vec<AgentRunStepRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<AgentRunEventRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub command_approvals: Vec<AgentCommandApproval>,
    /// Total prompt tokens across all LLM iterations in this run.
    #[serde(default)]
    pub prompt_tokens: usize,
    /// Total completion tokens across all LLM iterations in this run.
    #[serde(default)]
    pub completion_tokens: usize,
    /// Total tokens across all LLM iterations in this run.
    #[serde(default)]
    pub total_tokens: usize,
    /// Sum of explicit provider reasoning counts. If
    /// `reasoning_tokens_complete` is false, this is a partial observed sum
    /// and must not be presented as the run's complete reasoning total.
    #[serde(default)]
    pub reported_reasoning_tokens: u64,
    #[serde(default)]
    pub reasoning_tokens_complete: bool,
    /// Sum of chars/4 estimates for visible reasoning text. This is always
    /// labeled as an estimate and excludes hidden reasoning.
    #[serde(default)]
    pub estimated_reasoning_tokens: u64,
    #[serde(default)]
    pub usage_source: String,
    /// Sum of provider attempts when every observed turn exposed attempts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_attempts: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_retry_count: Option<usize>,
    #[serde(default)]
    pub provider_attempts_complete: bool,
    /// Sum of provider-reported cached-prefix (cache-hit) input tokens across
    /// all LLM iterations — automatic prefix caching (DeepSeek's
    /// `prompt_cache_hit_tokens`, OpenRouter/GLM's nested `cached_tokens`).
    /// Zero when the provider reports no breakdown.
    #[serde(default)]
    pub cached_input_tokens: u64,
    /// Sum of provider-reported cache-write tokens across all iterations.
    #[serde(default)]
    pub cache_write_tokens: u64,
    /// Sum of provider-reported full-price (cache-miss) input tokens —
    /// accumulated only from calls where the provider reported a cache
    /// breakdown, so it never estimates. Zero when no call reported one.
    #[serde(default)]
    pub cache_miss_tokens: u64,
    /// Number of LLM iterations whose usage carried any provider-reported
    /// cache breakdown. Zero means the provider reported nothing (or the row
    /// predates v53 and its usage events were pruned) — which is exactly the
    /// "unreported" state the cache-hit-rate surfaces must not read as a
    /// measured 0%.
    #[serde(default)]
    pub cache_breakdown_calls: u64,
    /// The run's first prompt build, per injected section: the
    /// durable line items behind "which section is large". Empty on rows
    /// written before v100 or runs whose first build produced no section
    /// accounting.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prompt_section_sizes: Vec<RunSectionSize>,
    /// Serialized byte size of the run's start-of-run tool surface (the
    /// wire `tools` array), `None` when unmeasured or pre-v100.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_surface_bytes: Option<usize>,
    /// The run's effective outbound thinking style (`thinking::as_str` form)
    /// and level (`ReasoningEffort::as_str` form), resolved from the provider
    /// at run start. `reasoning_effort` NULL = nothing was configured or
    /// overridden, so nothing was emitted; `thinking_style` NULL = the
    /// provider exposes no thinking state (or the row predates the stamp).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_style: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    /// The assistant message row holding this run's answer. The durable
    /// anchor a transcript hangs the run's cost line under; `None` for a run
    /// that produced no answer text (cancelled, errored, tool-only) and for
    /// every row written before the column existed — both render no line
    /// rather than a line on the wrong turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_message_id: Option<i64>,
}

/// One `GROUP BY model` row of a session's SQL-side usage aggregate
/// (`session_run_usage_by_model`) — the /stats + Context float surfaces'
/// per-model numbers without materializing the session's run rows (F-DP-33).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SessionModelUsageRow {
    pub model: String,
    pub runs: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
    pub cached_input_tokens: i64,
    pub cache_write_tokens: i64,
    pub cache_miss_tokens: i64,
    pub cache_breakdown_calls: i64,
    pub tool_calls: i64,
}

/// The one-row decode-throughput aggregate for a session
/// (`session_decode_totals`): the summed measured decode window and the
/// completion tokens that window produced, plus the coverage counts behind
/// them. `decode_steps == 0` means nothing was measured — the caller renders
/// no rate rather than a zero.
#[derive(Debug, Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
pub struct SessionDecodeTotalsRow {
    /// Every per-iteration step row in the session (the coverage denominator).
    pub steps: i64,
    /// Steps whose decode window was a measured, positive span AND whose usage
    /// was actually reported — the cohort the rate describes.
    pub decode_steps: i64,
    pub decode_ms: i64,
    pub decode_tokens: i64,
    /// Steps that measured a decode window but whose usage was never counted.
    /// Their absence is a different one from "no window was measured", and the
    /// surface names which it is reporting.
    pub usage_less_steps: i64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AgentRunEventRecord {
    pub event_id: String,
    pub run_id: String,
    pub session_id: SessionId,
    pub name: String,
    pub iteration: Option<usize>,
    pub message: String,
    pub payload: serde_json::Value,
    pub created_at: Timestamp,
}

/// Loop-hygiene baseline for one completed run: the iteration spread
/// comes from the run's persisted oxloop events; the identical-repeat chain
/// is computed over the session transcript's tool calls (name + serialized
/// arguments, consecutive equality).
#[derive(Debug, Clone, serde::Serialize)]
pub struct RunLoopHygiene {
    pub run_id: String,
    pub session_id: SessionId,
    pub status: String,
    /// Distinct non-null iterations across the run's persisted events.
    pub iterations: usize,
    /// Highest persisted iteration (`None` when the run emitted no
    /// iteration-tagged events).
    pub max_iteration: Option<usize>,
    /// Longest run of consecutive identical tool calls in the session
    /// transcript (1 = a call with no adjacent duplicate; 0 = no calls).
    pub longest_repeat_chain: usize,
    /// The tool name of that longest chain.
    pub chain_tool_name: Option<String>,
}

/// One persisted run event as read back for SSE replay, carrying the SQLite
/// rowid that is the session's replay cursor. Write paths produce
/// [`AgentRunEventRecord`] (no rowid — the database assigns it); only the
/// `…_after` read returns this.
#[derive(Debug, Clone)]
pub struct AgentRunEventRow {
    pub rowid: i64,
    pub event_id: String,
    pub run_id: String,
    pub session_id: SessionId,
    pub name: String,
    pub iteration: Option<usize>,
    pub message: String,
    pub payload: serde_json::Value,
    /// RFC3339 string as stored; replay frames re-emit it verbatim.
    pub created_at: String,
}

/// One paired device. `token_hash` is SHA-256 hex of the raw token — the raw
/// value exists only in the claim response and the phone's own storage.
/// Revocation is soft (`revoked_at`); a revoked row never matches its hash
/// again and the gateway's registry drops it at once.
#[derive(Debug, Clone)]
pub struct DeviceRecord {
    pub device_id: String,
    pub name: String,
    pub token_hash: String,
    pub created_at: Timestamp,
    pub last_seen_at: Option<Timestamp>,
    pub last_ip: Option<String>,
    pub revoked_at: Option<Timestamp>,
}

/// One web-push subscription (schema v74): a browser push endpoint plus the
/// browser-generated encryption keys (`p256dh`/`auth`, base64url) payloads
/// must be encrypted against. `device_id` ties the subscription to the paired
/// device that subscribed (`None` = a master-token client); kicking a device
/// deletes its subscriptions.
#[derive(Debug, Clone)]
pub struct PushSubscriptionRecord {
    pub endpoint: String,
    pub device_id: Option<String>,
    pub p256dh: String,
    pub auth: String,
    pub user_agent: Option<String>,
    pub created_at: Timestamp,
    pub last_push_at: Option<Timestamp>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FlightReceipt {
    pub receipt_id: String,
    pub kind: String,
    pub run_id: String,
    pub session_id: SessionId,
    pub thread_id: SessionId,
    pub route_mode: Option<String>,
    pub requested_agent: Option<String>,
    pub selected_agent: Option<String>,
    pub status: String,
    pub outcome_reason: Option<String>,
    pub channel: Option<String>,
    pub user_id: Option<String>,
    pub model: Option<String>,
    pub trigger: Option<String>,
    pub workspace_path: Option<String>,
    pub branch_name: Option<String>,
    pub base_revision: Option<String>,
    pub head_revision: Option<String>,
    pub started_at: Option<Timestamp>,
    pub finished_at: Option<Timestamp>,
    pub duration_ms: Option<i64>,
    pub total_tool_calls: usize,
    pub verification_count: usize,
    pub verification_failed_count: usize,
    pub approval_count: usize,
    pub approval_denied_count: usize,
    pub changed_file_count: usize,
    /// Full `git diff HEAD` of the agent's workspace changes vs the baseline
    /// commit. Captured at task completion so the isolated workspace dir can be
    /// torn down post-run without losing the produced code. `None` when the run
    /// had no isolated workspace or no diff could be collected.
    #[serde(default)]
    pub changes_diff: Option<String>,
    pub final_response: Option<String>,
    /// The run's final thinking trace, copied from `agent_runs.final_reasoning`.
    /// `None` for receipts written before the column existed and for runs whose
    /// provider shipped no separate reasoning channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_reasoning: Option<String>,
    pub error: Option<String>,
    pub summary: Option<String>,
    /// Total prompt tokens across all LLM iterations in this receipt's run.
    #[serde(default)]
    pub prompt_tokens: usize,
    /// Total completion tokens across all LLM iterations in this receipt's run.
    #[serde(default)]
    pub completion_tokens: usize,
    /// Total tokens across all LLM iterations in this receipt's run.
    #[serde(default)]
    pub total_tokens: usize,
    pub metadata: serde_json::Value,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    #[serde(default)]
    pub tool_calls: Vec<FlightToolCall>,
    #[serde(default)]
    pub command_approvals: Vec<FlightCommandApproval>,
    #[serde(default)]
    pub verifications: Vec<FlightVerification>,
    #[serde(default)]
    pub files: Vec<FlightFile>,
    #[serde(default)]
    pub events: Vec<FlightEvent>,
    #[serde(default)]
    pub skills: Vec<FlightSkill>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FlightToolCall {
    pub receipt_id: String,
    pub ordinal: usize,
    pub iteration: Option<usize>,
    pub tool_name: String,
    pub arguments: serde_json::Value,
    pub result_text: Option<String>,
    pub success: Option<bool>,
    pub started_at: Option<Timestamp>,
    pub finished_at: Option<Timestamp>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FlightCommandApproval {
    pub receipt_id: String,
    pub approval_id: String,
    pub command: String,
    pub reason: Option<String>,
    pub status: String,
    pub requested_at: Timestamp,
    pub resolved_at: Option<Timestamp>,
    pub resolved_by: Option<String>,
    pub latency_ms: Option<i64>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FlightVerification {
    pub receipt_id: String,
    pub ordinal: usize,
    pub command: String,
    pub success: bool,
    pub exit_code: Option<i32>,
    pub output: String,
    pub executed_at: Timestamp,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FlightFile {
    pub receipt_id: String,
    pub ordinal: usize,
    pub path: String,
    pub change_kind: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FlightEvent {
    pub receipt_id: String,
    pub ordinal: usize,
    pub event_id: Option<String>,
    pub name: String,
    pub iteration: Option<usize>,
    pub message: String,
    pub payload: serde_json::Value,
    pub created_at: Timestamp,
}

/// A skill package activated during a receipt's run. Records the package hash
/// so benchmark results are reproducible across skill edits.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FlightSkill {
    pub receipt_id: String,
    pub ordinal: usize,
    pub skill_name: String,
    pub package_hash: String,
    pub scope: String,
    pub activated_at: Timestamp,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct FlightReceiptQuery {
    pub session_id: Option<SessionId>,
    pub thread_id: Option<SessionId>,
    pub route_mode: Option<String>,
    pub selected_agent: Option<String>,
    pub kind: Option<String>,
    pub status: Option<String>,
    pub limit: usize,
    /// When true, hydrate each receipt's child evidence (tool calls, approvals,
    /// verifications, files, events). Defaults to false so list views avoid the
    /// per-receipt N+1 — the parent row already carries summary counters, and
    /// the full child detail is available via the single-receipt endpoint.
    #[serde(default)]
    pub include_children: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BenchmarkDefinition {
    pub benchmark_id: String,
    pub name: String,
    pub description: Option<String>,
    /// The definition's own cell fan-out: how many of this suite's task cells a
    /// run executes at once. `None` means the definition holds no opinion and
    /// the run inherits `[gateway.runtime] benchmark_cell_concurrency`; a
    /// launch-time override outranks both. `serde(default)` keeps every stored
    /// `definition_snapshot` (a queued run's version-lock copy) deserializing
    /// unchanged.
    #[serde(default)]
    pub cell_concurrency: Option<i64>,
    pub version: i64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    #[serde(default)]
    pub tasks: Vec<BenchmarkTask>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BenchmarkTask {
    pub task_id: String,
    pub benchmark_id: String,
    pub ordinal: i64,
    pub name: String,
    pub description: Option<String>,
    pub prompt: String,
    pub fixture_kind: String,
    pub fixture_ref: Option<String>,
    pub allowed_tools: Vec<String>,
    #[serde(default)]
    pub allowed_skills: Vec<String>,
    pub verification_commands: Vec<String>,
    pub scoring_rules: serde_json::Value,
    pub max_iterations: Option<i64>,
    /// In-process OxLoop text retention override. The queue snapshot pins it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_text_char_cap: Option<usize>,
    pub timeout_seconds: Option<i64>,
    pub protected_paths: Vec<String>,
    #[serde(default)]
    pub command_policy: CommandPolicy,
    #[serde(default)]
    pub network_policy: NetworkPolicy,
    /// Image attachments sent to the model as inline multimodal content (vision
    /// benchmark tasks). Paths are relative to the prepared task workspace.
    #[serde(default)]
    pub attachments: Vec<MessageAttachment>,
    /// Keep tools available on image turns for this task. By default the agent
    /// disables all tools when an image is attached; setting this `true` lets an
    /// agentic-vision task carry an image AND call tools (e.g. "look at this
    /// screenshot, then drive the browser / patch code").
    #[serde(default)]
    pub allow_tools_on_image_turns: bool,
    /// Harness features this task exercises beyond isolated model quality.
    /// Empty (the default) keeps the cell measurement-isolated — no Swarm/
    /// Consult brokers are wired into the cell's RunBindings. Opting in
    /// (e.g. `["swarm"]`, `["consult"]`) wires the corresponding broker so a
    /// benchmark can measure ability *within* the harness: swarm delegation,
    /// small-brain reach-up. The construct contract rides the suite's own task
    /// prompts and fixtures.
    #[serde(default)]
    pub harness_features: Vec<String>,
    /// Optional render check for HTML-artifact tasks: after the agent's turn,
    /// the harness loads each target file in a hermetic headless browser and —
    /// while nudge budget remains — sends the agent a follow-up message naming
    /// the failure (console errors, blank render) so it can fix its own output
    /// before human review. `None` keeps the cell exactly as before. The check
    /// records outcomes only; the human verdict stays the judge.
    #[serde(default)]
    pub render_check: Option<RenderCheckConfig>,
    /// Absolute scratch roots a scored cell's sandbox may write beyond its
    /// isolated workspace (e.g. a shared temp dir for caches). Empty keeps the
    /// cell exactly as hermetic as before: writes stay jailed to the cell
    /// workspace. Validated at definition save (absolute, no traversal) and
    /// re-checked against masked operator state when the cell is scoped.
    #[serde(default)]
    pub additional_write_roots: Vec<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Render-check configuration. `files` lists workspace-relative artifact paths
/// to check; empty means every `*.html` file the cell changed. `max_nudges`
/// bounds how many fix-it follow-ups the harness may send (default 2).
/// `allow_hosts` names public CDNs the checked page may resolve — a brief whose
/// contract is "pinned three.js from a CDN" cannot be judged by a sealed
/// browser. Empty (the default) keeps the browser's DNS seal absolute; entries
/// must come from `shared::render_check::CDN_HOST_ALLOWLIST`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RenderCheckConfig {
    #[serde(default = "RenderCheckConfig::default_max_nudges")]
    pub max_nudges: usize,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub allow_hosts: Vec<String>,
}

impl RenderCheckConfig {
    fn default_max_nudges() -> usize {
        2
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BenchmarkRun {
    pub run_id: String,
    pub benchmark_id: String,
    pub status: String,
    pub target_agents: Vec<String>,
    pub started_at: Timestamp,
    pub finished_at: Option<Timestamp>,
    pub score: f64,
    pub passed: i64,
    pub failed: i64,
    pub metadata: serde_json::Value,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// Optional human-readable label a user can set to identify a run beyond
    /// its benchmark id. `None` (NULL in SQLite) means "unlabeled"; the UI
    /// falls back to `benchmark_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The definition version this run executed (schema v42). Stamped at
    /// seed time; a rerun refuses to re-execute against a different version.
    /// `None` for runs predating the stamp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub definition_version: Option<i64>,
    #[serde(default)]
    pub task_runs: Vec<BenchmarkTaskRun>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BenchmarkTaskRun {
    pub task_run_id: String,
    pub run_id: String,
    pub task_id: String,
    pub target_agent: String,
    pub requested_agent: Option<String>,
    pub selected_agent: Option<String>,
    pub model: Option<String>,
    pub provider_type: Option<String>,
    pub receipt_id: Option<String>,
    pub status: String,
    pub score: f64,
    pub passed: bool,
    pub duration_ms: Option<i64>,
    pub tool_call_count: i64,
    pub disallowed_tool_attempt_count: i64,
    pub verification_count: i64,
    pub verification_failed_count: i64,
    pub changed_file_count: i64,
    pub failure_reason: Option<String>,
    /// Typed failure category for analytics and UI color treatment.
    /// `None` for passed tasks or pre-change rows. Otherwise one of
    /// [`FAILURE_CATEGORY_TIMEOUT`], [`FAILURE_CATEGORY_ERROR`], or
    /// [`FAILURE_CATEGORY_MISMATCH`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_category: Option<String>,
    /// Prompt tokens for this task's LLM run (summed across iterations).
    #[serde(default)]
    pub prompt_tokens: usize,
    /// Completion tokens for this task's LLM run (summed across iterations).
    #[serde(default)]
    pub completion_tokens: usize,
    /// Total tokens for this task's LLM run (summed across iterations).
    #[serde(default)]
    pub total_tokens: usize,
    /// Cache quad with agent_runs semantics: the default-0 columns plus
    /// `cache_breakdown_calls` as the coverage denominator, so a cell whose
    /// provider reported no breakdown reads as n/a — never a measured 0%.
    /// Copied from the base sample's run row at cell finalize (the same
    /// first-sample source the token columns read from).
    #[serde(default)]
    pub cached_input_tokens: usize,
    #[serde(default)]
    pub cache_write_tokens: usize,
    #[serde(default)]
    pub cache_miss_tokens: usize,
    #[serde(default)]
    pub cache_breakdown_calls: usize,
    /// USD cost frozen at cell finalize against the resolved pricing.
    /// `None` = unknown price — surfaces render "unknown", never a zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_cost_usd: Option<f64>,
    /// The exact pricing numbers that produced `estimated_cost_usd`
    /// (`Pricing::revision()`), so a historical cost stays attributable
    /// after prices change. NULL when unpriced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing_revision: Option<String>,
    pub scoring_details: serde_json::Value,
    /// `None` = the cell was scored by a machine rule — the default, and every
    /// row written before the mode existed. Otherwise one of
    /// [`REVIEW_STATE_PENDING`], [`REVIEW_STATE_PASS`], [`REVIEW_STATE_FAIL`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_state: Option<String>,
    /// The operator's words next to their verdict. The point of a qualitative
    /// benchmark is that the judgment stays legible after the fact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_note: Option<String>,
    /// When the verdict was recorded (RFC3339).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_at: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// The benchmark task exceeded its per-task time budget before producing output.
pub const FAILURE_CATEGORY_TIMEOUT: &str = "timeout";
/// The provider call itself failed (network, model, or I/O error).
pub const FAILURE_CATEGORY_ERROR: &str = "error";
/// The provider answered but the response failed a scoring rule (e.g. missing
/// the expected structured output).
pub const FAILURE_CATEGORY_MISMATCH: &str = "mismatch";

/// Human-review verdict states for `benchmark_task_runs.review_state`. The
/// column is the *verdict* lifecycle and stays independent of `status` (the
/// execution lifecycle), so a cell that ran to the end but has no verdict yet is
/// `status = completed` + `review_state = pending` — never a fake pass or fail.
/// A pending cell is excluded from the run's pass-rate denominator.
pub const REVIEW_STATE_PENDING: &str = "pending";
/// An operator looked at the artifact and accepted it.
pub const REVIEW_STATE_PASS: &str = "pass";
/// An operator looked at the artifact and rejected it.
pub const REVIEW_STATE_FAIL: &str = "fail";

/// The agent_runs cache quad for one run, read for the benchmark cell's
/// efficiency stamp. `cache_breakdown_calls == 0` means the provider reported
/// no breakdown — the other three zeros are then "unknown", not "measured 0".
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct RunCacheQuad {
    pub cached_input_tokens: usize,
    pub cache_write_tokens: usize,
    pub cache_miss_tokens: usize,
    pub cache_breakdown_calls: usize,
}

/// One (model, UTC day) cell of the interactive-surface usage rollup — a row
/// of `usage_interactive_by_model_day`. Day is the run's UTC `date(started_at)`
/// (`YYYY-MM-DD`); the cache quad carries the same coverage semantics as the
/// `agent_runs` columns it sums.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct UsageModelDayRow {
    pub model: String,
    pub day: String,
    pub runs: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
    pub cached_input_tokens: i64,
    pub cache_write_tokens: i64,
    pub cache_miss_tokens: i64,
    pub cache_breakdown_calls: i64,
}

/// One status slice of the interactive-surface usage rollup — a row of
/// `usage_interactive_by_status`, the run-composition disclosure that keeps a
/// token total from being misread as "successful spend".
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct UsageStatusRow {
    pub status: String,
    pub runs: i64,
}

/// One (serving profile, model) cell of the endpoint-resolved usage rollup —
/// a row of `usage_by_provider_profile`. `base_url` is the endpoint the
/// profile's connection pointed at when read (NULL when the profile was
/// deleted after the run); the runtime reduces it to a host and a provider
/// label. The token columns sum the same `agent_runs` columns as
/// `UsageModelDayRow` over the same terminal interactive population.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct UsageProviderRow {
    pub profile_id: Option<String>,
    pub profile_name: String,
    pub base_url: Option<String>,
    pub connection_name: String,
    pub model: String,
    pub runs: i64,
    pub completed_runs: i64,
    pub attempts: i64,
    pub attempts_reported_runs: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
    pub cached_input_tokens: i64,
    pub cache_breakdown_calls: i64,
}

/// One counted model turn of `usage_step_series`: the epoch-seconds start of
/// a step whose provider reported usage, with its token counts. The rolling
/// peaks in `runtime::usage_stats` fold this series; a NULL epoch (a
/// timestamp SQLite could not parse) never reaches the caller.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct UsageStepRow {
    pub epoch: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
}

/// One (model, UTC day) cell of the benchmark-surface usage rollup — a row of
/// `usage_benchmark_by_model_day`. Cells are task × target executions of
/// terminal benchmark runs, keyed by the cell's actual `model` column (the
/// same key the benchmark-analytics leaderboard uses). The rollup sums tokens
/// only — per-cell cache quads and frozen costs live on the task rows and are
/// read there, so this aggregate stays a token total rather than a
/// coverage-mixed one.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BenchmarkUsageModelDayRow {
    pub model: String,
    pub day: String,
    pub cells: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BenchmarkScorecard {
    pub scorecard_id: String,
    pub run_id: String,
    pub format: String,
    pub content: String,
    pub summary_json: serde_json::Value,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct BenchmarkRunQuery {
    pub benchmark_id: Option<String>,
    pub target_agent: Option<String>,
    pub status: Option<String>,
    pub limit: usize,
    /// Row offset for pagination (`ORDER BY updated_at DESC LIMIT ?4 OFFSET ?5`).
    /// Zero by default — most callers want the most-recent page.
    #[serde(default)]
    pub offset: usize,
}

impl FlightReceipt {
    pub fn from_agent_run(run: &AgentRunRecord) -> Self {
        let receipt_id = format!("oxloop:{}", run.run_id);
        let now = chrono::Utc::now();
        let duration_ms = run.finished_at.map(|finished| {
            finished
                .signed_duration_since(run.started_at)
                .num_milliseconds()
        });
        let approval_denied_count = run
            .command_approvals
            .iter()
            .filter(|approval| {
                matches!(
                    approval.status,
                    AgentCommandApprovalStatus::Denied | AgentCommandApprovalStatus::TimedOut
                )
            })
            .count();
        let mut ordinal = 0;
        let mut tool_calls = Vec::new();
        for step in &run.steps {
            for call in &step.tool_calls {
                let result = step
                    .tool_results
                    .iter()
                    .find(|result| result.tool_name == call.name);
                tool_calls.push(FlightToolCall {
                    receipt_id: receipt_id.clone(),
                    ordinal,
                    iteration: Some(step.iteration),
                    tool_name: call.name.clone(),
                    arguments: call.arguments.clone(),
                    result_text: result.map(|result| compact_for_receipt(&result.output, 4000)),
                    success: result.map(|result| result.error.is_none()),
                    // The step's window spans the whole tool iteration — dispatching every
                    // call in it, emitting the results, the boundary
                    // bookkeeping, and the per-iteration audit write — so it
                    // grows with whatever the iteration did (a wait inside the
                    // phase makes one fast call look hours-slow), never with the
                    // call itself. The executor that ran the calls owns their
                    // measured windows and applies them with
                    // `stamp_receipt_call_windows`. Null reads as "not measured",
                    // which is the truth when it is absent.
                    started_at: None,
                    finished_at: None,
                });
                ordinal += 1;
            }
        }
        // The receipt's file count is the distinct set of workspace-relative
        // paths the mutating tools themselves reported (`changed_paths` on
        // successful patch/edit results), falling back to the mutating-call
        // count when the run recorded no per-file data. Counting the calls
        // alone undercounts by construction — a single apply_patch can carry
        // a dozen files, and the receipt would read "1 changed file".
        let changed_files: std::collections::HashSet<&str> = run
            .steps
            .iter()
            .flat_map(|step| &step.tool_results)
            .filter(|result| result.error.is_none())
            .filter_map(|result| result.data.as_ref())
            .filter_map(|data| data.get("changed_paths"))
            .filter_map(|paths| paths.as_array())
            .flat_map(|paths| paths.iter().filter_map(|path| path.as_str()))
            .collect();
        let changed_file_count = if changed_files.is_empty() {
            tool_calls
                .iter()
                .filter(|tc| {
                    matches!(
                        tc.tool_name.as_str(),
                        "workspace.edit" | "workspace_patch" | "apply_patch" | "process_exec"
                    )
                })
                .count()
        } else {
            changed_files.len()
        };
        // Standing-instruction writes, deduped in path order. The guard in
        // `tools::builtin` stamps these on every applied patch that touched a
        // durable instruction file; the receipt carries them so the audit trail
        // answers "did this run change what the next run is told?" without a
        // join back to the transcript.
        let mut durable_instruction_writes: Vec<&str> = run
            .steps
            .iter()
            .flat_map(|step| &step.tool_results)
            .filter(|result| result.error.is_none())
            .filter_map(|result| result.data.as_ref())
            .filter_map(|data| data.get("durable_instruction_paths"))
            .filter_map(|paths| paths.as_array())
            .flat_map(|paths| paths.iter().filter_map(|path| path.as_str()))
            .collect();
        durable_instruction_writes.sort_unstable();
        durable_instruction_writes.dedup();

        let command_approvals = run
            .command_approvals
            .iter()
            .map(|approval| FlightCommandApproval {
                receipt_id: receipt_id.clone(),
                approval_id: approval.id.clone(),
                command: approval.command.clone(),
                reason: Some(approval.reason.clone()),
                status: agent_approval_status_label(approval.status).to_string(),
                requested_at: approval.requested_at,
                resolved_at: approval.resolved_at,
                resolved_by: approval.resolved_by.clone(),
                latency_ms: approval.resolved_at.map(|resolved| {
                    resolved
                        .signed_duration_since(approval.requested_at)
                        .num_milliseconds()
                }),
            })
            .collect::<Vec<_>>();
        let events = run
            .events
            .iter()
            .enumerate()
            .map(|(ordinal, event)| FlightEvent {
                receipt_id: receipt_id.clone(),
                ordinal,
                event_id: Some(event.event_id.clone()),
                name: event.name.clone(),
                iteration: event.iteration,
                message: event.message.clone(),
                payload: event.payload.clone(),
                created_at: event.created_at,
            })
            .collect::<Vec<_>>();

        let skills = run
            .steps
            .iter()
            .flat_map(|step| &step.tool_results)
            .filter(|result| result.tool_name == "skill_load" && result.error.is_none())
            .filter_map(|result| result.data.as_ref())
            .enumerate()
            .filter_map(|(ordinal, data)| {
                Some(FlightSkill {
                    receipt_id: receipt_id.clone(),
                    ordinal,
                    skill_name: data.get("skill_name")?.as_str()?.to_owned(),
                    package_hash: data.get("package_hash")?.as_str()?.to_owned(),
                    scope: data.get("scope")?.as_str()?.to_owned(),
                    activated_at: run.finished_at.unwrap_or(now),
                })
            })
            .collect();

        Self {
            receipt_id,
            kind: "oxloop".to_string(),
            run_id: run.run_id.clone(),
            session_id: run.session_id.clone(),
            thread_id: run.thread_id.clone(),
            route_mode: run.route_mode.clone(),
            requested_agent: run.requested_agent.clone(),
            selected_agent: run.selected_agent.clone(),
            status: run.status.clone(),
            outcome_reason: outcome_reason(
                &run.status,
                run.error.as_deref(),
                approval_denied_count,
            ),
            channel: Some(run.channel.clone()),
            user_id: run.user_id.clone(),
            model: Some(run.model.clone()),
            trigger: None,
            workspace_path: None,
            branch_name: None,
            base_revision: None,
            head_revision: None,
            started_at: Some(run.started_at),
            finished_at: run.finished_at,
            duration_ms,
            total_tool_calls: run.total_tool_calls,
            verification_count: 0,
            verification_failed_count: 0,
            approval_count: command_approvals.len(),
            approval_denied_count,
            changed_file_count,
            changes_diff: None,
            final_response: run.final_response.clone(),
            final_reasoning: run.final_reasoning.clone(),
            error: run.error.clone(),
            summary: run
                .final_response
                .as_deref()
                .map(|value| compact_for_receipt(value, 500)),
            prompt_tokens: run.prompt_tokens,
            completion_tokens: run.completion_tokens,
            total_tokens: run.total_tokens,
            // The thinking audit rides the receipt metadata: what the run's
            // provider actually shipped (style + level), so a receipt read
            // answers "was the thinking knob live for this run?" without
            // joining back to the run row.
            metadata: serde_json::json!({
                "thinking_style": run.thinking_style,
                "reasoning_effort": run.reasoning_effort,
                // Durable instruction files this run rewrote. Empty for the
                // overwhelming majority of runs; when it is not, the operator
                // has standing orders to review.
                "durable_instruction_writes": durable_instruction_writes,
            }),
            created_at: run.started_at,
            updated_at: run.finished_at.unwrap_or(now),
            tool_calls,
            command_approvals,
            verifications: Vec::new(),
            files: Vec::new(),
            events,
            skills,
        }
    }

    /// Render this receipt as a human-readable Markdown document. Shared by
    /// the gateway's `?format=markdown` receipt route and the CLI's
    /// `sessions receipt` command so both surfaces render identically.
    pub fn render_markdown(&self) -> String {
        let mut out = String::new();
        push_md_line(
            &mut out,
            &format!("# Agent Flight Receipt {}", self.receipt_id),
        );
        push_md_line(&mut out, "");
        push_md_line(&mut out, "## Summary");
        push_md_line(&mut out, &format!("- Kind: {}", self.kind));
        push_md_line(&mut out, &format!("- Status: {}", self.status));
        if let Some(reason) = &self.outcome_reason {
            push_md_line(&mut out, &format!("- Outcome reason: {reason}"));
        }
        if let Some(summary) = &self.summary {
            push_md_line(&mut out, &format!("- Summary: {}", one_line_md(summary)));
        }
        if let Some(error) = &self.error {
            push_md_line(&mut out, &format!("- Error: {}", one_line_md(error)));
        }
        push_md_line(&mut out, "");
        push_md_line(&mut out, "## Environment");
        push_md_optional(&mut out, "Session", Some(&self.session_id));
        push_md_optional(&mut out, "Thread", Some(&self.thread_id));
        push_md_optional(&mut out, "Route mode", self.route_mode.as_deref());
        push_md_optional(&mut out, "Requested agent", self.requested_agent.as_deref());
        push_md_optional(&mut out, "Selected agent", self.selected_agent.as_deref());
        push_md_optional(&mut out, "Channel", self.channel.as_deref());
        push_md_optional(&mut out, "Model", self.model.as_deref());
        // The thinking audit: what the run's provider actually shipped. An
        // absent effort against a present style means nothing was configured
        // or overridden, so nothing was emitted.
        if let Some(style) = self.metadata.get("thinking_style").and_then(|v| v.as_str()) {
            let effort = self
                .metadata
                .get("reasoning_effort")
                .and_then(|v| v.as_str())
                .unwrap_or("(nothing configured — nothing emitted)");
            push_md_optional(&mut out, "Thinking", Some(&format!("{style} · {effort}")));
        }
        push_md_optional(&mut out, "Trigger", self.trigger.as_deref());
        push_md_optional(&mut out, "Workspace", self.workspace_path.as_deref());
        push_md_optional(&mut out, "Branch", self.branch_name.as_deref());
        push_md_optional(&mut out, "Base revision", self.base_revision.as_deref());
        push_md_optional(&mut out, "Head revision", self.head_revision.as_deref());
        if let Some(duration_ms) = self.duration_ms {
            push_md_line(&mut out, &format!("- Duration: {duration_ms}ms"));
        }
        if self
            .metadata
            .get("durable_instruction_writes")
            .and_then(|writes| writes.as_array())
            .is_some_and(|writes| !writes.is_empty())
        {
            // Standing orders changed. Rendered above the timeline because it is
            // the one receipt fact that outlives this run.
            push_md_line(&mut out, "");
            push_md_line(&mut out, "## Standing instruction changes");
            if let Some(writes) = self
                .metadata
                .get("durable_instruction_writes")
                .and_then(|writes| writes.as_array())
            {
                for write in writes.iter().filter_map(|write| write.as_str()) {
                    push_md_line(&mut out, &format!("- {write}"));
                }
            }
        }
        push_md_line(&mut out, "");
        push_md_line(&mut out, "## Timeline");
        if self.events.is_empty() {
            push_md_line(&mut out, "- No events recorded.");
        } else {
            for event in &self.events {
                push_md_line(
                    &mut out,
                    &format!(
                        "- {} · {} · {}",
                        event.created_at,
                        event.name,
                        one_line_md(&event.message)
                    ),
                );
            }
        }
        push_md_line(&mut out, "");
        push_md_line(&mut out, "## Tools");
        if self.tool_calls.is_empty() {
            push_md_line(&mut out, "- No tool calls recorded.");
        } else {
            for tool in &self.tool_calls {
                let status = tool
                    .success
                    .map_or("unknown", |ok| if ok { "ok" } else { "failed" });
                push_md_line(&mut out, &format!("- {} · {}", tool.tool_name, status));
            }
        }
        push_md_line(&mut out, "");
        push_md_line(&mut out, "## Approvals");
        if self.command_approvals.is_empty() {
            push_md_line(&mut out, "- No command approvals recorded.");
        } else {
            for approval in &self.command_approvals {
                push_md_line(
                    &mut out,
                    &format!(
                        "- {} · {} · {}",
                        approval.status, approval.command, approval.requested_at
                    ),
                );
            }
        }
        push_md_line(&mut out, "");
        push_md_line(&mut out, "## Verification");
        if self.verifications.is_empty() {
            push_md_line(&mut out, "- No verification recorded.");
        } else {
            for verification in &self.verifications {
                let status = if verification.success {
                    "passed"
                } else {
                    "failed"
                };
                push_md_line(
                    &mut out,
                    &format!(
                        "- {} · exit={:?} · {}",
                        status, verification.exit_code, verification.command
                    ),
                );
            }
        }
        push_md_line(&mut out, "");
        push_md_line(&mut out, "## Files");
        if self.files.is_empty() {
            push_md_line(&mut out, "- No changed files recorded.");
        } else {
            for file in &self.files {
                push_md_line(&mut out, &format!("- {} · {}", file.change_kind, file.path));
            }
        }
        if let Some(diff) = &self.changes_diff {
            push_md_line(&mut out, "");
            push_md_line(&mut out, "## Changes (diff vs baseline)");
            push_md_line(&mut out, "```diff");
            out.push_str(diff);
            out.push('\n');
            push_md_line(&mut out, "```");
        }
        out
    }
}

fn push_md_line(out: &mut String, line: &str) {
    out.push_str(line);
    out.push('\n');
}

fn push_md_optional(out: &mut String, label: &str, value: Option<&str>) {
    if let Some(value) = value.filter(|value| !value.is_empty()) {
        push_md_line(out, &format!("- {label}: {value}"));
    }
}

fn one_line_md(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn outcome_reason(status: &str, error: Option<&str>, denied_approvals: usize) -> Option<String> {
    if denied_approvals > 0 {
        return Some("approval_denied".to_string());
    }
    let normalized = status.replace('-', "_");
    match normalized.as_str() {
        "completed" | "succeeded" => None,
        "blocked" => Some("blocked".to_string()),
        "failed" => Some(error.map_or("failed", |_| "runtime_error").to_string()),
        "canceled" | "cancelled" => Some("canceled".to_string()),
        "max_iterations" => Some("max_iterations".to_string()),
        "llm_error" => Some("llm_error".to_string()),
        "tool_error" => Some("tool_error".to_string()),
        _ if error.is_some() => Some("runtime_error".to_string()),
        _ => None,
    }
}

fn compact_for_receipt(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        return value.to_string();
    }
    let mut compacted = value.chars().take(max_chars).collect::<String>();
    compacted.push_str("\n[truncated]");
    compacted
}

fn agent_approval_status_label(status: AgentCommandApprovalStatus) -> &'static str {
    match status {
        AgentCommandApprovalStatus::Pending => "pending",
        AgentCommandApprovalStatus::Approved => "approved",
        AgentCommandApprovalStatus::Denied => "denied",
        AgentCommandApprovalStatus::TimedOut => "timed_out",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionReason {
    /// The estimated context exceeded the compaction budget (auto path).
    AutoPressure,
    /// The message count exceeded `max_history_window` (auto path).
    HistoryWindow,
    /// The provider rejected the request as exceeding its real window
    /// (overflow-recovery compaction).
    Overflow,
    /// The operator triggered compaction (`/compact`, gateway, CLI).
    Operator,
    /// The model requested compaction via the `compact_context` tool.
    ToolRequested,
    /// Pre-v36 rows predate the classification.
    Unknown,
}

impl CompactionReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            CompactionReason::AutoPressure => "auto_pressure",
            CompactionReason::HistoryWindow => "history_window",
            CompactionReason::Overflow => "overflow",
            CompactionReason::Operator => "operator",
            CompactionReason::ToolRequested => "tool_requested",
            CompactionReason::Unknown => "unknown",
        }
    }

    pub(crate) fn from_db(value: &str) -> Self {
        match value {
            "auto_pressure" => CompactionReason::AutoPressure,
            "history_window" => CompactionReason::HistoryWindow,
            "overflow" => CompactionReason::Overflow,
            "operator" => CompactionReason::Operator,
            "tool_requested" => CompactionReason::ToolRequested,
            _ => CompactionReason::Unknown,
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AgentCompressedSummaryRecord {
    pub summary_id: String,
    pub session_id: SessionId,
    pub original_message_count: usize,
    pub protected_message_count: usize,
    pub summary: String,
    pub created_at: Timestamp,
    /// Why this compaction happened.
    /// Pre-v36 rows read back as `CompactionReason::Unknown`.
    pub reason: CompactionReason,
}

/// A single message's summary fields, used by [`SessionMessageSummary`] to
/// derive a title fallback or preview without materializing the full history.
#[derive(Debug, Clone)]
pub struct MessageSummaryMessage {
    pub content: String,
    pub timestamp: Timestamp,
    /// Number of attachments on the message (only populated for the
    /// last-visible message, where an attachment-only message renders a
    /// placeholder preview instead of empty text).
    pub attachment_count: usize,
}

/// Lightweight summary of a session's messages for list views. Avoids loading
/// the full message history (and its JSON `tool_calls` / `tool_results` /
/// `attachments` columns) when only a count, a title fallback, and a preview
/// are needed.
#[derive(Debug, Clone, Default)]
pub struct SessionMessageSummary {
    pub message_count: usize,
    pub first_user_message: Option<MessageSummaryMessage>,
    pub last_visible: Option<MessageSummaryMessage>,
    /// Convenience copy of the last visible message's timestamp.
    pub last_timestamp: Option<Timestamp>,
}

/// Everything the sessions-list handler draws, read on a single pool
/// checkout: one archive slice's visible ids (newest-first) plus the
/// metadata, message-summary, and pending-work maps keyed by session id.
/// Slice selection happens in SQL (the `archived` generated column over
/// `oxagent.archived`), so every id already belongs to the requested view —
/// the handler used to issue four separate checkouts and drop archived rows
/// in Rust after building them.
#[derive(Debug, Clone, Default)]
pub struct SessionListSnapshot {
    pub ids: Vec<SessionId>,
    pub metadata: HashMap<String, SessionMetadata>,
    pub summaries: HashMap<String, SessionMessageSummary>,
    pub pending_counts: HashMap<String, usize>,
}

/// Persistent storage backed by SQLite.
///
/// In Phase 1 of the runtime rearchitecture the in-memory `history` and
/// `session_meta` mirrors were removed: every read/write now goes straight
/// to the r2d2-backed `SqliteMemoryStore`, which already does its own internal
/// connection-pool locking. All methods are `async` and take `&self`; there is
/// no `&mut self` and no outer `RwLock` (Phase 1.3 drops the `Arc<RwLock<..>>`
/// wrapper). A store is opened with [`Memory::load_persistent`]; there is no
/// in-memory fallback constructor (tests use a tempfile SQLite path).
#[derive(Debug)]
pub struct Memory {
    /// Path to the SQLite database file.
    path: Option<PathBuf>,
    /// Shared SQLite pool used by the incremental persistence wrappers.
    /// Cheap to clone (`Arc`-backed) and avoids reopening a connection per call.
    sqlite_store: Option<Arc<sqlite::SqliteMemoryStore>>,
    /// Serializes read-modify-write updates on a session's metadata JSON, PER
    /// SESSION. The SQLite pool protects individual statements, but without
    /// this lock two concurrent session-setting requests can each read the same
    /// JSON blob and the later write can erase the first key.
    ///
    /// Per-session rather than one process-wide mutex: the critical section
    /// spans two store round-trips, so a global lock made every session's
    /// metadata write (title generation, worker ticks, settings PATCHes) queue
    /// behind an unrelated session's read-modify-write during a run. The outer
    /// map mutex guards the map only — it is never held across I/O.
    metadata_update_locks: Arc<std::sync::Mutex<HashMap<SessionId, Arc<tokio::sync::Mutex<()>>>>>,
}

impl Memory {
    /// The metadata lock for one session, created on first use. Callers hold
    /// the returned guard across their read-modify-write.
    async fn lock_session_metadata(
        &self,
        session_id: &SessionId,
    ) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = {
            let mut locks = self
                .metadata_update_locks
                .lock()
                .expect("session metadata lock map");
            Arc::clone(
                locks
                    .entry(session_id.clone())
                    .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
            )
        };
        lock.lock_owned().await
    }
}

/// Authoritative application persistence boundary.
///
/// `Store` owns the SQLite-backed `Memory` and is safe to share directly in an
/// `Arc`; SQLite's pool supplies the synchronization. Feature crates call the
/// store directly, so persistence never depends on a process-wide lock.
#[derive(Debug)]
pub struct Store {
    memory: Memory,
}

impl Store {
    /// The SQLite file backing this store — `None` when the memory is
    /// in-process and pathless. A caller that needs a raw read-only connection
    /// (the `memory_query` tool, `oxagent db query`) opens this file itself;
    /// the store's pooled connections are never borrowed for arbitrary SQL.
    pub fn path(&self) -> Option<&Path> {
        self.memory.path()
    }

    /// Open and initialize the production SQLite store.
    pub async fn open_sqlite<P: AsRef<Path>>(path: P) -> Result<Arc<Self>> {
        Ok(Arc::new(Self {
            memory: Memory::load_persistent(path).await?,
        }))
    }
}

impl std::ops::Deref for Store {
    type Target = Memory;

    fn deref(&self) -> &Self::Target {
        &self.memory
    }
}

impl From<Memory> for Store {
    fn from(memory: Memory) -> Self {
        Self { memory }
    }
}

impl Memory {
    /// Open a SQLite-backed store at `path`, running schema migrations.
    /// The canonical production constructor. Failure to open or migrate
    /// SQLite aborts construction — there is no silent no-persistence
    /// fallback (Phase 1.2 removed the in-memory mirror path).
    pub async fn load_persistent<P: AsRef<Path>>(path: P) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        debug!(path = ?path, "Opening persistent memory");

        let path_for_task = path.clone();
        let memory = spawn_blocking(move || {
            let store = sqlite_store_for_path(&path_for_task)?;
            store.initialize()?;
            Ok::<_, Error>(Memory {
                path: Some(path_for_task),
                sqlite_store: Some(store),
                metadata_update_locks: Arc::new(std::sync::Mutex::new(HashMap::new())),
            })
        })
        .await
        .map_err(|e| Error::Memory(format!("Task join error: {}", e)))??;

        debug!(path = ?memory.path, "Persistent memory opened");
        Ok(memory)
    }

    // ──────────────────────────── Skill overrides ────────────────────────────
    //
    // Skills are filesystem-only packages; these methods record only the
    // operator's per-skill enabled state. Absent row ⇒
    // enabled (default-on).

    /// Record the operator's enabled/disabled choice for a discovered skill.
    pub async fn set_skill_enabled(&self, scope: &str, name: &str, enabled: bool) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        let scope = scope.to_string();
        let name = name.to_string();
        spawn_blocking(move || store.upsert_skill_override(&scope, &name, enabled))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    /// Every override row as `(scope, name, enabled)`.
    pub async fn skill_overrides(&self) -> Vec<(String, String, bool)> {
        let Some(store) = self.sqlite_store() else {
            return Vec::new();
        };
        spawn_blocking(move || store.read_skill_overrides())
            .await
            .ok()
            .map(|result| result.unwrap_or_default())
            .unwrap_or_default()
    }

    pub async fn record_context_checkpoint(&self, checkpoint: ContextCheckpoint) -> Result<()> {
        let Some(store) = self.sqlite_store() else {
            return Ok(());
        };
        spawn_blocking(move || store.insert_context_checkpoint(&checkpoint))
            .await
            .map_err(|e| Error::Memory(format!("Task join error: {}", e)))?
    }

    // ──────────────────────────── Storage Management ────────────────────────────

    /// Get the path to the memory file.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    // ──────────────────────────── History management ────────────────────────────
    //
    // All history/session reads and writes now go straight to the r2d2-backed
    // SqliteMemoryStore (which owns its connection-pool locking). Every method
    // is `async` and takes `&self`; blocking SQLite work runs on
    // `spawn_blocking`.

    // Statistics
    pub async fn history_length(&self, session_id: &SessionId) -> usize {
        let Some(store) = self.sqlite_store() else {
            return 0;
        };
        let session_id = session_id.clone();
        spawn_blocking(move || store.message_count(&session_id).unwrap_or(0))
            .await
            .unwrap_or(0)
    }

    pub async fn session_count(&self) -> usize {
        self.session_count_store().await.unwrap_or(0)
    }

    /* ─── Swarm run persistence (v21) ─── */

    /* ─── Provider connections + profiles (v28) ─── */
}

/// The effective pair-safe window start for the last `max_messages` rows.
/// The boundary walks **backward** past tool rows (and their answering
/// assistant row) so no assistant tool-call is separated from its results.
///
/// This is the single source for both sides of a compaction split: the
/// retained window is `history[start..]`, and the summarized prefix MUST be
/// `history[..start]` — cutting the prefix at the raw index instead would end
/// it on a dangling assistant tool-call (its results are in the retained
/// side) and duplicate rows the backward walk pulled into the window
/// (the two slices are an exact partition).
pub fn pair_safe_window_start(history: &[Message], max_messages: usize) -> usize {
    if history.len() <= max_messages || max_messages == 0 {
        return 0;
    }

    let mut start = history.len().saturating_sub(max_messages);
    loop {
        let mut changed = false;
        while start > 0 && matches!(history[start].role, shared::types::MessageRole::Tool) {
            start -= 1;
            changed = true;
        }
        if start > 0 {
            if let Some(tool_call_id) = history[start].tool_call_id.as_deref() {
                if matches!(history[start].role, shared::types::MessageRole::Tool) {
                    if let Some(assistant_index) = history[..start].iter().rposition(|message| {
                        message
                            .tool_calls
                            .as_deref()
                            .is_some_and(|calls| calls.iter().any(|call| call.id == tool_call_id))
                    }) {
                        start = assistant_index;
                        changed = true;
                    }
                }
            }
        }
        // Only consider tool-call pairs when the message actually carries
        // tool calls. The store deserializes a no-tool-calls message as
        // `tool_calls: Some([])` (empty vec), which must be treated the same
        // as `None`: an empty list has no pair to preserve, so the lookahead
        // must not run (it would otherwise over-trim by one on every window).
        if let Some(calls) = history[start].tool_calls.as_deref() {
            if !calls.is_empty() {
                let mut last_needed = start;
                for call in calls {
                    if let Some(tool_index) = history[start + 1..].iter().position(|message| {
                        message.tool_call_id.as_deref() == Some(call.id.as_str())
                    }) {
                        last_needed = last_needed.max(start + 1 + tool_index);
                    }
                }
                if last_needed >= history.len().saturating_sub(max_messages) && start > 0 {
                    start = start.saturating_sub(1);
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    start
}

/// The last `max_messages` rows with the boundary pair-safe: never starting
/// on a `tool` row whose call was shed (see [`pair_safe_window_start`]).
pub fn pair_safe_history_window(history: &[Message], max_messages: usize) -> Vec<Message> {
    let start = pair_safe_window_start(history, max_messages);
    history[start..].to_vec()
}

fn sqlite_store_for_path(path: &Path) -> Result<Arc<sqlite::SqliteMemoryStore>> {
    if is_sqlite_path(path) {
        Ok(Arc::new(sqlite::SqliteMemoryStore::new(path)?))
    } else {
        Err(Error::Memory(format!(
            "Unsupported memory path '{}': SQLite .db/.sqlite/.sqlite3 paths are required",
            path.display()
        )))
    }
}

fn is_sqlite_path(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|ext| ext.to_str()),
        Some("db" | "sqlite" | "sqlite3")
    )
}

/// A row from [`query_readonly`]: column name → JSON value. Values use the
/// same JSON coercion as the rest of the SQLite layer (TEXT → string, INTEGER
/// → number, NULL → null, BLOB → hex string), so callers can render uniformly.
pub type QueryRow = Vec<(String, serde_json::Value)>;

/// Run an arbitrary **read-only** SQL query against the SQLite database at
/// `path` and return rows as JSON values. This is the escape hatch behind
/// `oxagent db query`.
///
/// ## Safety guarantees
///
/// - Opens the connection with `SQLITE_OPEN_READ_ONLY`, so SQLite itself
///   refuses writes regardless of what the SQL says.
/// - Rejects any statement whose first non-whitespace token isn't `SELECT` or
///   `WITH`. DDL/DML never reaches the engine.
///
/// The intent is ad-hoc analysis by a trusted local user (the same person who
/// owns the DB file), not a hardening boundary against a hostile caller.
pub fn query_readonly(path: &Path, sql: &str) -> Result<Vec<QueryRow>> {
    use rusqlite::OpenFlags;
    if !is_sqlite_path(path) {
        return Err(Error::Memory(format!(
            "Unsupported memory path '{}': SQLite .db/.sqlite/.sqlite3 paths are required",
            path.display()
        )));
    }
    // Cheap lexical gate: only SELECT / WITH are allowed. This is defense in
    // depth on top of the read-only open; it gives a clear error instead of a
    // raw SQLite "cannot write" message.
    let trimmed = sql.trim_start();
    let head = trimmed
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    if head != "SELECT" && head != "WITH" {
        return Err(Error::Memory(format!(
            "Refusing to execute non-SELECT statement (starts with '{head}'). Only SELECT and WITH queries are allowed."
        )));
    }

    let conn = rusqlite::Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| {
        Error::Memory(format!(
            "Failed to open '{}' read-only: {}",
            path.display(),
            e
        ))
    })?;
    // The read-only open is the real gate (SQLite permits `WITH … INSERT`),
    // and WAL checkpoints can surface `SQLITE_BUSY`; give the raw connection
    // the same busy_timeout the pooled connections get.
    conn.busy_timeout(std::time::Duration::from_millis(5000))
        .map_err(|e| Error::Memory(format!("Failed to set busy_timeout: {e}")))?;

    let mut stmt = conn
        .prepare(sql)
        .map_err(|e| Error::Memory(format!("Failed to prepare query: {}", e)))?;
    let col_count = stmt.column_count();
    let col_names = (0..col_count)
        .map(|i| {
            stmt.column_name(i)
                .map(str::to_string)
                .unwrap_or_else(|_| format!("col{i}"))
        })
        .collect::<Vec<_>>();

    let rows = stmt
        .query_map([], |row| {
            let mut values = Vec::with_capacity(col_count);
            for (i, name) in col_names.iter().enumerate().take(col_count) {
                let value = match row.get_ref(i) {
                    Ok(rusqlite::types::ValueRef::Null) => serde_json::Value::Null,
                    Ok(rusqlite::types::ValueRef::Integer(n)) => serde_json::Value::from(n),
                    Ok(rusqlite::types::ValueRef::Real(f)) => serde_json::Value::from(f),
                    Ok(rusqlite::types::ValueRef::Text(bytes)) => serde_json::Value::from(
                        std::str::from_utf8(bytes).unwrap_or("<invalid utf8>"),
                    ),
                    Ok(rusqlite::types::ValueRef::Blob(bytes)) => {
                        serde_json::Value::from(format!("blob:{}", encode_hex(bytes)))
                    }
                    Err(e) => {
                        return Err(rusqlite::Error::ToSqlConversionFailure(Box::new(e)));
                    }
                };
                values.push((name.clone(), value));
            }
            Ok(values)
        })
        .map_err(|e| Error::Memory(format!("Failed to execute query: {}", e)))?;

    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| Error::Memory(format!("Row read error: {}", e)))?);
    }
    Ok(out)
}

/// Lowercase hex encoding without pulling in the `hex` crate. Only used for the
/// rare BLOB column in ad-hoc query output.
fn encode_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        s.push_str(&format!("{byte:02x}"));
    }
    s
}

impl Memory {
    /// Clone of the shared SQLite store, if one is configured.
    fn sqlite_store(&self) -> Option<Arc<sqlite::SqliteMemoryStore>> {
        self.sqlite_store.clone()
    }
}

mod query;
mod swarm;
#[cfg(test)]
mod tests;
