// Session-scoped context-usage store — the ONE home for the context number.
//
// The header meter, the composer ring, and the Context window all read
// `contextFrame()` / `contextReport()` from here, so they cannot disagree.
// They used to, visibly: the badge read a copy on the live `context_pressure`
// activity (run start + iteration boundaries only) while the window polled
// GET /context every 5s, so a compaction dropped the donut's number
// immediately and left the badge on the pre-compact one for minutes — the
// exact "69% up here, 52% in the panel" report.
//
// Three properties make the surfaces agree:
//
//   1. The frame is keyed by SESSION, not by stream. A run's streaming object
//      is torn down the moment it finalizes, so a per-stream copy meant the
//      authoritative total the finalizer fetched had nowhere to land when it
//      arrived — the stale reading stayed forever, with no later frame coming.
//   2. Boundary frames are a fast path, not the truth. They carry no window
//      on the run-start zero frame, and an omitted window would move the
//      denominator from the model's full window back to the compaction
//      budget — the percentage jumping the instant a compact lands. Geometry
//      is carried forward, never dropped.
//   3. The window belongs to the MODEL, so a mid-session model switch
//      invalidates it. `noteContextModelChanged` refetches rather than letting
//      the badge quote the previous model's window.
//
// `reconcileContextFrame` is the single read path (GET /sessions/:id/context —
// a chars÷4 estimate over the assembled prompt, no LLM call). It keeps the
// last good frame on any failure: a stale number beats a blank meter.

import { getContext } from "../api.js";
import { state } from "./core.js";
import { requestChatRender } from "./render-scheduling.js";
import { showToast } from "../render/_internal.js";
import { formatTokens } from "./format.js";

// A frame whose token total lands below this share of the previous frame's
// marks a compaction — the projection only grows between frames otherwise.
// The authoritative totals are refetched on that drop instead of painting the
// pre-compact reading until the next boundary.
const CONTEXT_DROP_RATIO = 0.8;

// How often to re-read the authoritative totals while a run is live. The loop
// only emits at run start and iteration boundaries, so a long single
// iteration left the badge minutes behind; this is the same read the Context
// window already does while it is open, and the payload is what makes the
// panel's donut additive, so it costs nothing extra to keep it around.
const LIVE_REFRESH_MS = 5000;

// sessionId → { tokens, budget, window, estimated, source, pressure,
//               compressed, at }
const frames = new Map();
// sessionId → the last GET /context body (the category breakdown the Context
// window draws). Held beside the frame so the panel and the meter share one
// fetch instead of racing two.
const reports = new Map();
const inFlight = new Map();
const liveTimers = new Map();
// sessionId → the compaction truth off the same GET /context body
// (`{ in_flight, last }`). Held here, in the one session-scoped store every
// context surface already reads, so the board's rows, the Context window, the
// thread menu, and the run-activity strip cannot disagree about whether a
// compaction is running or when the last one landed.
const compactions = new Map();
// Sessions whose compaction THIS client just fired. The authoritative
// `in_flight` comes from the next GET /context; this only covers the round trip,
// so the click is acknowledged before the read confirms it.
const compactionPending = new Set();

// Bounded retention: the context store holds one frame/report/compaction truth
// per touched session. Multi-session days otherwise accumulated unbounded
// per-session category reports in this map. A handful of recently viewed
// sessions stays hot; older ones are dropped (and refetched on the next view).
const RETAINED_CONTEXT_SESSIONS = 16;
const sessionRecency = new Map();

function dropRetainedContextSession(id) {
  const timer = liveTimers.get(id);
  if (timer) clearInterval(timer);
  liveTimers.delete(id);
  inFlight.delete(id);
  frames.delete(id);
  reports.delete(id);
  compactions.delete(id);
  compactionPending.delete(id);
  sessionRecency.delete(id);
}

function evictRetainedContextSessions() {
  // Never evict the session on screen, a live-polling session, or one whose
  // compaction just fired — those reads would otherwise stall mid-round.
  const protectedIds = new Set([
    state.selectedSessionId,
    ...liveTimers.keys(),
    ...compactionPending,
  ]);
  while (sessionRecency.size > RETAINED_CONTEXT_SESSIONS) {
    let victim = null;
    for (const id of sessionRecency.keys()) {
      if (!protectedIds.has(id)) {
        victim = id;
        break;
      }
    }
    if (victim == null) break;
    dropRetainedContextSession(victim);
  }
}

function touchRetainedContextSession(id) {
  if (!id) return;
  if (sessionRecency.has(id)) sessionRecency.delete(id);
  sessionRecency.set(id, true);
  evictRetainedContextSessions();
}

/// How many sessions the store currently retains — exposed for memory-evidence
/// baselines and regression tests of the bound.
export function retainedContextSessionCount() {
  return sessionRecency.size;
}

export function retainedContextSessionLimit() {
  return RETAINED_CONTEXT_SESSIONS;
}


// How long one read may hold the single-flight slot. A hung GET /context
// (a gateway that accepted the connection and went quiet) would otherwise
// wedge every later read for this session — the meter frozen on its last
// frame, which is the exact failure this store exists to remove. Past the
// lease a new read takes over; both land, the later write wins.
const READ_LEASE_MS = 10_000;

/// Finite numbers only: a NaN or undefined in a frame would render as "NaN%"
/// and poison every arithmetic below it.
function num(value) {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}

/// Paint on a frame write, but only for the thread on screen: a background
/// run's frame must not repaint the viewed chat pane (morphdom would diff it
/// to identical HTML).
function paint(sessionId) {
  if (sessionId && sessionId === state.selectedSessionId) requestChatRender();
}

/// The session's context frame, or null when nothing is known yet. The one
/// reader the header meter and the composer ring use — they are the same
/// number by construction.
export function contextFrame(sessionId) {
  const id = sessionId;
  const frame = (id && frames.get(id)) || null;
  if (id && frame) touchRetainedContextSession(id);
  return frame;
}

/// The session's last raw `GET /context` body — the per-section breakdown the
/// Context window's donut and rows draw. Null until a read has landed.
export function contextReport(sessionId) {
  const id = sessionId;
  const report = (id && reports.get(id)) || null;
  if (id && report) touchRetainedContextSession(id);
  return report;
}

/// The session's compaction truth — `{ in_flight, last }` — read from the same
/// `GET /context` body the meter and the window share, so every surface that
/// offers the Compact command answers from one source instead of keeping its
/// own optimistic flag. Always an object: an unread session reports "not
/// compacting, never compacted" rather than making every caller null-check.
///
/// `in_flight` folds in this client's own just-fired claim, so the click is
/// acknowledged before the read confirms it; the read then holds the answer
/// for every client, including the phone's.
export function compactionState(sessionId) {
  if (!sessionId) return { in_flight: false, last: null };
  touchRetainedContextSession(sessionId);
  const truth = compactions.get(sessionId);
  return {
    in_flight: compactionPending.has(sessionId) || !!truth?.in_flight,
    last: truth?.last ?? null,
  };
}

/// Record that this client just fired a compaction for `sessionId` — the local
/// half of `in_flight`, cleared when the request settles. The claim paints:
/// every surface that reads it — the board's rows, the Context window, the
/// run-activity strip, the transcript's in-flight row — has to move on the
/// click, not on the next poll.
export function noteCompactionStarted(sessionId) {
  if (sessionId) compactionPending.add(sessionId);
  touchRetainedContextSession(sessionId);
  paint(sessionId);
}

export function noteCompactionSettled(sessionId) {
  if (sessionId) compactionPending.delete(sessionId);
  touchRetainedContextSession(sessionId);
  paint(sessionId);
}

/// Adopt a live `context_pressure` activity frame — the low-latency path that
/// keeps the meter moving between authoritative reads. Returns
/// `{ compacted }` so the reducer keeps its own toast policy.
///
/// A material drop means a compaction landed mid-iteration, and the frame that
/// carries it is the PRE-compact reading (the loop emits at run start +
/// iteration boundaries only): painting it would pin the old number over a
/// context that already collapsed, so the authoritative totals are refetched.
export function applyContextPressure(sessionId, activity) {
  const id = sessionId;
  if (!id) return { compacted: false };
  touchRetainedContextSession(id);
  const prev = frames.get(id);
  const tokens = num(activity.tokens) ?? 0;
  const window = num(activity.window) ?? prev?.window ?? 0;
  const budget = num(activity.budget) || prev?.budget || 0;
  const compacted = (prev?.tokens ?? 0) > 0 && tokens > 0 && tokens < prev.tokens * CONTEXT_DROP_RATIO;
  frames.set(id, {
    ...prev,
    tokens,
    budget,
    window,
    // The chars÷4 estimate rides from the last authoritative read; it labels
    // the second basis on the meter's face and never drives a percentage.
    estimated: prev?.estimated ?? null,
    source: prev?.source ?? null,
    pressure: num(activity.pressure) ?? (budget > 0 ? tokens / budget : 0),
    compressed: !!activity.compressed || compacted,
    at: Date.now(),
  });
  paint(id);
  if (compacted) void reconcileContextFrame(id).catch(() => {});
  return { compacted };
}

/// Refetch the authoritative totals for `sessionId` and adopt them. One read
/// per session at a time — callers that arrive mid-read share its promise, so
/// the window's open never resolves before the report it opened for has
/// landed. The frame is KEPT on any failure (a stale number beats a blank
/// meter), but the rejection propagates: a surface that explicitly asked for
/// the reading — the window's open, its Retry — has to be able to say so.
/// Fire-and-forget callers swallow it deliberately.
export function reconcileContextFrame(sessionId) {
  const id = sessionId;
  if (!id) return Promise.resolve(null);
  touchRetainedContextSession(id);
  const held = inFlight.get(id);
  if (held && Date.now() - held.at < READ_LEASE_MS) return held.promise;
  const entry = { at: Date.now(), promise: null };
  entry.promise = (async () => {
    try {
      const body = await getContext(id);
      const ctx = body?.context ?? body ?? null;
      const projected = num(ctx?.projected_total_tokens) ?? num(ctx?.total_estimated_tokens);
      // A body without numeric totals (unknown gateway, error page) keeps the
      // current frame rather than blanking the meter with zeros.
      if (!ctx || projected == null) return frames.get(id) || null;
      const prev = frames.get(id);
      // Geometry carries forward for the same reason it does on a boundary
      // frame: an older gateway, or a report assembled before a model's window
      // resolved, omits these — and a zero here would silently move the
      // denominator off the model's full window mid-thread.
      const budget = num(ctx.budget_tokens) || prev?.budget || 0;
      frames.set(id, {
        tokens: projected,
        budget,
        window: num(ctx.context_window_tokens) || prev?.window || 0,
        estimated: num(ctx.total_estimated_tokens) ?? null,
        source: ctx.estimated_tokens_source ?? null,
        pressure: budget > 0 ? projected / budget : 0,
        compressed: !!prev?.compressed,
        at: Date.now(),
      });
      reports.set(id, ctx);
      // The compaction truth rides this same read: whether one is in flight
      // right now, and when this session last landed one. Adopted only when the
      // body carries it, so a gateway that predates the field keeps the last
      // known answer rather than blanking every surface.
      const compaction = body?.compaction;
      if (compaction && typeof compaction === "object") {
        compactions.set(id, {
          in_flight: !!compaction.in_flight,
          last: compaction.last ?? null,
          at: Date.now(),
        });
      }
      paint(id);
      return frames.get(id);
    } finally {
      if (inFlight.get(id) === entry) inFlight.delete(id);
    }
  })();
  inFlight.set(id, entry);
  return entry.promise;
}

/// The thread's model changed, so the window its percentage is measured
/// against is no longer this thread's window. Refetch and NAME the swap — the
/// badge's denominator moves silently otherwise, and a number that halves or
/// doubles with no visible cause is the same "it's broken" read the surfaces
/// were split over. Announced here rather than at each caller so every
/// model-write path (the picker, the session-settings select) gets it.
export async function noteContextModelChanged(sessionId) {
  const prev = contextFrame(sessionId);
  touchRetainedContextSession(sessionId);
  let frame = null;
  // A failed read keeps the previous frame, so the badge holds the old
  // model's window rather than blanking — and there is nothing to announce.
  try {
    frame = await reconcileContextFrame(sessionId);
  } catch {
    return null;
  }
  if (!frame || !prev?.window || !frame.window || prev.window === frame.window) return null;
  const swap = { from: prev.window, to: frame.window };
  showToast(`Context window is now ${formatTokens(frame.window)} (was ${formatTokens(prev.window)})`, "info");
  return swap;
}

/// Adopt a complete frame verbatim — the seam for a harness that already
/// holds a whole reading (the estimate and its source ride along, which a
/// boundary frame never carries). Production writes go through
/// `applyContextPressure` / `reconcileContextFrame`.
export function seedContextFrame(sessionId, frame) {
  const id = sessionId;
  if (!id || !frame) return null;
  touchRetainedContextSession(id);
  const next = { ...frame };
  if (next.pressure == null && next.budget > 0) next.pressure = next.tokens / next.budget;
  frames.set(id, next);
  paint(id);
  return next;
}

/// Poll the authoritative totals for `sessionId` while a run is live. Idempotent
/// per session; torn down by `unwatchContextFrame` on the run's terminal.
export function watchContextFrame(sessionId) {
  const id = sessionId;
  if (!id || liveTimers.has(id)) return;
  liveTimers.set(id, setInterval(() => { void reconcileContextFrame(id).catch(() => {}); }, LIVE_REFRESH_MS));
  touchRetainedContextSession(id);
}

export function unwatchContextFrame(sessionId) {
  const timer = liveTimers.get(sessionId);
  if (timer) {
    clearInterval(timer);
    liveTimers.delete(sessionId);
  }
}

/// Drop every session's frame, report, and compaction truth (thread teardown,
/// test isolation).
export function resetContextStoreForTest() {
  for (const timer of liveTimers.values()) clearInterval(timer);
  liveTimers.clear();
  sessionRecency.clear();
  inFlight.clear();
  frames.clear();
  reports.clear();
  compactions.clear();
  compactionPending.clear();
}