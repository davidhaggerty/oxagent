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
//! This registry keeps a capped copy of the current turn's text per session, in
//! the rows the live bubble paints — one per emitting phase, in arrival order —
//! folded from the same bus frames every live surface already consumes, so an
//! attaching client can seed its bubble from
//! `GET /api/v1/sessions/:id/oxloop/live` instead of waiting for a token. The
//! turn is what a re-attaching pane has to reproduce: a long think crosses
//! reasoning, prose, and tool phases, so every phase's row has to survive the
//! flip — the open phase alone starts a transcript mid-thought.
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
    text: String,
    chars: usize,
    stored: usize,
    truncated: bool,
    started_at: Option<Instant>,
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

/// One chronological row of the in-flight turn: a single emitting phase's text.
struct LiveRow {
    kind: RowKind,
    segment: Segment,
}

struct LiveTurn {
    run_id: String,
    phase: Phase,
    /// Every text row this turn has emitted, oldest first — one per emitting
    /// phase, which is the row list a live bubble paints. A re-attaching client
    /// needs the whole turn, not just the phase that happens to be open: a long
    /// think crosses several phases (reasoning, prose, a tool call, reasoning
    /// again), and seeding only the last one is what made a reopened transcript
    /// start mid-thought.
    rows: Vec<LiveRow>,
    /// Rows evicted from the front to stay inside [`MAX_LIVE_TURN_CHARS`], and
    /// the characters they held. Reported so a seeding client can say the
    /// turn's history is partial instead of presenting the newest rows as if
    /// they were the whole thought.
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
            dropped_rows: 0,
            dropped_chars: 0,
            updated_at: Instant::now(),
        }
    }

    /// The row a delta of `kind` extends: the open row when the turn is already
    /// in that phase, a fresh row otherwise (reasoning after prose or after a
    /// tool call is a new phase, and the client seals the previous row there).
    fn open_row(&mut self, kind: RowKind) -> &mut Segment {
        let reuse =
            self.phase == kind.phase() && self.rows.last().is_some_and(|row| row.kind == kind);
        if !reuse {
            self.rows.push(LiveRow {
                kind,
                segment: Segment::default(),
            });
        }
        &mut self.rows.last_mut().expect("a row is always open").segment
    }

    /// This phase's own text — `None` while the turn is in another phase, so the
    /// current-phase fields stay empty exactly as the client's live row does.
    fn current(&self, kind: RowKind) -> Option<&Segment> {
        if self.phase != kind.phase() {
            return None;
        }
        self.rows
            .iter()
            .rev()
            .find(|row| row.kind == kind)
            .map(|row| &row.segment)
    }

    /// Keep the turn inside its total text bound by dropping whole rows off the
    /// front. The newest row is never dropped here — its own
    /// [`MAX_LIVE_TEXT_CHARS`] cap bounds a single phase.
    fn enforce_bound(&mut self) {
        let mut total: usize = self.rows.iter().map(|row| row.segment.stored).sum();
        while total > MAX_LIVE_TURN_CHARS && self.rows.len() > 1 {
            let dropped = self.rows.remove(0);
            total = total.saturating_sub(dropped.segment.stored);
            self.dropped_rows += 1;
            self.dropped_chars = self.dropped_chars.saturating_add(dropped.segment.stored);
        }
    }
}

/// One row of the in-flight turn, as the live bubble drew it.
#[derive(Debug, Clone, Serialize)]
pub struct LiveRowSnapshot {
    /// `reasoning` | `content`.
    pub kind: &'static str,
    pub text: String,
    /// Characters the phase produced — larger than the kept text only when the
    /// per-row cap cut it.
    pub chars: usize,
    pub truncated: bool,
    /// Age of this row's first delta. The seeded think row's clock reads it, and
    /// so does the row order a client paints.
    pub elapsed_ms: Option<u64>,
}

/// What an attaching client needs to paint the in-flight turn: every text row
/// the turn has emitted (oldest first) and how old the open phase is.
#[derive(Debug, Clone, Serialize)]
pub struct LiveTurnSnapshot {
    pub run_id: String,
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
    run_id: Arc<str>,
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
    ToolStarted {},
    ToolCompleted {},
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
        match &frame.activity {
            WireActivity::RunStarted {} => {
                turns.insert(session, LiveTurn::new(run_id));
            }
            WireActivity::ReasoningDelta { delta, elapsed_ms } => {
                let turn = turns
                    .entry(session)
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
                    let segment = turn.open_row(RowKind::Reasoning);
                    segment.started_at = Some(match segment.started_at {
                        Some(existing) if existing <= candidate => existing,
                        _ => candidate,
                    });
                    segment.push(delta);
                }
                turn.phase = Phase::Reasoning;
                turn.enforce_bound();
                turn.updated_at = now;
            }
            WireActivity::ContentDelta { delta } => {
                let turn = turns
                    .entry(session)
                    .or_insert_with(|| LiveTurn::new(run_id));
                {
                    let segment = turn.open_row(RowKind::Content);
                    segment.started_at.get_or_insert(now);
                    segment.push(delta);
                }
                turn.phase = Phase::Writing;
                turn.enforce_bound();
                turn.updated_at = now;
            }
            WireActivity::ToolStarted {} => {
                // The model call is over: the next one opens a fresh row, exactly
                // as the client's chronological rows do. The sealed rows keep
                // their text — a client that attaches later still paints them.
                if let Some(turn) = turns.get_mut(&session) {
                    turn.phase = Phase::Executing;
                    turn.updated_at = now;
                }
            }
            WireActivity::ToolCompleted {} | WireActivity::ApprovalRequested {} => {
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
                .map(|row| LiveRowSnapshot {
                    kind: row.kind.as_str(),
                    text: row.segment.text.clone(),
                    chars: row.segment.chars,
                    truncated: row.segment.truncated,
                    elapsed_ms: row_age(&row.segment),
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
        assert_eq!(
            rows,
            [
                ("reasoning", "first thought"),
                ("content", "partial answer"),
                ("reasoning", "second thought"),
            ]
        );
        // Each row carries its own start age, so a client can order and clock
        // them without guessing.
        assert!(snapshot.rows[0].elapsed_ms.is_some_and(|ms| ms >= 30_000));
        assert_eq!(snapshot.dropped_rows, 0);
        // The current-phase fields still describe only the open phase.
        assert_eq!(snapshot.reasoning, "second thought");
        assert_eq!(snapshot.reasoning_chars, 14);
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
        assert_eq!(snapshot.rows.len(), 2, "the newest rows are the ones kept");
        assert_eq!(snapshot.dropped_rows, 1);
        assert_eq!(snapshot.dropped_chars, MAX_LIVE_TEXT_CHARS);
    }
}
