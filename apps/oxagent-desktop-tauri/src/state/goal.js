// Session goal client: the `◎ Goal` chip state + the live goal-event
// subscription from the `/sessions/:id/goal/progress` SSE endpoint through a
// Tauri Channel into `state.goal`.
//
// The goal row itself is cold-loaded in `loadSession` (GET /goal); this
// module folds the SSE events on top so the chip's status dot, iteration
// count, and budget bar track the goal drain driver without a poll.
//
//   active ──pause──▶ paused ──resume──▶ active
//      │ ▲                  │
//      │ └──resume/raise────┘
//      ├──budget out──▶ budget_limited
//      └──verify pass──▶ complete (terminal until cleared)
//
// Operator stop pauses the goal server-side (the cancel route does it), so
// the frontend only ever mirrors state the goal service already committed.

import { invoke, Channel } from "@tauri-apps/api/core";
import { state } from "./core.js";
import { requestRender } from "./render-scheduling.js";
import { playGoalCompleteSound } from "./sounds.js";
import { showToast } from "../render/_internal.js";

// The acceptance note the server records when the operator marks a goal
// complete without typing one — mirrors `runtime::goal::OPERATOR_ACCEPTANCE_NOTE`.
export const OPERATOR_ACCEPTANCE_NOTE = "operator accepted";

// The operator action awaiting its PATCH, if any. The card disables that one
// button until the request resolves — the six-clicks-in-six-seconds pattern
// (each click a no-op the card could not explain) is itself a symptom.
let pendingAction = null;

export function goalPendingAction() {
  return pendingAction;
}

export function setGoalPendingAction(action) {
  pendingAction = action;
}

// The HUD's completion settle (F-DEL-6). The goal's `complete` state has
// always been *stated* — the status dot turns green, the verification mark
// renders, the `Replace…` line appears — but nothing ever performed the
// moment: zero animations target any goal class, while the three-note arpeggio
// (the loudest sound in the app's vocabulary) lands on a window whose pixels
// do not move. This gives the panel one pass of the accent and gets out of the
// way.
//
// The HUD owns its own window rather than borrowing `run-settled`'s: that one
// expires by repainting the rail and the transcript, neither of which is this
// panel, so sharing it would leave the class stuck here past its window —
// The expiry lesson applied to a third surface. One moment, one
// surface, one expiry, all local.
const GOAL_SETTLE_MS = 900;
let settledSessionId = null;
let settledAt = 0;
let settleTimer = null;

/// Whether this session's goal panel is inside its settle window.
export function goalJustSettled(sessionId) {
  return settledSessionId === sessionId && Date.now() - settledAt < GOAL_SETTLE_MS;
}

/// Mark the moment and arm the one-shot that clears it. Called BEFORE the
/// render that follows a completion, so the first frame the operator sees
/// already carries the wash.
export function noteGoalSettled(sessionId) {
  if (!sessionId) return;
  settledSessionId = sessionId;
  settledAt = Date.now();
  if (settleTimer) clearTimeout(settleTimer);
  settleTimer = setTimeout(() => {
    settleTimer = null;
    settledSessionId = null;
    requestRender();
  }, GOAL_SETTLE_MS);
}

/// Test hook: drop a pending settle and its timer.
export function clearGoalSettledForTest() {
  settledSessionId = null;
  settledAt = 0;
  if (settleTimer) clearTimeout(settleTimer);
  settleTimer = null;
}

/// Whether a goal's event stream should be live: every non-terminal status.
/// A parked goal is not frozen — the drain can re-verify it, auto-park it
/// again, or a resume can start it — and gating the stream on `active` is why
/// a resumed goal's card could never show what happened next.
export function isLiveGoalStatus(status) {
  return status === "active" || status === "paused" || status === "budget_limited";
}

/// Subscribe to the per-session goal progress stream. Re-arms with bounded
/// backoff while the goal is live (a dead gateway must not hammer itself);
/// retires when the goal is gone, terminal, or the operator navigated away.
const goalSubscribed = new Set();
export function subscribeGoalEvents(sessionId, attempt = 0) {
  // One live socket per session: repeat calls (loadSession runs every 3s
  // during a goal run) must not open a second channel — the shell's
  // same-key replace would cancel the live one, and the cancelled drain's
  // re-arm would fork another timer chain (~1 open/cancel per second).
  if (!sessionId || goalSubscribed.has(sessionId)) return;
  goalSubscribed.add(sessionId);
  const channel = new Channel();
  channel.onmessage = (event) => {
    handleGoalEvent(event, sessionId, attempt);
  };
  const path = `/api/v1/sessions/${encodeURIComponent(sessionId)}/goal/progress`;
  invoke("goal_subscribe", {
    onEvent: channel,
    baseUrl: state.baseUrl,
    path,
    token: state.token,
  })
    .then(() => {
      // The stream ended. Release the latch BEFORE scheduling the re-arm so
      // the scheduled subscribe (or a loadSession's) can take it; whichever
      // wins, the other is the no-op.
      goalSubscribed.delete(sessionId);
      // A completed goal is terminal — stay retired;
      // anything else re-subscribes with backoff while the goal lives.
      const goal = state.goal;
      if (goal?.sessionId === sessionId && isLiveGoalStatus(goal.status)) {
        const delay = Math.min(15000, 1000 * Math.pow(2, attempt));
        setTimeout(() => {
          if (state.goal?.sessionId === sessionId && isLiveGoalStatus(state.goal.status)) {
            subscribeGoalEvents(sessionId, attempt + 1);
          }
        }, delay);
      }
    })
    .catch(() => {
      goalSubscribed.delete(sessionId);
      const goal = state.goal;
      if (goal?.sessionId === sessionId && isLiveGoalStatus(goal.status) && attempt < 5) {
        setTimeout(() => {
          if (state.goal?.sessionId === sessionId && isLiveGoalStatus(state.goal.status)) {
            subscribeGoalEvents(sessionId, attempt + 1);
          }
        }, 1000 * Math.pow(2, attempt));
      }
    });
}

/// The SSE reducer. `event.type` mirrors the shell's `GoalEvent` enum:
/// `progress` | `status_changed` | `completed` | `blocked` | `error`. Pure
/// state fold + render; exported so tests can drive it without a live Tauri
/// channel.
export function handleGoalEvent(event, sessionId, attempt = 0) {
  const goal = state.goal;
  if (!goal || goal.sessionId !== sessionId) return;
  const payload = event.payload || {};
  switch (event.type) {
    case "progress":
      if (payload.iteration !== undefined && payload.iteration !== null) {
        goal.iteration = payload.iteration;
      }
      if (payload.tokens_used !== undefined && payload.tokens_used !== null) {
        goal.tokens_used = payload.tokens_used;
      }
      if (payload.token_budget !== undefined) {
        goal.token_budget = payload.token_budget;
      }
      if (payload.next_action) goal.next_action = payload.next_action;
      pendingAction = null;
      requestRender();
      break;
    case "status_changed": {
      if (payload.status) goal.status = payload.status;
      if (payload.iteration !== undefined && payload.iteration !== null) {
        goal.iteration = payload.iteration;
      }
      if (payload.reason) goal.reason = payload.reason;
      // A re-park we asked to avoid is a card note, not a toast per frame —
      // the operator's click and the harness's answer stay in one place.
      if (payload.status === "paused" && goal.resumeRequested) {
        goal.note = `parked again: ${String(payload.reason || "no reason recorded")}`;
      }
      goal.resumeRequested = false;
      pendingAction = null;
      requestRender();
      break;
    }
    case "blocked":
      // The server emits this only when the blockage changes, so a stalled
      // goal explains itself without polling.
      goal.blocked_by = payload.blocked_by || null;
      pendingAction = null;
      requestRender();
      break;
    case "completed":
      goal.status = "complete";
      goal.blocked_by = null;
      if (payload.reason) goal.reason = payload.reason;
      pendingAction = null;
      showToast(`Goal complete: ${String(payload.reason || goal.reason || "verified")}`, "good");
      playGoalCompleteSound();
      // Mark before the render so the frame that shows the completion also
      // wears the wash — the same paint that turns the dot green.
      noteGoalSettled(sessionId);
      requestRender();
      break;
    case "error": {
      // Transport-level failure: keep the last known state (the cold-load
      // path reconciles) and reconnect with backoff while live.
      if (isLiveGoalStatus(goal.status) && attempt < 5) {
        setTimeout(() => {
          if (state.goal?.sessionId === sessionId && isLiveGoalStatus(state.goal.status)) {
            subscribeGoalEvents(sessionId, attempt + 1);
          }
        }, 1000 * Math.pow(2, attempt));
      }
      break;
    }
    default:
      break;
  }
}
