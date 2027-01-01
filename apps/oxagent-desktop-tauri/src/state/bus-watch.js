// The desktop's bus watcher: the client half of the global events surface
// (`GET /api/v1/events/replay`). Polls the channel-level ring on a quiet
// interval and folds the events in — `approval.resolved` and `session.title`:
// when a phone (or any other client) answers an approval, the banners on
// surfaces WITHOUT a run stream — swarm child cards hydrated from snapshots,
// recovered floater cards — drop instantly instead of at the next poll tick;
// and when the gateway names a thread, every surface that renders a title
// repaints mid-run instead of waiting for a list refresh. Run terminals and
// the mid-run title additionally trigger one light sessions read (below):
// the rail's running badge is only as fresh as the last `GET /sessions`, so
// without this a run started in another client lit its badge — and cleared
// it after finishing — up to a full idle refresh interval late.
//
// Poll-shaped on purpose: the replay route is plain JSON over the same
// gateway fetch every other poll uses, so no shell SSE bridge and no browser
// EventSource split. Failures are silent — the next tick retries and the
// affected surfaces already heal from their own polls.

import { gateway, loadCommandCenter, refreshSessionsList } from "../api.js";
import { state } from "./core.js";
import { isWebMode } from "../web/browser-transport.js";
import { requestRender } from "./render-scheduling.js";
import { retireRecoveredApproval, streamFor } from "./streaming.js";

const POLL_INTERVAL_MS = 4000;
const POLL_LIMIT = 200;

/**
 * Apply one channel-level bus event to `state`. Returns whether anything
 * changed (the caller re-renders). Pure over `state` — unit-tested.
 *
 * Two consumers today: `approval.resolved` (drop the banners) and
 * `session.title` (the gateway's auto-title generator names a thread at the
 * run's first tool call — this is what makes that name visible while the run
 * is still going). Run terminals are already covered by their own surfaces'
 * polls.
 */
export function applyBusEvent(state, event) {
  if (!event) return false;
  switch (event.name) {
    case "approval.resolved":
      return applyApprovalResolved(state, event.data || {});
    case "session.title":
      return applySessionTitle(state, event.data || {});
    default:
      return false;
  }
}

function applyApprovalResolved(state, data) {
  const approvalId = data.approval_id;
  if (!approvalId) return false;

  let changed = false;

  // Swarm child cards hydrated from a snapshot: the card mirrors the
  // authoritative broker row under the CHILD session id, so the mirror
  // matches on the approval id plus the child session the event names.
  for (const swarm of state.swarms.values()) {
    for (const wave of Object.values(swarm.waves || {})) {
      for (const child of wave.children || []) {
        const card = child.pendingApproval;
        if (
          card
          && card.approvalId === approvalId
          && (!card.childSessionId || !data.session_id || card.childSessionId === data.session_id)
        ) {
          child.pendingApproval = null;
          changed = true;
        }
      }
    }
  }

  // The chat floater's live mirror — the resolved session's stream, whatever
  // thread the operator is viewing (parallel streams: a phone answering
  // thread B's approval must clear B's card even while A is on screen).
  if (data.session_id) {
    const live = streamFor(data.session_id);
    if (live) {
      if (Array.isArray(live.pendingApprovals) && live.pendingApprovals.some((a) => a.approvalId === approvalId)) {
        live.pendingApprovals = live.pendingApprovals.filter((a) => a.approvalId !== approvalId);
        live.pendingApproval = live.pendingApprovals.length
          ? live.pendingApprovals[live.pendingApprovals.length - 1]
          : null;
        changed = true;
      }
      if (live.resolvingApproval?.approvalId === approvalId) {
        live.resolvingApproval = null;
        changed = true;
      }
    }
  }

  // Recovered cards (the page reloaded mid-approval) — retire from the store
  // so a stale "waiting" card cannot survive the tick.
  if (data.session_id) {
    retireRecoveredApproval(data.session_id, approvalId);
  }
  return changed;
}

/**
 * A thread was named. The title is authoritative (the generator sends the
 * finished value, not a delta), so the session row is rewritten in place with
 * a fresh array — the sidebar's render signature keys on the slice's identity
 * and on each row's `title`, so a mutated row would leave the rail on the
 * placeholder until something else happened to re-render it.
 *
 * Only the row is touched: the header reads its title from the same session
 * object on the next paint, and the Command Center resolves its cards from the
 * sessions list.
 */
function applySessionTitle(state, data) {
  const sessionId = data.session_id;
  const title = typeof data.title === "string" ? data.title.trim() : "";
  if (!sessionId || !title) return false;

  const index = (state.sessions || []).findIndex((s) => s.session_id === sessionId);
  if (index === -1) return false;
  if (state.sessions[index].title === title) return false;

  const next = [...state.sessions];
  next[index] = { ...next[index], title };
  state.sessions = next;
  return true;
}

let timer = null;
let lastSeq = 0;

// Run-lifecycle side-folds: terminals + the early session-title event are the
// cross-client signals that a thread's run state just moved. The badge is
// poll-bound otherwise (up to the full idle interval late to light, late to
// clear). One light sessions read per batch; the Command Center re-snapshots
// too while its window is open, so a finished run leaves the board and lands
// in Recently ended without waiting for the window's own poll.
const TERMINAL_BUS_EVENTS = new Set(["run.completed", "swarm.completed", "router.completed"]);

let sessionsRefreshInFlight = false;

async function refreshSessionsLight() {
  if (sessionsRefreshInFlight) return;
  sessionsRefreshInFlight = true;
  try {
    await refreshSessionsList();
    requestRender();
  } catch {
    // Presence-grade cosmetics: the next bus tick or sessions poll heals it.
  } finally {
    sessionsRefreshInFlight = false;
  }
}

function foldRunLifecycleSideEffects({ terminalSeen, titleSeen }) {
  if (!terminalSeen && !titleSeen) return;
  void refreshSessionsLight();
  if (state.floatWindows.command.open) loadCommandCenter().catch(() => {});
}

/// Start the watcher. App-lifetime by design: one small local request every
/// 4s, skipped while a phone tab is backgrounded. Idempotent.
export function startBusWatch({ intervalMs = POLL_INTERVAL_MS } = {}) {
  if (timer) return;
  timer = setInterval(tick, intervalMs);
}

async function tick() {
  if (isWebMode() && document.hidden) return;
  try {
    const result = await gateway(`/api/v1/events/replay?since_seq=${lastSeq}&limit=${POLL_LIMIT}`);
    if (result?.overflow) {
      // Never fold a gap: jump to the frontier and let the affected
      // surfaces heal from their own polls this once.
      if (typeof result.last_seq === "number") lastSeq = Math.max(lastSeq, result.last_seq);
      return;
    }
    let terminalSeen = false;
    let titleSeen = false;
    for (const event of result?.events ?? []) {
      if (typeof event.seq === "number") lastSeq = Math.max(lastSeq, event.seq);
      if (TERMINAL_BUS_EVENTS.has(event.name)) terminalSeen = true;
      else if (event.name === "session.title") titleSeen = true;
      if (applyBusEvent(state, event)) requestRender();
    }
    if (typeof result?.last_seq === "number") lastSeq = Math.max(lastSeq, result.last_seq);
    foldRunLifecycleSideEffects({ terminalSeen, titleSeen });
  } catch {
    // Presence-grade cosmetics: a flaky tick is healed by the next one.
  }
}

/// Test-only: reset the watcher's module state.
export function _resetBusWatchForTests() {
  if (timer) clearInterval(timer);
  timer = null;
  lastSeq = 0;
}
