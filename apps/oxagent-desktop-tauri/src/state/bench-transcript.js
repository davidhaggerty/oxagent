// The Bench pane's cell transcript: open it, read it, and — while the cell is
// still running — watch it.
//
// A cell is a real supervised session, so watching one uses the same machinery
// the chat pane uses for a live thread: read the persisted `/history`, ask
// `/oxloop?detail=false` for the active run, and attach THAT run's event stream
// with `attachRunStream`. The difference is scope, and it is the whole point:
// the stream lands in `state.streams[<cell session>]` and never touches
// `state.streaming`, so the chat pane's live bubble, its composer, and the run
// strips keep reading the thread the operator is actually in. Nothing here can
// move the chat view.
//
// The run's END is learned the way the rest of the app learns it — a light poll
// of the same `/oxloop?detail=false` read (run-watch polls it too) — because the
// streaming reducer's terminal path finalizes the CHAT view, not this pane. Once
// the run is gone the pane re-reads persisted history exactly once, so the
// finished rows replace the live tail instead of doubling it.

import { state } from "./core.js";
import { fetchSessionHistory, getActiveRun } from "../api.js";
import { attachRunStream, clearAttachFailure, clearStream, streamFor } from "./streaming.js";
import { requestRender } from "./render-scheduling.js";
import { notifyPanelScopeChanged } from "./panel-session.js";

/// A watching pane polls the run's own liveness. 3 s matches the background
/// refresh cadence the rest of the shell uses for run state; the poll only runs
/// while the pane is open on a live cell, so its cost is bounded by the watch.
const WATCH_POLL_MS = 3000;

/// How much of a cell's history a first paint reads. A long agent trajectory is
/// thousands of rows and the bench pane only ever reads.
const CELL_TRANSCRIPT_LIMIT = 400;

/// How long a pane opened on a cell its row called live keeps looking for that
/// cell's run before it believes the run is gone: 20 polls × 3 s. The row is
/// painted a beat before the run registers, so a first miss is expected — an
/// unbounded wait would poll a finished cell forever.
const LIVE_START_MISSES = 20;

let watchTimer = null;
let watchSessionId = null;
let watchMisses = 0;
let transcriptGeneration = 0;

/// Open a cell's transcript in the Bench pane and start reading it. `title` and
/// `meta` come from the row that opened it (the task and the model), so the pane
/// names the cell before any fetch lands.
/// `runLive` is the opening row's own claim that this cell is running right now.
export function openBenchmarkTranscript({ sessionId, title = "", meta = "", runLive = false, samples = 1 } = {}) {
  if (!sessionId) return;
  stopBenchTranscriptWatch();
  watchMisses = 0;
  transcriptGeneration += 1;
  // Opening a cell IS the retry: a subscribe that failed earlier in this
  // session (a bridge hiccup, a gateway restart mid-run) must not leave the
  // pane permanently feedless — the operator asking for the transcript again
  // is the cheapest moment to try the attach again.
  clearAttachFailure(sessionId);
  state.benchTranscript = {
    sessionId,
    samples: /:s\d+$/.test(sessionId) && Number.isInteger(samples) ? Math.max(1, Math.min(8, samples)) : 1,
    title,
    meta,
    messages: [],
    loading: true,
    // `pending` marks the one legitimate empty answer: the cell's session row
    // does not exist until the runner reaches that cell, so a read that lands
    // first is "not started yet", not a failure.
    pending: false,
    error: null,
    runId: null,
    // A cell's live run registers a beat AFTER the row that links to it is
    // painted, so the read that opens the pane can miss it. Polling only when a
    // run id was already found left that pane on its opening snapshot for the
    // rest of the cell's life — a frozen transcript with nothing saying why. The
    // row's claim is enough to start looking.
    runLive,
  };
  // Opening a cell moves the dock's Explorer onto THAT cell's workspace
  // (state/panel-session.js): its tree, viewer, and diff scopes belong to the
  // cell's fixture copy now, not the thread's repo.
  notifyPanelScopeChanged();
  requestRender();
  if (runLive) startBenchTranscriptWatch(sessionId);
  void readBenchmarkTranscript(sessionId);
}

/// Re-read a cell's history, then attach its live run if it still has one.
export async function readBenchmarkTranscript(sessionId) {
  if (!sessionId) return;
  const generation = transcriptGeneration;
  const stream = streamFor(sessionId);
  if (stream) stream.historyDirty = false;
  try {
    const [messages, activeRun] = await Promise.all([
      fetchSessionHistory(sessionId, CELL_TRANSCRIPT_LIMIT),
      // A failed liveness read must not fail the transcript: the pane still
      // shows what the cell wrote, it just cannot offer to watch it.
      getActiveRun(sessionId).catch(() => null),
    ]);
    // A superseded open (the operator clicked another cell meanwhile) must not
    // overwrite the pane that replaced it.
    if (generation !== transcriptGeneration || state.benchTranscript?.sessionId !== sessionId) return;
    const runId = activeRun?.run_id || activeRun?.runId || null;
    state.benchTranscript = {
      ...state.benchTranscript,
      messages,
      loading: false,
      pending: false,
      error: null,
      runId,
      finalStream: runId ? state.benchTranscript.finalStream : null,
    };
    requestRender();
    if (runId) {
      attachRunStream(sessionId, runId);
      startBenchTranscriptWatch(sessionId);
    }
    return true;
  } catch (error) {
    if (generation !== transcriptGeneration || state.benchTranscript?.sessionId !== sessionId) return;
    if (stream) stream.historyDirty = true;
    const text = error?.message || String(error);
    // The gateway answers 404 for a session that has no row yet, and a cell's
    // row appears only when the runner reaches it. That is "not started", not a
    // failure: keep the pane waiting and let the watch poll open the transcript
    // the moment the cell begins. Anything else IS a failure and says so — but
    // only when there is nothing to read yet: a re-read that fails under rows
    // already on screen must not replace a good transcript with an error, since
    // the watch keeps polling and the next read lands.
    const notStartedYet = /not found/i.test(text);
    const rowsOnScreen = (state.benchTranscript.messages || []).length > 0;
    state.benchTranscript = {
      ...state.benchTranscript,
      loading: false,
      pending: notStartedYet,
      error: notStartedYet || rowsOnScreen ? null : text,
    };
    requestRender();
    if (notStartedYet) startBenchTranscriptWatch(sessionId);
  }
}

/// The cell's live stream, when the pane's cell is the one streaming. `null`
/// once the run ends — the tail is derived from what is actually live, never
/// from a remembered run id.
export function benchTranscriptStream() {
  const sessionId = state.benchTranscript?.sessionId;
  return sessionId ? streamFor(sessionId) || state.benchTranscript.finalStream || null : null;
}

function startBenchTranscriptWatch(sessionId) {
  // Re-arming the SAME session (a re-read during a watched run) must not drop
  // its stream: attach → re-read → re-arm is one cycle, and clearing here would
  // throw away the live tail the re-read just attached. Only a session CHANGE
  // retires the old stream.
  if (watchTimer !== null) {
    clearTimeout(watchTimer);
    watchTimer = null;
  }
  if (watchSessionId && watchSessionId !== sessionId) {
    clearStream(watchSessionId);
    watchMisses = 0;
  }
  watchSessionId = sessionId;
  watchTimer = setTimeout(() => void watchTick(sessionId), WATCH_POLL_MS);
}

/// Re-arm the tick when the watch still owns this session and none is pending.
/// The paths that perform their own reads call this: a read can fail, and the
/// clock must keep running while the run is live — it is what retries the feed.
function armWatch(sessionId) {
  if (watchSessionId !== sessionId || watchTimer !== null) return;
  watchTimer = setTimeout(() => void watchTick(sessionId), WATCH_POLL_MS);
}

async function watchTick(sessionId) {
  watchTimer = null;
  const generation = transcriptGeneration;
  if (watchSessionId !== sessionId) return;
  // The pane closed or moved on: nothing to watch.
  if (state.benchTranscript?.sessionId !== sessionId) {
    stopBenchTranscriptWatch();
    return;
  }
  let activeRun = null;
  try {
    activeRun = await getActiveRun(sessionId);
  } catch {
    // A transient read failure is not the run ending — keep watching.
    activeRun = state.benchTranscript?.runId ? { run_id: state.benchTranscript.runId } : null;
  }
  if (generation !== transcriptGeneration || watchSessionId !== sessionId) return;
  if (activeRun) {
    // A cell that starts while the pane is already waiting on it: attach its
    // stream (guarded per session, so a repeat call is a no-op) and take the
    // rows it wrote before we looked. Without this a pane opened on a
    // not-yet-started cell would watch forever and never show its first rows.
    const runId = activeRun.run_id || activeRun.runId;
    watchMisses = 0;
    // The tick is the first place a late-registering run becomes known, so the
    // pane's own record has to learn it here: the hand-back below turns on
    // knowing a run existed, and a null id would read as "still starting".
    if (runId && state.benchTranscript) state.benchTranscript.runId = runId;
    if (runId) attachRunStream(sessionId, runId);
    // A live cell with no attached stream has no live tail to paint, so the
    // pane would sit on the snapshot it opened with for the rest of the run —
    // frozen and silent, with nothing on screen saying why. Re-read instead:
    // the rows already in the DB land, and the read retries the attach. This
    // also covers the opening read (nothing persisted yet) and a cell that
    // started while the pane was waiting on it.
    if (
      state.benchTranscript?.pending
      || !state.benchTranscript?.messages.length
      || !streamFor(sessionId)
      || streamFor(sessionId)?.historyDirty
    ) {
      // read() re-arms the watch on its own success paths.
      await readBenchmarkTranscript(sessionId);
      // A re-read that failed (gateway blip, a session row not written yet)
      // must not stop the clock: the feed retry IS this tick, so a stopped
      // watch would leave a live cell "reconnecting" with nothing reconnecting.
      if (watchSessionId === sessionId) armWatch(sessionId);
      return;
    }
    watchTimer = setTimeout(() => void watchTick(sessionId), WATCH_POLL_MS);
    return;
  }
  // A cell the opening row called live may simply not have registered its run
  // yet: the row is painted a beat before the run exists. Keep looking for a
  // bounded window — re-read (the rows written so far land and the read retries
  // the attach) and re-arm — instead of declaring a working cell finished on the
  // first miss, which is what froze this pane on its opening snapshot.
  if (state.benchTranscript?.runLive && watchMisses < LIVE_START_MISSES) {
    watchMisses += 1;
    await readBenchmarkTranscript(sessionId);
    if (generation !== transcriptGeneration || watchSessionId !== sessionId) return;
    if (!state.benchTranscript?.runId && !state.benchTranscript?.pending) {
      startBenchTranscriptWatch(sessionId);
    }
    return;
  }
  // The run is gone: the stream's terminal frames already settled the tail, and
  // the persisted rows carry the same content as real messages — read them once
  // so the pane ends on history rather than on a live tail that can never
  // refresh again. The row's liveness claim dies with it, so the header pill
  // stops promising a feed.
  if (state.benchTranscript) state.benchTranscript.runLive = false;
  const installed = await readBenchmarkTranscript(sessionId);
  if (generation !== transcriptGeneration || watchSessionId !== sessionId) return;
  if (!installed) {
    armWatch(sessionId);
    return;
  }
  if (state.benchTranscript?.runId) return;
  stopBenchTranscriptWatch();
  requestRender();
}

/// Stop polling and drop the cell's stream. Called when the pane closes, when
/// another cell opens, and from `exitDetailView` — a watched run must never
/// outlive the surface watching it.
export function stopBenchTranscriptWatch() {
  if (watchTimer !== null) {
    clearTimeout(watchTimer);
    watchTimer = null;
  }
  const sessionId = watchSessionId;
  watchSessionId = null;
  if (sessionId) clearStream(sessionId);
}

/// Close the pane entirely: stop watching and forget the cell.
export function closeBenchmarkTranscript() {
  stopBenchTranscriptWatch();
  state.benchTranscript = null;
  // The dock's Explorer falls back to the selected thread's workspace — a
  // cell's tree and file bytes cannot be served under the thread's paths.
  notifyPanelScopeChanged();
}

/// True while this pane is polling a live run — the renderer uses it to say
/// "watching" honestly instead of inferring it from a stream object.
export function isWatchingBenchmarkTranscript() {
  return watchSessionId !== null && watchTimer !== null;
}
