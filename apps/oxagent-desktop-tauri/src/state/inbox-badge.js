// Inbox pending badge (card 74): the overflow Inbox… item shows how many
// work-state inbox items are pending for the selected session. The gateway
// has no push for this, so a quiet 30s poll refreshes the count while the
// app is open; the tick is exported so tests can drive it without timers.

import { state } from "./core.js";
import { requestSessionRender } from "./render-scheduling.js";
import { getSessionWork } from "../api.js";

export const INBOX_BADGE_MS = 30_000;

let timer = null;

/// One poll tick: refresh the selected session's pending inbox count.
/// Best-effort — a failure keeps the last known count (a stale number beats
/// an error flash in a menu the operator may not even open).
export async function refreshInboxBadge() {
  const sessionId = state.selectedSessionId;
  if (!sessionId) return;
  await refreshInboxCount(sessionId);
}

/// One session's pending inbox count, written only when it moved.
async function refreshInboxCount(sessionId) {
  try {
    const work = await getSessionWork(sessionId);
    const items = work?.work?.inbox;
    const pending = Array.isArray(items)
      ? items.filter((item) => item.status !== "processed").length
      : 0;
    if (state.inboxPending[sessionId] !== pending) {
      state.inboxPending[sessionId] = pending;
      // The count shows in exactly three places — the rail's off-thread marker,
      // the sidebar's inbox row, and the composer's ⋯ overflow item — so the
      // session scope covers it and nothing else needs re-diffing for a digit.
      // This tick fires every 30 s, and a thread open re-reads the count.
      requestSessionRender();
    }
  } catch {
    /* keep last known count */
  }
}

/// Re-read the threads whose cached count is still positive. The rail marks
/// Queued work off-thread, and nothing else re-reads a thread the
/// operator is not in — so a followup that RUNS while they are elsewhere left
/// its marker claiming work forever. Measured live: the rail still read
/// "1 queued" fifteen seconds after the gateway had drained the inbox. Only
/// threads that once showed pending work are re-read, so the common case costs
/// nothing.
export async function refreshStaleInboxCounts() {
  const stale = Object.keys(state.inboxPending || {}).filter((id) => state.inboxPending[id] > 0);
  await Promise.all(stale.map((id) => refreshInboxCount(id)));
}

/// Start the quiet poll. Idempotent — a second start is a no-op.
export function startInboxBadgePolling() {
  if (timer !== null) return;
  timer = setInterval(() => {
    // A hidden window skips ticks — nothing can see the badge — and the next
    // visible tick catches the count up.
    if (document.hidden) return;
    refreshInboxBadge();
    refreshStaleInboxCounts();
  }, INBOX_BADGE_MS);
}
