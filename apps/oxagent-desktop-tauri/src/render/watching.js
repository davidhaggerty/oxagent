// Viewer presence for the thread header — "the phone is watching this run"
// the consumer half of the gateway's
// `POST /api/v1/sessions/:id/view-state`).
//
// While a chat thread is on screen this module heartbeats the view-state
// route every 10s (the gateway keeps a heartbeat "present" for 30s, so two
// missed beats lapse quietly); the response carries the live viewer list,
// which is what the header chip renders. The same code runs in the desktop
// shell and in the paired-phone browser build — `isWebMode()` picks the
// viewer label — so each side sees the other without any new transport.
// Heartbeat failures are silent by design: presence is cosmetic, and the
// next beat retries.

import { gateway } from "../api.js";
import { isWebMode, viewerLabel } from "../web/browser-transport.js";
import { icon } from "../lib/icons.js";
import { esc } from "../state/format.js";

export { viewerLabel };

const BEAT_INTERVAL_MS = 10_000;

let currentSessionId = null;
let timer = null;
let lastSignature = "";
let onChanged = null;
let visibilityHooked = false;
/// Viewers (self excluded) for the session being watched right now. Only the
/// current session's list is kept — the chip renders one thread at a time.
let viewers = [];

export function setWatchersChangedListener(listener) {
  onChanged = listener;
}

/// The live other-viewer list for a session, for the header chip. Pure read.
export function watchingViewers(sessionId) {
  if (!sessionId || sessionId !== currentSessionId) return [];
  return viewers;
}

/// Called by the chat render with the session now on screen (null when chat
/// is not the center tab). Idempotent: the same thread keeps its loop, a
/// switch moves it, null stops it. The gateway's TTL expires an absent
/// viewer on its own, so stopping needs no goodbye call.
export function notifyThreadView(sessionId) {
  sessionId = sessionId || null;
  if (sessionId === currentSessionId) return;
  currentSessionId = sessionId;
  viewers = [];
  lastSignature = "";
  stopTimer();
  if (currentSessionId) {
    hookVisibility();
    beat();
    timer = setInterval(beat, BEAT_INTERVAL_MS);
  }
}

async function beat() {
  const sessionId = currentSessionId;
  if (!sessionId) return;
  if (isWebMode() && document.hidden) return;
  try {
    const result = await gateway(`/api/v1/sessions/${encodeURIComponent(sessionId)}/view-state`, {
      method: "POST",
      body: { viewer: viewerLabel() },
    });
    // A thread switched (or closed) while the request was in flight: drop the
    // stale response instead of painting the old thread's viewers.
    if (sessionId !== currentSessionId) return;
    const others = (result?.viewers ?? [])
      .filter((entry) => entry?.viewer && entry.viewer !== viewerLabel())
      .map((entry) => ({ viewer: entry.viewer, ...(entry.view ? { view: entry.view } : {}) }));
    viewers = others;
    const signature = JSON.stringify(others);
    if (signature !== lastSignature) {
      lastSignature = signature;
      onChanged?.();
    }
  } catch {
    // Presence is cosmetic — an unreachable gateway (or a deleted session,
    // 404) just stops updating the chip; the next beat or thread switch heals.
  }
}

function stopTimer() {
  if (timer) {
    clearInterval(timer);
    timer = null;
  }
}

/// A backgrounded phone tab must not fake presence: hidden beats pause, and
/// the gateway's TTL lapses the viewer within 30s. Coming back beats at once.
function hookVisibility() {
  if (visibilityHooked || !isWebMode()) return;
  visibilityHooked = true;
  document.addEventListener("visibilitychange", () => {
    if (!currentSessionId) return;
    if (!document.hidden) beat();
  });
}

/// The header chip's markup for a viewer list. Pure — unit-tested. Renders
/// nothing when nobody else is watching, so the common single-client case
/// adds no chrome.
export function watchingChipHtml(others) {
  if (!others?.length) return "";
  const labels = others
    .map((entry) => (entry.view ? `${entry.viewer} · ${entry.view}` : entry.viewer))
    .join(", ");
  const count = others.length;
  return `<span class="watching-chip" title="${esc(labels)} watching this thread live — presence heartbeats every 10s and lapses 30s after they look away">${icon("eye")}${count === 1 ? esc(labels) : `${count} watching`}</span>`;
}

/// Test-only: clear module state so a test file starts from a fresh slate.
export function _resetWatchingForTests() {
  stopTimer();
  currentSessionId = null;
  viewers = [];
  lastSignature = "";
  onChanged = null;
}
