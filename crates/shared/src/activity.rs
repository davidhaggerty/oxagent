//! Typed agent activity contract — the single stream of events an agent run
//! emits so a live UI (chat, Big Brain, swarm child) can render what is
//! happening, and a reconnecting client can rebuild state.
//!
//! This replaces the older `StreamTokenEvent` (a flat struct carrying
//! content/reasoning/activity/error all at once) with one run-scoped, typed,
//! sequenced event per logical milestone. Durables (`RunStarted`,
//! `ToolStarted`, `ToolCompleted`, `ApprovalRequested`, `ApprovalResolved`,
//! `RunCompleted`) also persist to `agent_run_events`; transients (`Status`,
//! `ReasoningDelta`, `ContentDelta`) are forwarded to live subscribers only —
//! the accumulated text they carry is what survives, never the individual
//! deltas.
//!
//! ## Non-negotiable terminology
//!
//! `reasoning text` is text the provider explicitly returns in a structured
//! field such as `reasoning_content`. It is never synthesized from token
//! counts, parsed from `<think>` tags, or inferred from logs. A reasoning
//! token *count* is metadata, not reconstructable text.

use serde::{Deserialize, Serialize};
use std::sync::Arc;

use crate::types::{Timestamp, TodoItem};

/// Current wire schema for [`AgentActivityEvent`]. Bumped only on a breaking
/// shape change; clients must reject events with a higher version they don't
/// understand rather than guess at unknown fields.
pub const AGENT_ACTIVITY_SCHEMA_VERSION: u8 = 1;

/// Cap for the evidence fields on tool activity (`arguments_json`,
/// `error`, `output_preview`) — bounded at emit so both the live wire and the
/// durable `agent_run_events` row stay O(8 KiB) per tool call, worst case.
/// Same order of magnitude as the context window's tool-result bridge, small
/// next to any real output.
pub const ACTIVITY_EVIDENCE_MAX_CHARS: usize = 8192;

/// Extract the process exit code a tool persisted in its result `data`
/// (`process_exec` only) so the emitted [`AgentActivity::ToolCompleted`]
/// can distinguish a silent success ("exited 0 — no output") from a row
/// with no recorded evidence. `None` for every other tool.
pub fn activity_exit_code(result: &crate::types::ToolResult) -> Option<i32> {
    result
        .data
        .as_ref()?
        .get("exit_code")?
        .as_i64()
        .and_then(|code| i32::try_from(code).ok())
}

/// Bound `text` to `max_chars` (head ~20% + tail ~80%, the same proportional
/// shape the context window's tool-result bridge uses — a failure's stderr
/// lives at the end) with an explicit omission marker. Short text passes
/// through unchanged. Character-based, so multibyte content is never split
/// mid-code-point.
pub fn activity_evidence_preview(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        return text.to_string();
    }
    let head_chars = (max_chars / 5).max(1);
    let tail_chars = max_chars.saturating_sub(head_chars).max(1);
    let head: String = text.chars().take(head_chars).collect();
    let tail: String = text
        .chars()
        .skip(total.saturating_sub(tail_chars))
        .collect();
    let omitted = total.saturating_sub(head_chars + tail_chars);
    format!("{head}\n... (output truncated: {omitted} chars omitted) ...\n{tail}")
}

/// One run-scoped event on the activity stream.
///
/// `sequence` is monotonic within a run and assigned by the emitter; a client
/// that observes a gap (a jumped sequence number) should request a snapshot
/// rather than guess state. `session_id` is the emitting session — the Big
/// Brain for a planning turn, the child for a swarm child turn.
///
/// The identity strings (`session_id`, `run_id`, `parent_session_id`) are
/// `Arc<str>` rather than `String` because they are cloned into *every*
/// emitted event — on a streaming response that is once per token (thousands
/// per run). `Arc<str>` clones bump a refcount (~10 ns) instead of allocating
/// (~31 ns for a typical run-id-length string), and the wire format is
/// identical (serde serializes `Arc<str>` as a string).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentActivityEvent {
    /// Wire schema version. See [`AGENT_ACTIVITY_SCHEMA_VERSION`].
    pub schema_version: u8,
    /// Monotonic per-run counter, assigned at emit time.
    pub sequence: u64,
    /// The emitting session (Big Brain or child).
    pub session_id: Arc<str>,
    /// The run id this event belongs to.
    pub run_id: Arc<str>,
    /// Model-call attempt within this run, independent of refunded iterations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_attempt: Option<u64>,
    /// For a swarm child, the parent session id. `None` for a top-level run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<Arc<str>>,
    /// For a swarm child event, identifies the wave/child/slot. `None` for a
    /// top-level run or a Big Brain planning turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swarm: Option<SwarmChildRef>,
    pub timestamp: Timestamp,
    pub activity: AgentActivity,
    /// Durables persist to `agent_run_events`; transients are live-only. The
    /// emitter stamps this from the variant — clients can treat it as read-
    /// only metadata rather than an independent field.
    pub durable: bool,
}

/// Identifies a swarm child within a wave. Carried on every event the child
/// emits so the parent swarm UI can route the activity to the right worker
/// slot without guessing from session id ordering.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwarmChildRef {
    /// The swarm run id (shared by every child in the swarm).
    pub swarm_run_id: String,
    /// 1-based wave index this child belongs to.
    pub wave_index: i64,
    /// 1-based index of the child within its wave.
    pub child_index: usize,
    /// The worker slot (1-based) the child occupies. Equal to `child_index`
    /// for the default round-robin assignment; kept distinct so a future
    /// scheduler can place children non-contiguously.
    pub worker_slot: usize,
    /// The specialist profile id the child is running on.
    pub profile_id: String,
}

/// The activity itself. Tagged `type` so the wire is self-describing and the
/// frontend can dispatch on one field.
///
/// Variants are grouped: durable milestones first, then transient deltas.
/// `durable()` returns whether a variant persists.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentActivity {
    // ── durable ──
    /// The run has started. `label` is a short human label ("Big Brain plan",
    /// "swarm child: grug-1") the UI can show immediately.
    RunStarted { label: String },
    /// A tool is about to execute. `summary` is host-generated, bounded, and
    /// non-secret (e.g. `Reading src/lib.rs`, `Creating src/foo.rs`).
    /// `arguments_json` carries the raw (bounded) tool-call arguments so the
    /// live timeline can show what actually ran — the same evidence the
    /// persisted transcript renders from the message row.
    ToolStarted {
        tool_call_id: String,
        tool_name: String,
        summary: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        arguments_json: Option<String>,
    },
    /// A tool finished. `success` is `error.is_none()`; `duration_ms` is the
    /// wall-clock execution time. Emitted exactly once per `ToolStarted`.
    /// `error` and `output_preview` carry bounded execution evidence so a
    /// failed row is self-explaining ( parity: failed tool rows
    /// open to what ran and what came back); `arguments_json` mirrors
    /// [`AgentActivity::ToolStarted`]. `exit_code` rides on command
    /// executions so a silent success renders "exited 0 — no output" instead
    /// of an evidence-free cell; `None` for every other tool.
    ToolCompleted {
        tool_call_id: String,
        tool_name: String,
        summary: String,
        success: bool,
        duration_ms: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        arguments_json: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output_preview: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
    },
    /// A tool requested command approval. The UI shows an inline action card;
    /// resolution arrives as [`ApprovalResolved`]. `arguments_json` carries
    /// the raw tool-call arguments when the gate has them (file writes attach
    /// the full patch so the operator can judge the actual content). `reason`
    /// carries the approval's full payload — the plan body for plan gates, the
    /// complete question + option list for `question` asks — so the floater
    /// can render it instead of the one-line preview alone.
    ApprovalRequested {
        approval_id: String,
        tool_call_id: String,
        tool_name: String,
        preview: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        arguments_json: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// An approval was resolved (approved or denied). Always paired with an
    /// earlier [`ApprovalRequested`].
    ApprovalResolved { approval_id: String, approved: bool },
    /// The run reached a terminal state. `status` is one of `completed`,
    /// `cancelled`, `llm_error`, `max_iterations`. `reasoning` carries the
    /// accumulated provider reasoning text (only when the provider exposed
    /// any); `error` carries a message on failure.
    RunCompleted {
        status: String,
        content: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reasoning: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },

    // ── transient ──
    /// A coarse status update between milestones (`phase` like `planning`,
    /// `thinking`, `executing`; `message` is the human line).
    Status { phase: String, message: String },
    /// Incremental provider reasoning text. Carries both the `delta` and the
    /// `accumulated` text so a dropped frame can be recovered from the next.
    ReasoningDelta {
        delta: String,
        accumulated: String,
        #[serde(default)]
        accumulated_truncated: bool,
        /// Set only when the consumer asked for delta-only frames
        /// (`?delta_mode=delta` on the send stream): `accumulated` is empty
        /// because the client already holds the text and appends `delta`
        /// itself. The field is absent — and the frame byte-identical to the
        /// historical shape — for every client that did not ask, so a mixed
        /// stream (a delta-only send stream plus the full-frame re-attach
        /// stream) still parses per frame.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        delta_only: bool,
        /// Milliseconds from this reasoning phase's first chunk to this frame,
        /// stamped by the emitter. A live row's "thinking… · Ns" clock and its
        /// settled "thought for Ns" span are phase-scoped, and the phase's
        /// start is only knowable server-side: a client that joins mid-phase (a
        /// reopened transcript pane, a reloaded window attaching to a live run)
        /// sees its first delta long after the model started thinking. Seeding
        /// the local clock from this age makes the label read the phase's real
        /// span instead of restarting at zero on every attach. Absent from
        /// producers that don't stamp it; such a frame keeps the historical
        /// shape.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        elapsed_ms: Option<u64>,
    },
    /// Incremental answer content. Same delta+accumulated shape.
    ContentDelta {
        delta: String,
        accumulated: String,
        #[serde(default)]
        accumulated_truncated: bool,
        /// See [`AgentActivity::ReasoningDelta`].
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        delta_only: bool,
    },
    /// Context-pressure snapshot, emitted at run start and at iteration
    /// boundaries so the UI can render a live context-usage meter and warn as
    /// the run approaches the compression threshold. `pressure` is
    /// `estimated_tokens / budget_tokens` (≥1.0 means over-budget — compression
    /// has fired or is imminent); `compressed` is set when the loop actually
    /// summarized history this turn. Mirrors the numbers the gateway already
    /// broadcasts on the WS `OXLOOP_EVENT`, so there is one source of truth.
    ContextPressure {
        /// `estimated_tokens / budget_tokens`. 0.0 = empty, 1.0 = at budget.
        pressure: f32,
        /// Estimated prompt tokens for the turn.
        estimated_tokens: usize,
        /// The token budget derived from the resolved context window ×
        /// `compression_threshold` (the window is per-model: profile override
        /// → built-in model catalog → global default).
        budget_tokens: usize,
        /// True when the loop compressed/summarized history this turn.
        compressed: bool,
        /// The resolved full context window, when the surface knows it — lets
        /// a UI show "used / budget of window". `None` on surfaces without
        /// config access (synthetic activities).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window_tokens: Option<usize>,
    },
    /// The agent updated its todo list. Carries the *full* current list so a
    /// live UI can render the plan (pending / in-progress / done) without a
    /// round-trip. Transient — the source of truth is `oxagent.todos` in session
    /// metadata, which a cold client re-reads via `GET /sessions/:id/todos`.
    /// Emitted once per `todo` tool call, right after the list is persisted.
    TodosUpdated { todos: Vec<TodoItem> },
    /// Per-turn provider usage captured by the loop — the transcript's
    /// run-cost line (the desktop sibling of the CLI `/stats` totals).
    /// Transient: the durable per-run totals live in `agent_runs`; this is the
    /// live mirror, emitted once per provider turn. `cache_hit_rate` is
    /// 0..=1 when the provider reports a cache breakdown, else `None` (never
    /// estimated).
    UsageCaptured {
        prompt_tokens: usize,
        completion_tokens: usize,
        total_tokens: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reasoning_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        visible_reasoning_tokens_estimate: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider_retry_count: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cached_input_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_write_tokens: Option<u64>,
        /// Full-price (uncached) input tokens, when the provider reported a
        /// cache breakdown — never estimated.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_miss_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_hit_rate: Option<f64>,
        /// This turn's priced cost via `[cost]` override → catalog; `None`
        /// when the model is unpriced — the desktop renders absence, never
        /// zero.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        estimated_cost_usd: Option<f64>,
        /// Stream phase windows in milliseconds (streaming path only, `None`
        /// otherwise): connect + pre-stream retries, stream open → first
        /// output chunk, and the decode windows — blended, then split
        /// reasoning vs content. Rates are derived client-side from these
        /// plus `completion_tokens`, never shipped precomputed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stream_open_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        first_token_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stream_decode_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reasoning_decode_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content_decode_ms: Option<u64>,
        /// The turn's usage provenance (`provider_reported` |
        /// `provider_components` | `unknown`) — the same vocabulary the
        /// durable step rows carry. A turn whose provider never sent the
        /// terminal usage chunk reports `unknown`, and its token counts are
        /// ZEROS rather than measurements: such a turn cannot join a rate's
        /// numerator, because a zero numerator over a real window is a
        /// fabricated speed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        total_tokens_source: Option<String>,
    },
    /// The agent changed the Canvas panel's tabs (opened/closed one via the
    /// `canvas` tool). Transient — durability lives in the `canvas_tabs`
    /// table, so a cold client rebuilds state from the snapshot route; this
    /// event drives the live auto-open + tab-strip refresh on clients that
    /// are watching the run. `action` is `show_url` | `show_html` |
    /// `show_file` | `close`; `tab_id` is the affected tab (absent when a
    /// `close` cleared every tab).
    CanvasUpdated {
        action: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kind: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    /// A swarm child posted a note to its wave's shared board (the
    /// `swarm_channel` tool). Transient — durability lives in
    /// `swarm_wave_notes` at wave drain; this event drives the operator's
    /// live board feed so sibling coordination is visible the moment it
    /// happens, not on the next snapshot poll. `author` is the child's
    /// worker label; `message` is the note body (board-capped at 4000
    /// chars).
    WaveNotePosted {
        seq: u64,
        author: String,
        at: Timestamp,
        message: String,
    },
    /// The provider connection is provably warm (bytes / keep-alives are
    /// arriving) but the model has produced no output for `silent_ms`. Some
    /// models (GLM 5.3 observed) pause minutes mid-thinking between token
    /// bursts; without this frame a live run is indistinguishable from a dead
    /// stream and operators stop healthy runs. Emitted at most once per
    /// repeat window while the silence lasts; any output chunk stops the
    /// frames. Transient — the silence is a live-run fact with no persisted
    /// meaning.
    StreamWaiting { silent_ms: u64 },
    /// An exact history row committed; a client may not have loaded it yet.
    TranscriptCommitted {
        message_id: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_call_id: Option<String>,
    },
}

impl AgentActivity {
    /// Whether this variant is durable (persists to `agent_run_events`).
    pub fn durable(&self) -> bool {
        !matches!(
            self,
            Self::Status { .. }
                | Self::ReasoningDelta { .. }
                | Self::ContentDelta { .. }
                | Self::ContextPressure { .. }
                | Self::TodosUpdated { .. }
                | Self::UsageCaptured { .. }
                | Self::CanvasUpdated { .. }
                | Self::WaveNotePosted { .. }
                | Self::StreamWaiting { .. }
                | Self::TranscriptCommitted { .. }
        )
    }

    /// The snake_case wire tag, e.g. `run_started`. Used by SSE event names
    /// and the frontend dispatch key. Equal to the serde tag for the variant.
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::RunStarted { .. } => "run_started",
            Self::ToolStarted { .. } => "tool_started",
            Self::ToolCompleted { .. } => "tool_completed",
            Self::ApprovalRequested { .. } => "approval_requested",
            Self::ApprovalResolved { .. } => "approval_resolved",
            Self::RunCompleted { .. } => "run_completed",
            Self::Status { .. } => "status",
            Self::ReasoningDelta { .. } => "reasoning_delta",
            Self::ContentDelta { .. } => "content_delta",
            Self::ContextPressure { .. } => "context_pressure",
            Self::TodosUpdated { .. } => "todos_updated",
            Self::UsageCaptured { .. } => "usage_captured",
            Self::CanvasUpdated { .. } => "canvas_updated",
            Self::WaveNotePosted { .. } => "wave_note_posted",
            Self::StreamWaiting { .. } => "stream_waiting",
            Self::TranscriptCommitted { .. } => "transcript_committed",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Timestamp;

    fn ts() -> Timestamp {
        // A fixed-ish timestamp; exact value isn't asserted, just that it
        // round-trips.
        Timestamp::from_timestamp(1_700_000_000, 0).unwrap()
    }

    fn event(activity: AgentActivity) -> AgentActivityEvent {
        AgentActivityEvent {
            transcript_attempt: None,
            schema_version: AGENT_ACTIVITY_SCHEMA_VERSION,
            sequence: 7,
            session_id: "s1".into(),
            run_id: "r1".into(),
            parent_session_id: None,
            swarm: None,
            timestamp: ts(),
            activity,
            durable: true,
        }
    }

    #[test]
    fn run_started_serializes_with_snake_case_tag() {
        let e = event(AgentActivity::RunStarted {
            label: "Big Brain plan".into(),
        });
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["activity"]["type"], "run_started");
        assert_eq!(v["activity"]["label"], "Big Brain plan");
        assert_eq!(v["schema_version"], 1);
        assert_eq!(v["sequence"], 7);
        assert_eq!(v["session_id"], "s1");
        assert_eq!(v["run_id"], "r1");
    }

    #[test]
    fn tool_started_carries_call_id_name_summary() {
        let e = event(AgentActivity::ToolStarted {
            tool_call_id: "call_1".into(),
            tool_name: "workspace_patch".into(),
            summary: "Creating src/foo.rs".into(),
            arguments_json: Some("{\"path\":\"src/foo.rs\"}".into()),
        });
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["activity"]["type"], "tool_started");
        assert_eq!(v["activity"]["tool_call_id"], "call_1");
        assert_eq!(v["activity"]["tool_name"], "workspace_patch");
        assert_eq!(v["activity"]["summary"], "Creating src/foo.rs");
        assert_eq!(v["activity"]["arguments_json"], "{\"path\":\"src/foo.rs\"}");
    }

    #[test]
    fn tool_completed_carries_success_and_duration() {
        let e = event(AgentActivity::ToolCompleted {
            tool_call_id: "call_1".into(),
            tool_name: "process_exec".into(),
            summary: "cargo check".into(),
            success: true,
            duration_ms: 1234,
            arguments_json: Some("{\"command\":\"cargo check\"}".into()),
            error: None,
            output_preview: Some("Finished".into()),
            exit_code: Some(0),
        });
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["activity"]["type"], "tool_completed");
        assert_eq!(v["activity"]["success"], true);
        assert_eq!(v["activity"]["duration_ms"], 1234);
        // Evidence fields ride when present...
        assert_eq!(
            v["activity"]["arguments_json"],
            "{\"command\":\"cargo check\"}"
        );
        assert_eq!(v["activity"]["output_preview"], "Finished");
        assert_eq!(v["activity"]["exit_code"], 0);
        // ...and a clean run carries no error key at all (skip-when-none).
        assert!(v["activity"].get("error").is_none());
    }

    #[test]
    fn tool_evidence_fields_are_skip_when_none_and_round_trip() {
        // Absent evidence round-trips to the exact prior wire shape.
        let plain = AgentActivity::ToolCompleted {
            tool_call_id: "call_1".into(),
            tool_name: "read".into(),
            summary: "Reading x".into(),
            success: true,
            duration_ms: 5,
            arguments_json: None,
            error: None,
            output_preview: None,
            exit_code: None,
        };
        let json = serde_json::to_string(&plain).unwrap();
        assert!(!json.contains("arguments_json"));
        assert!(!json.contains("output_preview"));
        assert!(!json.contains("\"error\""));
        assert!(!json.contains("exit_code"));
        let back: AgentActivity = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            back,
            AgentActivity::ToolCompleted { success: true, .. }
        ));

        let started = AgentActivity::ToolStarted {
            tool_call_id: "call_2".into(),
            tool_name: "read".into(),
            summary: "Reading y".into(),
            arguments_json: None,
        };
        let json = serde_json::to_string(&started).unwrap();
        assert!(!json.contains("arguments_json"));
        let back: AgentActivity = serde_json::from_str(&json).unwrap();
        assert!(matches!(back, AgentActivity::ToolStarted { .. }));
    }

    #[test]
    fn activity_evidence_preview_bounds_long_text_head_tail() {
        let long = "a".repeat(100) + &"b".repeat(100);
        let out = crate::activity::activity_evidence_preview(&long, 120);
        assert!(out.contains("chars omitted"));
        assert!(out.starts_with('a'));
        assert!(out.ends_with('b'));
        // Short text is untouched; the cap itself never truncates.
        assert_eq!(crate::activity::activity_evidence_preview("ok", 120), "ok");
        let at_cap = "x".repeat(120);
        assert_eq!(
            crate::activity::activity_evidence_preview(&at_cap, 120),
            at_cap
        );
    }

    #[test]
    fn content_delta_is_snake_case_and_carries_both_fields() {
        let e = event(AgentActivity::ContentDelta {
            delta: "Hel".into(),
            accumulated: "Hello".into(),
            accumulated_truncated: false,
            delta_only: false,
        });
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["activity"]["type"], "content_delta");
        assert_eq!(v["activity"]["delta"], "Hel");
        assert_eq!(v["activity"]["accumulated"], "Hello");
    }

    #[test]
    fn reasoning_delta_serializes_with_accumulated_and_phase_age() {
        let e = event(AgentActivity::ReasoningDelta {
            delta: "thinking".into(),
            accumulated: "thinking".into(),
            accumulated_truncated: false,
            delta_only: false,
            elapsed_ms: Some(2_500),
        });
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["activity"]["type"], "reasoning_delta");
        assert_eq!(v["activity"]["accumulated"], "thinking");
        // A client that joins mid-phase dates the live row's clock from this
        // age, so it has to ride the frame.
        assert_eq!(v["activity"]["elapsed_ms"], 2_500);
    }

    #[test]
    fn reasoning_delta_omits_phase_age_when_unstamped() {
        // A producer that doesn't stamp the age keeps the historical wire
        // shape: absent field, not a null or a zero the client would read as
        // "this phase just started".
        let e = event(AgentActivity::ReasoningDelta {
            delta: "x".into(),
            accumulated: "x".into(),
            accumulated_truncated: false,
            delta_only: false,
            elapsed_ms: None,
        });
        let v = serde_json::to_value(&e).unwrap();
        assert!(v["activity"].get("elapsed_ms").is_none(), "{v}");
    }

    #[test]
    fn run_completed_optional_fields_skip_when_none() {
        let e = event(AgentActivity::RunCompleted {
            status: "completed".into(),
            content: "done".into(),
            reasoning: None,
            error: None,
        });
        let s = serde_json::to_string(&e).unwrap();
        assert!(s.contains("\"status\":\"completed\""));
        assert!(!s.contains("reasoning"));
        assert!(!s.contains("error"));
    }

    #[test]
    fn usage_captured_carries_totals_cache_breakdown_and_round_trips() {
        let e = event(AgentActivity::UsageCaptured {
            prompt_tokens: 1200,
            completion_tokens: 300,
            total_tokens: 1500,
            reasoning_tokens: Some(80),
            visible_reasoning_tokens_estimate: Some(200),
            provider_retry_count: Some(1),
            cached_input_tokens: Some(900),
            cache_write_tokens: Some(300),
            cache_miss_tokens: Some(300),
            cache_hit_rate: Some(0.75),
            estimated_cost_usd: None,
            stream_open_ms: Some(90),
            first_token_ms: Some(380),
            stream_decode_ms: Some(4_200),
            reasoning_decode_ms: Some(3_000),
            content_decode_ms: Some(1_100),
            total_tokens_source: Some("provider_reported".to_string()),
        });
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["activity"]["type"], "usage_captured");
        assert_eq!(v["activity"]["total_tokens"], 1500);
        assert_eq!(v["activity"]["cached_input_tokens"], 900);
        assert_eq!(v["activity"]["first_token_ms"], 380);
        // `None` cache fields are skipped, not serialized as null.
        let missing = event(AgentActivity::UsageCaptured {
            prompt_tokens: 1,
            completion_tokens: 1,
            total_tokens: 2,
            reasoning_tokens: None,
            visible_reasoning_tokens_estimate: None,
            provider_retry_count: None,
            cached_input_tokens: None,
            cache_write_tokens: None,
            cache_miss_tokens: None,
            cache_hit_rate: None,
            estimated_cost_usd: None,
            stream_open_ms: None,
            first_token_ms: None,
            stream_decode_ms: None,
            reasoning_decode_ms: None,
            content_decode_ms: None,
            total_tokens_source: None,
        });
        let mv = serde_json::to_value(&missing).unwrap();
        assert!(mv["activity"].get("cached_input_tokens").is_none());
        assert!(mv["activity"].get("cache_hit_rate").is_none());
        // Round-trip back through deserialize.
        let back: AgentActivityEvent = serde_json::from_value(v).unwrap();
        match back.activity {
            AgentActivity::UsageCaptured {
                total_tokens,
                cache_hit_rate,
                first_token_ms,
                ..
            } => {
                assert_eq!(total_tokens, 1500);
                assert_eq!(cache_hit_rate, Some(0.75));
                assert_eq!(first_token_ms, Some(380));
            }
            other => panic!("expected UsageCaptured, got {:?}", other.type_name()),
        }
    }

    #[test]
    fn todos_updated_carries_items_and_round_trips() {
        let todos = vec![
            TodoItem {
                title: "Add retry logic".into(),
                status: "in_progress".into(),
                note: None,
            },
            TodoItem {
                title: "Write tests".into(),
                status: "pending".into(),
                note: Some("blocked on retry design".into()),
            },
            TodoItem {
                title: "Docs".into(),
                status: "done".into(),
                note: None,
            },
        ];
        let e = event(AgentActivity::TodosUpdated { todos });
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["activity"]["type"], "todos_updated");
        let arr = v["activity"]["todos"].as_array().unwrap();
        assert_eq!(arr.len(), 3);
        assert_eq!(arr[0]["title"], "Add retry logic");
        assert_eq!(arr[0]["status"], "in_progress");
        // `note: None` is skipped, `note: Some(_)` is present.
        assert!(arr[0].get("note").is_none());
        assert_eq!(arr[1]["note"], "blocked on retry design");
        // Round-trip back through deserialize.
        let back: AgentActivityEvent = serde_json::from_value(v).unwrap();
        match back.activity {
            AgentActivity::TodosUpdated { todos } => {
                assert_eq!(todos.len(), 3);
                assert_eq!(todos[2].status, "done");
            }
            other => panic!("expected TodosUpdated, got {other:?}"),
        }
    }

    #[test]
    fn canvas_updated_is_transient_and_round_trips() {
        // The CanvasUpdated event is a live poke (auto-open + refresh);
        // durability lives in the canvas_tabs table, so the variant must stay
        // transient — a replayed durable stream must never resurrect tabs the
        // operator closed.
        let show = AgentActivity::CanvasUpdated {
            action: "show_html".into(),
            tab_id: Some("tab-1".into()),
            kind: Some("html".into()),
            title: Some("Landing page".into()),
        };
        assert!(!show.durable());
        let v = serde_json::to_value(&show).unwrap();
        assert_eq!(v["type"], "canvas_updated");
        assert_eq!(v["action"], "show_html");
        assert_eq!(v["tab_id"], "tab-1");
        assert_eq!(v["kind"], "html");
        assert_eq!(v["title"], "Landing page");
        let back: AgentActivity = serde_json::from_value(v).unwrap();
        assert!(matches!(back, AgentActivity::CanvasUpdated { .. }));

        // A clear-all close carries no tab fields; they're skipped on the wire.
        let close = AgentActivity::CanvasUpdated {
            action: "close".into(),
            tab_id: None,
            kind: None,
            title: None,
        };
        assert!(!close.durable());
        let json = serde_json::to_string(&close).unwrap();
        assert!(json.contains("\"action\":\"close\""));
        assert!(!json.contains("tab_id"));
        assert!(!json.contains("kind"));
        let back: AgentActivity = serde_json::from_str(&json).unwrap();
        match back {
            AgentActivity::CanvasUpdated { action, tab_id, .. } => {
                assert_eq!(action, "close");
                assert!(tab_id.is_none());
            }
            other => panic!("expected CanvasUpdated, got {other:?}"),
        }
    }

    #[test]
    fn run_completed_carries_reasoning_and_error_when_present() {
        let e = event(AgentActivity::RunCompleted {
            status: "llm_error".into(),
            content: String::new(),
            reasoning: Some("partial reasoning".into()),
            error: Some("rate limited".into()),
        });
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["activity"]["reasoning"], "partial reasoning");
        assert_eq!(v["activity"]["error"], "rate limited");
    }

    #[test]
    fn swarm_child_ref_round_trips() {
        let e = AgentActivityEvent {
            transcript_attempt: None,
            schema_version: AGENT_ACTIVITY_SCHEMA_VERSION,
            sequence: 3,
            session_id: "child-1".into(),
            run_id: "r1".into(),
            parent_session_id: Some("big-brain".into()),
            swarm: Some(SwarmChildRef {
                swarm_run_id: "swarm-1".into(),
                wave_index: 1,
                child_index: 2,
                worker_slot: 2,
                profile_id: "grug".into(),
            }),
            timestamp: ts(),
            activity: AgentActivity::Status {
                phase: "thinking".into(),
                message: "planning".into(),
            },
            durable: false,
        };
        let s = serde_json::to_string(&e).unwrap();
        let back: AgentActivityEvent = serde_json::from_str(&s).unwrap();
        assert_eq!(back.sequence, 3);
        assert_eq!(back.parent_session_id.as_deref(), Some("big-brain"));
        let swarm = back.swarm.expect("swarm ref survived");
        assert_eq!(swarm.child_index, 2);
        assert_eq!(swarm.worker_slot, 2);
        assert_eq!(swarm.profile_id, "grug");
    }

    #[test]
    fn optional_fields_skip_when_none() {
        let e = event(AgentActivity::Status {
            phase: "thinking".into(),
            message: "Planning".into(),
        });
        let s = serde_json::to_string(&e).unwrap();
        assert!(!s.contains("parent_session_id"));
        assert!(!s.contains("swarm"));
    }

    #[test]
    fn durable_flag_is_set_by_variant_helper() {
        assert!(AgentActivity::RunStarted { label: "".into() }.durable());
        assert!(AgentActivity::ToolStarted {
            tool_call_id: "".into(),
            tool_name: "".into(),
            summary: "".into(),
            arguments_json: None
        }
        .durable());
        assert!(AgentActivity::ToolCompleted {
            tool_call_id: "".into(),
            tool_name: "".into(),
            summary: "".into(),
            success: true,
            duration_ms: 0,
            arguments_json: None,
            error: None,
            output_preview: None,
            exit_code: None
        }
        .durable());
        assert!(AgentActivity::ApprovalRequested {
            approval_id: "".into(),
            tool_call_id: "".into(),
            tool_name: "".into(),
            preview: "".into(),
            arguments_json: None,
            reason: None,
        }
        .durable());
        assert!(AgentActivity::ApprovalResolved {
            approval_id: "".into(),
            approved: true
        }
        .durable());
        assert!(AgentActivity::RunCompleted {
            status: "".into(),
            content: "".into(),
            reasoning: None,
            error: None
        }
        .durable());

        assert!(!AgentActivity::Status {
            phase: "".into(),
            message: "".into()
        }
        .durable());
        assert!(!AgentActivity::ReasoningDelta {
            delta: "".into(),
            accumulated: "".into(),
            accumulated_truncated: false,
            delta_only: false,
            elapsed_ms: None
        }
        .durable());
        assert!(!AgentActivity::ContentDelta {
            delta: "".into(),
            accumulated: "".into(),
            accumulated_truncated: false,
            delta_only: false
        }
        .durable());
        assert!(!AgentActivity::ContextPressure {
            pressure: 0.0,
            estimated_tokens: 0,
            budget_tokens: 0,
            compressed: false,
            window_tokens: None
        }
        .durable());
        assert!(!AgentActivity::TodosUpdated { todos: Vec::new() }.durable());
    }

    #[test]
    fn type_name_matches_serde_tag() {
        // The SSE event name and frontend dispatch key come from type_name();
        // it must match the serde tag exactly or the client can't dispatch.
        let cases: &[(&str, AgentActivity)] = &[
            (
                "run_started",
                AgentActivity::RunStarted { label: "".into() },
            ),
            (
                "tool_started",
                AgentActivity::ToolStarted {
                    tool_call_id: "".into(),
                    tool_name: "".into(),
                    summary: "".into(),
                    arguments_json: None,
                },
            ),
            (
                "tool_completed",
                AgentActivity::ToolCompleted {
                    tool_call_id: "".into(),
                    tool_name: "".into(),
                    summary: "".into(),
                    success: true,
                    duration_ms: 0,
                    arguments_json: None,
                    error: None,
                    output_preview: None,
                    exit_code: None,
                },
            ),
            (
                "approval_requested",
                AgentActivity::ApprovalRequested {
                    approval_id: "".into(),
                    tool_call_id: "".into(),
                    tool_name: "".into(),
                    preview: "".into(),
                    arguments_json: None,
                    reason: None,
                },
            ),
            (
                "approval_resolved",
                AgentActivity::ApprovalResolved {
                    approval_id: "".into(),
                    approved: true,
                },
            ),
            (
                "run_completed",
                AgentActivity::RunCompleted {
                    status: "".into(),
                    content: "".into(),
                    reasoning: None,
                    error: None,
                },
            ),
            (
                "status",
                AgentActivity::Status {
                    phase: "".into(),
                    message: "".into(),
                },
            ),
            (
                "reasoning_delta",
                AgentActivity::ReasoningDelta {
                    delta: "".into(),
                    accumulated: "".into(),
                    accumulated_truncated: false,
                    delta_only: false,
                    elapsed_ms: None,
                },
            ),
            (
                "content_delta",
                AgentActivity::ContentDelta {
                    delta: "".into(),
                    accumulated: "".into(),
                    accumulated_truncated: false,
                    delta_only: false,
                },
            ),
            (
                "context_pressure",
                AgentActivity::ContextPressure {
                    pressure: 0.5,
                    estimated_tokens: 8000,
                    budget_tokens: 16000,
                    compressed: false,
                    window_tokens: None,
                },
            ),
            (
                "todos_updated",
                AgentActivity::TodosUpdated { todos: Vec::new() },
            ),
            (
                "stream_waiting",
                AgentActivity::StreamWaiting { silent_ms: 45_000 },
            ),
        ];
        for (expected, activity) in cases {
            assert_eq!(
                activity.type_name(),
                *expected,
                "type_name mismatch for {expected}"
            );
            // And the serde tag agrees.
            let v = serde_json::to_value(activity).unwrap();
            assert_eq!(v["type"], *expected, "serde tag mismatch for {expected}");
        }
    }

    #[test]
    fn approval_requested_reason_round_trips_and_stays_absent_when_none() {
        // The plan gate and the question tool send their full payload (plan
        // body / question + options) as `reason`; command approvals don't set
        // it and the field must stay OFF the wire for them (wire-shape
        // stability for SSE consumers that diff payloads).
        let with_reason = AgentActivity::ApprovalRequested {
            approval_id: "a1".into(),
            tool_call_id: "c1".into(),
            tool_name: "plan".into(),
            preview: "one line".into(),
            arguments_json: None,
            reason: Some("# The Plan\n1. step".into()),
        };
        let v = serde_json::to_value(&with_reason).unwrap();
        assert_eq!(v["reason"], "# The Plan\n1. step");

        let without_reason = AgentActivity::ApprovalRequested {
            approval_id: "a2".into(),
            tool_call_id: "c2".into(),
            tool_name: "process_exec".into(),
            preview: "ls".into(),
            arguments_json: None,
            reason: None,
        };
        let v = serde_json::to_value(&without_reason).unwrap();
        assert!(v.get("reason").is_none(), "{v}");
    }

    #[test]
    fn stream_waiting_is_transient_and_round_trips() {
        // The silence fact is live-run truth only: it must never persist into
        // agent_run_events (a replayed stream would resurrect a stale
        // "model silent Ns" long after the silence ended).
        let waiting = AgentActivity::StreamWaiting { silent_ms: 45_000 };
        assert!(!waiting.durable());
        let v = serde_json::to_value(&waiting).unwrap();
        assert_eq!(v["type"], "stream_waiting");
        assert_eq!(v["silent_ms"], 45_000);
        let back: AgentActivity = serde_json::from_value(v).unwrap();
        assert!(matches!(
            back,
            AgentActivity::StreamWaiting { silent_ms: 45_000 }
        ));
    }

    #[test]
    fn schema_version_is_pinned_to_one() {
        // A bump here is a breaking wire change — flag it loudly.
        assert_eq!(AGENT_ACTIVITY_SCHEMA_VERSION, 1);
    }

    /// The identity fields (`session_id`, `run_id`, `parent_session_id`) are
    /// `Arc<str>` for cheap per-emit cloning on the streaming hot path. This
    /// pins the wire format: they must serialize as plain JSON strings (not
    /// arrays/objects), identical to the prior `String` fields. A regression
    /// that changed the field type to something serde renders differently
    /// would break every desktop SSE consumer.
    #[test]
    fn arc_identity_fields_serialize_as_plain_strings() {
        let e = AgentActivityEvent {
            transcript_attempt: None,
            schema_version: AGENT_ACTIVITY_SCHEMA_VERSION,
            sequence: 7,
            session_id: Arc::from("s1"),
            run_id: Arc::from("r1"),
            parent_session_id: Some(Arc::from("parent-1")),
            swarm: None,
            timestamp: ts(),
            activity: AgentActivity::RunStarted { label: "x".into() },
            durable: true,
        };
        let json = serde_json::to_value(&e).unwrap();
        assert_eq!(json["session_id"], "s1");
        assert_eq!(json["run_id"], "r1");
        assert_eq!(json["parent_session_id"], "parent-1");
        // The whole event is a flat object (no nested wrapper for the ids).
        assert!(json.is_object());

        // Round-trip: deserialize back and the Arc<str> fields recover.
        let back: AgentActivityEvent = serde_json::from_value(json).unwrap();
        assert_eq!(back.session_id.as_ref(), "s1");
        assert_eq!(back.run_id.as_ref(), "r1");
        assert_eq!(
            back.parent_session_id.as_deref(),
            Some("parent-1"),
            "parent_session_id must round-trip through Arc<str>"
        );
    }

    /// The desktop's run-cost line folds `estimated_cost_usd` off the typed
    /// `usage_captured` frame. Pin the wire shape: present when priced,
    /// absent (not null... absent means unpriced — `skip_serializing_if`)
    /// when the model has no price, so a legacy client and the fold's
    /// `Number.isFinite` check both see the same thing.
    #[test]
    fn usage_captured_cost_field_wire_shape() {
        let priced = cost_shape(Some(0.0125));
        let json = serde_json::to_value(&priced).unwrap();
        assert_eq!(json["estimated_cost_usd"], 0.0125);

        let unpriced = cost_shape(None);
        let json = serde_json::to_value(&unpriced).unwrap();
        assert!(
            json.get("estimated_cost_usd").is_none(),
            "unpriced cost must be absent from the wire, not null"
        );

        // A legacy frame without the field deserializes clean (None).
        let back: AgentActivity = serde_json::from_value(json).unwrap();
        assert!(matches!(
            back,
            AgentActivity::UsageCaptured {
                estimated_cost_usd: None,
                ..
            }
        ));
    }

    fn cost_shape(estimated_cost_usd: Option<f64>) -> AgentActivity {
        AgentActivity::UsageCaptured {
            prompt_tokens: 100,
            completion_tokens: 10,
            total_tokens: 110,
            reasoning_tokens: None,
            visible_reasoning_tokens_estimate: None,
            provider_retry_count: None,
            cached_input_tokens: None,
            cache_write_tokens: None,
            cache_miss_tokens: None,
            cache_hit_rate: None,
            estimated_cost_usd,
            stream_open_ms: None,
            first_token_ms: None,
            stream_decode_ms: None,
            reasoning_decode_ms: None,
            content_decode_ms: None,
            total_tokens_source: None,
        }
    }
}
