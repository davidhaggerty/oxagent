//! SSE stream plumbing — parsing `data:` lines into `ChatChunk`s, the
//! stall watchdog, the byte-timeout wrapper, and the chunk-stream combiner.

use super::*;

/// Parse one `data:` line of an SSE stream into a `ChatChunk`.
///
/// - `data: [DONE]` → a terminal chunk with `finish_reason: "stop"` and no delta.
/// - `data: {…}` → an OpenAI stream chunk; the first choice's delta becomes the
///   `ChatChunk`. A line that fails to parse is logged and skipped (a stray
///   keep-alive comment or a partial chunk shouldn't kill the whole stream).
///
/// Returns `None` for blank/keep-alive lines so the caller can skip them.
pub(crate) fn parse_sse_data_line(
    data: &str,
    stream_tool_calls: &mut BTreeMap<usize, StreamToolCallAccumulator>,
) -> Option<Result<ChatChunk>> {
    let data = data.strip_prefix("data: ")?;
    if data == "[DONE]" {
        let tool_calls = match OpenAIProvider::finish_stream_tool_calls(stream_tool_calls) {
            Ok(tool_calls) => tool_calls,
            // A truncated tool-call stream fails the stream (recoverable
            // upstream — the runner retries tool-argument parse errors) rather
            // than degrading to a prose answer (F20).
            Err(error) => return Some(Err(error)),
        };
        return Some(Ok(ChatChunk {
            delta: ChatDelta {
                content: None,
                tool_calls: tool_calls.clone(),
                role: None,
                reasoning_content: None,
            },
            finish_reason: Some("stop".to_string()),
            tool_calls,
            reasoning_content: None,
            usage: TokenUsage::default(),
        }));
    }

    match serde_json::from_str::<StreamChunk>(data) {
        Ok(stream_chunk) => {
            let usage = stream_chunk
                .usage
                .as_ref()
                .map(parse_chat_usage)
                .unwrap_or_default();
            // The terminal usage chunk (sent when `stream_options.include_usage`
            // is set) often carries an empty `choices` array — emit a
            // usage-only chunk so the consumer sees the token counts. Any other
            // chunk with no choices is a keep-alive; skip it.
            let Some(choice) = stream_chunk.choices.first() else {
                return stream_chunk.usage.is_some().then_some(Ok(ChatChunk {
                    delta: ChatDelta {
                        content: None,
                        tool_calls: None,
                        role: None,
                        reasoning_content: None,
                    },
                    finish_reason: None,
                    tool_calls: None,
                    reasoning_content: None,
                    usage,
                }));
            };
            OpenAIProvider::accumulate_stream_tool_calls(
                choice.delta.tool_calls.as_deref(),
                stream_tool_calls,
            );
            // OpenAI-compatible providers commonly split a JSON argument over
            // several SSE frames. Only expose a ToolCall after the provider
            // marks the choice complete; feeding fragments to OxLoop would
            // turn valid calls into repeated EOF/empty-response failures.
            let tool_calls = match choice
                .finish_reason
                .is_some()
                .then(|| OpenAIProvider::finish_stream_tool_calls(stream_tool_calls))
            {
                Some(Ok(tool_calls)) => tool_calls,
                Some(Err(error)) => return Some(Err(error)),
                None => None,
            };
            Some(Ok(ChatChunk {
                delta: ChatDelta {
                    content: choice.delta.content.clone(),
                    tool_calls: tool_calls.clone(),
                    role: choice.delta.role.clone(),
                    reasoning_content: choice.delta.reasoning_content.clone(),
                },
                finish_reason: choice.finish_reason.clone(),
                tool_calls,
                reasoning_content: choice.delta.reasoning_content.clone(),
                usage,
            }))
        }
        Err(e) => {
            error!(error = %e, data = %data, "Failed to parse SSE chunk");
            None
        }
    }
}

/// Stall budget for `stall_watch_chunk_stream`: the longest a stream may go
/// without a chunk that carries model output before it is declared dead.
///
/// The byte-level idle deadline in `timed_sse_byte_stream` catches dead
/// sockets but is defeated by a stalled upstream that keeps its connection
/// warm: OpenRouter's `: OPENROUTER PROCESSING` comment keep-alives (and
/// empty-delta heartbeat chunks) count as bytes and continuously reset that
/// deadline, so a generation that stops emitting tokens hangs the run
/// forever. This budget resets only on real output and aborts the stream
/// when it elapses.
///
/// Deliberately generous: some models (observed with GLM 5.3 via OpenRouter)
/// pause for multiple minutes mid-thinking between token bursts while
/// keep-alives flow; a tight deadline here would abort legitimate
/// generations. Ten minutes of keep-alives with zero model output is a
/// zombie, not a pause.
pub(crate) const STREAM_STALL_TIMEOUT: Duration = Duration::from_secs(600);

/// True when a chunk carries model output (and therefore proves the
/// generation is alive). Heartbeat chunks — empty deltas, usage-less
/// keep-alive passthroughs — return false and do not reset the stall timer.
fn chunk_carries_output(chunk: &ChatChunk) -> bool {
    chunk.carries_output()
}

/// Bound a parsed chat stream by time-since-last-**meaningful** chunk, not
/// time-since-last-byte. Yields the upstream chunks unchanged until the stall
/// budget elapses with no model output; then yields one `Error::Llm` naming
/// the stall and ends the stream (the run fails loudly instead of hanging —
/// a partially consumed stream cannot be blindly retried).
pub(crate) fn stall_watch_chunk_stream<S>(
    chunk_stream: S,
    stall_timeout: Duration,
) -> impl Stream<Item = Result<ChatChunk>>
where
    S: Stream<Item = Result<ChatChunk>> + Send + 'static,
{
    let mut chunk_stream: Pin<Box<dyn Stream<Item = Result<ChatChunk>> + Send>> =
        Box::pin(chunk_stream);
    let mut timer: Pin<Box<tokio::time::Sleep>> = Box::pin(tokio::time::sleep(stall_timeout));
    let mut fired = false;
    futures::stream::poll_fn(move |cx| {
        if fired {
            return std::task::Poll::Ready(None);
        }
        // Poll the timer first: a stalled stream never wakes us on its own,
        // so the sleep's waker is the only thing that re-schedules this poll
        // once the upstream goes quiet.
        if timer.as_mut().poll(cx).is_ready() {
            fired = true;
            return std::task::Poll::Ready(Some(Err(Error::Llm(format!(
                "Stream stalled for {} seconds with no model output (keep-alives only) — aborting",
                stall_timeout.as_secs()
            )))));
        }
        match chunk_stream.as_mut().poll_next(cx) {
            std::task::Poll::Ready(Some(Ok(chunk))) => {
                if chunk_carries_output(&chunk) {
                    timer
                        .as_mut()
                        .reset(tokio::time::Instant::now() + stall_timeout);
                }
                std::task::Poll::Ready(Some(Ok(chunk)))
            }
            other => other,
        }
    })
}

/// Phases of [`reopenable_chunk_stream`]: consuming a live stream, backing
/// off before a reopen, or waiting for a reopen to produce its new stream.
enum ReopenPhase<S, Fut> {
    Streaming(Pin<Box<S>>),
    Backoff(Pin<Box<tokio::time::Sleep>>),
    Opening(Pin<Box<Fut>>),
    Done,
}

/// Re-issue a chat stream that died before it produced any model output.
///
/// The header retry ladder stops at the response object — every failure
/// downstream (idle timeout, read failure, stall abort) surfaces as an
/// `Error` item *inside* the stream, where nothing ever retried it. When no
/// output-carrying chunk has been forwarded yet there is no lost work to
/// duplicate, so the whole request is simply issued again: heartbeat chunks
/// carry no output and never block a reopen, while the first content,
/// reasoning, tool-call, finish-reason, or usage chunk locks the wrapper
/// into passthrough (a re-issue after that would duplicate what the caller
/// already saw).
///
/// `attempts_out` accumulates the header-ladder attempt counts of every open
/// (first included) so the runaway-guard mapping can stamp
/// `usage.provider_attempts` and terminal errors can carry how hard the call
/// actually tried. Reopen errors that surface are already marker-stamped —
/// they died in a full ladder, whose verdict is final. The reopen budget is
/// the profile's `max_retries`, matching the request ladder; each reopen is
/// separated by `reopen_delay` (failure detection already costs the
/// idle/stall budget, so no exponential growth here).
pub(crate) fn reopenable_chunk_stream<S, F, Fut>(
    first: S,
    attempts_out: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    reopen: F,
    max_reopens: u32,
    reopen_delay: Duration,
) -> impl Stream<Item = Result<ChatChunk>>
where
    S: Stream<Item = Result<ChatChunk>> + Send + 'static,
    F: FnMut() -> Fut + Send + 'static,
    Fut: Future<Output = Result<(S, usize)>> + Send,
{
    let mut reopen = reopen;
    let mut phase = ReopenPhase::Streaming(Box::pin(first));
    let mut reopens_used: u32 = 0;
    let mut output_forwarded = false;
    futures::stream::poll_fn(move |cx| loop {
        match &mut phase {
            ReopenPhase::Streaming(inner) => match inner.as_mut().poll_next(cx) {
                std::task::Poll::Ready(Some(Ok(chunk))) => {
                    if chunk.carries_output() {
                        output_forwarded = true;
                    }
                    return std::task::Poll::Ready(Some(Ok(chunk)));
                }
                std::task::Poll::Ready(Some(Err(mut error))) => {
                    // Classify on the variant's inner string, the same
                    // contract as the request ladder — `Error`'s Display
                    // adds an "LLM error: " prefix that would defeat a
                    // prefix match on the formatted form.
                    let transport = matches!(&error, Error::Llm(message) if retry::is_stream_transport_error(message));
                    let reopenable = !output_forwarded && reopens_used < max_reopens && transport;
                    if !reopenable {
                        // Terminal: attach the cross-open attempt count the
                        // same way a ladder death does, so the run row
                        // records how many provider requests were spent.
                        let attempts_total = attempts_out.load(Ordering::Relaxed);
                        if let Error::Llm(marker_text) = &mut error {
                            retry::attach_attempts_marker(marker_text, attempts_total);
                        }
                        phase = ReopenPhase::Done;
                        return std::task::Poll::Ready(Some(Err(error)));
                    }
                    reopens_used += 1;
                    warn!(
                        attempt = reopens_used, error = %error,
                        "Stream died before any model output — reopening the request"
                    );
                    phase = ReopenPhase::Backoff(Box::pin(tokio::time::sleep(reopen_delay)));
                    continue;
                }
                std::task::Poll::Ready(None) => {
                    phase = ReopenPhase::Done;
                    return std::task::Poll::Ready(None);
                }
                std::task::Poll::Pending => return std::task::Poll::Pending,
            },
            ReopenPhase::Backoff(sleep) => {
                if sleep.as_mut().poll(cx).is_ready() {
                    phase = ReopenPhase::Opening(Box::pin(reopen()));
                    continue;
                }
                return std::task::Poll::Pending;
            }
            ReopenPhase::Opening(future) => match future.as_mut().poll(cx) {
                std::task::Poll::Ready(Ok((stream, attempts))) => {
                    attempts_out.fetch_add(attempts, Ordering::Relaxed);
                    phase = ReopenPhase::Streaming(Box::pin(stream));
                    continue;
                }
                // The reopen rode the full header ladder already; its
                // verdict (marker attached by the open) is final.
                std::task::Poll::Ready(Err(error)) => {
                    phase = ReopenPhase::Done;
                    return std::task::Poll::Ready(Some(Err(error)));
                }
                std::task::Poll::Pending => return std::task::Poll::Pending,
            },
            ReopenPhase::Done => return std::task::Poll::Ready(None),
        }
    })
}

/// Deadline for the FIRST body byte after headers arrive, before the
/// configured idle budget applies. A healthy SSE response starts streaming
/// (tokens or keep-alive comments) within seconds of its headers; a
/// connection that delivered headers but not one body byte is a dead-beat
/// upstream (observed live: an accepted request whose socket then carried
/// 0 B for 40+ min while the generous `timeout_seconds` idle budget made no
/// distinction). Keep-alives reset the post-first-byte budget only — they
/// cannot feed this one, because none have arrived yet.
pub(crate) const FIRST_BODY_BYTE_TIMEOUT: Duration = Duration::from_secs(120);

/// Turn a byte stream (e.g. `reqwest::Response::bytes_stream()`) into a stream
/// of `ChatChunk`s by incrementally parsing SSE frames.
///
/// SSE frames are delimited by a blank line (`\n\n`). A single network chunk
/// may contain a partial frame, multiple frames, or split a frame across the
/// boundary. This holds an accumulating `line_buf` and flushes one chunk per
/// complete `data:` line as soon as it arrives, so the first token reaches the
/// caller with minimal latency rather than after the whole body downloads.
///
/// Idle bounds are two-tier: until the first body byte, the tighter
/// [`FIRST_BODY_BYTE_TIMEOUT`] applies; after it, the caller's `idle_timeout`
/// (keep-alives count as bytes and reset it — the stall watch above is the
/// keep-alive-zombie backstop).
pub(crate) fn timed_sse_byte_stream<S>(
    byte_stream: S,
    idle_timeout: Duration,
    first_byte_timeout: Duration,
) -> impl Stream<Item = std::result::Result<bytes::Bytes, String>>
where
    S: Stream<Item = reqwest::Result<bytes::Bytes>> + Send + 'static,
{
    let mut byte_stream: Pin<Box<dyn Stream<Item = reqwest::Result<bytes::Bytes>> + Send>> =
        Box::pin(byte_stream);
    let mut received_any_byte = false;
    let mut timer: Pin<Box<tokio::time::Sleep>> = Box::pin(tokio::time::sleep(first_byte_timeout));
    futures::stream::poll_fn(move |cx| {
        // Poll the timer first — a stalled stream never wakes us on its own,
        // so the sleep's waker is the only thing that re-schedules this poll
        // once the upstream goes quiet (same shape as the stall watch).
        if timer.as_mut().poll(cx).is_ready() {
            let phase = if received_any_byte {
                format!(
                    "idle timeout after {} seconds without receiving data",
                    idle_timeout.as_secs()
                )
            } else {
                format!(
                    "no body bytes within {} seconds of response headers — dead-beat upstream",
                    first_byte_timeout.as_secs()
                )
            };
            return std::task::Poll::Ready(Some(Err(format!("Stream {phase}"))));
        }
        match byte_stream.as_mut().poll_next(cx) {
            std::task::Poll::Ready(Some(Ok(bytes))) => {
                // Every received chunk pushes the deadline out by the full
                // idle budget; the first byte additionally swaps the tight
                // first-byte deadline for that generous one.
                received_any_byte = true;
                timer
                    .as_mut()
                    .reset(tokio::time::Instant::now() + idle_timeout);
                std::task::Poll::Ready(Some(Ok(bytes)))
            }
            std::task::Poll::Ready(Some(Err(error))) => {
                std::task::Poll::Ready(Some(Err(if error.is_timeout() {
                    // A total-request timeout firing mid-body (only possible
                    // when a caller applies one per-request; the shared client
                    // deliberately carries none). Name the timeout — the raw
                    // reqwest text ("error decoding response body: operation
                    // timed out") hides the cause.
                    format!(
                        "Stream timed out after {}s without completing (provider timeout)",
                        idle_timeout.as_secs()
                    )
                } else {
                    format!("Stream read failed: {error}")
                })))
            }
            // The remaining cases carry no item, so re-wrap them explicitly —
            // a passthrough would keep the reqwest error type in the Poll.
            std::task::Poll::Ready(None) => std::task::Poll::Ready(None),
            std::task::Poll::Pending => std::task::Poll::Pending,
        }
    })
}

/// How often [`parse_sse_chunk_stream`] surfaces a heartbeat chunk while the
/// provider keeps the connection warm without producing model output.
#[derive(Debug, Clone, Copy)]
pub(crate) struct HeartbeatSchedule {
    /// Output silence that must elapse before the first heartbeat is surfaced.
    pub announce_after: Duration,
    /// Minimum spacing between heartbeats while the silence lasts.
    pub repeat_every: Duration,
}

impl HeartbeatSchedule {
    /// Production cadence: the first heartbeat after 15 s of output silence,
    /// then one every 5 s while it lasts. Generous enough that ordinary token
    /// gaps and slow first tokens never produce one; tight enough that a
    /// minutes-long thinking pause (GLM 5.3 observed) announces itself in
    /// seconds. Must stay far inside [`STREAM_STALL_TIMEOUT`] — heartbeats are
    /// liveness evidence, never output, and must not feed the stall watchdog.
    pub fn production() -> Self {
        Self {
            announce_after: Duration::from_secs(15),
            repeat_every: Duration::from_secs(5),
        }
    }
}

pub(crate) fn parse_sse_chunk_stream<S, E>(byte_stream: S) -> impl Stream<Item = Result<ChatChunk>>
where
    S: Stream<Item = std::result::Result<bytes::Bytes, E>> + Send + 'static,
    E: std::fmt::Display + Send + 'static,
{
    parse_sse_chunk_stream_with(byte_stream, HeartbeatSchedule::production())
}

/// As [`parse_sse_chunk_stream`], with the heartbeat cadence injectable so
/// tests can drive the silence logic in real time.
pub(crate) fn parse_sse_chunk_stream_with<S, E>(
    byte_stream: S,
    heartbeat_schedule: HeartbeatSchedule,
) -> impl Stream<Item = Result<ChatChunk>>
where
    S: Stream<Item = std::result::Result<bytes::Bytes, E>> + Send + 'static,
    E: std::fmt::Display + Send + 'static,
{
    parse_sse_chunk_stream_wire(byte_stream, heartbeat_schedule, SseWire::chat_completions())
}

/// As [`parse_sse_chunk_stream_with`], for a caller that owns the wire state.
///
/// The Responses wire translates *semantic* events rather than the Chat
/// Completions delta envelope, so it supplies its own [`SseWire`] while sharing
/// this engine's framing, lossy decode, heartbeat cadence and stall accounting.
pub(crate) fn parse_sse_chunk_stream_wire<S, E>(
    byte_stream: S,
    heartbeat_schedule: HeartbeatSchedule,
    wire: SseWire,
) -> impl Stream<Item = Result<ChatChunk>>
where
    S: Stream<Item = std::result::Result<bytes::Bytes, E>> + Send + 'static,
    E: std::fmt::Display + Send + 'static,
{
    // Box+pin so the unfold state owns a pinned stream and `.next().await`
    // works without an `Unpin` bound on the caller's stream type.
    let mut byte_stream: Pin<Box<dyn Stream<Item = std::result::Result<bytes::Bytes, E>> + Send>> =
        Box::pin(byte_stream);
    let mut line_buf = String::new();
    let mut wire = wire;
    // Once the byte stream has ended and the wire has emitted its terminal
    // chunk, the stream is done: a byte stream that keeps reporting end must
    // not re-run the terminal path and duplicate it.
    let mut finished = false;
    // Output-silence clock: seeded at stream open so a slow first token
    // announces too, reset by every chunk that carries output. Keep-alive
    // comment lines never become chunks (they die in the drain below), so
    // this poll loop is the only point that observes them — the heartbeat
    // fires here, on the byte arrivals that prove the connection is warm.
    let mut last_output_at = std::time::Instant::now();
    let mut last_heartbeat_at: Option<std::time::Instant> = None;

    futures::stream::poll_fn(move |cx| {
        loop {
            if finished {
                return std::task::Poll::Ready(None);
            }
            // First, drain any complete lines already sitting in the buffer
            // from a previous chunk (a chunk can carry several frames).
            while let Some(newline_idx) = line_buf.find('\n') {
                // Slice the line as a borrowed `&str` and parse it *before*
                // draining — `parse_sse_data_line` only borrows, so this avoids
                // the per-line `drain(..).collect::<String>()` allocation the
                // prior code did on every SSE frame (~one per token). The
                // produced `ChatChunk` is owned, so the slice borrow ends here
                // and the `drain` below (which shifts remaining bytes down) is
                // free to mutate `line_buf`.
                let line = &line_buf[..=newline_idx];
                let trimmed = line.trim_end_matches(['\n', '\r']);
                let chunk = wire.translate(trimmed);
                line_buf.drain(..=newline_idx);
                if let Some(chunk) = chunk {
                    if chunk.as_ref().ok().is_some_and(|c| c.carries_output()) {
                        last_output_at = std::time::Instant::now();
                        last_heartbeat_at = None;
                    }
                    return std::task::Poll::Ready(Some(chunk));
                }
                // Blank/keep-alive/comment lines: keep draining.
            }

            // Buffer has no complete line — pull the next network chunk.
            // `as_mut().poll_next(cx)` is the manual equivalent of `.next().await`
            // but works inside a poll function. Pending propagates as-is so the
            // waker reschedules us when more bytes arrive.
            match byte_stream.as_mut().poll_next(cx) {
                std::task::Poll::Ready(Some(Ok(bytes))) => {
                    // Lossy decode into the line buffer. `from_utf8_lossy`
                    // returns `Cow::Borrowed` for valid UTF-8 (the common case),
                    // so `push_str` copies the bytes straight in with no
                    // intermediate allocation. A split multi-byte char across
                    // chunks is exceedingly rare for token deltas; lossy
                    // avoids a hard failure if it happens — a replacement char
                    // in one delta is far better than aborting the whole stream.
                    line_buf.push_str(&String::from_utf8_lossy(&bytes));
                    continue;
                }
                std::task::Poll::Ready(Some(Err(e))) => {
                    return std::task::Poll::Ready(Some(Err(Error::Llm(format!("{e}")))));
                }
                std::task::Poll::Ready(None) => {
                    // Stream ended. Flush any trailing frame that lacked a final
                    // newline so a response that omits it still yields its last
                    // token.
                    if !line_buf.trim().is_empty() {
                        let remaining = std::mem::take(&mut line_buf);
                        if let Some(chunk) = wire.translate(remaining.trim()) {
                            return std::task::Poll::Ready(Some(chunk));
                        }
                    }
                    if let Some(chunk) = wire.finish() {
                        return std::task::Poll::Ready(Some(chunk));
                    }
                    finished = true;
                    return std::task::Poll::Ready(None);
                }
                std::task::Poll::Pending => {
                    // No bytes are ready and nothing buffered produced a chunk.
                    // This poll only ran because the upstream woke us — bytes
                    // (keep-alives included) have been arriving — so if the
                    // model has been silent past the announce window, surface
                    // a heartbeat: downstream gets provable liveness for a
                    // warm-but-silent stream instead of reading the pause as a
                    // hang. The heartbeat carries no output, so the stall
                    // watchdog above and every downstream silence clock treat
                    // it exactly like the keep-alive it stands in for.
                    let now = std::time::Instant::now();
                    if now.duration_since(last_output_at) >= heartbeat_schedule.announce_after
                        && last_heartbeat_at.is_none_or(|at| {
                            now.duration_since(at) >= heartbeat_schedule.repeat_every
                        })
                    {
                        last_heartbeat_at = Some(now);
                        return std::task::Poll::Ready(Some(Ok(ChatChunk::heartbeat())));
                    }
                    return std::task::Poll::Pending;
                }
            }
        }
    })
}

/// Cross-event state for one SSE wire.
///
/// One engine — framing, lossy decode, heartbeat cadence, stall accounting —
/// drives both wires; a wire supplies only its per-line translation and its
/// terminal chunk. Behind one engine, a fix to the framing or the heartbeat
/// cadence cannot land on one wire and miss the other.
pub(crate) enum SseWire {
    ChatCompletions(BTreeMap<usize, StreamToolCallAccumulator>),
    Responses(Box<responses_sse::ResponsesEventState>),
}

impl SseWire {
    pub(crate) fn chat_completions() -> Self {
        Self::ChatCompletions(BTreeMap::new())
    }

    pub(crate) fn responses() -> Self {
        Self::Responses(Box::default())
    }

    fn translate(&mut self, line: &str) -> Option<Result<ChatChunk>> {
        match self {
            Self::ChatCompletions(tool_calls) => parse_sse_data_line(line, tool_calls),
            Self::Responses(state) => responses_sse::parse_responses_data_line(line, state),
        }
    }

    /// The terminal chunk once the byte stream has ended, when the wire has one
    /// left to emit.
    fn finish(&mut self) -> Option<Result<ChatChunk>> {
        match self {
            Self::ChatCompletions(tool_calls) => {
                match OpenAIProvider::finish_stream_tool_calls(tool_calls) {
                    Ok(Some(tool_calls)) => Some(Ok(ChatChunk {
                        delta: ChatDelta {
                            content: None,
                            tool_calls: Some(tool_calls.clone()),
                            role: None,
                            reasoning_content: None,
                        },
                        finish_reason: Some("tool_calls".to_string()),
                        tool_calls: Some(tool_calls),
                        reasoning_content: None,
                        usage: TokenUsage::default(),
                    })),
                    Ok(None) => None,
                    // A truncated tool-call stream fails the stream so the
                    // runner's recoverable-retry path engages instead of the
                    // turn silently ending.
                    Err(error) => Some(Err(error)),
                }
            }
            Self::Responses(state) => state.finish(),
        }
    }
}
