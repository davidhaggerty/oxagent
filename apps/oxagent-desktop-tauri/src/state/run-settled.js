// The rail's completion settle (F-DEL-2). A run's terminal frame is its last
// Honest moment in the app, and the chime announces it —
// but the nav row only ever said "running": when the run stopped, the row
// simply went quiet, so the payoff of an autonomous run had no visual
// counterpart to the sound that announced it.
//
// The settle is one bounded window per terminal and one rail-scoped repaint to
// expire it: the row carries the class for exactly the length of the
// animation, then it is identical to a row that never settled. Nothing ticks
// while idle — there is no interval, and a second terminal inside the window
// re-arms the same timer rather than stacking another.
//
// The animation itself is frozen by the two ambient gates that already exist
// (`prefers-reduced-motion` and `[data-animations="off"]`), both of which pin
// every animation to ~0 duration app-wide, so "off" leaves the row exactly as
// it was — no per-surface exemption to keep in sync.

import { requestSidebarRender, requestTranscriptRender } from "./render-scheduling.js";

// Long enough for the wash to read as a moment rather than a flicker, short
// enough that a thread list re-sorting under it never looks stale.
const RUN_SETTLE_MS = 900;

const settledAt = new Map();
let expireTimer = null;

/// Drop every window that has closed and repaint the rail once for them. The
/// windows are per-thread, so expiring them on one shared timer has to retire
/// each by its OWN age — a second thread settling mid-window re-arms the timer
/// and must not extend the first thread's class past the length of its
/// animation. Whatever survives here re-arms the timer for its own deadline.
function expireSettles() {
  expireTimer = null;
  const now = Date.now();
  let nextDeadline = null;
  for (const [sessionId, at] of settledAt) {
    if (now - at >= RUN_SETTLE_MS) {
      settledAt.delete(sessionId);
      continue;
    }
    const deadline = at + RUN_SETTLE_MS;
    nextDeadline = nextDeadline === null ? deadline : Math.min(nextDeadline, deadline);
  }
  requestSidebarRender();
  // The transcript carries the same class (the last bubble settles with the
  // rail's row), so it needs the expiry paint too — the rail callback alone
  // would leave the class stuck on the bubble past its window.
  requestTranscriptRender();
  if (nextDeadline !== null) armTimer(Math.max(0, nextDeadline - now));
}

function armTimer(delay) {
  if (expireTimer) clearTimeout(expireTimer);
  expireTimer = setTimeout(expireSettles, delay);
}

// Arm for the EARLIEST pending deadline, not this call's own. A thread that
// settles later must not push another thread's window out: the timer always
// wakes at whichever row has been waiting longest.
function armForEarliestDeadline() {
  let earliest = null;
  for (const at of settledAt.values()) {
    const deadline = at + RUN_SETTLE_MS;
    if (earliest === null || deadline < earliest) earliest = deadline;
  }
  armTimer(earliest === null ? RUN_SETTLE_MS : Math.max(0, earliest - Date.now()));
}

/// Record that a run on `sessionId` just reached a terminal state. Call it
/// BEFORE the render that closes the run is scheduled, so the first frame the
/// operator sees after the run stops already carries the settle.
export function noteRunSettled(sessionId) {
  if (!sessionId) return;
  settledAt.set(sessionId, Date.now());
  armForEarliestDeadline();
}

/// Whether `sessionId`'s row is inside its settle window — the class the row
/// renderer reads. A settled row is exactly the row it was a moment ago once
/// the window closes, so this can never leave the rail in a special state.
export function threadJustSettled(sessionId) {
  return settledAt.has(sessionId);
}

/// The settle's fingerprint for `sidebarSignature()`. The settle is transient
/// state ON a row — no session field moves when it starts or ends — so
/// without it in the signature, `renderSidebar`'s short-circuit would swallow
/// both the frame that adds the wash and the one that clears it. Exactly the
/// reason `queuedWorkSig()` exists for the queue chip: two re-diffs per run
/// terminal, nothing more.
export function runSettledSig() {
  return [...settledAt.keys()].sort().join(",");
}

/// Test hook: drop every pending settle and its timer.
export function clearRunSettledForTest() {
  settledAt.clear();
  if (expireTimer) clearTimeout(expireTimer);
  expireTimer = null;
}