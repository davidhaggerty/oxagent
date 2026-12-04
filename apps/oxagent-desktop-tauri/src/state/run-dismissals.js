// Acknowledged run-status banners (render/chat.js's runStatusBanner).
//
// A non-nominal last run (interrupted / max_iterations / failed) is worth
// surfacing once — but the banner is derived from the session's newest durable
// run, so it re-renders on EVERY cold load of that thread. Without an
// acknowledgment the operator who read it keeps meeting the same card on each
// app open, days later, with no way to retire it short of re-running the turn.
//
// Dismissing records the run id here (localStorage), so the banner stays quiet
// for that run on later loads while a NEW run's non-nominal end — a new id —
// still surfaces. The list is bounded because only the newest run per session
// can ever render: older ids are unreachable and drop off the end.

const KEY = "oxagent.dismissedRuns";
const MAX = 50;

/// Dismissed run ids, newest first. Tolerates an unreadable/foreign value
/// (hand-edited storage, a payload from an older shape) by reading as empty
/// rather than throwing into the render path.
export function dismissedRunIds() {
  try {
    const raw = JSON.parse(localStorage.getItem(KEY) || "[]");
    return Array.isArray(raw) ? raw.filter((id) => typeof id === "string" && id) : [];
  } catch {
    return [];
  }
}

export function isRunDismissed(runId) {
  const id = String(runId || "");
  return id !== "" && dismissedRunIds().includes(id);
}

/// Acknowledge one run's banner. Idempotent: re-dismissing an id moves it to
/// the front instead of duplicating it.
export function dismissRun(runId) {
  const id = String(runId || "");
  if (!id) return;
  const next = [id, ...dismissedRunIds().filter((existing) => existing !== id)].slice(0, MAX);
  try {
    localStorage.setItem(KEY, JSON.stringify(next));
  } catch {
    // Storage unavailable (quota, private mode): the in-memory `state.lastRun`
    // clear still hides the banner for this session — only the memory of the
    // acknowledgment across loads is lost.
  }
}
