//! [`TurnSource`] — the single seam over "how does this loop fetch one model
//! response."
//!
//! The non-streaming and streaming OxLoop bodies (`run_prepared_prompt` and
//! `run_prepared_prompt_streaming` in `runner.rs`) are otherwise identical: the
//! same iteration budget, tool-call dispatch, empty-response retry,
//! malformed-argument retry, final-answer persistence, and max-iterations
//! terminal handling. They diverge only in how they obtain a model turn. This
//! trait captures that divergence so the reasoning loop itself can be written
//! once (see `Agent::run_reasoning_loop`).
//!
//! Two impls:
//! - [`WholeTurn`] wraps `LLMProvider::chat` and returns the complete
//!   `ChatResponse` with its real token `usage`.
//! - [`StreamingTurn`] wraps `LLMProvider::chat_stream`, accumulates the chunk
//!   stream (emitting per-token `ContentDelta`/`ReasoningDelta` activity), and
//!   handles mid-stream errors. Its token `usage` is captured from the
//!   provider's terminal usage chunk (requested via `stream_options.include_usage`
//!   at the provider layer); it stays zero for providers that don't emit one.
//!
//! Both impls share a live cancellation flag: the streaming impl polls it
//! between chunks to stop mid-generation; the whole-turn impl ignores it (the
//! loop checks it before each call).

use std::future::Future as _;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use async_trait::async_trait;
use futures::StreamExt;
use llm_providers::{
    ChatMessage, ChatResponse, LLMProvider, ProviderType, TokenUsage, ToolChoice, ToolSchema,
};
use shared::error::{Error, Result};
use shared::types::ToolCall;
use tokio_util::sync::CancellationToken;

use crate::{ActivityEmitter, AgentActivity};

/// One model turn in the shape the shared reasoning loop consumes. This is the
/// common projection of a whole `ChatResponse` (non-streaming) and an
/// accumulated chunk stream (streaming): content text, optional reasoning,
/// any tool calls the model requested, the provider's finish reason, and token
/// usage for telemetry.
pub(super) struct ModelTurn {
    pub content: String,
    pub reasoning_content: Option<String>,
    pub tool_calls: Vec<ToolCall>,
    pub finish_reason: Option<String>,
    pub usage: TokenUsage,
    /// Wall-clock span of the reasoning phase — first reasoning delta to the
    /// last — for the UI's "thought for Ns" line. Measured only on the
    /// streaming path (the non-streaming response arrives whole, so there is
    /// no observable thinking window); `None` when the turn produced no
    /// reasoning text.
    pub reasoning_ms: Option<u64>,
    /// Stream phase windows (open / first token / decode, split reasoning vs
    /// content). All `None` on the non-streaming path.
    pub stream_timing: TurnStreamTiming,
    /// True when provider text was bounded by the host before it reached the
    /// UI or persisted trajectory. Tool calls are still collected after the
    /// text cap so a verbose preamble cannot hide a requested action.
    pub text_truncated: bool,
    /// Transport guard ceiling, when the provider stopped before a terminal frame.
    pub stream_cap_bytes: Option<usize>,
}

/// Wall-clock stream phases for one model turn, measured on the streaming
/// path only (a whole-turn response has no observable chunk boundaries).
/// Durations, not rates — readers derive tok/s as completion tokens over
/// [`Self::decode_ms`], so the numbers never contradict the token counts
/// they were computed from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct TurnStreamTiming {
    /// Request send → stream open: connect plus the provider's pre-stream
    /// retry ladder.
    pub open_ms: Option<u64>,
    /// Stream open → first output-carrying chunk (time to first token).
    /// Heartbeats and keep-alives do not start this clock — they prove the
    /// connection is warm, never that the model said anything.
    pub first_token_ms: Option<u64>,
    /// First → last output-carrying chunk: the blended decode window.
    /// Thinking pauses between token bursts are real production time and stay
    /// inside the window — this is experienced speed, not hardware decode
    /// speed; the two phase windows below split the blend.
    pub decode_ms: Option<u64>,
    /// First → last reasoning delta.
    pub reasoning_decode_ms: Option<u64>,
    /// First → last content delta.
    pub content_decode_ms: Option<u64>,
}

/// Keep the recovery snapshot on each transient delta small. The desktop
/// app appends `delta` after this prefix is capped; sending the full 64 KiB
/// accumulated answer on every provider token turns one pathological answer
/// into an O(n²) SSE/UI payload.
const MAX_LIVE_ACCUMULATED_CHARS: usize = 1024;

/// The live `accumulated` frame field carried on every content/reasoning
/// delta: the first `MAX_LIVE_ACCUMULATED_CHARS` chars of the answer plus
/// whether the full answer exceeds that bound. Incremental by design — the
/// prefix freezes once complete and the char count advances by each accepted
/// delta, so per-delta work is O(delta). The previous shape re-walked the
/// whole answer's chars twice per token (`take(1024).collect()` +
/// `chars().count()`), O(answer) per delta across a streaming turn.
struct LiveAccumulatedSnapshot {
    prefix: String,
    prefix_complete: bool,
    total_chars: usize,
}

impl LiveAccumulatedSnapshot {
    fn new() -> Self {
        Self {
            prefix: String::new(),
            prefix_complete: false,
            total_chars: 0,
        }
    }

    fn push(&mut self, accepted: &str) {
        self.total_chars += accepted.chars().count();
        if self.prefix_complete {
            return;
        }
        let prefix_chars = self.prefix.chars().count();
        if prefix_chars < MAX_LIVE_ACCUMULATED_CHARS {
            let tail: String = accepted
                .chars()
                .take(MAX_LIVE_ACCUMULATED_CHARS - prefix_chars)
                .collect();
            self.prefix.push_str(&tail);
        }
        if self.prefix.chars().count() >= MAX_LIVE_ACCUMULATED_CHARS {
            self.prefix_complete = true;
        }
    }

    /// The frame's values: the frozen prefix (owned for the event payload —
    /// the one bounded allocation) and the exceeds-bound flag.
    fn snapshot_owned(&self) -> (String, bool) {
        (
            self.prefix.clone(),
            self.total_chars > MAX_LIVE_ACCUMULATED_CHARS,
        )
    }
}

/// Fetch one model turn from the underlying provider.
///
/// Implementations decide whether the response arrives whole (`chat`) or as a
/// streamed sequence of deltas (`chat_stream`). The caller owns retry budgets
/// and the reasoning loop; this method is a straight fetch that surfaces errors
/// — including the recoverable malformed-tool-argument parse error, which the
/// shared loop re-prompts on rather than aborting.
#[async_trait]
pub(super) trait TurnSource: Send + Sync {
    async fn fetch_turn(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolSchema],
        tool_choice: ToolChoice,
    ) -> Result<ModelTurn>;
}

/// The turn's output-silence deadline (`[agent.loop] max_turn_seconds`).
/// Covers request open and drain, including the provider's retry ladder.
/// The streaming drain slides the deadline to one interval past the last
/// chunk carrying model output, so a stream that keeps producing — slowly,
/// or for far longer than the interval — is never cut, while heartbeats alone
/// never move it. `None` (deadline unset) never fires.
struct TurnDeadline {
    sleep: Option<std::pin::Pin<Box<tokio::time::Sleep>>>,
}

/// A decoder on this host answers at a fraction of a hosted endpoint's rate
/// and pays a long prefill before its first token, so a local stream's base
/// silence budget is tripled. Output slides either budget forward; this only
/// widens the window a genuinely silent local stream may take.
const LOCAL_TURN_TIMEOUT_MULTIPLIER: u32 = 3;

/// The base silence budget for this turn: `[agent.loop] max_turn_seconds`,
/// scaled for a local provider.
fn effective_turn_timeout(
    configured: Option<std::time::Duration>,
    provider_type: ProviderType,
) -> Option<std::time::Duration> {
    configured.map(|timeout| match provider_type {
        ProviderType::Local => timeout.saturating_mul(LOCAL_TURN_TIMEOUT_MULTIPLIER),
        _ => timeout,
    })
}

impl TurnDeadline {
    fn new(deadline: Option<std::time::Duration>) -> Self {
        Self {
            sleep: deadline.map(tokio::time::sleep).map(Box::pin),
        }
    }

    fn extend_past_output(
        &mut self,
        last_output_at: tokio::time::Instant,
        timeout: std::time::Duration,
    ) -> bool {
        let Some(next) = last_output_at.checked_add(timeout) else {
            return false;
        };
        if next <= tokio::time::Instant::now() {
            return false;
        }
        if let Some(sleep) = self.sleep.as_mut() {
            sleep.as_mut().reset(next);
        }
        true
    }

    /// Resolves to `true` when the deadline elapses; pending forever when
    /// unset, so it can sit in a `select!` arm unconditionally.
    fn expired(&mut self) -> impl std::future::Future<Output = bool> + '_ {
        std::future::poll_fn(move |cx| match self.sleep.as_mut() {
            None => std::task::Poll::Pending,
            Some(sleep) => sleep.as_mut().poll(cx).map(|()| true),
        })
    }
}

/// The per-attempt silence abort. The runner reads it through
/// [`Error::is_turn_watchdog`] and re-prompts: the watchdog ends the attempt,
/// never the run.
fn turn_watchdog_error(seconds: u64) -> Error {
    Error::Llm(format!(
        "{}: no model output for {seconds}s \
         (agent.loop.max_turn_seconds) — the provider stopped producing tokens \
         mid-turn and never resumed; ending this attempt and re-prompting instead \
         of hanging",
        Error::TURN_WATCHDOG_MARKER
    ))
}

/// A cancel that lands three seconds into a model call and one that lands
/// twenty-five minutes into a stalled provider retry ladder are the same words
/// in the database and opposite events for the operator. The wait is what tells
/// them apart and nothing else records it, so it goes in the reason itself —
/// which the run's `error` carries to the operator and to every later query
/// about cancels.
fn cancelled_waiting_error(waited: std::time::Duration) -> Error {
    Error::Agent(format!(
        "Run cancelled while waiting for the model (waited {}s)",
        waited.as_secs()
    ))
}

/// Non-streaming turn source: one `chat` call returns the complete response,
/// including real per-turn token usage. Used by the CLI, WebSocket, and
/// swarm-child paths. Benchmark cells stream instead ([`StreamingTurn`]): a
/// whole-response request gives thinking-style providers (GLM 5.3 observed)
/// minutes of dead air that reads as a hang on every scored cell, while the
/// same profile's chat session — consuming the stream — succeeds.
pub(super) struct WholeTurn {
    pub llm: Arc<dyn LLMProvider>,
    pub text_cap_bytes: usize,
    pub cancellation: Arc<AtomicBool>,
    pub binding_cancellation: Option<CancellationToken>,
    /// Wall-clock ceiling for the whole fetch (open + response + the
    /// provider's internal retry ladder) from `[agent.loop]
    /// max_turn_seconds`. `None` unbinds. The per-request transport
    /// deadlines bound one attempt; this bounds the turn as a unit, so a
    /// stalled upstream being retried cannot park the run silently.
    pub turn_deadline: Option<std::time::Duration>,
}

#[async_trait]
impl TurnSource for WholeTurn {
    async fn fetch_turn(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolSchema],
        tool_choice: ToolChoice,
    ) -> Result<ModelTurn> {
        if cancellation_requested(&self.cancellation, self.binding_cancellation.as_ref()) {
            return Err(Error::Agent(
                "Run cancelled while waiting for the model".to_string(),
            ));
        }
        let provider_type = self.llm.provider_type();
        let timeout = effective_turn_timeout(self.turn_deadline, provider_type);
        let mut turn_deadline = TurnDeadline::new(timeout);
        let wait_started = std::time::Instant::now();
        let response = tokio::select! {
            _ = wait_for_cancellation(&self.cancellation, self.binding_cancellation.as_ref()) => {
                return Err(cancelled_waiting_error(wait_started.elapsed()));
            }
            _ = turn_deadline.expired() => {
                let Some(seconds) = timeout.map(|d| d.as_secs()) else {
                    unreachable!("unset deadline never fires");
                };
                return Err(turn_watchdog_error(seconds));
            }
            response = self.llm.chat_with_tool_choice(messages, tools, tool_choice) => response?,
        };
        let ChatResponse {
            content,
            reasoning_content,
            tool_calls,
            finish_reason,
            usage,
        } = response;
        let (content, content_truncated) = truncate_text(content, self.text_cap_bytes);
        // Same echo guard as the streaming path: a whole-turn response whose
        // reasoning is the reasoning-back placeholder carries no reasoning.
        let (reasoning_content, reasoning_truncated) = reasoning_content
            .filter(|text| !shared::text::is_reasoning_placeholder(text))
            .map(|text| truncate_text(text, self.text_cap_bytes))
            .map_or((None, false), |(text, truncated)| (Some(text), truncated));
        Ok(ModelTurn {
            content,
            reasoning_content,
            tool_calls: tool_calls.unwrap_or_default(),
            finish_reason,
            usage,
            reasoning_ms: None,
            stream_timing: TurnStreamTiming::default(),
            text_truncated: content_truncated || reasoning_truncated,
            stream_cap_bytes: None,
        })
    }
}

/// How often [`StreamingTurn`] announces provider silence to the live UI.
///
/// Heartbeat-shaped chunks (empty deltas, and the synthesized heartbeats the
/// OpenAI SSE parser surfaces for comment keep-alives) prove the connection
/// is warm while the model produces nothing — some models (GLM 5.3 observed)
/// pause minutes mid-thinking between token bursts. Without an announcement,
/// a live run is indistinguishable from a dead stream and operators stop
/// healthy work. `announce_after` must stay well inside the provider stack's
/// own stall budgets (60 s byte-idle, 600 s output stall) so the announcement
/// always precedes any failure those budgets would raise.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StreamWaitingPolicy {
    /// Output silence that must elapse before the first announcement.
    pub announce_after: std::time::Duration,
    /// Minimum spacing between announcements while the silence lasts.
    pub repeat_every: std::time::Duration,
}

impl StreamWaitingPolicy {
    /// Production cadence: first frame after 15 s of output silence, then one
    /// every 5 s while it lasts.
    pub fn production() -> Self {
        Self {
            announce_after: std::time::Duration::from_secs(15),
            repeat_every: std::time::Duration::from_secs(5),
        }
    }

    /// Test cadence: real-time testable thresholds.
    #[cfg(test)]
    pub fn for_tests() -> Self {
        Self {
            announce_after: std::time::Duration::from_millis(25),
            repeat_every: std::time::Duration::from_millis(10),
        }
    }
}

/// Streaming turn source: opens `chat_stream` and accumulates content,
/// reasoning, and complete tool calls across chunks, emitting per-token
/// `ContentDelta` / `ReasoningDelta` activity as text arrives. A mid-stream
/// error or a cancellation mid-generation surfaces as `Err` (the caller
/// decides whether it's recoverable). Token usage is captured from the
/// provider's terminal usage chunk (sent once at end-of-stream when the request
/// set `stream_options.include_usage`); providers that don't support the
/// option send no usage chunk and usage stays zero — best-effort, same as the
/// non-streaming default.
pub(super) struct StreamingTurn {
    pub llm: Arc<dyn LLMProvider>,
    pub text_cap_bytes: usize,
    pub cancellation: Arc<AtomicBool>,
    pub binding_cancellation: Option<CancellationToken>,
    pub emitter: ActivityEmitter,
    /// Base watchdog interval: the longest this stream may go without model
    /// output. Local streams get a longer base interval; every stream slides
    /// the deadline forward on output, so only silence is bounded.
    pub turn_deadline: Option<std::time::Duration>,
    /// Cadence for `StreamWaiting` announcements during output silence.
    pub stream_waiting: StreamWaitingPolicy,
}

#[async_trait]
impl TurnSource for StreamingTurn {
    async fn fetch_turn(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolSchema],
        tool_choice: ToolChoice,
    ) -> Result<ModelTurn> {
        if cancellation_requested(&self.cancellation, self.binding_cancellation.as_ref()) {
            return Ok(ModelTurn {
                content: String::new(),
                reasoning_content: None,
                tool_calls: Vec::new(),
                finish_reason: None,
                usage: TokenUsage::default(),
                reasoning_ms: None,
                stream_timing: TurnStreamTiming::default(),
                text_truncated: false,
                stream_cap_bytes: None,
            });
        }
        let provider_type = self.llm.provider_type();
        let timeout = effective_turn_timeout(self.turn_deadline, provider_type);
        let mut turn_deadline = TurnDeadline::new(timeout);
        let wait_started = std::time::Instant::now();
        // The open window is its own silence: the request is sent and the
        // provider's retry ladder runs before a single byte comes back, and on
        // a queued endpoint that gap runs to minutes. The chunk loop below
        // cannot announce it — no chunk exists yet — so the same cadence runs
        // here. Without this, a turn waiting on the provider's first byte is
        // indistinguishable from a dead stream: the run's only trace is its
        // iteration-start frame, and the surface watching it reads a hang.
        //
        // The request future is pinned and reused across ticks. Rebuilding it
        // per tick would drop an in-flight request every announcement.
        let mut open_announcements = tokio::time::interval(self.stream_waiting.repeat_every);
        open_announcements.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // That interval's first tick is immediate; burn it so the first
        // announcement waits out `announce_after` of real silence.
        open_announcements.tick().await;
        let open_request = self
            .llm
            .chat_stream_with_tool_choice(messages, tools, tool_choice);
        tokio::pin!(open_request);
        let mut stream = loop {
            tokio::select! {
                _ = wait_for_cancellation(&self.cancellation, self.binding_cancellation.as_ref()) => {
                    return Err(cancelled_waiting_error(wait_started.elapsed()));
                }
                _ = turn_deadline.expired() => {
                    let Some(seconds) = timeout.map(|d| d.as_secs()) else {
                        unreachable!("unset deadline never fires");
                    };
                    return Err(turn_watchdog_error(seconds));
                }
                _ = open_announcements.tick() => {
                    let silent = wait_started.elapsed();
                    if self.emitter.has_sink() && silent >= self.stream_waiting.announce_after {
                        self.emitter.emit(AgentActivity::StreamWaiting {
                            silent_ms: silent.as_millis() as u64,
                        });
                    }
                }
                opened = &mut open_request => break opened?,
            }
        };
        // Phase clocks. `wait_started` doubles as the request-send timestamp:
        // open_ms is connect + the provider's pre-stream retry ladder, and
        // `last_output_at` (seeded below at stream open for the silence
        // clock) is overwritten by every output chunk, so the decode window
        // always ends on a real chunk once `first_output_at` is set.
        let stream_opened_at = std::time::Instant::now();
        let mut first_output_at: Option<std::time::Instant> = None;
        let mut content_started_at: Option<std::time::Instant> = None;
        let mut content_last_at: Option<std::time::Instant> = None;

        let mut accumulated_content = String::new();
        let mut content_snapshot = LiveAccumulatedSnapshot::new();
        let mut accumulated_reasoning = String::new();
        let mut reasoning_snapshot = LiveAccumulatedSnapshot::new();
        let mut aggregated_tool_calls: Vec<ToolCall> = Vec::new();
        let mut finish_reason: Option<String> = None;
        // Token usage arrives once, on the final SSE chunk (the terminal
        // usage chunk), and only when the request asked for it. Do not require
        // a non-zero total: compatible providers can return component or
        // reasoning details without a total. Attempt metadata is independent
        // of token counts and may be attached to ordinary content chunks.
        let mut usage = TokenUsage::default();
        let mut provider_attempts = None;
        let mut text_truncated = false;
        let mut stream_cap_bytes = None;
        let mut truncation_status_emitted = false;
        // First→last reasoning-delta wall clock, for the persisted "thought
        // for Ns" line. Zero reasoning chunks leaves this None.
        let mut reasoning_started_at: Option<std::time::Instant> = None;
        let mut reasoning_last_at: Option<std::time::Instant> = None;
        // Output-silence clock for StreamWaiting announcements: seeded at
        // stream open so a slow first token announces too, reset by every
        // chunk that carries model output. Heartbeat-shaped chunks (empty
        // deltas, synthesized keep-alive stand-ins) drive the announcements.
        let mut last_output_at = std::time::Instant::now();
        let mut waiting_emitted_at: Option<std::time::Instant> = None;
        // Watchdog silence clock: every chunk that carries model output
        // re-arms the turn deadline, so a long generation is bounded by
        // silence rather than by its total wall clock.
        let mut last_watchdog_output_at: Option<tokio::time::Instant> = None;

        if cancellation_requested(&self.cancellation, self.binding_cancellation.as_ref()) {
            return Ok(ModelTurn {
                content: String::new(),
                reasoning_content: None,
                tool_calls: Vec::new(),
                finish_reason: None,
                usage,
                reasoning_ms: None,
                stream_timing: TurnStreamTiming::default(),
                text_truncated: false,
                stream_cap_bytes: None,
            });
        }

        // One cancellation watcher for the whole stream: the future is pinned
        // across chunk iterations so its 50 ms sleep keeps a single armed
        // timer. Re-creating the future per chunk armed a fresh timer per
        // token burst — ~20 timer registrations/wakeups per second for the
        // whole stream (F-DP-23). Detection latency is unchanged: the flag is
        // checked before every sleep and the sleep is bounded.
        let mut wait_cancelled = std::pin::pin!(wait_for_cancellation(
            &self.cancellation,
            self.binding_cancellation.as_ref()
        ));
        'drain: while let Some(chunk_result) = tokio::select! {
            _ = &mut wait_cancelled => {
                None
            }
            _ = turn_deadline.expired() => {
                let Some(seconds) = timeout.map(|d| d.as_secs()) else {
                    unreachable!("unset deadline never fires");
                };
                // The budget is silence, not wall clock: a turn that is still
                // producing output is alive at whatever rate the endpoint
                // delivers, so the deadline slides to one budget past the last
                // output. Only a stream that has said nothing for a whole
                // budget fails here.
                if let (Some(last_output_at), Some(timeout)) = (last_watchdog_output_at, timeout) {
                    if turn_deadline.extend_past_output(last_output_at, timeout) {
                        continue 'drain;
                    }
                }
                return Err(turn_watchdog_error(seconds));
            }
            next = stream.next() => next,
        } {
            match chunk_result {
                Ok(mut chunk) => {
                    // Liveness announcement: a chunk with no model output is
                    // the provider proving the stream is warm (keep-alives,
                    // empty-delta heartbeats). During a multi-minute thinking
                    // pause these are the ONLY chunks that arrive — forward
                    // the silence on the announcement cadence so a live UI can
                    // say "waiting on the model" instead of reading the pause
                    // as a hang. `emit` is a no-op without a sink.
                    if chunk.carries_output() {
                        // Output proves the turn is alive at whatever rate the
                        // endpoint delivers: re-arm the watchdog's silence
                        // clock. The deadline still bounds true silence, and
                        // Stop stays armed.
                        last_watchdog_output_at = Some(tokio::time::Instant::now());
                        let now = std::time::Instant::now();
                        first_output_at.get_or_insert(now);
                        last_output_at = now;
                        waiting_emitted_at = None;
                    } else if self.emitter.has_sink() {
                        let now = std::time::Instant::now();
                        let silent = now.duration_since(last_output_at);
                        if silent >= self.stream_waiting.announce_after
                            && waiting_emitted_at.is_none_or(|at| {
                                now.duration_since(at) >= self.stream_waiting.repeat_every
                            })
                        {
                            self.emitter.emit(AgentActivity::StreamWaiting {
                                silent_ms: silent.as_millis() as u64,
                            });
                            waiting_emitted_at = Some(now);
                        }
                    }
                    let chunk_usage = chunk.usage;
                    provider_attempts = chunk_usage.provider_attempts.or(provider_attempts);
                    if chunk_usage.raw_usage.is_some()
                        || chunk_usage.prompt_tokens > 0
                        || chunk_usage.completion_tokens > 0
                        || chunk_usage.total_tokens > 0
                        || chunk_usage.reasoning_tokens.is_some()
                    {
                        usage = chunk_usage;
                    }
                    if let Some(delta) = chunk.delta.content.as_deref() {
                        if !delta.is_empty() {
                            let now = std::time::Instant::now();
                            content_started_at.get_or_insert(now);
                            content_last_at = Some(now);
                            let (accepted, truncated) = append_bounded(
                                &mut accumulated_content,
                                delta,
                                self.text_cap_bytes,
                            );
                            content_snapshot.push(accepted);
                            text_truncated |= truncated;
                            if truncated && !truncation_status_emitted {
                                self.emitter.emit(AgentActivity::Status {
                                    phase: "thinking".to_string(),
                                    message: "Provider response exceeded the output guard; limiting retained text while waiting for the end of the stream.".to_string(),
                                });
                                truncation_status_emitted = true;
                            }
                            // `emit` is a no-op when no sink is attached (the
                            // non-streaming path, swarm children, tests), so
                            // skip building the owned `delta`/`accumulated`
                            // arguments — `accumulated_content.clone()` is O(n)
                            // in the response length and would otherwise be
                            // constructed and dropped on every token for no
                            // effect. This makes the no-sink streaming path
                            // O(n) total instead of O(n²).
                            if self.emitter.has_sink() && !accepted.is_empty() {
                                let (accumulated, accumulated_truncated) =
                                    content_snapshot.snapshot_owned();
                                self.emitter.emit(AgentActivity::ContentDelta {
                                    delta: accepted.to_string(),
                                    accumulated,
                                    accumulated_truncated,
                                    delta_only: false,
                                });
                            }
                        }
                    }
                    if let Some(reasoning) = chunk.delta.reasoning_content.as_deref() {
                        if !reasoning.is_empty() {
                            let now = std::time::Instant::now();
                            reasoning_started_at.get_or_insert(now);
                            reasoning_last_at = Some(now);
                            let (accepted, truncated) = append_bounded(
                                &mut accumulated_reasoning,
                                reasoning,
                                self.text_cap_bytes,
                            );
                            reasoning_snapshot.push(accepted);
                            text_truncated |= truncated;
                            if truncated && !truncation_status_emitted {
                                self.emitter.emit(AgentActivity::Status {
                                    phase: "thinking".to_string(),
                                    message: "Provider reasoning exceeded the output guard; limiting retained text while waiting for the end of the stream.".to_string(),
                                });
                                truncation_status_emitted = true;
                            }
                            if self.emitter.has_sink() && !accepted.is_empty() {
                                // Phase age rides every frame: a client that
                                // attaches mid-phase (or re-renders the row
                                // after a reload) can date the phase by when it
                                // actually started, not by when it subscribed.
                                let phase_age_ms = reasoning_started_at
                                    .map(|first| now.duration_since(first).as_millis() as u64)
                                    .unwrap_or(0);
                                let (accumulated, accumulated_truncated) =
                                    reasoning_snapshot.snapshot_owned();
                                self.emitter.emit(AgentActivity::ReasoningDelta {
                                    delta: accepted.to_string(),
                                    accumulated,
                                    accumulated_truncated,
                                    delta_only: false,
                                    elapsed_ms: Some(phase_age_ms),
                                });
                            }
                        }
                    }
                    // Providers yield complete tool calls after assembling any
                    // fragmented SSE argument payloads. Aggregate any calls
                    // that arrive; multiple chunks may repeat a completed call.
                    if let Some(tc) = chunk.tool_calls {
                        for call in tc {
                            // Deduplicate by id: streaming may re-emit a
                            // completed call across the final chunk.
                            if !aggregated_tool_calls.iter().any(|c| c.id == call.id) {
                                aggregated_tool_calls.push(call);
                            }
                        }
                    }
                    // `chunk` is owned in this arm; `finish_reason` is the last
                    // field read from it, so take it by value instead of cloning
                    // the Option<String> on every chunk (finish_reason typically
                    // arrives once, on the final chunk).
                    if let Some(reason) = chunk.finish_reason.take() {
                        finish_reason = Some(reason);
                    }
                }
                Err(Error::StreamOutputLimit { cap_bytes, .. }) => {
                    // This stream ended before the provider completed the turn.
                    // Retain its text, but never dispatch a partial batch of tools.
                    stream_cap_bytes = Some(cap_bytes);
                    aggregated_tool_calls.clear();
                    text_truncated = true;
                    break;
                }
                Err(err) => return Err(err),
            }
        }

        usage.provider_attempts = provider_attempts.or(usage.provider_attempts);

        // A reasoning-back placeholder arriving as the turn's reasoning is the
        // provider echoing text this adapter sent it for a turn whose reasoning
        // was never recorded. It is not reasoning: keeping it would put the
        // sentence in the transcript and re-feed it to the model next turn,
        // which teaches the phrase and crowds out real thinking.
        let reasoning_echoed = shared::text::is_reasoning_placeholder(&accumulated_reasoning);
        let reasoning_content = if accumulated_reasoning.is_empty() || reasoning_echoed {
            None
        } else {
            Some(accumulated_reasoning)
        };
        let reasoning_decode_ms = if reasoning_echoed {
            None
        } else {
            reasoning_started_at
                .zip(reasoning_last_at)
                .map(|(first, last)| last.duration_since(first).as_millis() as u64)
        };
        let stream_timing = TurnStreamTiming {
            open_ms: Some(stream_opened_at.duration_since(wait_started).as_millis() as u64),
            first_token_ms: first_output_at
                .map(|first| first.duration_since(stream_opened_at).as_millis() as u64),
            decode_ms: first_output_at
                .map(|first| last_output_at.duration_since(first).as_millis() as u64),
            reasoning_decode_ms,
            content_decode_ms: content_started_at
                .zip(content_last_at)
                .map(|(first, last)| last.duration_since(first).as_millis() as u64),
        };
        Ok(ModelTurn {
            content: accumulated_content,
            reasoning_content,
            tool_calls: aggregated_tool_calls,
            finish_reason,
            usage,
            reasoning_ms: reasoning_decode_ms,
            stream_timing,
            text_truncated,
            stream_cap_bytes,
        })
    }
}

fn truncate_text(mut text: String, max_chars: usize) -> (String, bool) {
    if text.len() <= max_chars {
        return (text, false);
    }
    let mut end = max_chars.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    (text, true)
}

/// Append only the portion that fits, preserving UTF-8 boundaries. The bool
/// reports whether any provider text was discarded.
fn append_bounded<'a>(target: &mut String, fragment: &'a str, max_chars: usize) -> (&'a str, bool) {
    if target.len() >= max_chars {
        return ("", true);
    }
    let remaining = max_chars - target.len();
    if fragment.len() <= remaining {
        target.push_str(fragment);
        return (fragment, false);
    }
    let mut end = remaining.min(fragment.len());
    while !fragment.is_char_boundary(end) {
        end -= 1;
    }
    target.push_str(&fragment[..end]);
    (&fragment[..end], true)
}

async fn wait_for_cancellation(local: &Arc<AtomicBool>, binding: Option<&CancellationToken>) {
    loop {
        if cancellation_requested(local, binding) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

fn cancellation_requested(local: &Arc<AtomicBool>, binding: Option<&CancellationToken>) -> bool {
    local.load(std::sync::atomic::Ordering::SeqCst)
        || binding.is_some_and(CancellationToken::is_cancelled)
}

#[cfg(test)]
mod tests;
