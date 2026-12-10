//! The SSE bridge trio: agent activity, swarm progress, and router
//! progress, each forwarded from the gateway's SSE endpoint to the
//! frontend over a tauri Channel, plus the frame parsers that turn
//! `event:`/`data:` pairs into the typed events.

use super::GatewayManager;
use serde_json::value::RawValue;
use std::time::Duration;
use tauri::State;

/// One event forwarded to the frontend during a streaming chat. The frontend's
/// One event forwarded to the frontend over a `Channel<ActivityStreamEvent>`
/// during a streaming agent run. The gateway's activity stream emits one
/// typed `AgentActivityEvent` per milestone (run_started, content_delta,
/// reasoning_delta, tool_started, tool_completed, approval_requested,
/// approval_resolved, run_completed) plus a terminal `summary`.
///
/// The SSE event name IS the activity variant's snake_case tag; the `data` is
/// the full serialized `AgentActivityEvent`. We forward the `data` verbatim as
/// `payload` — the frontend dispatches on `payload.activity.type`. This keeps
/// the IPC boundary thin: no per-variant struct duplication in the Rust shell.
///
/// `payload` is a `RawValue`, not a `serde_json::Value`: every content/reasoning
/// delta crosses this bridge, and a `Value` would parse each frame into a DOM
/// tree only for serde to immediately serialize that tree back into the exact
/// same text for the IPC hop. `RawValue` validates the JSON and carries the
/// bytes through — the webview receives the gateway's object as-is.
#[derive(serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum ActivityStreamEvent {
    /// A typed agent activity event (the full `AgentActivityEvent` JSON).
    /// The frontend reads `payload.activity.type` to dispatch.
    Activity { payload: Box<RawValue> },
    /// Post-run summary: agent name + token total. Emitted once after
    /// `run_completed` so the frontend can stamp the message attribution.
    Summary {
        agent: Option<String>,
        tokens_used: Option<usize>,
        /// The run's actually-changed files, landed commits, transcript
        /// depth, and the budget-death unverified suites — the terminal
        /// truth the banner and bubble read (C3).
        files_changed: Option<Vec<String>>,
        commits: Option<Vec<String>>,
        history_messages: Option<usize>,
        budget_unverified_suites: Option<Vec<String>>,
    },
    /// Transport-level failure (non-2xx, stream read error). The frontend
    /// shows this inline rather than rejecting the invoke promise.
    Error { message: String, category: String },
}

/// One event forwarded to the frontend during a Grug Swarm run. The frontend's
/// `onEvent` callback (a `Channel<SwarmEvent>`) receives these in order:
/// zero or more `Progress` (per-child started/completed/failed) → exactly one
/// terminal `Completed` (the whole swarm finished) or `Error`.
///
/// Mirrors the gateway's `swarm.progress` / `swarm.completed` SSE event types
/// (see `GET /api/v1/sessions/:id/swarm/progress`). Typed as an enum so the IPC
/// boundary is self-documenting and the frontend can match exhaustively.
///
/// `payload` is the raw event `data` object forwarded verbatim (a `RawValue` —
/// same rationale as `ActivityStreamEvent`) — the frontend reducer owns the
/// shape (`session_id`, `wave_index`, `phase`, `child_index`, `wave_size`,
/// `specialist`, `task_preview` for progress; `session_id`, `status`,
/// `tokens_used`, `duration_ms` for completed). Keeping it opaque here avoids
/// duplicating the swarm crate's struct surface in the Tauri shell.
#[derive(Debug, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum SwarmEvent {
    /// A per-child wave update. The `payload` is the gateway's
    /// `SwarmProgressEvent` JSON.
    Progress { payload: Box<RawValue> },
    /// A child tool/milestone activity event (from the per-run events stream).
    /// The `payload` is the gateway's `AgentActivityEvent` JSON, carrying a
    /// `SwarmChildRef` so the frontend can route it to the right worker slot.
    /// The swarm reducer folds these into the child-card timeline.
    Activity { payload: Box<RawValue> },
    /// An operator note landed on a live wave board (steer or direct board
    /// post). The `payload` is the gateway's `swarm.wave_note` JSON:
    /// `{session_id, swarm_run_id, wave, note: {seq, author, at, message}}`.
    /// The swarm reducer folds these into the wave-channel feed without a
    /// poll. Child-posted notes arrive as `Activity` frames instead (the
    /// `wave_note_posted` activity).
    WaveNote { payload: Box<RawValue> },
    /// Terminal: the whole swarm finished (success or failure). `payload`
    /// carries `status`, `tokens_used`, `duration_ms`, and `error?`.
    Completed { payload: Box<RawValue> },
    /// Transport-level failure (the SSE connection broke, or the gateway
    /// returned a non-2xx before any event).
    Error { message: String, category: String },
}

/// Brain Router (Auto mode) event surfaced to the frontend over a Tauri
/// Channel. Mirrors `SwarmEvent` but carries the router's three frame kinds:
/// the routing decision (`router.progress`), the chosen brain's live token
/// deltas (`oxloop.event`), and the terminal result (`router.completed`).
/// `payload` stays an opaque `RawValue` to avoid duplicating the gateway's
/// router/oxloop struct surface in the Tauri shell.
#[derive(serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum RouterEvent {
    /// The routing decision — which brain was chosen, the engine's rationale,
    /// and its confidence. Emitted once, right after the 202 launch.
    Decision { payload: Box<RawValue> },
    /// A live token/iteration delta from the chosen brain's turn (an
    /// `oxloop.event` frame for this session). The frontend folds these into
    /// the transcript exactly like a normal streaming chat turn.
    Delta { payload: Box<RawValue> },
    /// Terminal: the router run finished (success, failure, or cancellation).
    /// `payload` carries `status`, `run_tokens`, `duration_ms`, `error?`.
    Completed { payload: Box<RawValue> },
    /// Transport-level failure (SSE connection broke, or non-2xx from gateway).
    Error { message: String, category: String },
}

/// Streaming agent activity: POSTs to the gateway's `/sessions/:id/stream` SSE
/// endpoint and forwards each typed activity event to the frontend over a
/// Tauri Channel.
///
/// This is the idiomatic Tauri v2 streaming mechanism —
/// `invoke("stream_agent_activity")` returns immediately, and the channel
/// callback fires once per activity event. The gateway ensure + loopback
/// constraints from `gateway_request` apply here too: the URL must be
/// loopback and the gateway must be reachable.
/// POST the send body to the SSE stream endpoint. A send that races the
/// previous run's finalize loses the single-active-run check by milliseconds
/// (observed live: a follow-up sent the instant a 43-minute run landed
/// surfaced "already has an active top-level run" and the operator had to
/// resend), so one bounded settle-and-retry covers the finalize window. A
/// genuinely active run just conflicts again and the same error forwards as
/// before. `Err` carries the user-visible failure message.
pub(crate) async fn send_stream_request(
    client: &reqwest::Client,
    url: &str,
    token: &str,
    body: &str,
) -> Result<reqwest::Response, String> {
    let attempt = || {
        client
            .post(url)
            .header("Authorization", format!("Bearer {token}"))
            .header("Accept", "text/event-stream")
            .header("Content-Type", "application/json")
            .body(body.to_owned())
            .send()
    };
    let response = attempt()
        .await
        .map_err(|e| format!("Stream request failed: {e}"))?;
    if response.status() != reqwest::StatusCode::CONFLICT {
        return finish_stream_response(response).await;
    }
    let text = response.text().await.unwrap_or_default();
    if !text.contains("already has an active top-level run") {
        return Err(format!("Gateway returned 409 Conflict: {text}"));
    }
    tauri::async_runtime::spawn_blocking(|| std::thread::sleep(Duration::from_secs(1)))
        .await
        .map_err(|e| format!("Stream settle sleep failed: {e}"))?;
    let retried = attempt()
        .await
        .map_err(|e| format!("Stream request failed: {e}"))?;
    if !retried.status().is_success() {
        let status = retried.status();
        let text = retried.text().await.unwrap_or_default();
        return Err(format!("Gateway returned {status}: {text}"));
    }
    Ok(retried)
}

/// Drain a non-success response into the caller's error message shape; a
/// success passes through untouched.
async fn finish_stream_response(response: reqwest::Response) -> Result<reqwest::Response, String> {
    if response.status().is_success() {
        return Ok(response);
    }
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    Err(format!("Gateway returned {status}: {text}"))
}

/// Incremental SSE frame splitter over RAW BYTES. All five stream commands
/// feed network chunks in and pop complete `event:`/`data:` frames out.
///
/// Byte-level on purpose: TCP chunks split at arbitrary byte boundaries, so a
/// per-chunk `String::from_utf8_lossy` silently corrupts any multi-byte
/// character that straddles a chunk edge (an em-dash or CJK character inside a
/// streamed delta becomes U+FFFD). Frames are only converted to text once
/// complete — the gateway writes each frame whole, so a complete frame is
/// always valid UTF-8; the lossy conversion here is belt-and-buckles for a
/// malformed peer, never a chunk-boundary hazard.
#[derive(Default)]
pub(crate) struct SseFrameBuffer {
    buf: Vec<u8>,
    /// Extent already ruled out as containing a `\n\n` delimiter. One byte of
    /// slack is re-scanned per feed so a delimiter split across two chunks is
    /// still found; without the offset, every chunk would rescan the whole
    /// accumulated buffer of an in-flight large frame (O(n²) per frame).
    scanned: usize,
}

impl SseFrameBuffer {
    pub(crate) fn feed(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Pop the next complete frame (through its trailing `\n\n`).
    pub(crate) fn next_frame(&mut self) -> Option<String> {
        let start = self.scanned.saturating_sub(1);
        let frame_end = match self.buf[start..]
            .windows(2)
            .position(|window| window == b"\n\n")
        {
            Some(at) => at + start,
            None => {
                // Nothing yet — remember how far the scan reached so the next
                // feed only re-examines the delimiter-straddling byte.
                self.scanned = self.buf.len();
                return None;
            }
        };
        self.scanned = 0;
        let frame = String::from_utf8_lossy(&self.buf[..frame_end + 2]).into_owned();
        self.buf.drain(..frame_end + 2);
        Some(frame)
    }

    /// Bytes left after EOF. `None` when only whitespace remains (the trailing
    /// newline after the last frame); anything else is a final unterminated
    /// frame the peer never blank-lined.
    pub(crate) fn trailing(&mut self) -> Option<String> {
        if self.buf.iter().all(u8::is_ascii_whitespace) {
            self.buf.clear();
            self.scanned = 0;
            return None;
        }
        let frame = String::from_utf8_lossy(&self.buf).into_owned();
        self.buf.clear();
        self.scanned = 0;
        Some(frame)
    }
}

/// In-drain event coalescing: the SSE→IPC bridge's rate valve. A fast token
/// stream emits one event per provider chunk — a hundred-plus Channel sends
/// per second, each a webview IPC crossing that wakes the JS main thread
/// between paint frames (the "choppy while streaming" feel). A coalescer
/// holds high-rate events for a short window and folds compatible ones into
/// a single send. Non-holdable events and stream termination always flush
/// the held event first, so ordering is preserved exactly.
trait SseEventCoalescer<E> {
    /// Whether this event opens a hold window (a high-rate, mergeable kind).
    fn hold(&mut self, event: &E) -> bool;
    /// Fold `next` into `pending`; `false` means incompatible — the drain
    /// flushes `pending` before deciding what to do with `next`.
    fn merge(&mut self, pending: &mut E, next: &E) -> bool;
}

/// The passthrough coalescer: never holds, never merges — the stream commands
/// whose events are milestones, not floods.
struct NoCoalesce<E>(std::marker::PhantomData<E>);

impl<E> Default for NoCoalesce<E> {
    fn default() -> Self {
        Self(std::marker::PhantomData)
    }
}

impl<E> SseEventCoalescer<E> for NoCoalesce<E> {
    fn hold(&mut self, _event: &E) -> bool {
        false
    }
    fn merge(&mut self, _pending: &mut E, _next: &E) -> bool {
        false
    }
}

/// How long a held delta waits for more before it must cross the IPC bridge.
/// ~one video frame: bursts merge, a lone delta's latency stays invisible
/// next to the frontend's own ≥80 ms parse / 100 ms render floors.
const DELTA_COALESCE_WINDOW: Duration = Duration::from_millis(32);

/// Fold cap: past this much held delta text, flush and start a fresh window —
/// no merged event grows unboundedly on a degenerate firehose.
const DELTA_COALESCE_MAX_CHARS: usize = 64 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum DeltaKind {
    Content,
    Reasoning,
}

/// Which delta kind an `AgentActivityEvent` envelope carries, if any. Parses
/// the payload just to read `activity.type` — these events are a few hundred
/// bytes, and the parse only runs on events a coalescer might hold.
fn delta_kind_of_envelope(raw: &RawValue) -> Option<DeltaKind> {
    let value: serde_json::Value = serde_json::from_str(raw.get()).ok()?;
    match value.get("activity")?.get("type")?.as_str()? {
        "content_delta" => Some(DeltaKind::Content),
        "reasoning_delta" => Some(DeltaKind::Reasoning),
        _ => None,
    }
}

/// Fold `next`'s envelope into `pending`'s (both `AgentActivityEvent` JSON):
/// same delta kind → the two `delta` strings concatenate, every other field
/// (sequence, timestamps, accumulated, run refs) comes from the LAST frame —
/// the freshest envelope — and a `delta_coalesced` count records how many
/// frames were folded. The frontend's sequence-gap check reads that count so
/// a fold is never mistaken for a dropped frame. Delta concatenation is
/// lossless in both wire modes: `delta_only` frames append their deltas, and
/// full frames' `accumulated` already includes everything before them.
fn merge_delta_envelopes(pending: &mut Box<RawValue>, next: &RawValue) -> bool {
    let (Some(pending_kind), Some(next_kind)) = (
        delta_kind_of_envelope(pending),
        delta_kind_of_envelope(next),
    ) else {
        return false;
    };
    if pending_kind != next_kind {
        return false;
    }
    let Ok(prior) = serde_json::from_str::<serde_json::Value>(pending.get()) else {
        return false;
    };
    let Ok(mut merged) = serde_json::from_str::<serde_json::Value>(next.get()) else {
        return false;
    };
    if prior.get("run_id") != merged.get("run_id")
        || prior.get("transcript_attempt") != merged.get("transcript_attempt")
    {
        return false;
    }
    let prior_delta = prior
        .get("activity")
        .and_then(|a| a.get("delta"))
        .and_then(|d| d.as_str())
        .unwrap_or("");
    let Some(activity) = merged.get_mut("activity") else {
        return false;
    };
    let next_delta = activity.get("delta").and_then(|d| d.as_str()).unwrap_or("");
    if prior_delta.len() + next_delta.len() > DELTA_COALESCE_MAX_CHARS {
        return false;
    }
    activity["delta"] = serde_json::Value::String(format!("{prior_delta}{next_delta}"));
    let folded = prior
        .get("delta_coalesced")
        .and_then(|v| v.as_u64())
        .unwrap_or(0)
        + 1;
    merged["delta_coalesced"] = serde_json::Value::from(folded);
    match RawValue::from_string(merged.to_string()) {
        Ok(raw) => {
            *pending = raw;
            true
        }
        Err(_) => false,
    }
}

/// Coalesces consecutive content/reasoning deltas for the two activity-stream
/// commands (chat sends + live-run re-attach) — the hot paths where the
/// provider's token rate becomes an IPC flood.
struct ActivityDeltaCoalescer;

impl SseEventCoalescer<ActivityStreamEvent> for ActivityDeltaCoalescer {
    fn hold(&mut self, event: &ActivityStreamEvent) -> bool {
        matches!(
            event,
            ActivityStreamEvent::Activity { payload }
                if delta_kind_of_envelope(payload).is_some()
        )
    }

    fn merge(&mut self, pending: &mut ActivityStreamEvent, next: &ActivityStreamEvent) -> bool {
        let (
            ActivityStreamEvent::Activity {
                payload: pending_raw,
            },
            ActivityStreamEvent::Activity { payload: next_raw },
        ) = (pending, &next)
        else {
            return false;
        };
        merge_delta_envelopes(pending_raw, next_raw)
    }
}

/// The same fold for the router stream's `Delta` variant (Auto mode's live
/// token flood — the same reducer consumes it, so it gets the same valve).
struct RouterDeltaCoalescer;

impl SseEventCoalescer<RouterEvent> for RouterDeltaCoalescer {
    fn hold(&mut self, event: &RouterEvent) -> bool {
        matches!(
            event,
            RouterEvent::Delta { payload } if delta_kind_of_envelope(payload).is_some()
        )
    }

    fn merge(&mut self, pending: &mut RouterEvent, next: &RouterEvent) -> bool {
        let (
            RouterEvent::Delta {
                payload: pending_raw,
            },
            RouterEvent::Delta { payload: next_raw },
        ) = (pending, &next)
        else {
            return false;
        };
        merge_delta_envelopes(pending_raw, next_raw)
    }
}

/// The hard bound on simultaneously live gateway SSE streams in the shell.
/// Five stream kinds × per-session/per-run paths need single digits; anything
/// past this is a leak signature, and the registry's job is to make that
/// signature impossible to ride into fd exhaustion (the 2026-09-20 live
/// incident: ~150 never-closed shell→gateway connections, ~20/min during
/// streaming).
const MAX_LIVE_STREAMS: usize = 32;

/// Bounds the shell's live gateway SSE streams. Every stream command opens at
/// most one connection per `(kind, path)` key: a re-invoke with the same key
/// cancels the previous stream's drain (the response drops, the socket
/// closes), and past [`MAX_LIVE_STREAMS`] the oldest stream is aborted. The
/// drain loops additionally stop reading at their terminal frame, so a
/// finished stream closes its socket deterministically instead of waiting out
/// the server's connection lifecycle.
pub(crate) struct StreamRegistry {
    /// The map and the sequence counter share the lock — the seq is only ever
    /// read or bumped next to a map mutation.
    slots: std::sync::Mutex<StreamSlots>,
}

#[derive(Default)]
struct StreamSlots {
    map: std::collections::HashMap<String, StreamSlot>,
    next_seq: u64,
}

struct StreamSlot {
    seq: u64,
    cancel: tokio::sync::watch::Sender<bool>,
}

impl Default for StreamRegistry {
    fn default() -> Self {
        Self {
            slots: std::sync::Mutex::new(StreamSlots::default()),
        }
    }
}

impl StreamRegistry {
    /// Register a stream under `key`, cancelling any stream already living
    /// there, and enforce the global cap (oldest first). Returns the guard
    /// whose receiver fires on cancel and whose drop releases the slot.
    pub(crate) fn begin(self: std::sync::Arc<Self>, key: &str) -> StreamGuard {
        let (cancel, rx) = tokio::sync::watch::channel(false);
        let seq = {
            let mut slots = self.slots.lock().unwrap();
            slots.next_seq += 1;
            let seq = slots.next_seq;
            if let Some(old) = slots.map.insert(
                key.to_string(),
                StreamSlot {
                    seq,
                    cancel: cancel.clone(),
                },
            ) {
                // Same key re-invoked (reconnect, re-attach, re-arm): the old
                // connection is obsolete by definition — close it.
                let _ = old.cancel.send(true);
            }
            while slots.map.len() > MAX_LIVE_STREAMS {
                let Some(oldest) = slots
                    .map
                    .iter()
                    .min_by_key(|(_, slot)| slot.seq)
                    .map(|(key, _)| key.clone())
                else {
                    break;
                };
                if let Some(slot) = slots.map.remove(&oldest) {
                    let _ = slot.cancel.send(true);
                }
                crate::diagnostics::shell_log(&format!(
                    "stream registry over cap ({MAX_LIVE_STREAMS}): aborted oldest stream '{oldest}'"
                ));
            }
            seq
        };
        StreamGuard {
            registry: std::sync::Arc::clone(&self),
            key: key.to_string(),
            seq,
            cancel,
            rx,
        }
    }

    fn release(&self, key: &str, seq: u64) {
        let mut slots = self.slots.lock().unwrap();
        if slots.map.get(key).map(|slot| slot.seq) == Some(seq) {
            slots.map.remove(key);
        }
    }

    /// Live registered streams — test/telemetry bookkeeping for the cap.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn live_count(&self) -> usize {
        self.slots.lock().unwrap().map.len()
    }
}

/// One registered stream's cancel handle. The drain loop selects on
/// [`StreamGuard::cancelled`]; dropping the guard releases the registry slot
/// (and keeps the watch sender alive for the drain's lifetime, so the cancel
/// branch never observes a dropped sender).
pub(crate) struct StreamGuard {
    registry: std::sync::Arc<StreamRegistry>,
    key: String,
    seq: u64,
    /// Held for the guard's lifetime, never read: dropping it would resolve
    /// the drain's `changed()` future (sender gone) and read as a cancel.
    #[allow(dead_code)]
    cancel: tokio::sync::watch::Sender<bool>,
    rx: tokio::sync::watch::Receiver<bool>,
}

impl StreamGuard {
    pub(crate) fn cancelled(&self) -> tokio::sync::watch::Receiver<bool> {
        self.rx.clone()
    }
}

impl Drop for StreamGuard {
    fn drop(&mut self) {
        self.registry.release(&self.key, self.seq);
    }
}

/// The shared SSE drain loop: feed network chunks into [`SseFrameBuffer`] and
/// forward one typed event per complete frame — minus what the coalescer
/// folds. All five stream commands run this one loop so transport behavior
/// cannot drift between them (the parse function, the read-failure variant,
/// the coalescer, the cancel receiver, and the terminal-frame predicate are
/// the only per-command parts).
async fn drain_sse_stream<E, P, W, C, T>(
    response: reqwest::Response,
    on_event: &tauri::ipc::Channel<E>,
    parse_frame: P,
    read_failure: W,
    coalescer: C,
    cancel: tokio::sync::watch::Receiver<bool>,
    is_terminal: T,
) where
    E: serde::Serialize,
    P: FnMut(&str) -> Option<E>,
    W: Fn(String) -> E,
    C: SseEventCoalescer<E>,
    T: Fn(&E) -> bool,
{
    drain_byte_stream(
        response.bytes_stream(),
        on_event,
        parse_frame,
        read_failure,
        coalescer,
        cancel,
        is_terminal,
    )
    .await;
}

/// The drain over any byte stream (what [`drain_sse_stream`] feeds the
/// gateway response into, split out so tests can drive it with synthetic
/// chunks). While an event is held for coalescing, the socket is raced
/// against the hold window: `biased` with the stream first drains everything
/// already readable before the clock is checked, maximizing what a burst
/// folds; when the window elapses first, the held event flushes and reading
/// continues. The window is armed on the FIRST hold of a run and never
/// extended by a merge, so a delta's worst-case added latency is one window.
async fn drain_byte_stream<S, B, FE, E, P, W, C, T>(
    byte_stream: S,
    on_event: &tauri::ipc::Channel<E>,
    mut parse_frame: P,
    read_failure: W,
    mut coalescer: C,
    mut cancel: tokio::sync::watch::Receiver<bool>,
    is_terminal: T,
) where
    S: futures_util::Stream<Item = Result<B, FE>>,
    B: AsRef<[u8]>,
    FE: std::fmt::Display,
    E: serde::Serialize,
    P: FnMut(&str) -> Option<E>,
    W: Fn(String) -> E,
    C: SseEventCoalescer<E>,
    T: Fn(&E) -> bool,
{
    use futures_util::StreamExt;
    tokio::pin!(byte_stream);
    let mut frames = SseFrameBuffer::default();
    let mut pending: Option<E> = None;
    let mut deadline: Option<tokio::time::Instant> = None;
    loop {
        // The cancel branch exists so a superseded or capped stream closes
        // its socket NOW (dropping the response mid-read) instead of living
        // until the server ends it — the shell-side half of the leak fix.
        let chunk = match deadline {
            Some(at) => tokio::select! {
                biased;
                chunk = byte_stream.next() => Some(chunk),
                _ = tokio::time::sleep_until(at) => None,
                _ = cancel.changed() => {
                    if let Some(event) = pending.take() {
                        let _ = on_event.send(event);
                    }
                    return;
                }
            },
            None => tokio::select! {
                chunk = byte_stream.next() => Some(chunk),
                _ = cancel.changed() => {
                    if let Some(event) = pending.take() {
                        let _ = on_event.send(event);
                    }
                    return;
                }
            },
        };
        let chunk_result = match chunk {
            None => {
                // Hold window elapsed: flush what was held, keep reading.
                if let Some(event) = pending.take() {
                    let _ = on_event.send(event);
                }
                deadline = None;
                continue;
            }
            Some(chunk_result) => chunk_result,
        };
        match chunk_result {
            Some(Ok(bytes)) => {
                frames.feed(bytes.as_ref());
                while let Some(frame) = frames.next_frame() {
                    let Some(event) = parse_frame(&frame) else {
                        continue;
                    };
                    if let Some(held) = pending.as_mut() {
                        if coalescer.merge(held, &event) {
                            continue;
                        }
                        let _ = on_event.send(pending.take().expect("held event present"));
                    }
                    if coalescer.hold(&event) {
                        pending = Some(event);
                        deadline = Some(tokio::time::Instant::now() + DELTA_COALESCE_WINDOW);
                    } else {
                        // The terminal frame is the last meaningful one — stop
                        // reading and drop the connection rather than waiting
                        // out the server's socket lifecycle.
                        let terminal = is_terminal(&event);
                        let _ = on_event.send(event);
                        if terminal {
                            return;
                        }
                    }
                }
            }
            Some(Err(e)) => {
                if let Some(event) = pending.take() {
                    let _ = on_event.send(event);
                }
                let _ = on_event.send(read_failure(e.to_string()));
                return;
            }
            None => break, // stream EOF
        }
    }
    if let Some(frame) = frames.trailing() {
        // A final unterminated frame never opens a hold window — there is
        // nothing left to merge it with.
        if let Some(event) = parse_frame(&frame) {
            if let Some(held) = pending.take() {
                let _ = on_event.send(held);
            }
            let _ = on_event.send(event);
            return;
        }
    }
    if let Some(event) = pending.take() {
        let _ = on_event.send(event);
    }
}

/// Whether an activity-stream event is the run's terminal `run_completed`
/// activity — the oxloop attach stream's last meaningful frame (there is no
/// trailing `summary` there; the reducer finalizes on this frame).
fn is_run_completed_activity(event: &ActivityStreamEvent) -> bool {
    let ActivityStreamEvent::Activity { payload } = event else {
        return false;
    };
    serde_json::from_str::<serde_json::Value>(payload.get()).is_ok_and(|value| {
        value.get("swarm").is_none_or(serde_json::Value::is_null)
            && value
                .pointer("/activity/type")
                .and_then(serde_json::Value::as_str)
                == Some("run_completed")
    })
}

#[tauri::command]
pub(crate) async fn stream_agent_activity(
    manager: State<'_, GatewayManager>,
    registry: State<'_, std::sync::Arc<StreamRegistry>>,
    on_event: tauri::ipc::Channel<ActivityStreamEvent>,
    base_url: String,
    path: String,
    token: String,
    body: String,
) -> Result<(), String> {
    let manager = manager.inner().clone();
    let (host, port) = manager.resolve_gateway_host(&base_url)?;
    // The shared per-process stream client (see `build_stream_http_client`) —
    // clone before the ensure closure consumes the manager clone.
    let client = manager.stream_http.clone();
    // Ensure the gateway is up before opening the stream. We can't reuse the
    // blocking ensure in an async context without spawn_blocking, but the
    // common path (gateway already running) is a fast health-check.
    let host_for_ensure = host.clone();
    tauri::async_runtime::spawn_blocking(move || manager.ensure_available(&host_for_ensure, port))
        .await
        .map_err(|e| e.to_string())??;

    let path = if path.starts_with('/') {
        path
    } else {
        format!("/{path}")
    };
    let url = format!("http://{host}:{port}{path}");

    let response = match send_stream_request(&client, &url, &token, &body).await {
        Ok(response) => response,
        Err(message) => {
            // Forward as an Error event so the frontend shows it inline, not a
            // command-level error (which the invoke promise rejects with).
            let _ = on_event.send(ActivityStreamEvent::Error {
                message,
                category: "network".to_string(),
            });
            return Ok(());
        }
    };

    // The trailing `summary` frame is the stream's last meaningful event —
    // it carries the token attribution the run card reads. Closing on it
    // (instead of waiting out the server's socket lifecycle) plus the
    // registry's same-key replacement bounds this per-send connection family.
    let _stream_guard = std::sync::Arc::clone(registry.inner()).begin(&format!("activity|{path}"));
    drain_sse_stream(
        response,
        &on_event,
        parse_activity_sse_frame,
        |e| ActivityStreamEvent::Error {
            message: format!("Stream read failed: {e}"),
            category: "network".to_string(),
        },
        ActivityDeltaCoalescer,
        _stream_guard.cancelled(),
        |event| matches!(event, ActivityStreamEvent::Summary { .. }),
    )
    .await;

    Ok(())
}

/// Parse one activity SSE frame (`event: <type>\ndata: <json>\n\n`) into an
/// `ActivityStreamEvent`. Returns `None` for keep-alive/comment frames.
///
/// Every SSE event name except `summary` and `error` is an activity variant —
/// we forward the full `data` JSON as `payload` so the frontend dispatches on
/// `payload.activity.type`. The hot path (one frame per content/reasoning
/// delta) parses into a `RawValue`: validate + capture the slice, no DOM tree,
/// and the IPC write is the gateway's bytes verbatim. `summary`/`error` are
/// once-per-run frames, so their field extraction can afford the `Value`.
fn string_list(value: Option<&serde_json::Value>) -> Option<Vec<String>> {
    value?.as_array().map(|items| {
        items
            .iter()
            .filter_map(|v| v.as_str().map(ToString::to_string))
            .collect()
    })
}

fn parse_activity_sse_frame(frame: &str) -> Option<ActivityStreamEvent> {
    let mut event_type: Option<&str> = None;
    let mut data_lines: Vec<&str> = Vec::new();

    for line in frame.lines() {
        if let Some(rest) = line.strip_prefix("event:") {
            event_type = Some(rest.trim());
        } else if let Some(rest) = line.strip_prefix("data:") {
            data_lines.push(rest.trim());
        }
        // Comment lines (`: keep-alive`) are ignored.
    }

    let data = data_lines.join("\n");

    match event_type? {
        "summary" => {
            let json: serde_json::Value = serde_json::from_str(&data).ok()?;
            Some(ActivityStreamEvent::Summary {
                agent: json
                    .get("agent")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string),
                tokens_used: json
                    .get("tokens_used")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as usize),
                files_changed: string_list(json.get("files_changed")),
                commits: string_list(json.get("commits")),
                history_messages: json
                    .get("history_messages")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as usize),
                budget_unverified_suites: string_list(json.get("budget_unverified_suites")),
            })
        }
        "error" => {
            let json: serde_json::Value = serde_json::from_str(&data).ok()?;
            Some(ActivityStreamEvent::Error {
                message: json
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Unknown error")
                    .to_string(),
                category: json
                    .get("category")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown")
                    .to_string(),
            })
        }
        // Every other event name is an activity variant (run_started,
        // content_delta, reasoning_delta, tool_started, tool_completed,
        // approval_requested, approval_resolved, run_completed). Forward the
        // full event JSON as payload.
        _ => Some(ActivityStreamEvent::Activity {
            payload: serde_json::from_str(&data).ok()?,
        }),
    }
}

/// Grug Swarm progress subscription: GETs the gateway's
/// `/sessions/:id/swarm/progress` SSE endpoint and forwards each parsed swarm
/// event to the frontend over a Tauri Channel.
///
/// Structurally a sibling of `stream_agent_activity` (same loopback + ensure + SSE
/// byte-stream drain), but reads a GET stream of `swarm.progress` /
/// `swarm.completed` frames instead of a POST token stream. The channel
/// callback fires once per event; `swarm.completed` is the terminal frame.
#[tauri::command]
pub(crate) async fn swarm_subscribe(
    manager: State<'_, GatewayManager>,
    registry: State<'_, std::sync::Arc<StreamRegistry>>,
    on_event: tauri::ipc::Channel<SwarmEvent>,
    base_url: String,
    path: String,
    token: String,
) -> Result<(), String> {
    let manager = manager.inner().clone();
    let (host, port) = manager.resolve_gateway_host(&base_url)?;
    let client = manager.stream_http.clone();
    let host_for_ensure = host.clone();
    tauri::async_runtime::spawn_blocking(move || manager.ensure_available(&host_for_ensure, port))
        .await
        .map_err(|e| e.to_string())??;

    let path = if path.starts_with('/') {
        path
    } else {
        format!("/{path}")
    };
    let url = format!("http://{host}:{port}{path}");

    let response = client
        .get(&url)
        .header("Authorization", format!("Bearer {token}"))
        .header("Accept", "text/event-stream")
        .send()
        .await
        .map_err(|e| format!("Swarm progress request failed: {e}"))?;

    if !response.status().is_success() {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        let _ = on_event.send(SwarmEvent::Error {
            message: format!("Gateway returned {status}: {text}"),
            category: "network".to_string(),
        });
        return Ok(());
    }

    // `swarm.completed` is the terminal frame; same-key re-subscribes (the
    // frontend's reconnect ladder) replace the previous connection instead of
    // stacking another.
    let _stream_guard = std::sync::Arc::clone(registry.inner()).begin(&format!("swarm|{path}"));
    drain_sse_stream(
        response,
        &on_event,
        parse_swarm_sse_frame,
        |e| SwarmEvent::Error {
            message: format!("Swarm progress read failed: {e}"),
            category: "network".to_string(),
        },
        NoCoalesce::default(),
        _stream_guard.cancelled(),
        |event| matches!(event, SwarmEvent::Completed { .. }),
    )
    .await;

    Ok(())
}

/// Parse one SSE frame from the swarm per-run events stream into a
/// `SwarmEvent`. Returns `None` for keep-alive/comment frames so they're
/// silently dropped. Accepts the same `event:` / `data:` framing as
/// `parse_sse_frame`, but maps the stream's event names onto the
/// `SwarmEvent` enum: `swarm.progress` / `swarm.completed` (child waves +
/// terminal), and `oxloop.event` — the full `AgentActivityEvent` envelopes
/// the streaming planner turn broadcasts (Big Brain reasoning/content/tool
/// activity; `swarm` ref present for child events).
fn parse_swarm_sse_frame(frame: &str) -> Option<SwarmEvent> {
    let mut event_type: Option<&str> = None;
    let mut data_lines: Vec<&str> = Vec::new();

    for line in frame.lines() {
        if let Some(rest) = line.strip_prefix("event:") {
            event_type = Some(rest.trim());
        } else if let Some(rest) = line.strip_prefix("data:") {
            data_lines.push(rest.trim());
        }
    }

    let data = data_lines.join("\n");

    match event_type? {
        "swarm.progress" => Some(SwarmEvent::Progress {
            payload: serde_json::from_str(&data).ok()?,
        }),
        // The live Big Brain (and, once the runtime forwards child envelopes,
        // child) activity envelopes ride the established `oxloop.event` name.
        "oxloop.event" => Some(SwarmEvent::Activity {
            payload: serde_json::from_str(&data).ok()?,
        }),
        "swarm.wave_note" => Some(SwarmEvent::WaveNote {
            payload: serde_json::from_str(&data).ok()?,
        }),
        "swarm.completed" => Some(SwarmEvent::Completed {
            payload: serde_json::from_str(&data).ok()?,
        }),
        "error" => {
            let payload: serde_json::Value = serde_json::from_str(&data).ok()?;
            Some(SwarmEvent::Error {
                message: payload
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Unknown error")
                    .to_string(),
                category: payload
                    .get("category")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown")
                    .to_string(),
            })
        }
        _ => None,
    }
}

/// Brain Router (Auto mode) progress subscription: GETs the gateway's
/// `/sessions/:id/router/runs/:run_id/events` SSE endpoint and forwards each
/// parsed event to the frontend over a Tauri Channel. Structurally a sibling
/// of `swarm_subscribe` (same loopback + ensure + SSE byte-stream drain), but
/// reads a stream that carries three frame kinds: `router.progress` (the
/// decision), `oxloop.event` (the chosen brain's live token deltas), and
/// `router.completed` (terminal).
#[tauri::command]
pub(crate) async fn router_subscribe(
    manager: State<'_, GatewayManager>,
    registry: State<'_, std::sync::Arc<StreamRegistry>>,
    on_event: tauri::ipc::Channel<RouterEvent>,
    base_url: String,
    path: String,
    token: String,
) -> Result<(), String> {
    let manager = manager.inner().clone();
    let (host, port) = manager.resolve_gateway_host(&base_url)?;
    let client = manager.stream_http.clone();
    let host_for_ensure = host.clone();
    tauri::async_runtime::spawn_blocking(move || manager.ensure_available(&host_for_ensure, port))
        .await
        .map_err(|e| e.to_string())??;

    let path = if path.starts_with('/') {
        path
    } else {
        format!("/{path}")
    };
    let url = format!("http://{host}:{port}{path}");

    let response = client
        .get(&url)
        .header("Authorization", format!("Bearer {token}"))
        .header("Accept", "text/event-stream")
        .send()
        .await
        .map_err(|e| format!("Router progress request failed: {e}"))?;

    if !response.status().is_success() {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        let _ = on_event.send(RouterEvent::Error {
            message: format!("Gateway returned {status}: {text}"),
            category: "network".to_string(),
        });
        return Ok(());
    }

    // `router.completed` is the terminal frame.
    let _stream_guard = std::sync::Arc::clone(registry.inner()).begin(&format!("router|{path}"));
    drain_sse_stream(
        response,
        &on_event,
        parse_router_sse_frame,
        |e| RouterEvent::Error {
            message: format!("Router progress read failed: {e}"),
            category: "network".to_string(),
        },
        RouterDeltaCoalescer,
        _stream_guard.cancelled(),
        |event| matches!(event, RouterEvent::Completed { .. }),
    )
    .await;

    Ok(())
}

/// Parse one SSE frame from `/sessions/:id/router/runs/:run_id/events` into a
/// `RouterEvent`. Maps the three carried event names (`router.progress`,
/// `oxloop.event`, `router.completed`) plus an optional `error` frame onto the
/// enum. Returns `None` for keep-alive/comment frames.
fn parse_router_sse_frame(frame: &str) -> Option<RouterEvent> {
    let mut event_type: Option<&str> = None;
    let mut data_lines: Vec<&str> = Vec::new();

    for line in frame.lines() {
        if let Some(rest) = line.strip_prefix("event:") {
            event_type = Some(rest.trim());
        } else if let Some(rest) = line.strip_prefix("data:") {
            data_lines.push(rest.trim());
        }
    }

    let data = data_lines.join("\n");

    match event_type? {
        "router.progress" => Some(RouterEvent::Decision {
            payload: serde_json::from_str(&data).ok()?,
        }),
        "oxloop.event" => Some(RouterEvent::Delta {
            payload: serde_json::from_str(&data).ok()?,
        }),
        "router.completed" => Some(RouterEvent::Completed {
            payload: serde_json::from_str(&data).ok()?,
        }),
        "error" => {
            let payload: serde_json::Value = serde_json::from_str(&data).ok()?;
            Some(RouterEvent::Error {
                message: payload
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Unknown error")
                    .to_string(),
                category: payload
                    .get("category")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown")
                    .to_string(),
            })
        }
        _ => None,
    }
}

/// OxLoop run re-attach: GETs the gateway's `/sessions/:id/oxloop/events` SSE
/// endpoint and forwards frames over a Tauri Channel as `ActivityStreamEvent`s
/// — the exact contract `stream_agent_activity` serves — so a client that
/// reloaded (or any second surface) folds a live run through the same frontend
/// reducer without POSTing a new run. `oxloop.event` frames forward verbatim;
/// the terminal `run.completed` maps onto the reducer's `run_completed`
/// activity so finalize runs as it does for a native stream.
#[tauri::command]
pub(crate) async fn stream_oxloop_events(
    manager: State<'_, GatewayManager>,
    registry: State<'_, std::sync::Arc<StreamRegistry>>,
    on_event: tauri::ipc::Channel<ActivityStreamEvent>,
    base_url: String,
    path: String,
    token: String,
) -> Result<(), String> {
    let manager = manager.inner().clone();
    let (host, port) = manager.resolve_gateway_host(&base_url)?;
    let client = manager.stream_http.clone();
    let host_for_ensure = host.clone();
    tauri::async_runtime::spawn_blocking(move || manager.ensure_available(&host_for_ensure, port))
        .await
        .map_err(|e| e.to_string())??;

    let path = if path.starts_with('/') {
        path
    } else {
        format!("/{path}")
    };
    // A coalesced chunk can straddle the snapshot's sequence. The joining
    // cell needs raw boundaries so it can discard precisely the overlap.
    let joining_cell = path.split_once('?').is_some_and(|(_, query)| {
        query
            .split('&')
            .any(|parameter| parameter == "attach_ready=1")
    });
    let url = format!("http://{host}:{port}{path}");

    let response = client
        .get(&url)
        .header("Authorization", format!("Bearer {token}"))
        .header("Accept", "text/event-stream")
        .send()
        .await
        .map_err(|e| format!("OxLoop events request failed: {e}"))?;

    if !response.status().is_success() {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        let _ = on_event.send(ActivityStreamEvent::Error {
            message: format!("Gateway returned {status}: {text}"),
            category: "network".to_string(),
        });
        return Ok(());
    }

    // Re-attach replays a live run through the same delta flood — same
    // valve as the native send stream. `run.completed` is the terminal
    // frame; a re-attach for the same run replaces the old connection.
    let _stream_guard = std::sync::Arc::clone(registry.inner()).begin(&format!("oxloop|{path}"));
    let wrap_error = |e| ActivityStreamEvent::Error {
        message: format!("Stream read failed: {e}"),
        category: "network".to_string(),
    };
    if joining_cell {
        drain_sse_stream(
            response,
            &on_event,
            parse_oxloop_attach_sse_frame,
            wrap_error,
            NoCoalesce::default(),
            _stream_guard.cancelled(),
            is_run_completed_activity,
        )
        .await;
    } else {
        drain_sse_stream(
            response,
            &on_event,
            parse_oxloop_attach_sse_frame,
            wrap_error,
            ActivityDeltaCoalescer,
            _stream_guard.cancelled(),
            is_run_completed_activity,
        )
        .await;
    }

    Ok(())
}

/// Parse one re-attach SSE frame. `oxloop.event` forwards the full envelope
/// verbatim (the reducer dispatches on `payload.activity.type`); `run.completed`
/// — the bus-side terminal — maps onto the reducer's `run_completed` activity
/// so the finalize path is shared; anything else drops (keep-alives, future
/// events).
fn parse_oxloop_attach_sse_frame(frame: &str) -> Option<ActivityStreamEvent> {
    let mut event_type: Option<&str> = None;
    let mut data_lines: Vec<&str> = Vec::new();

    for line in frame.lines() {
        if let Some(rest) = line.strip_prefix("event:") {
            event_type = Some(rest.trim());
        } else if let Some(rest) = line.strip_prefix("data:") {
            data_lines.push(rest.trim());
        }
    }

    let data = data_lines.join("\n");

    match event_type? {
        "oxloop.attach_ready" => Some(ActivityStreamEvent::Activity {
            payload: serde_json::from_str(r#"{"attach_ready":true}"#).ok()?,
        }),
        "oxloop.event" => Some(ActivityStreamEvent::Activity {
            payload: serde_json::from_str(&data).ok()?,
        }),
        // Once-per-run terminal: afford the Value parse for the field
        // extraction the synthesized reducer shape needs.
        // Replay-window overflow: the gateway declines to replay a silently
        // truncated slice and keeps the live tail flowing. Forward it as a
        // raw oxloop frame the reducer's nudge-ledger fold accepts (a visible
        // trace, never an error — the stream continues; the transcript
        // refetches via the run-watch REST poll).
        "resync.required" => {
            let payload: serde_json::Value = serde_json::from_str(&data).unwrap_or_default();
            Some(ActivityStreamEvent::Activity {
                payload: serde_json::from_str(
                    &serde_json::json!({
                        "session_id": payload.get("session_id"),
                        "event": {
                            "name": "oxloop.resync.required",
                            "iteration": null,
                            "message": payload
                                .get("reason")
                                .and_then(|r| r.as_str())
                                .unwrap_or("replay window exceeded"),
                            "payload": { "since_seq": payload.get("since_seq") },
                        },
                    })
                    .to_string(),
                )
                .ok()?,
            })
        }
        "run.completed" => {
            let payload: serde_json::Value = serde_json::from_str(&data).ok()?;
            Some(ActivityStreamEvent::Activity {
                payload: serde_json::from_str(
                    &serde_json::json!({
                        "session_id": payload.get("session_id"),
                        "activity": {
                            "type": "run_completed",
                            "status": payload.get("status"),
                            "error": payload.get("error"),
                            // The re-attach stream closes a run that finished
                            // while the client was away with a terminal frame
                            // synthesized from the run row; the gateway marks
                            // it `replayed` so the client can tell a catch-up
                            // close from one it witnessed live.
                            "replayed": payload.get("replayed").cloned().unwrap_or(serde_json::Value::Bool(false)),
                        },
                    })
                    .to_string(),
                )
                .ok()?,
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod swarm_frame_tests {
    use super::parse_swarm_sse_frame;
    use serde_json::value::RawValue;

    /// The parser hands back an opaque `RawValue`; tests read it by parsing.
    fn payload_value(payload: &RawValue) -> serde_json::Value {
        serde_json::from_str(payload.get()).expect("payload is valid JSON")
    }

    #[test]
    fn swarm_wave_note_frame_maps_to_the_wave_note_variant() {
        // The operator-note event (steer or direct board post) rides the
        // per-run stream as `swarm.wave_note` and must reach the frontend's
        // wave-channel fold, not be dropped as an unknown frame.
        let frame = "event: swarm.wave_note\ndata: {\"session_id\":\"s1\",\"swarm_run_id\":\"run-1\",\"wave\":2,\"note\":{\"seq\":7,\"author\":\"operator\",\"at\":\"2026-09-01T10:00:00Z\",\"message\":\"wrap up\"}}\n\n";
        let event = parse_swarm_sse_frame(frame).expect("wave_note frame parses");
        match event {
            super::SwarmEvent::WaveNote { payload } => {
                let value = payload_value(&payload);
                assert_eq!(value["wave"], 2);
                assert_eq!(value["note"]["author"], "operator");
                assert_eq!(value["note"]["seq"], 7);
            }
            other => panic!("expected WaveNote, got {other:?}"),
        }
    }

    #[test]
    fn established_swarm_frame_names_keep_their_variants() {
        let progress =
            parse_swarm_sse_frame("event: swarm.progress\ndata: {\"wave_index\":1}\n\n").unwrap();
        assert!(matches!(progress, super::SwarmEvent::Progress { .. }));
        let activity = parse_swarm_sse_frame(
            "event: oxloop.event\ndata: {\"activity\":{\"type\":\"status\"}}\n\n",
        )
        .unwrap();
        assert!(matches!(activity, super::SwarmEvent::Activity { .. }));
        let completed =
            parse_swarm_sse_frame("event: swarm.completed\ndata: {\"status\":\"completed\"}\n\n")
                .unwrap();
        assert!(matches!(completed, super::SwarmEvent::Completed { .. }));
        // Unknown names still drop silently (keep-alives, unrelated events).
        assert!(parse_swarm_sse_frame("event: future.thing\ndata: {}\n\n").is_none());
    }

    #[test]
    fn activity_payload_is_the_gateway_bytes_verbatim() {
        // The whole point of the RawValue payload: no parse → re-serialize
        // round trip, so the forwarded object is byte-identical to the frame's
        // `data` — including key order and spacing the gateway wrote.
        let data = r#"{"activity": {"type": "content_delta"}, "sequence": 3, "z_last": [1, 2]}"#;
        let frame = format!("event: oxloop.event\ndata: {data}\n\n");
        match parse_swarm_sse_frame(&frame).expect("frame parses") {
            super::SwarmEvent::Activity { payload } => assert_eq!(payload.get(), data),
            other => panic!("expected Activity, got {other:?}"),
        }
    }
}

#[cfg(test)]
mod attach_frame_tests {
    use super::{is_run_completed_activity, parse_oxloop_attach_sse_frame};

    #[test]
    fn worker_completion_does_not_close_the_parent_attach_stream() {
        let child = parse_oxloop_attach_sse_frame(
            "event: oxloop.event\ndata: {\"swarm\":{\"child_index\":1},\"activity\":{\"type\":\"run_completed\"}}",
        ).unwrap();
        let parent = parse_oxloop_attach_sse_frame(
            "event: run.completed\ndata: {\"session_id\":\"parent\",\"status\":\"completed\"}",
        )
        .unwrap();
        assert!(!is_run_completed_activity(&child));
        assert!(is_run_completed_activity(&parent));
    }

    fn payload_of(event: super::ActivityStreamEvent) -> serde_json::Value {
        let super::ActivityStreamEvent::Activity { payload } = event else {
            panic!("expected Activity");
        };
        serde_json::from_str(payload.get()).expect("payload is valid JSON")
    }

    #[test]
    fn run_completed_carries_the_replayed_marker() {
        // The gateway marks a terminal frame it synthesized from the run row
        // (`replayed: true`) so the client can tell a catch-up close from one
        // it watched live; the mapping must forward the flag and default it to
        // false for the live bus terminal.
        let replayed = parse_oxloop_attach_sse_frame(
            "event: run.completed\ndata: {\"session_id\":\"s1\",\"status\":\"completed\",\"replayed\":true}\n\n",
        )
        .expect("replayed terminal parses");
        assert_eq!(payload_of(replayed)["activity"]["replayed"], true);

        let live = parse_oxloop_attach_sse_frame(
            "event: run.completed\ndata: {\"session_id\":\"s1\",\"status\":\"completed\"}\n\n",
        )
        .expect("live terminal parses");
        assert_eq!(payload_of(live)["activity"]["replayed"], false);
    }
}

#[cfg(test)]
mod sse_frame_buffer_tests {
    use super::SseFrameBuffer;

    #[test]
    fn splits_frames_and_holds_partial_input() {
        let mut buf = SseFrameBuffer::default();
        buf.feed(b"event: a\ndata: {}\n\nevent: b\nda");
        assert_eq!(buf.next_frame().as_deref(), Some("event: a\ndata: {}\n\n"));
        assert_eq!(buf.next_frame(), None, "partial frame is held");
        buf.feed(b"ta: {}\n\n");
        assert_eq!(buf.next_frame().as_deref(), Some("event: b\ndata: {}\n\n"));
        assert_eq!(buf.next_frame(), None);
        assert_eq!(buf.trailing(), None, "clean EOF leaves nothing");
    }

    #[test]
    fn multi_byte_character_split_across_chunks_survives() {
        // Regression for the per-chunk from_utf8_lossy decode: TCP chunks can
        // split a multi-byte character. The em-dash's 3 bytes below are cut
        // after the first; the buffer must reassemble before decoding, so the
        // frame text is intact — the old per-chunk lossy decode turned the
        // rest of the character into U+FFFD.
        let mut buf = SseFrameBuffer::default();
        let text = "reasoning — continues";
        let bytes =
            format!("event: content_delta\ndata: {{\"delta\":\"{text}\"}}\n\n").into_bytes();
        let split = bytes
            .windows(3)
            .position(|w| w == b"\xe2\x80\x94")
            .expect("em-dash present")
            + 1;
        buf.feed(&bytes[..split]);
        buf.feed(&bytes[split..]);
        let frame = buf.next_frame().expect("frame completes");
        assert!(frame.contains(text), "{frame:?}");
        assert!(!frame.contains('\u{FFFD}'), "{frame:?}");
    }

    #[test]
    fn delimiter_split_across_chunks_is_found() {
        let mut buf = SseFrameBuffer::default();
        buf.feed(b"event: x\ndata: 1\n");
        // The second \n of the delimiter arrives with the next chunk.
        assert_eq!(buf.next_frame(), None);
        buf.feed(b"\ndata: 2\n\n");
        assert_eq!(buf.next_frame().as_deref(), Some("event: x\ndata: 1\n\n"));
        assert_eq!(buf.next_frame().as_deref(), Some("data: 2\n\n"));
        assert_eq!(buf.next_frame(), None);
    }

    #[test]
    fn large_frame_rescans_only_the_new_tail() {
        // A frame spanning many feeds must not cost an O(n²) rescan: the
        // scanned offset bounds each pass. Behavioral proxy: the scan offset
        // tracks the buffer (exposed indirectly — a frame completed after
        // many feeds still parses, and byte-count sanity holds).
        let mut buf = SseFrameBuffer::default();
        let chunk = vec![b'x'; 64 * 1024];
        buf.feed(&chunk);
        assert_eq!(buf.next_frame(), None);
        buf.feed(&chunk);
        assert_eq!(buf.next_frame(), None);
        buf.feed(b"\n\n");
        let frame = buf.next_frame().expect("large frame completes");
        assert_eq!(frame.len(), 128 * 1024 + 2);
    }

    #[test]
    fn trailing_unterminated_frame_flushes_and_whitespace_drops() {
        let mut buf = SseFrameBuffer::default();
        buf.feed(b"event: last\ndata: {}\n");
        let frame = buf.trailing().expect("unterminated frame surfaces at EOF");
        assert!(frame.starts_with("event: last"));

        let mut buf = SseFrameBuffer::default();
        buf.feed(b"event: done\ndata: {}\n\n");
        // Feed carries the full frame out; the leftover is the empty string.
        let _ = buf.next_frame();
        assert_eq!(buf.trailing(), None);
    }
}

// ---------------------------------------------------------------------------
// Goal mode (session goal lifecycle)
// ---------------------------------------------------------------------------

/// Session-goal event surfaced to the frontend over a Tauri Channel. Carries
/// the goal SSE frame kinds (`goal.progress`, `goal.status_changed`,
/// `goal.completed`); `payload` is the gateway's goal-event JSON kept as an
/// opaque `RawValue` — the same flat shape the REST goal routes serve.
#[derive(serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum GoalEvent {
    /// Iteration/usage progress on the active goal.
    Progress { payload: Box<RawValue> },
    /// A lifecycle transition (pause / resume / budget-limited / set).
    StatusChanged { payload: Box<RawValue> },
    /// Terminal: the goal verified complete — the chip turns green.
    Completed { payload: Box<RawValue> },
    /// Transport-level failure (SSE connection broke, or non-2xx).
    Error { message: String, category: String },
}

/// Subscribe to `/api/v1/sessions/:id/goal/progress`. The stream closes on
/// `goal.completed`; disconnects surface as `GoalEvent::Error`.
#[tauri::command]
pub(crate) async fn goal_subscribe(
    manager: State<'_, GatewayManager>,
    registry: State<'_, std::sync::Arc<StreamRegistry>>,
    on_event: tauri::ipc::Channel<GoalEvent>,
    base_url: String,
    path: String,
    token: String,
) -> Result<(), String> {
    let manager = manager.inner().clone();
    let (host, port) = manager.resolve_gateway_host(&base_url)?;
    let client = manager.stream_http.clone();
    let host_for_ensure = host.clone();
    tauri::async_runtime::spawn_blocking(move || manager.ensure_available(&host_for_ensure, port))
        .await
        .map_err(|e| e.to_string())??;

    let path = if path.starts_with('/') {
        path
    } else {
        format!("/{path}")
    };
    let url = format!("http://{host}:{port}{path}");

    let response = client
        .get(&url)
        .header("Authorization", format!("Bearer {token}"))
        .header("Accept", "text/event-stream")
        .send()
        .await
        .map_err(|e| format!("Goal progress request failed: {e}"))?;

    if !response.status().is_success() {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        let _ = on_event.send(GoalEvent::Error {
            message: format!("Gateway returned {status}: {text}"),
            category: "network".to_string(),
        });
        return Ok(());
    }

    // `goal.completed` is the terminal frame; the frontend's re-arm ladder
    // re-invokes this subscription while a goal lives, so same-key
    // replacement keeps exactly one live connection per goal.
    let _stream_guard = std::sync::Arc::clone(registry.inner()).begin(&format!("goal|{path}"));
    drain_sse_stream(
        response,
        &on_event,
        parse_goal_sse_frame,
        |e| GoalEvent::Error {
            message: format!("Goal progress read failed: {e}"),
            category: "network".to_string(),
        },
        NoCoalesce::default(),
        _stream_guard.cancelled(),
        |event| matches!(event, GoalEvent::Completed { .. }),
    )
    .await;

    Ok(())
}

/// Parse one SSE frame from `/sessions/:id/goal/progress` into a `GoalEvent`.
/// Unknown names (keep-alives, future events) drop silently.
fn parse_goal_sse_frame(frame: &str) -> Option<GoalEvent> {
    let mut event_type: Option<&str> = None;
    let mut data_lines: Vec<&str> = Vec::new();

    for line in frame.lines() {
        if let Some(rest) = line.strip_prefix("event:") {
            event_type = Some(rest.trim());
        } else if let Some(rest) = line.strip_prefix("data:") {
            data_lines.push(rest.trim());
        }
    }

    let data = data_lines.join("\n");

    match event_type? {
        "goal.progress" => Some(GoalEvent::Progress {
            payload: serde_json::from_str(&data).ok()?,
        }),
        "goal.status_changed" => Some(GoalEvent::StatusChanged {
            payload: serde_json::from_str(&data).ok()?,
        }),
        "goal.completed" => Some(GoalEvent::Completed {
            payload: serde_json::from_str(&data).ok()?,
        }),
        "error" => {
            let payload: serde_json::Value = serde_json::from_str(&data).ok()?;
            Some(GoalEvent::Error {
                message: payload
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Unknown error")
                    .to_string(),
                category: payload
                    .get("category")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown")
                    .to_string(),
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod delta_coalesce_tests {
    use super::{
        drain_byte_stream, parse_activity_sse_frame, ActivityDeltaCoalescer, ActivityStreamEvent,
        NoCoalesce, RouterDeltaCoalescer, RouterEvent, SseEventCoalescer, DELTA_COALESCE_MAX_CHARS,
    };
    use serde_json::value::RawValue;
    use std::sync::{Arc, Mutex};

    /// A Channel that records every send as parsed JSON (the same wire shape
    /// the webview receives: `{"type":"activity","payload":…}`).
    fn capture_channel<E: serde::Serialize>(
    ) -> (tauri::ipc::Channel<E>, Arc<Mutex<Vec<serde_json::Value>>>) {
        let log = Arc::new(Mutex::new(Vec::new()));
        let sink = log.clone();
        let channel = tauri::ipc::Channel::new(move |body| {
            if let tauri::ipc::InvokeResponseBody::Json(json) = body {
                if let Ok(value) = serde_json::from_str(&json) {
                    sink.lock().unwrap().push(value);
                }
            }
            Ok(())
        });
        (channel, log)
    }

    fn delta_event(
        sequence: u64,
        kind: &str,
        delta: &str,
        delta_only: bool,
    ) -> ActivityStreamEvent {
        ActivityStreamEvent::Activity {
            payload: RawValue::from_string(
                serde_json::json!({
                    "session_id": "s1",
                    "sequence": sequence,
                    "activity": {
                        "type": kind,
                        "delta": delta,
                        "accumulated": "",
                        "delta_only": delta_only,
                    }
                })
                .to_string(),
            )
            .expect("valid JSON"),
        }
    }

    fn payload_of(event: &ActivityStreamEvent) -> serde_json::Value {
        let ActivityStreamEvent::Activity { payload } = event else {
            panic!("expected Activity variant");
        };
        serde_json::from_str(payload.get()).expect("payload is valid JSON")
    }

    #[test]
    fn hold_covers_both_delta_kinds_and_nothing_else() {
        let mut coalescer = ActivityDeltaCoalescer;
        assert!(coalescer.hold(&delta_event(1, "content_delta", "a", true)));
        assert!(coalescer.hold(&delta_event(2, "reasoning_delta", "b", true)));
        let tool = ActivityStreamEvent::Activity {
            payload: RawValue::from_string(
                r#"{"sequence":3,"activity":{"type":"tool_started"}}"#.to_string(),
            )
            .unwrap(),
        };
        assert!(!coalescer.hold(&tool));
        assert!(!coalescer.hold(&ActivityStreamEvent::Summary {
            agent: None,
            tokens_used: None,
            files_changed: None,
            commits: None,
            history_messages: None,
            budget_unverified_suites: None,
        }));
    }

    #[test]
    fn merge_folds_deltas_counts_frames_and_keeps_last_envelope() {
        let mut coalescer = ActivityDeltaCoalescer;
        let mut pending = delta_event(1, "content_delta", "Hello", true);
        assert!(coalescer.merge(&mut pending, &delta_event(2, "content_delta", " wo", true)));
        assert!(coalescer.merge(&mut pending, &delta_event(3, "content_delta", "rld", true)));
        let value = payload_of(&pending);
        assert_eq!(value["activity"]["delta"], "Hello world");
        assert_eq!(value["sequence"], 3, "the last frame's envelope fields win");
        assert_eq!(
            value["delta_coalesced"], 2,
            "two frames folded beyond the first"
        );
        // delta_only rides the fold: the reducer stays in append mode.
        assert_eq!(value["activity"]["delta_only"], true);
    }

    #[test]
    fn merge_rejects_mixed_kinds_and_non_activity_variants() {
        let mut coalescer = ActivityDeltaCoalescer;
        let mut pending = delta_event(1, "content_delta", "a", true);
        assert!(!coalescer.merge(&mut pending, &delta_event(2, "reasoning_delta", "b", true)));
        let mut reasoning = delta_event(1, "reasoning_delta", "b", true);
        assert!(coalescer.merge(
            &mut reasoning,
            &delta_event(2, "reasoning_delta", "c", true)
        ));
        let mut tool = ActivityStreamEvent::Activity {
            payload: RawValue::from_string(
                r#"{"sequence":2,"activity":{"type":"tool_started"}}"#.to_string(),
            )
            .unwrap(),
        };
        assert!(!coalescer.merge(&mut tool, &delta_event(3, "content_delta", "c", true)));
        assert!(!coalescer.merge(
            &mut pending,
            &ActivityStreamEvent::Summary {
                agent: None,
                tokens_used: None,
                files_changed: None,
                commits: None,
                history_messages: None,
                budget_unverified_suites: None,
            }
        ));
    }

    #[test]
    fn merge_accumulates_the_fold_count_across_merges() {
        let mut coalescer = ActivityDeltaCoalescer;
        let mut pending = delta_event(1, "content_delta", "a", true);
        for sequence in 2..=4 {
            assert!(coalescer.merge(
                &mut pending,
                &delta_event(sequence, "content_delta", &sequence.to_string(), true)
            ));
        }
        let value = payload_of(&pending);
        assert_eq!(value["activity"]["delta"], "a234");
        assert_eq!(value["delta_coalesced"], 3);
    }

    #[test]
    fn merge_refuses_past_the_char_cap() {
        let mut coalescer = ActivityDeltaCoalescer;
        let big = "x".repeat(DELTA_COALESCE_MAX_CHARS);
        let mut pending = delta_event(1, "content_delta", &big, true);
        assert!(!coalescer.merge(&mut pending, &delta_event(2, "content_delta", "y", true)));
    }

    #[test]
    fn merge_keeps_last_frame_accumulated_for_full_frame_mode() {
        // Without delta_only, the reducer appends nothing — it replaces with
        // `accumulated`. The last frame's snapshot already contains the whole
        // fold, so it must ride through untouched.
        let mut coalescer = ActivityDeltaCoalescer;
        let envelope =
            |sequence: u64, delta: &str, accumulated: &str| ActivityStreamEvent::Activity {
                payload: RawValue::from_string(
                    serde_json::json!({
                        "sequence": sequence,
                        "activity": {
                            "type": "content_delta",
                            "delta": delta,
                            "accumulated": accumulated,
                        }
                    })
                    .to_string(),
                )
                .unwrap(),
            };
        let mut pending = envelope(1, "Hel", "Hel");
        assert!(coalescer.merge(&mut pending, &envelope(2, "lo", "Hello")));
        let value = payload_of(&pending);
        assert_eq!(value["activity"]["delta"], "Hello");
        assert_eq!(value["activity"]["accumulated"], "Hello");
    }

    #[test]
    fn router_coalescer_holds_only_the_delta_variant() {
        let mut coalescer = RouterDeltaCoalescer;
        let payload = || {
            RawValue::from_string(
                serde_json::json!({
                    "sequence": 1,
                    "activity": {
                        "type": "reasoning_delta",
                        "delta": "t",
                        "accumulated": "",
                        "delta_only": true,
                    }
                })
                .to_string(),
            )
            .unwrap()
        };
        let delta = RouterEvent::Delta { payload: payload() };
        assert!(coalescer.hold(&delta));
        assert!(!coalescer.hold(&RouterEvent::Decision {
            payload: RawValue::from_string(r#"{"engine":"deterministic"}"#.to_string()).unwrap()
        }));
        let mut pending = RouterEvent::Delta { payload: payload() };
        let next = RouterEvent::Delta { payload: payload() };
        assert!(coalescer.merge(&mut pending, &next));
        let RouterEvent::Delta { payload } = &pending else {
            panic!("expected Delta variant");
        };
        let value: serde_json::Value = serde_json::from_str(payload.get()).unwrap();
        assert_eq!(value["activity"]["delta"], "tt");
    }

    // ── drain integration: synthetic byte chunks through the real loop ──

    fn content_delta_frame(sequence: u64, delta: &str) -> String {
        format!(
            "event: content_delta\ndata: {}\n\n",
            serde_json::json!({
                "sequence": sequence,
                "activity": {
                    "type": "content_delta",
                    "delta": delta,
                    "accumulated": "",
                    "delta_only": true,
                }
            })
        )
    }

    fn tool_started_frame(sequence: u64) -> String {
        format!(
            "event: tool_started\ndata: {}\n\n",
            serde_json::json!({
                "sequence": sequence,
                "activity": {"type": "tool_started", "tool_name": "read"}
            })
        )
    }

    fn network_error(message: String) -> ActivityStreamEvent {
        ActivityStreamEvent::Error {
            message,
            category: "network".to_string(),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_burst_in_one_chunk_crosses_the_bridge_once() {
        let (channel, log) = capture_channel();
        let chunk: Vec<u8> = [
            content_delta_frame(1, "Hello"),
            content_delta_frame(2, " wo"),
            content_delta_frame(3, "rld"),
        ]
        .concat()
        .into_bytes();
        let stream = futures_util::stream::iter(vec![Ok::<Vec<u8>, std::io::Error>(chunk)]);
        let (_cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        drain_byte_stream(
            stream,
            &channel,
            parse_activity_sse_frame,
            network_error,
            ActivityDeltaCoalescer,
            cancel_rx,
            |_: &ActivityStreamEvent| false,
        )
        .await;
        let events = log.lock().unwrap().clone();
        assert_eq!(events.len(), 1, "the whole burst folds into one send");
        assert_eq!(events[0]["type"], "activity");
        assert_eq!(events[0]["payload"]["activity"]["delta"], "Hello world");
        assert_eq!(events[0]["payload"]["sequence"], 3);
        assert_eq!(events[0]["payload"]["delta_coalesced"], 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_gap_longer_than_the_window_flushes_before_the_next_burst() {
        // Two bursts separated by 2× the window: the held delta MUST flush on
        // the deadline (nothing else would send it), and the second burst's
        // delta must NOT fold into the already-flushed first one.
        let (channel, log) = capture_channel();
        let first: Vec<u8> = content_delta_frame(1, "a").into_bytes();
        let second: Vec<u8> = content_delta_frame(2, "b").into_bytes();
        enum Feed {
            First,
            Second,
            Done,
        }
        let stream = futures_util::stream::unfold(Feed::First, |state| {
            let (first, second) = (first.clone(), second.clone());
            async move {
                match state {
                    Feed::First => Some((Ok::<Vec<u8>, std::io::Error>(first), Feed::Second)),
                    Feed::Second => {
                        tokio::time::sleep(std::time::Duration::from_millis(64)).await;
                        Some((Ok(second), Feed::Done))
                    }
                    Feed::Done => None,
                }
            }
        });
        let (_cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        drain_byte_stream(
            stream,
            &channel,
            parse_activity_sse_frame,
            network_error,
            ActivityDeltaCoalescer,
            cancel_rx,
            |_: &ActivityStreamEvent| false,
        )
        .await;
        let events = log.lock().unwrap().clone();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["payload"]["activity"]["delta"], "a");
        assert!(events[0]["payload"]["delta_coalesced"].is_null());
        assert_eq!(events[1]["payload"]["activity"]["delta"], "b");
    }

    #[tokio::test(start_paused = true)]
    async fn a_non_delta_event_flushes_the_held_delta_in_order() {
        let (channel, log) = capture_channel();
        let chunk: Vec<u8> = [
            content_delta_frame(1, "a"),
            tool_started_frame(2),
            content_delta_frame(3, "b"),
        ]
        .concat()
        .into_bytes();
        let stream = futures_util::stream::iter(vec![Ok::<Vec<u8>, std::io::Error>(chunk)]);
        let (_cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        drain_byte_stream(
            stream,
            &channel,
            parse_activity_sse_frame,
            network_error,
            ActivityDeltaCoalescer,
            cancel_rx,
            |_: &ActivityStreamEvent| false,
        )
        .await;
        let events = log.lock().unwrap().clone();
        assert_eq!(
            events.len(),
            3,
            "ordering is preserved, nothing folds across the tool event"
        );
        assert_eq!(events[0]["payload"]["activity"]["delta"], "a");
        assert_eq!(events[1]["payload"]["activity"]["type"], "tool_started");
        assert_eq!(events[2]["payload"]["activity"]["delta"], "b");
    }

    #[tokio::test]
    async fn no_coalesce_forwards_every_delta_unfolded() {
        let (channel, log) = capture_channel();
        let chunk: Vec<u8> = [content_delta_frame(1, "a"), content_delta_frame(2, "b")]
            .concat()
            .into_bytes();
        let stream = futures_util::stream::iter(vec![Ok::<Vec<u8>, std::io::Error>(chunk)]);
        let (_cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        drain_byte_stream(
            stream,
            &channel,
            parse_activity_sse_frame,
            network_error,
            NoCoalesce::default(),
            cancel_rx,
            |_: &ActivityStreamEvent| false,
        )
        .await;
        let events = log.lock().unwrap().clone();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["payload"]["activity"]["delta"], "a");
        assert_eq!(events[1]["payload"]["activity"]["delta"], "b");
        assert!(events[0]["payload"]["delta_coalesced"].is_null());
    }

    #[tokio::test(start_paused = true)]
    async fn a_read_error_flushes_the_held_delta_first() {
        let (channel, log) = capture_channel();
        let chunk: Vec<u8> = content_delta_frame(1, "a").into_bytes();
        let stream = futures_util::stream::iter(vec![
            Ok::<Vec<u8>, std::io::Error>(chunk),
            Err(std::io::Error::other("connection reset")),
        ]);
        let (_cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        drain_byte_stream(
            stream,
            &channel,
            parse_activity_sse_frame,
            network_error,
            ActivityDeltaCoalescer,
            cancel_rx,
            |_: &ActivityStreamEvent| false,
        )
        .await;
        let events = log.lock().unwrap().clone();
        assert_eq!(events.len(), 2, "held delta, then the error");
        assert_eq!(events[0]["type"], "activity");
        assert_eq!(events[0]["payload"]["activity"]["delta"], "a");
        assert_eq!(events[1]["type"], "error");
    }

    // ── leak-fix semantics: terminal close + cancellation ──

    fn summary_frame() -> String {
        "event: summary\ndata: {}\n\n".to_string()
    }

    #[tokio::test(start_paused = true)]
    async fn a_terminal_frame_stops_the_drain_before_later_frames() {
        // The terminal frame forwards, then the drain stops reading and drops
        // the connection — frames after it never reach the webview.
        let (channel, log) = capture_channel();
        let chunk: Vec<u8> = [
            content_delta_frame(1, "a"),
            summary_frame(),
            content_delta_frame(2, "never delivered"),
        ]
        .concat()
        .into_bytes();
        let stream = futures_util::stream::iter(vec![Ok::<Vec<u8>, std::io::Error>(chunk)]);
        let (_cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        drain_byte_stream(
            stream,
            &channel,
            parse_activity_sse_frame,
            network_error,
            ActivityDeltaCoalescer,
            cancel_rx,
            |event: &ActivityStreamEvent| matches!(event, ActivityStreamEvent::Summary { .. }),
        )
        .await;
        let events = log.lock().unwrap().clone();
        assert_eq!(
            events.len(),
            2,
            "held delta flushes, summary forwards, reading stops"
        );
        assert_eq!(events[0]["payload"]["activity"]["delta"], "a");
        assert_eq!(events[1]["type"], "summary");
    }

    #[tokio::test(start_paused = true)]
    async fn cancelling_the_watch_closes_the_drain_and_flushes_the_held_delta() {
        use futures_util::StreamExt;

        let (channel, log) = capture_channel();
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let chunk: Vec<u8> = content_delta_frame(1, "held").into_bytes();
        let stream = futures_util::stream::iter(vec![Ok::<Vec<u8>, std::io::Error>(chunk)]).chain(
            futures_util::stream::pending::<Result<Vec<u8>, std::io::Error>>(),
        );
        let drain = drain_byte_stream(
            stream,
            &channel,
            parse_activity_sse_frame,
            network_error,
            ActivityDeltaCoalescer,
            cancel_rx,
            |_: &ActivityStreamEvent| false,
        );
        // Let the drain read the delta into its hold window, then cancel well
        // before the coalesce deadline would flush it.
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(8)).await;
            let _ = cancel_tx.send(true);
        });
        drain.await;
        let events = log.lock().unwrap().clone();
        assert_eq!(
            events.len(),
            1,
            "the held delta flushes on cancel; no error event is fabricated"
        );
        assert_eq!(events[0]["payload"]["activity"]["delta"], "held");
    }
}

#[cfg(test)]
mod stream_registry_tests {
    use super::{StreamRegistry, MAX_LIVE_STREAMS};
    use std::sync::Arc;

    #[tokio::test]
    async fn beginning_the_same_key_cancels_the_previous_stream() {
        let registry = Arc::new(StreamRegistry::default());
        let first = Arc::clone(&registry).begin("activity|/sessions/s1");
        let mut first_cancel = first.cancelled();
        let _second = Arc::clone(&registry).begin("activity|/sessions/s1");
        assert_eq!(
            registry.live_count(),
            1,
            "one key holds one slot: the superseding stream"
        );
        assert!(
            first_cancel.changed().await.is_ok(),
            "the superseded stream's cancel fires"
        );
        assert!(*first_cancel.borrow(), "cancel carries `true`");
    }

    #[tokio::test]
    async fn dropping_a_guard_releases_its_slot() {
        let registry = Arc::new(StreamRegistry::default());
        let guard = Arc::clone(&registry).begin("goal|/sessions/s1/goal/progress");
        assert_eq!(registry.live_count(), 1);
        drop(guard);
        assert_eq!(registry.live_count(), 0);
    }

    #[tokio::test]
    async fn the_cap_aborts_the_oldest_stream() {
        let registry = Arc::new(StreamRegistry::default());
        let oldest = Arc::clone(&registry).begin("activity|/oldest");
        let mut oldest_cancel = oldest.cancelled();
        let mut guards = Vec::new();
        for index in 0..MAX_LIVE_STREAMS {
            guards.push(Arc::clone(&registry).begin(&format!("swarm|/run/{index}")));
        }
        assert_eq!(registry.live_count(), MAX_LIVE_STREAMS);
        assert!(
            oldest_cancel.changed().await.is_ok(),
            "the oldest slot is evicted past the cap"
        );
    }
}
