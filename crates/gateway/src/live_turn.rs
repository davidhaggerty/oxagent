//! The in-flight turn's text, for a client that attaches mid-turn.
//!
//! Reasoning and content deltas are transient: they ride the gateway bus and
//! nothing persists them, so a client that joins a live run has no history to
//! replay — the re-attach stream can hand it durable frames (tool rows,
//! iteration boundaries) and nothing else. The live bubble therefore stays
//! empty until the next token arrives, and the first delta it does get carries
//! only the agent's bounded snapshot prefix, so the text appears to start
//! mid-stream.
//!
//! This registry keeps a capped copy of the current turn per session, in the
//! rows the live bubble paints — one per emitting phase and one per tool call,
//! in arrival order — folded from the same bus frames every live surface
//! already consumes, so an attaching client can seed its bubble from
//! `GET /api/v1/sessions/:id/oxloop/live` instead of waiting for a token. The
//! turn is what a re-attaching pane has to reproduce: a long think crosses
//! reasoning, prose, and tool phases, so every row has to survive the flip — the
//! open phase alone starts a transcript mid-thought, and text rows alone leave
//! one thought stacked on the next with nothing showing what each one did.
//!
//! Every row reports its own span (`span_ms`) beside its age (`elapsed_ms`): a
//! seeded row's settled `thought for Ns` is that row's thinking time, which is
//! not its age once the turn has moved on.
//!
//! Deliberately best-effort and gateway-memory only: nothing is written to the
//! database, a gateway restart empties it, and a tail older than [`STALE_AFTER`]
//! reads as no live turn — the persisted transcript owns the answer by then.
//! The send stream's own per-request activity channel does not pass through
//! `TransportState::publish_bus`, so a chat send's text lands here once its turn
//! seals; benchmark, swarm, and router runs publish every delta.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// Text retained per segment. Matches the agent's per-turn output bound
/// (`MAX_MODEL_TEXT_CHARS`), so a live seed can never show more than the turn
/// itself could have produced.
const MAX_LIVE_TEXT_CHARS: usize = 64 * 1024;

/// Text retained for a WHOLE turn — every row of it, not one phase. Two
/// single-phase caps: the busiest turn a client can re-attach to is one long
/// reasoning phase plus one long answer, so this keeps today's per-session
/// ceiling while letting a turn that alternates phases (think → prose → tool →
/// think) keep its earlier rows. Older rows are dropped whole when a turn
/// exceeds it, and the snapshot reports what went.
const MAX_LIVE_TURN_CHARS: usize = 2 * MAX_LIVE_TEXT_CHARS;

/// Rows retained for a whole turn. A tool-heavy loop emits two rows per
/// iteration, so the character bound alone would never evict a run of tiny tool
/// rows; this caps the row list outright.
const MAX_LIVE_ROWS: usize = 512;

/// A turn whose newest frame is older than this is not live any more: the run's
/// terminal frame is the ordinary close, and this covers the terminal this
/// gateway never saw (a dropped observer, a run that died with its process).
const STALE_AFTER: Duration = Duration::from_secs(600);

/// Upper bound on tracked sessions. Each entry holds at most two capped text
/// segments, so this bounds the registry's memory outright.
const MAX_TRACKED_SESSIONS: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    /// A run started and nothing has arrived yet.
    Thinking,
    /// Reasoning text is arriving.
    Reasoning,
    /// Answer text is arriving.
    Writing,
    /// A tool is running (or just finished) — the model is not emitting.
    Executing,
}

impl Phase {
    fn as_str(self) -> &'static str {
        match self {
            Self::Thinking => "thinking",
            Self::Reasoning => "reasoning",
            Self::Writing => "writing",
            Self::Executing => "executing",
        }
    }
}

/// One accumulating text segment — the reasoning or the answer of the current
/// model call. `chars` counts everything the phase produced; `stored` counts
/// what the cap kept, so `*_truncated` is honest about the difference.
#[derive(Default)]
struct Segment {
    attempt: Option<u64>,
    message_id: Option<i64>,
    text: String,
    chars: usize,
    stored: usize,
    truncated: bool,
    /// First delta of this phase — where the row's think clock starts.
    started_at: Option<Instant>,
    /// Newest delta. A row's own span is `last_at - started_at`; measuring to
    /// the read instead would report how long ago the phase *began*, so a turn
    /// that thought for 90 s eight minutes ago would read as an eight-minute
    /// thought.
    last_at: Option<Instant>,
}

impl Segment {
    fn push(&mut self, delta: &str) {
        let delta_chars = delta.chars().count();
        self.chars = self.chars.saturating_add(delta_chars);
        if self.truncated {
            return;
        }
        let room = MAX_LIVE_TEXT_CHARS.saturating_sub(self.stored);
        if delta_chars > room {
            self.truncated = true;
            self.text.extend(delta.chars().take(room));
            self.stored += room;
            return;
        }
        self.text.push_str(delta);
        self.stored += delta_chars;
    }

    /// The phase's own span: first delta to last. `None` before the first delta.
    fn span_ms(&self) -> Option<u64> {
        match (self.started_at, self.last_at) {
            (Some(start), Some(last)) => {
                Some(last.saturating_duration_since(start).as_millis() as u64)
            }
            _ => None,
        }
    }
}

/// Which row a text segment belongs to. The live bubble paints one row per
/// emitting phase and never merges the two kinds, so neither does this.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RowKind {
    Reasoning,
    Content,
}

impl RowKind {
    fn as_str(self) -> &'static str {
        match self {
            RowKind::Reasoning => "reasoning",
            RowKind::Content => "content",
        }
    }

    fn phase(self) -> Phase {
        match self {
            RowKind::Reasoning => Phase::Reasoning,
            RowKind::Content => Phase::Writing,
        }
    }
}

/// One tool call of the turn: announced by `tool_started`, closed by
/// `tool_completed`. A live bubble paints these as the cells between its text
/// rows, so a re-attaching pane shows what each thought actually did instead of
/// a wall of consecutive thoughts.
struct ToolRow {
    attempt: Option<u64>,
    assistant_message_id: Option<i64>,
    message_id: Option<i64>,
    tool_call_id: String,
    tool_name: String,
    summary: String,
    done: bool,
    success: Option<bool>,
    duration_ms: Option<u64>,
    started_at: Option<Instant>,
    ended_at: Option<Instant>,
}

impl ToolRow {
    /// The call's own wall time once it is closed. A running call has no span
    /// yet: the client clocks it live from its start.
    fn span_ms(&self) -> Option<u64> {
        if let Some(duration) = self.duration_ms {
            return Some(duration);
        }
        match (self.started_at, self.ended_at) {
            (Some(start), Some(end)) => {
                Some(end.saturating_duration_since(start).as_millis() as u64)
            }
            _ => None,
        }
    }
}

/// One chronological row of the in-flight turn: an emitting phase's text, or a
/// tool call, in arrival order.
enum LiveRow {
    Text { kind: RowKind, segment: Segment },
    Tool(ToolRow),
}

impl LiveRow {
    /// The text this row holds, or `None` for a tool row (which carries no
    /// text toward the turn's character bound).
    fn segment(&self) -> Option<&Segment> {
        match self {
            Self::Text { segment, .. } => Some(segment),
            Self::Tool(_) => None,
        }
    }
}

struct LiveTurn {
    run_id: String,
    phase: Phase,
    /// Every row this turn has emitted, oldest first — one per emitting phase
    /// plus one per tool call, which is the row list a live bubble paints. A
    /// re-attaching client needs the whole turn, not just the phase that happens
    /// to be open: a long think crosses several phases (reasoning, prose, a tool
    /// call, reasoning again), and seeding only the last one is what made a
    /// reopened transcript start mid-thought.
    rows: Vec<LiveRow>,
    /// Rows evicted from the front to stay inside [`MAX_LIVE_TURN_CHARS`] /
    /// [`MAX_LIVE_ROWS`], and the characters they held. Reported so a seeding
    /// client can say the turn's history is partial instead of presenting the
    /// newest rows as if they were the whole thought.
    sequence: Option<u64>,
    assistant_message: Option<(u64, i64)>,
    dropped_rows: usize,
    dropped_chars: usize,
    updated_at: Instant,
}

impl LiveTurn {
    fn new(run_id: String) -> Self {
        Self {
            run_id,
            phase: Phase::Thinking,
            rows: Vec::new(),
            sequence: None,
            assistant_message: None,
            dropped_rows: 0,
            dropped_chars: 0,
            updated_at: Instant::now(),
        }
    }

    /// The row a delta of `kind` extends: the open row when the turn is already
    /// in that phase, a fresh row otherwise (reasoning after prose or after a
    /// tool call is a new phase, and the client seals the previous row there).
    fn open_row(&mut self, kind: RowKind, attempt: Option<u64>) -> &mut Segment {
        let reuse = self.phase == kind.phase()
            && matches!(
                self.rows.last(),
                Some(LiveRow::Text { kind: open, segment }) if *open == kind && segment.attempt == attempt
            );
        if !reuse {
            self.rows.push(LiveRow::Text {
                kind,
                segment: Segment {
                    attempt,
                    ..Segment::default()
                },
            });
        }
        self.rows
            .last_mut()
            .and_then(|row| match row {
                LiveRow::Text { segment, .. } => Some(segment),
                LiveRow::Tool(_) => None,
            })
            .expect("the open row is a text row")
    }

    /// This phase's own text — `None` while the turn is in another phase, so the
    /// current-phase fields stay empty exactly as the client's live row does.
    fn current(&self, kind: RowKind) -> Option<&Segment> {
        if self.phase != kind.phase() {
            return None;
        }
        self.rows.iter().rev().find_map(|row| match row {
            LiveRow::Text {
                kind: row_kind,
                segment,
            } if *row_kind == kind => Some(segment),
            _ => None,
        })
    }

    /// The turn's row for `tool_call_id`, newest first. A start and its
    /// completion are one row, not two.
    fn tool_row_mut(&mut self, tool_call_id: &str, attempt: Option<u64>) -> Option<&mut ToolRow> {
        if tool_call_id.is_empty() {
            return None;
        }
        self.rows.iter_mut().rev().find_map(|row| match row {
            LiveRow::Tool(tool) if tool.tool_call_id == tool_call_id && tool.attempt == attempt => {
                Some(tool)
            }
            _ => None,
        })
    }

    /// Fold a `tool_started`: the model call is over, so the next delta opens a
    /// fresh text row, and the call lands in the row order it was announced in.
    fn record_tool_started(
        &mut self,
        tool_call_id: &str,
        tool_name: &str,
        summary: &str,
        now: Instant,
        attempt: Option<u64>,
    ) {
        if let Some(existing) = self.tool_row_mut(tool_call_id, attempt) {
            existing.done = false;
            existing.success = None;
            existing.duration_ms = None;
            existing.ended_at = None;
            existing.summary = summary.to_string();
            existing.started_at = Some(now);
            return;
        }
        self.rows.push(LiveRow::Tool(ToolRow {
            attempt,
            assistant_message_id: self
                .assistant_message
                .filter(|(id, _)| Some(*id) == attempt)
                .map(|(_, id)| id),
            message_id: None,
            tool_call_id: tool_call_id.to_string(),
            tool_name: tool_name.to_string(),
            summary: summary.to_string(),
            done: false,
            success: None,
            duration_ms: None,
            started_at: Some(now),
            ended_at: None,
        }));
    }

    /// Fold a `tool_completed`. A completion with no matching start (a refused
    /// call, a hold) still lands a closed row: the operator asked for that call
    /// and the transcript has to say how it went.
    fn record_tool_completed(
        &mut self,
        tool_call_id: &str,
        tool_name: &str,
        summary: &str,
        outcome: (bool, u64),
        now: Instant,
        attempt: Option<u64>,
    ) {
        let (success, duration_ms) = outcome;
        if let Some(existing) = self.tool_row_mut(tool_call_id, attempt) {
            existing.done = true;
            existing.success = Some(success);
            existing.duration_ms = Some(duration_ms);
            existing.summary = summary.to_string();
            existing.ended_at = Some(now);
            return;
        }
        self.rows.push(LiveRow::Tool(ToolRow {
            attempt,
            assistant_message_id: self
                .assistant_message
                .filter(|(id, _)| Some(*id) == attempt)
                .map(|(_, id)| id),
            message_id: None,
            tool_call_id: tool_call_id.to_string(),
            tool_name: tool_name.to_string(),
            summary: summary.to_string(),
            done: true,
            success: Some(success),
            duration_ms: Some(duration_ms),
            started_at: None,
            ended_at: Some(now),
        }));
    }

    /// Keep the turn inside its total text bound by dropping whole rows off the
    /// front, then inside [`MAX_LIVE_ROWS`]. The newest row is never dropped
    /// here — its own [`MAX_LIVE_TEXT_CHARS`] cap bounds a single phase.
    fn enforce_bound(&mut self) {
        let mut total: usize = self
            .rows
            .iter()
            .filter_map(LiveRow::segment)
            .map(|segment| segment.stored)
            .sum();
        while total > MAX_LIVE_TURN_CHARS && self.rows.len() > 1 {
            let dropped = self.rows.remove(0);
            let stored = dropped.segment().map_or(0, |segment| segment.stored);
            total = total.saturating_sub(stored);
            self.dropped_rows += 1;
            self.dropped_chars = self.dropped_chars.saturating_add(stored);
        }
        while self.rows.len() > MAX_LIVE_ROWS {
            let dropped = self.rows.remove(0);
            self.dropped_rows += 1;
            self.dropped_chars = self
                .dropped_chars
                .saturating_add(dropped.segment().map_or(0, |segment| segment.stored));
        }
    }
}

/// One row of the in-flight turn, as the live bubble drew it.
#[derive(Debug, Clone, Serialize)]
pub struct LiveRowSnapshot {
    /// `reasoning` | `content` | `tool`.
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcript_attempt: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assistant_message_id: Option<i64>,
    /// The row's text. Empty for a tool row, whose content is `tool_*` below.
    pub text: String,
    /// Characters the phase produced — larger than the kept text only when the
    /// per-row cap cut it.
    pub chars: usize,
    pub truncated: bool,
    /// Age of this row's first delta (its start for a tool row). The seeded
    /// think row's clock reads it, and so does the row order a client paints.
    pub elapsed_ms: Option<u64>,
    /// This row's own span — first delta to last (a tool row's execution time).
    /// The settled `thought for Ns` reads THIS, not the age: a closed row's age
    /// keeps growing for the rest of the turn, so clocking from it reports how
    /// long ago the phase began.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub span_ms: Option<u64>,
    /// Set on a tool row: the call it belongs to, so a client can match a
    /// re-emitted start to the row it already painted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_summary: Option<String>,
    /// `false` while the call is still running.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_done: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_success: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_duration_ms: Option<u64>,
}

impl LiveRowSnapshot {
    fn text(kind: RowKind, segment: &Segment, age: Option<u64>) -> Self {
        Self {
            kind: kind.as_str(),
            transcript_attempt: segment.attempt,
            message_id: segment.message_id,
            assistant_message_id: None,
            text: segment.text.clone(),
            chars: segment.chars,
            truncated: segment.truncated,
            elapsed_ms: age,
            span_ms: segment.span_ms(),
            tool_call_id: None,
            tool_name: None,
            tool_summary: None,
            tool_done: None,
            tool_success: None,
            tool_duration_ms: None,
        }
    }

    fn tool(tool: &ToolRow, age: Option<u64>) -> Self {
        Self {
            kind: "tool",
            transcript_attempt: tool.attempt,
            message_id: tool.message_id,
            assistant_message_id: tool.assistant_message_id,
            text: String::new(),
            chars: 0,
            truncated: false,
            elapsed_ms: age,
            span_ms: tool.span_ms(),
            tool_call_id: Some(tool.tool_call_id.clone()),
            tool_name: Some(tool.tool_name.clone()),
            tool_summary: Some(tool.summary.clone()),
            tool_done: Some(tool.done),
            tool_success: tool.success,
            tool_duration_ms: tool.duration_ms,
        }
    }
}

/// What an attaching client needs to paint the in-flight turn: every text row
/// the turn has emitted (oldest first) and how old the open phase is.
#[derive(Debug, Clone, Serialize)]
pub struct LiveTurnSnapshot {
    pub run_id: String,
    /// Activity included in this snapshot, for joining the live stream.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sequence: Option<u64>,
    /// `thinking` | `reasoning` | `writing` | `executing`.
    pub phase: &'static str,
    pub reasoning: String,
    /// Characters the phase produced — larger than the kept text only when the
    /// cap cut it.
    pub reasoning_chars: usize,
    pub reasoning_truncated: bool,
    pub content: String,
    pub content_chars: usize,
    pub content_truncated: bool,
    /// Age of the reported phase. Matches the `elapsed_ms` the emitter stamps
    /// on its deltas, so a seeded think row reads the phase's real span.
    pub elapsed_ms: Option<u64>,
    /// Age of the newest frame — a client can tell a live tail from a stall.
    pub age_ms: u64,
    /// Every text row of this turn, oldest first — the whole turn a client that
    /// attaches mid-flight has to paint. The fields above describe only the OPEN
    /// phase (the last row), which is all a single-phase turn needs.
    pub rows: Vec<LiveRowSnapshot>,
    /// Rows (and their characters) that fell out of the turn's total bound. A
    /// client says so rather than presenting the surviving rows as the whole
    /// thought.
    pub dropped_rows: usize,
    pub dropped_chars: usize,
}

/// The bus frame's shape, reduced to what this registry folds. One view, so a
/// delta parse never materializes the `accumulated` snapshot the wire also
/// carries.
#[derive(Deserialize)]
struct WireFrame {
    session_id: Arc<str>,
    sequence: Option<u64>,
    run_id: Arc<str>,
    #[serde(default)]
    transcript_attempt: Option<u64>,
    activity: WireActivity,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum WireActivity {
    RunStarted {},
    ReasoningDelta {
        #[serde(default)]
        delta: String,
        #[serde(default)]
        elapsed_ms: Option<u64>,
    },
    ContentDelta {
        #[serde(default)]
        delta: String,
    },
    ToolStarted {
        #[serde(default)]
        tool_call_id: String,
        #[serde(default)]
        tool_name: String,
        #[serde(default)]
        summary: String,
    },
    ToolCompleted {
        #[serde(default)]
        tool_call_id: String,
        #[serde(default)]
        tool_name: String,
        #[serde(default)]
        summary: String,
        #[serde(default)]
        success: bool,
        #[serde(default)]
        duration_ms: Option<u64>,
    },
    TranscriptCommitted {
        message_id: i64,
        tool_call_id: Option<String>,
    },
    ApprovalRequested {},
    RunCompleted {},
    #[serde(other)]
    Other,
}

/// Per-session live-turn text, folded from the bus. See the module docs.
#[derive(Default)]
pub struct LiveTurnRegistry {
    turns: Mutex<HashMap<String, LiveTurn>>,
}

impl LiveTurnRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Fold one serialized activity frame into the registry. Cheap enough for
    /// the publish path: a reduced parse, one map lookup, one bounded append.
    pub fn observe_frame(&self, json: &str) {
        let Ok(frame) = serde_json::from_str::<WireFrame>(json) else {
            return;
        };
        let session = frame.session_id.to_string();
        let run_id = frame.run_id.to_string();
        let now = Instant::now();
        let mut turns = self.turns.lock().expect("live turn registry");
        if !matches!(frame.activity, WireActivity::RunStarted {})
            && turns
                .get(&session)
                .is_some_and(|turn| turn.run_id != run_id)
        {
            return;
        }
        let attempt = frame.transcript_attempt;
        match &frame.activity {
            WireActivity::RunStarted {} => {
                turns.insert(session.clone(), LiveTurn::new(run_id));
            }
            WireActivity::ReasoningDelta { delta, elapsed_ms } => {
                let turn = turns
                    .entry(session.clone())
                    .or_insert_with(|| LiveTurn::new(run_id));
                // Reasoning after text or a tool is a NEW phase: the client
                // seals the previous row and starts another, so a fresh row
                // opens here and inherits the emitter's age.
                let age = Duration::from_millis(elapsed_ms.unwrap_or(0));
                // The emitter's age is the authority on when the phase began;
                // the earliest stamp wins so a frame that reveals an older
                // start (a client that attached mid-phase) corrects the clock
                // instead of resetting it.
                let candidate = now.checked_sub(age).unwrap_or(now);
                {
                    let segment = turn.open_row(RowKind::Reasoning, attempt);
                    segment.started_at = Some(match segment.started_at {
                        Some(existing) if existing <= candidate => existing,
                        _ => candidate,
                    });
                    segment.push(delta);
                    segment.last_at = Some(now);
                }
                turn.phase = Phase::Reasoning;
                turn.enforce_bound();
                turn.updated_at = now;
            }
            WireActivity::ContentDelta { delta } => {
                let turn = turns
                    .entry(session.clone())
                    .or_insert_with(|| LiveTurn::new(run_id));
                {
                    let segment = turn.open_row(RowKind::Content, attempt);
                    segment.started_at.get_or_insert(now);
                    segment.push(delta);
                    segment.last_at = Some(now);
                }
                turn.phase = Phase::Writing;
                turn.enforce_bound();
                turn.updated_at = now;
            }
            WireActivity::ToolStarted {
                tool_call_id,
                tool_name,
                summary,
            } => {
                // The model call is over: the next delta opens a fresh row,
                // exactly as the client's chronological rows do. The sealed rows
                // keep their text, and the call lands where it was announced so
                // a client that attaches later paints what each thought did.
                let turn = turns
                    .entry(session.clone())
                    .or_insert_with(|| LiveTurn::new(run_id));
                turn.phase = Phase::Executing;
                turn.record_tool_started(tool_call_id, tool_name, summary, now, attempt);
                turn.enforce_bound();
                turn.updated_at = now;
            }
            WireActivity::ToolCompleted {
                tool_call_id,
                tool_name,
                summary,
                success,
                duration_ms,
            } => {
                let turn = turns
                    .entry(session.clone())
                    .or_insert_with(|| LiveTurn::new(run_id));
                turn.phase = Phase::Executing;
                turn.record_tool_completed(
                    tool_call_id,
                    tool_name,
                    summary,
                    (*success, duration_ms.unwrap_or(0)),
                    now,
                    attempt,
                );
                turn.enforce_bound();
                turn.updated_at = now;
            }
            WireActivity::TranscriptCommitted {
                message_id,
                tool_call_id,
            } => {
                if let (Some(turn), Some(attempt)) = (turns.get_mut(&session), attempt) {
                    if let Some(call_id) = tool_call_id {
                        if let Some(tool) = turn.tool_row_mut(call_id, Some(attempt)) {
                            tool.message_id = Some(*message_id);
                        }
                    } else {
                        turn.assistant_message = Some((attempt, *message_id));
                        for row in &mut turn.rows {
                            if let LiveRow::Text { segment, .. } = row {
                                if segment.attempt == Some(attempt) {
                                    segment.message_id = Some(*message_id);
                                }
                            }
                        }
                    }
                }
            }
            WireActivity::ApprovalRequested {} => {
                if let Some(turn) = turns.get_mut(&session) {
                    turn.phase = Phase::Executing;
                    turn.updated_at = now;
                }
            }
            WireActivity::Other => {
                // Status/usage/context frames carry no text and never change
                // what the bubble shows; they do keep the turn visibly alive.
                if let Some(turn) = turns.get_mut(&session) {
                    turn.updated_at = now;
                }
            }
            WireActivity::RunCompleted {} => {
                turns.remove(&session);
            }
        }
        if let Some(turn) = turns.get_mut(&session) {
            turn.sequence = turn.sequence.max(frame.sequence);
        }
        if turns.len() > MAX_TRACKED_SESSIONS {
            turns.retain(|_, turn| now.duration_since(turn.updated_at) <= STALE_AFTER);
        }
    }

    /// The in-flight turn for `session`, or `None` when it has none: no run, a
    /// terminal this gateway saw, or a tail old enough to be dead.
    pub fn snapshot(&self, session: &str) -> Option<LiveTurnSnapshot> {
        let now = Instant::now();
        let turns = self.turns.lock().expect("live turn registry");
        let turn = turns.get(session)?;
        let age = now.duration_since(turn.updated_at);
        if age > STALE_AFTER {
            return None;
        }
        let phase_age =
            |started: Option<Instant>| started.map(|at| now.duration_since(at).as_millis() as u64);
        let row_age = |segment: &Segment| phase_age(segment.started_at);
        let reasoning = turn.current(RowKind::Reasoning);
        let content = turn.current(RowKind::Content);
        let elapsed_ms = match turn.phase {
            Phase::Reasoning => reasoning.and_then(row_age),
            Phase::Writing => content.and_then(row_age),
            _ => None,
        };
        Some(LiveTurnSnapshot {
            run_id: turn.run_id.clone(),
            sequence: turn.sequence,
            phase: turn.phase.as_str(),
            reasoning: reasoning.map_or_else(String::new, |segment| segment.text.clone()),
            reasoning_chars: reasoning.map_or(0, |segment| segment.chars),
            reasoning_truncated: reasoning.is_some_and(|segment| segment.truncated),
            content: content.map_or_else(String::new, |segment| segment.text.clone()),
            content_chars: content.map_or(0, |segment| segment.chars),
            content_truncated: content.is_some_and(|segment| segment.truncated),
            elapsed_ms,
            age_ms: age.as_millis() as u64,
            rows: turn
                .rows
                .iter()
                .map(|row| match row {
                    LiveRow::Text { kind, segment } => {
                        LiveRowSnapshot::text(*kind, segment, row_age(segment))
                    }
                    LiveRow::Tool(tool) => LiveRowSnapshot::tool(tool, phase_age(tool.started_at)),
                })
                .collect(),
            dropped_rows: turn.dropped_rows,
            dropped_chars: turn.dropped_chars,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // The wire contract under test is shared::activity's — serialize the REAL
    // activity events so a field rename there fails here instead of silently
    // emptying the registry.
    use shared::activity::{AgentActivity, AgentActivityEvent, AGENT_ACTIVITY_SCHEMA_VERSION};

    fn frame(activity: AgentActivity) -> String {
        serde_json::to_string(&AgentActivityEvent {
            transcript_attempt: None,
            schema_version: AGENT_ACTIVITY_SCHEMA_VERSION,
            sequence: 1,
            session_id: "s1".into(),
            run_id: "r1".into(),
            parent_session_id: None,
            swarm: None,
            timestamp: chrono::Utc::now(),
            activity,
            durable: true,
        })
        .expect("frame json")
    }

    #[test]
    fn committed_ids_link_only_the_matching_attempt_and_result() {
        let registry = LiveTurnRegistry::new();
        let observe = |sequence, attempt, activity: serde_json::Value| {
            registry.observe_frame(
                &serde_json::json!({
                    "session_id": "s", "run_id": "r", "sequence": sequence,
                    "transcript_attempt": attempt, "activity": activity,
                })
                .to_string(),
            );
        };
        use serde_json::json;
        observe(1, 1, json!({"type": "content_delta", "delta": "same"}));
        observe(
            2,
            1,
            json!({"type": "transcript_committed", "message_id": 11}),
        );
        observe(
            3,
            1,
            json!({"type": "tool_started", "tool_call_id": "call_0"}),
        );
        let snapshot = registry.snapshot("s").unwrap();
        assert_eq!(snapshot.rows[0].message_id, Some(11));
        assert_eq!(snapshot.rows[1].assistant_message_id, Some(11));
        assert_eq!(snapshot.rows[1].message_id, None);
        observe(
            4,
            1,
            json!({"type": "tool_completed", "tool_call_id": "call_0"}),
        );
        observe(
            5,
            1,
            json!({"type": "transcript_committed", "tool_call_id": "call_0", "message_id": 12}),
        );
        observe(6, 2, json!({"type": "content_delta", "delta": "same"}));
        observe(
            7,
            2,
            json!({"type": "tool_started", "tool_call_id": "call_0"}),
        );
        let snapshot = registry.snapshot("s").unwrap();
        assert_eq!(snapshot.sequence, Some(7));
        assert_eq!(
            snapshot
                .rows
                .iter()
                .map(|row| row.message_id)
                .collect::<Vec<_>>(),
            vec![Some(11), Some(12), None, None]
        );
        assert_eq!(snapshot.rows[3].tool_done, Some(false));
    }

    fn reasoning(delta: &str, elapsed_ms: Option<u64>) -> String {
        frame(AgentActivity::ReasoningDelta {
            delta: delta.to_string(),
            accumulated: format!("IGNORED SNAPSHOT {delta}"),
            accumulated_truncated: false,
            delta_only: false,
            elapsed_ms,
        })
    }

    fn content(delta: &str) -> String {
        frame(AgentActivity::ContentDelta {
            delta: delta.to_string(),
            accumulated: delta.to_string(),
            accumulated_truncated: false,
            delta_only: false,
        })
    }

    #[test]
    fn accumulates_the_current_phase_and_reports_its_age() {
        let registry = LiveTurnRegistry::new();
        registry.observe_frame(&reasoning("Let me think", Some(0)));
        registry.observe_frame(&reasoning(" through it", Some(4_000)));
        let snapshot = registry.snapshot("s1").expect("live turn");
        // The delta is the authority, never the repeated snapshot.
        assert_eq!(snapshot.reasoning, "Let me think through it");
        assert_eq!(snapshot.reasoning_chars, 23);
        assert!(!snapshot.reasoning_truncated);
        assert_eq!(snapshot.phase, "reasoning");
        // The age comes from the phase's start, not from the newest frame.
        assert!(
            snapshot.elapsed_ms.is_some_and(|ms| ms >= 4_000),
            "{snapshot:?}"
        );
    }

    #[test]
    fn a_tool_seals_the_segments_and_the_next_phase_starts_clean() {
        let registry = LiveTurnRegistry::new();
        registry.observe_frame(&reasoning("planning", Some(0)));
        registry.observe_frame(&frame(AgentActivity::ToolStarted {
            tool_call_id: "c1".into(),
            tool_name: "read".into(),
            summary: "Reading x".into(),
            arguments_json: None,
        }));
        let executing = registry.snapshot("s1").expect("live turn");
        assert_eq!(executing.phase, "executing");
        assert_eq!(executing.reasoning_chars, 0, "sealed text is not live");
        registry.observe_frame(&reasoning("next thought", Some(1_500)));
        let next = registry.snapshot("s1").expect("live turn");
        assert_eq!(next.reasoning, "next thought");
        assert_eq!(next.phase, "reasoning");
    }

    #[test]
    fn content_and_reasoning_track_their_own_segments() {
        let registry = LiveTurnRegistry::new();
        registry.observe_frame(&content("Hello"));
        registry.observe_frame(&content(" world"));
        let writing = registry.snapshot("s1").expect("live turn");
        assert_eq!(writing.content, "Hello world");
        assert_eq!(writing.phase, "writing");
        assert_eq!(writing.reasoning_chars, 0);
    }

    #[test]
    fn the_terminal_frame_ends_the_live_turn() {
        let registry = LiveTurnRegistry::new();
        registry.observe_frame(&reasoning("thinking", Some(0)));
        assert!(registry.snapshot("s1").is_some());
        registry.observe_frame(&frame(AgentActivity::RunCompleted {
            status: "completed".into(),
            content: "answer".into(),
            reasoning: None,
            error: None,
        }));
        assert!(
            registry.snapshot("s1").is_none(),
            "the persisted turn owns it now"
        );
    }

    #[test]
    fn text_stops_at_the_cap_and_says_so() {
        let registry = LiveTurnRegistry::new();
        let chunk = "x".repeat(MAX_LIVE_TEXT_CHARS);
        registry.observe_frame(&reasoning(&chunk, Some(0)));
        registry.observe_frame(&reasoning("overflow", Some(10)));
        let snapshot = registry.snapshot("s1").expect("live turn");
        assert_eq!(snapshot.reasoning_chars, MAX_LIVE_TEXT_CHARS + 8);
        assert!(snapshot.reasoning_truncated);
        assert_eq!(snapshot.reasoning.chars().count(), MAX_LIVE_TEXT_CHARS);
    }

    #[test]
    fn non_activity_and_unknown_frames_change_nothing() {
        let registry = LiveTurnRegistry::new();
        // The durable oxloop.event shape (no `activity` object).
        registry.observe_frame(r#"{"runtime":"oxloop","event":{"name":"oxloop.started"}}"#);
        assert!(registry.snapshot("s1").is_none());
        registry.observe_frame(&reasoning("kept", Some(0)));
        registry.observe_frame(r#"{"session_id":"s1","run_id":"r1","activity":{"type":"status","phase":"thinking","message":"x"}}"#);
        let kept = registry.snapshot("s1").expect("live turn");
        assert_eq!(kept.reasoning, "kept");
    }

    #[test]
    fn an_unknown_session_has_no_live_turn() {
        let registry = LiveTurnRegistry::new();
        assert!(registry.snapshot("nobody").is_none());
    }

    #[test]
    fn a_late_client_still_sees_every_phase_of_the_turn() {
        // The complaint this registry fixes: a long think crosses several phases,
        // and a pane reopened after the tool call must still paint the reasoning
        // that came before it — otherwise the transcript starts mid-thought.
        let registry = LiveTurnRegistry::new();
        registry.observe_frame(&reasoning("first thought", Some(30_000)));
        registry.observe_frame(&content("partial answer"));
        registry.observe_frame(&frame(AgentActivity::ToolStarted {
            tool_call_id: "c1".into(),
            tool_name: "read".into(),
            summary: "Reading x".into(),
            arguments_json: None,
        }));
        registry.observe_frame(&reasoning("second thought", Some(90_000)));
        let snapshot = registry.snapshot("s1").expect("live turn");
        let rows: Vec<(&str, &str)> = snapshot
            .rows
            .iter()
            .map(|row| (row.kind, row.text.as_str()))
            .collect();
        // The call sits between the two thoughts that framed it, so a seeded
        // bubble shows what each thought did instead of a stack of thoughts.
        assert_eq!(
            rows,
            [
                ("reasoning", "first thought"),
                ("content", "partial answer"),
                ("tool", ""),
                ("reasoning", "second thought"),
            ]
        );
        assert_eq!(snapshot.rows[2].tool_name.as_deref(), Some("read"));
        assert_eq!(snapshot.rows[2].tool_done, Some(false));
        // Each row carries its own start age, so a client can order and clock
        // them without guessing.
        assert!(snapshot.rows[0].elapsed_ms.is_some_and(|ms| ms >= 30_000));
        assert_eq!(snapshot.dropped_rows, 0);
        // The current-phase fields still describe only the open phase.
        assert_eq!(snapshot.reasoning, "second thought");
        assert_eq!(snapshot.reasoning_chars, 14);
    }

    #[test]
    fn a_closed_phase_reports_its_own_span_beside_its_age() {
        // The operator's report: a tool-heavy turn seeded 11 `thought for 8m 10s`
        // rows whose real spans were 90 s or less, because every settled row was
        // clocked to the read instead of to the phase's last delta.
        let now = Instant::now();
        let mut turn = LiveTurn::new("r1".into());
        turn.phase = Phase::Executing;
        turn.rows.push(LiveRow::Text {
            kind: RowKind::Reasoning,
            segment: Segment {
                text: "one thought".into(),
                chars: 11,
                stored: 11,
                truncated: false,
                started_at: Some(now - Duration::from_secs(500)),
                last_at: Some(now - Duration::from_secs(410)),
                ..Segment::default()
            },
        });
        let registry = LiveTurnRegistry::new();
        registry
            .turns
            .lock()
            .expect("registry")
            .insert("s1".into(), turn);
        let snapshot = registry.snapshot("s1").expect("live turn");
        let row = &snapshot.rows[0];
        assert!(row.elapsed_ms.is_some_and(|ms| ms >= 500_000), "{row:?}");
        assert_eq!(row.span_ms, Some(90_000));
    }

    #[test]
    fn a_tool_call_is_one_row_closed_by_its_completion() {
        let registry = LiveTurnRegistry::new();
        registry.observe_frame(&reasoning("look at the tree", Some(0)));
        registry.observe_frame(&frame(AgentActivity::ToolStarted {
            tool_call_id: "c1".into(),
            tool_name: "glob".into(),
            summary: "Listing files".into(),
            arguments_json: None,
        }));
        registry.observe_frame(&frame(AgentActivity::ToolCompleted {
            tool_call_id: "c1".into(),
            tool_name: "glob".into(),
            summary: "Listed 12 files".into(),
            success: true,
            duration_ms: 40,
            arguments_json: None,
            error: None,
            output_preview: None,
            exit_code: None,
        }));
        let snapshot = registry.snapshot("s1").expect("live turn");
        let kinds: Vec<&str> = snapshot.rows.iter().map(|row| row.kind).collect();
        assert_eq!(kinds, ["reasoning", "tool"], "one row, not two");
        let tool = &snapshot.rows[1];
        assert_eq!(tool.tool_call_id.as_deref(), Some("c1"));
        assert_eq!(tool.tool_summary.as_deref(), Some("Listed 12 files"));
        assert_eq!(tool.tool_done, Some(true));
        assert_eq!(tool.tool_success, Some(true));
        assert_eq!(tool.span_ms, Some(40));
    }

    #[test]
    fn a_completion_without_a_start_still_lands_a_closed_row() {
        // A refused or held call never emits `tool_started`; the transcript
        // still owes the operator a row saying how it went.
        let registry = LiveTurnRegistry::new();
        registry.observe_frame(&reasoning("try it", Some(0)));
        registry.observe_frame(&frame(AgentActivity::ToolCompleted {
            tool_call_id: "c9".into(),
            tool_name: "process_exec".into(),
            summary: "Blocked by policy".into(),
            success: false,
            duration_ms: 0,
            arguments_json: None,
            error: Some("blocked".into()),
            output_preview: None,
            exit_code: None,
        }));
        let snapshot = registry.snapshot("s1").expect("live turn");
        let tool = snapshot.rows.last().expect("a tool row");
        assert_eq!(tool.kind, "tool");
        assert_eq!(tool.tool_done, Some(true));
        assert_eq!(tool.tool_success, Some(false));
        assert_eq!(tool.tool_summary.as_deref(), Some("Blocked by policy"));
    }

    #[test]
    fn a_turn_past_its_row_bound_drops_the_oldest_rows() {
        // Tool rows carry no text, so the character bound can never evict them;
        // the row bound is what keeps a long tool-heavy loop finite.
        let registry = LiveTurnRegistry::new();
        for beat in 0..(MAX_LIVE_ROWS + 8) {
            registry.observe_frame(&frame(AgentActivity::ToolStarted {
                tool_call_id: format!("c{beat}"),
                tool_name: "read".into(),
                summary: "Reading".into(),
                arguments_json: None,
            }));
        }
        let snapshot = registry.snapshot("s1").expect("live turn");
        assert_eq!(snapshot.rows.len(), MAX_LIVE_ROWS);
        assert_eq!(snapshot.dropped_rows, 8);
        let newest = format!("c{}", MAX_LIVE_ROWS + 7);
        assert_eq!(
            snapshot
                .rows
                .last()
                .and_then(|row| row.tool_call_id.as_deref()),
            Some(newest.as_str())
        );
    }

    #[test]
    fn a_turn_past_its_total_bound_drops_oldest_rows_and_reports_them() {
        let registry = LiveTurnRegistry::new();
        let chunk = "y".repeat(MAX_LIVE_TEXT_CHARS);
        for beat in 0..3 {
            if beat > 0 {
                registry.observe_frame(&frame(AgentActivity::ToolStarted {
                    tool_call_id: format!("c{beat}"),
                    tool_name: "read".into(),
                    summary: "Reading".into(),
                    arguments_json: None,
                }));
            }
            registry.observe_frame(&reasoning(&chunk, Some(0)));
        }
        let snapshot = registry.snapshot("s1").expect("live turn");
        // Three capped phases overflow the turn bound by one row, so the OLDEST
        // text row goes and the tool row after it survives.
        assert_eq!(snapshot.dropped_rows, 1);
        assert_eq!(snapshot.dropped_chars, MAX_LIVE_TEXT_CHARS);
        assert_eq!(
            snapshot.rows.len(),
            4,
            "the newest text rows are the ones kept"
        );
        let newest = snapshot.rows.last().expect("the open row");
        assert_eq!(newest.kind, "reasoning");
        assert_eq!(newest.chars, MAX_LIVE_TEXT_CHARS);
    }
}
