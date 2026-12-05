// Stalled-run watch (benches_ watch P1): a run that receives no observable
// activity for STALL_THRESHOLD_MS renders as *stalled*, not running, with a
// Stop affordance — the desktop must never present a dead run as a busy one.
//
// Two activity sources feed it:
//   - the client stream: every SSE event bumps the clock (noteRunActivity
//     from state/streaming.js's event dispatcher);
//   - a gateway-reported run (state.oxloop, adopted at session load — e.g.
//     the app was reopened while a run continued): the watch polls the
//     session's /oxloop snapshot and takes its newest event timestamp.
//
// The gateway-run poll also closes the "silent finish" gap: when the snapshot
// shows the run reached a terminal state, the watch clears state.oxloop and
// reloads the session so the transcript, usage, and (when interrupted) the
// run banner's Resume affordance appear without operator prodding.
//
// The third duty closes the "silent start" gap (the goal-drain a
// runtime-launched goal run worked for six minutes while the desktop — idle,
// so runActive() was false and the watch stood down — showed a dead
// transcript with no live bubble and no reasoning trace). While idle, the
// watch now polls the same snapshot and ADOPTS a gateway-active run into the
// view: state.oxloop set, `attachActiveRun` subscribing the live SSE, so
// reasoning, tool timeline, and tokens render from the next event on.
//
// The 5-minute threshold deliberately precedes the runner's own 10-minute
// provider stall abort (llm-providers' STREAM_STALL_TIMEOUT), so the operator
// sees the stall first and can Stop instead of watching a spinner.

import { invoke } from "@tauri-apps/api/core";
import { state } from "./core.js";
import { requestRender, maybeRender } from "./render-scheduling.js";
import { isStreaming, streamFor, clearStream, abandonOrphanedStream, attachActiveRun, recoverPendingApprovals, drainQueuedWhenIdle, queuedMessages } from "./streaming.js";
import { fetchPendingApprovals, loadSession } from "../api.js";

const STALL_THRESHOLD_MS = 5 * 60 * 1000;
const QUIET_STREAM_PROBE_MS = 30_000;
const WATCH_INTERVAL_MS = 15_000;

// Mutable so tests can shrink the threshold (and vi.setSystemTime can drive
// the clock) without waiting five wall-clock minutes.
export const RUN_WATCH_CONFIG = { thresholdMs: STALL_THRESHOLD_MS, intervalMs: WATCH_INTERVAL_MS };

let timer = null;
let polling = false;
// Per-session stall clocks: parallel streams each feed their own clock (the
// event dispatcher reports the session id), and the stalled surface only ever
// renders for the VIEWED session. A session with no clock entry reads its
// observation window's start (`watchStartedAt`) — the watch began observing
// it then, so its run cannot be older than that.
const lastActivityBySession = new Map();
const stalledSessions = new Set();
let watchStartedAt = Date.now();
let watchedSessionId = null;

function activityClock(sessionId) {
  return lastActivityBySession.get(sessionId) ?? watchStartedAt;
}

export function startRunWatch() {
  if (timer) return;
  timer = setInterval(() => {
    // A hidden window skips ticks: SSE still delivers the run's events (and
    // terminal frames drive finalizeStream's own refresh), so nothing is
    // lost — the first visible tick (≤15s after return) re-evaluates stall
    // and adoption state.
    if (document.hidden) return;
    runWatchTick();
  }, RUN_WATCH_CONFIG.intervalMs);
}

/// Record observable run activity for `sessionId` (defaults to the viewed
/// session). Called from the stream event dispatcher — every event (token
/// delta, tool, approval, pressure) proves that session's run lives.
export function noteRunActivity(sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (!id) return;
  lastActivityBySession.set(id, Date.now());
  if (stalledSessions.delete(id)) requestRender();
}

/// Reset the watch's clock state. Test hook — the module-level activity
/// stamps would otherwise leak between test cases (and between sessions in
/// long-lived apps it is exactly the state we want to keep).
export function resetRunWatchForTest() {
  lastActivityBySession.clear();
  stalledSessions.clear();
  hydratedApprovalsByRun.clear();
  polling = false;
  adopting = false;
  watchStartedAt = Date.now();
  watchedSessionId = state.selectedSessionId;
}

/// Whether the active run looks stalled: something is running and no activity
/// has been observed for the threshold. Pure read for the renderer — scoped
/// to the viewed session, the only one the banner can render for.
export function isRunStalled() {
  return stalledSessions.has(state.selectedSessionId) && runActive();
}

function runActive() {
  return isStreaming() || Boolean(state.oxloop);
}

/// The watch's interval body — exported so tests can drive ticks directly.
export async function runWatchTick() {
  // A session switch starts a fresh observation window: a just-opened thread
  // with a silent run must not read as stalled on arrival.
  if (state.selectedSessionId !== watchedSessionId) {
    watchedSessionId = state.selectedSessionId;
    watchStartedAt = Date.now();
  }
  if (!runActive()) {
    const adoption = await adoptGatewayRun();
    if (state.selectedSessionId) lastActivityBySession.set(state.selectedSessionId, Date.now());
    if (stalledSessions.delete(state.selectedSessionId)) requestRender();
    // Stranded-draft backstop. A queued draft's own delivery is the run
    // terminal it was waiting on (this thread's stream terminal, the
    // gateway-run terminal in `pollGatewayRun`, the swarm handoff). A terminal
    // the client never runs — a socket dropped mid-run, the window hidden
    // through the final frame, a stream torn down without its finalize —
    // leaves nothing to fire the queue: the words sit in the composer reading
    // "runs next turn" while nothing is coming. This
    // tick is the one recurring surface that survives a missed terminal, so it
    // re-asks the queue through the same idle gate the terminals use. It fires
    // only on positive gateway proof that the thread is idle (`"idle"`), never
    // on "the client saw nothing" — a run this client has not adopted must
    // never take a duplicate turn.
    if (adoption === "idle" && !runActive()) await drainStrandedQueue();
    return;
  }
  // Healthy streams need no snapshot poll. A quiet one may have missed its
  // terminal frame; reconcile before the five-minute stall warning is due.
  if (isStreaming()) {
    const sessionId = state.selectedSessionId;
    const stream = streamFor(sessionId);
    evaluateStall();
    const lastFrame = Math.max(stream.lastEventAt ?? stream.sentAt ?? 0, activityClock(sessionId));
    if (isRunStalled() || Date.now() - lastFrame >= QUIET_STREAM_PROBE_MS) {
      await reconcileQuietStream();
    }
    return;
  }
  await pollGatewayRun();
  evaluateStall();
}

function evaluateStall() {
  const sessionId = state.selectedSessionId;
  if (!sessionId) return;
  const next = Date.now() - activityClock(sessionId) >= RUN_WATCH_CONFIG.thresholdMs;
  if (next !== stalledSessions.has(sessionId)) {
    if (next) stalledSessions.add(sessionId);
    else stalledSessions.delete(sessionId);
    requestRender();
  }
}

/// Idle-side adoption: a run launched runtime-side (goal drain continuation,
/// CLI-embedded turn) never creates a client stream or state.oxloop, so the
/// desktop otherwise never learns the open session is busy. One cheap
/// snapshot GET per tick while idle; on the first active_run, adopt it —
/// `attachActiveRun` subscribes the re-attach SSE and the live view resumes.
/// No-op while the window is hidden (the next visible tick catches up) and
/// when a stream already owns the session.
// Approvals hydrated per adopted run: an adopted run's pending approvals were
// requested before the desktop knew the run existed (the steer-followup
// failure — the approval landed while the run was invisible), so the live SSE
// card path never fired for them. One fetch per run id.
const hydratedApprovalsByRun = new Set();

function hydrateAdoptedApprovals(sessionId, activeRun) {
  const runId = activeRun?.run_id || activeRun?.runId;
  if (!runId || hydratedApprovalsByRun.has(runId)) return;
  hydratedApprovalsByRun.add(runId);
  fetchPendingApprovals(sessionId)
    .then((rows) => recoverPendingApprovals(sessionId, rows))
    .catch(() => {
      // Best-effort: the next adoption or session load re-asks.
    });
}

let adopting = false;

/// The gateway's active-run snapshot for one session, or null when it has none.
///
/// One GET reading one field: `detail=false` skips the per-run child tables,
/// which are dead weight at a poll cadence. Shared by the run watch (which
/// adopts a run it can see) and the dropped-stream guard — an SSE socket
/// ending is evidence about the socket, never about the run, so the guard asks
/// here before it declares an alive run dead. Throws on transport or parse
/// failure; every caller already owns a catch.
export async function fetchActiveRun(sessionId) {
  if (!sessionId) return null;
  const res = await invoke("gateway_request", {
    baseUrl: state.baseUrl,
    path: `/api/v1/sessions/${encodeURIComponent(sessionId)}/oxloop?detail=false`,
    token: state.token,
    method: "GET",
    body: null,
  });
  const payload = typeof res === "string" ? JSON.parse(res) : res;
  const body = typeof payload?.body === "string" ? JSON.parse(payload.body) : payload?.body ?? payload;
  return body?.active_run || body?.activeRun || null;
}

/// The session's run state from one `?detail=false` snapshot, three ways:
/// `"idle"` only when the gateway says `active_run: null` in an explicit 2xx
/// payload, `"active"` when it names a run, and `"unknown"` for everything
/// else — an error status, a truncated body, or a transport failure.
///
/// The distinction is the whole point: the stranded-draft backstop fires a
/// queued message on `"idle"`, so "the payload we could not read showed no
/// run" must never be mistaken for the gateway reporting an idle session.
async function probeRunState(sessionId) {
  const res = await invoke("gateway_request", {
    baseUrl: state.baseUrl,
    path: `/api/v1/sessions/${encodeURIComponent(sessionId)}/oxloop?detail=false`,
    token: state.token,
    method: "GET",
    body: null,
  });
  const payload = typeof res === "string" ? JSON.parse(res) : res;
  if (typeof payload?.status === "number" && (payload.status < 200 || payload.status >= 300)) {
    return { state: "unknown", activeRun: null };
  }
  const body = typeof payload?.body === "string" ? JSON.parse(payload.body) : payload?.body ?? payload;
  if (body?.active_run === null || body?.activeRun === null) return { state: "idle", activeRun: null };
  const activeRun = body?.active_run || body?.activeRun || null;
  return activeRun ? { state: "active", activeRun } : { state: "unknown", activeRun: null };
}

/// What one idle-tick adoption learned, and the reason it is a three-way
/// answer rather than a boolean: `"idle"` is positive gateway proof that
/// nothing is running on this session, `"active"` is proof that something is,
/// and `"unknown"` (a refused or failed probe) is neither. Only `"idle"`
/// licenses the stranded-draft backstop — a queue must never be fired on
/// silence.
async function adoptGatewayRun() {
  const sessionId = state.selectedSessionId;
  // Per-session guard: another thread's live stream is no reason to refuse
  // adopting THIS session's gateway-active run (parallel streams).
  if (adopting || !sessionId || isStreaming(sessionId) || document.hidden) return "unknown";
  adopting = true;
  try {
    const probe = await probeRunState(sessionId);
    if (probe.state === "idle") return "idle";
    if (probe.state === "unknown") return "unknown";
    const activeRun = probe.activeRun;
    if (!state.streams[sessionId] && state.selectedSessionId === sessionId) {
      state.oxloop = activeRun;
      // Reads state.oxloop for the run id — set first, then attach.
      attachActiveRun(sessionId);
      hydrateAdoptedApprovals(sessionId, activeRun);
      requestRender();
    }
    return "active";
  } catch {
    // Unreachable gateway — the gateway-health watch owns the down banner;
    // the next idle tick re-asks.
    return "unknown";
  } finally {
    adopting = false;
  }
}

/// Deliver a draft stranded in the viewed thread's queue. The idle tick calls
/// this only behind positive gateway proof that nothing is running (see the
/// backstop in `runWatchTick`); the drain re-checks every gate itself — viewed
/// thread, no live stream, no double-send latch — and consumes the queue entry
/// synchronously, so a second tick cannot send the same words twice.
async function drainStrandedQueue() {
  const sessionId = state.selectedSessionId;
  if (!sessionId || !queuedMessages(sessionId).length) return;
  await drainQueuedWhenIdle(sessionId).catch(() => {});
}

/// Refresh state.oxloop from the gateway snapshot. On a terminal transition
/// (active_run gone), reload the session — history + the run banner (which
/// carries Resume for interrupted runs) are the honest post-run surface.
async function pollGatewayRun() {
  const sessionId = state.selectedSessionId;
  if (!sessionId || !state.oxloop || polling) return;
  polling = true;
  try {
    const activeRun = await fetchActiveRun(sessionId);
    if (!activeRun) {
      // The run finished while we watched — refresh the whole session view.
      state.oxloop = null;
      stalledSessions.delete(sessionId);
      await loadSession();
      // The gateway-run terminal is this thread's send window: a message
      // queued by a mid-run Send (either behavior — interrupt stops the run,
      // queue waits for it) delivers here, the same contract the
      // desktop-stream terminal runs. Idle-gated, so a stream that adopted the
      // next run holds the queue instead.
      await drainQueuedWhenIdle(sessionId).catch(() => {});
      // loadSession's own paint lands the terminal; this is catch-up only.
      maybeRender(requestRender);
      return;
    }
    state.oxloop = activeRun;
    // A runtime-launched run (a goal-drain continuation) that registered
    // while a client stream was still finalizing — the send's finalize
    // loadSession saw it, but its re-attach call bounced off the then-set
    // streaming state — otherwise never gets a client attach: the idle
    // adopt path above only runs while state.oxloop is null, and this poll
    // is the only recurring surface left that knows the run is live.
    // attachActiveRun no-ops when a stream already owns the session or the
    // run's subscribe already failed (latched per run id).
    if (!state.streams[sessionId]) {
      attachActiveRun(sessionId);
      hydrateAdoptedApprovals(sessionId, activeRun);
    }
    // The run's last observable activity feeds the stall clock. The light
    // snapshot (PC-4.2's ?detail=false shape) carries it as `last_event_at`;
    // the full hydration shape carries the `events` history — read whichever
    // the snapshot shipped. Fresh observable activity moves the clock
    // forward; a stamp older than the current reading never rewinds it (an
    // old event must not un-stall a run the watch already aged).
    const stampLight = Date.parse(activeRun.last_event_at || "");
    const stamps = (activeRun.events || [])
      .map((event) => Date.parse(event?.timestamp || ""))
      .filter((t) => Number.isFinite(t));
    if (Number.isFinite(stampLight) || stamps.length) {
      const newest = stamps.reduce((a, b) => Math.max(a, b), Number.isFinite(stampLight) ? stampLight : 0);
      const current = activityClock(sessionId);
      if (newest > current) lastActivityBySession.set(sessionId, newest);
    } else {
      lastActivityBySession.set(sessionId, Date.now());
    }
  } catch {
    // Unreachable gateway or a transient proxy failure — the gateway-health
    // watch owns the down banner; the stall clock keeps running either way.
  } finally {
    polling = false;
  }
}

/// Reconcile a quiet stream with the gateway without stopping the actual run.
async function reconcileQuietStream() {
  const sessionId = state.selectedSessionId;
  const stream = streamFor(sessionId);
  if (!sessionId || !stream || polling || stream.finalizing) return;
  const lastFrame = stream.lastEventAt;
  const lastActivity = activityClock(sessionId);
  polling = true;
  try {
    const res = await invoke("gateway_request", {
      baseUrl: state.baseUrl,
      path: `/api/v1/sessions/${encodeURIComponent(sessionId)}/oxloop?detail=false`,
      token: state.token,
      method: "GET",
      body: null,
    });
    if (state.selectedSessionId !== sessionId || streamFor(sessionId) !== stream
      || !isStreaming(sessionId) || stream.finalizing || stream.lastEventAt !== lastFrame
      || activityClock(sessionId) !== lastActivity) return;
    const payload = typeof res === "string" ? JSON.parse(res) : res;
    if (typeof payload?.status === "number" && (payload.status < 200 || payload.status >= 300)) return;
    const body = typeof payload?.body === "string" ? JSON.parse(payload.body) : payload?.body ?? payload;
    const activeRun = body?.active_run ?? body?.activeRun;
    // Only an explicit idle snapshot can settle the stream. An error or a
    // partial response does not tell us whether the gateway finished.
    if (activeRun == null && (body?.active_run === null || body?.activeRun === null)) {
      if (abandonOrphanedStream(sessionId)) {
        stalledSessions.delete(sessionId);
        lastActivityBySession.set(sessionId, Date.now());
        requestRender();
      }
      return;
    }
    // A quiet but active run keeps its stream. Re-attach only after the full
    // stall threshold, if the gateway has newer activity the view missed.
    if (!activeRun || !isRunStalled()) return;
    const stampLight = Date.parse(activeRun.last_event_at || "");
    const stamps = (activeRun?.events || [])
      .map((event) => Date.parse(event?.timestamp || ""))
      .filter((t) => Number.isFinite(t));
    const newest = stamps.reduce((a, b) => Math.max(a, b), Number.isFinite(stampLight) ? stampLight : 0);
    if (
      activeRun
      && (Number.isFinite(stampLight) || stamps.length)
      && Date.now() - newest < RUN_WATCH_CONFIG.thresholdMs
    ) {
      state.oxloop = activeRun;
      clearStream(sessionId);
      attachActiveRun(sessionId);
      hydrateAdoptedApprovals(sessionId, activeRun);
      noteRunActivity(sessionId);
    }
  } catch {
    // Unreachable gateway — the gateway-health watch owns the down banner;
    // the next tick re-asks once the gateway answers again.
  } finally {
    polling = false;
  }
}

