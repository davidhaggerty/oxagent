// Brain Router (Auto mode) client: launches a router run, subscribes to its
// decision + terminal event over a Tauri Channel, and tracks the run in
// `state.router` so the render layer can show a decision badge + status.
//
// This module is the Auto-mode analog of `state/swarm.js`. Where swarm drives
// one in-flight Grug Swarm run from the `/sessions/:id/swarm/progress` SSE
// endpoint through a Tauri Channel into `state.swarm`, Auto drives one in-flight
// router run from the `/sessions/:id/router/runs/:run_id/events` SSE endpoint
// through a Tauri Channel into `state.router`.
//
// Lifecycle of a router run:
//   launching → (subscribe opens + POST /router fires) → running
//             → (router.progress = the decision lands immediately)
//             → (oxloop.event deltas stream as the chosen brain runs)
//             → completed | failed | cancelled
//
// The POST /router returns 202 + the decision synchronously (the engine
// classifies inline). The chosen brain's turn then runs in a background
// gateway task; its streamed answer lands in the session history via
// `loadSession` on completion (same pattern as swarm). Live decision + status
// come from the SSE subscription; the snapshot poll is a reconnect fallback.

import { invoke, Channel } from "@tauri-apps/api/core";
import { state, setPickerAuto } from "./core.js";
import { requestRender } from "./render-scheduling.js";
import { freshThreadTitle } from "./format.js";
import { clearStream, freshStreamingState, applyStreamActivityPayload } from "./streaming.js";
import { noteRunActivity } from "./run-watch.js";
import { gateway, gatewayWithStatus, loadCore, loadSession } from "../api.js";
import {
  armRunSnapshotPoll,
  isRunSnapshotPollArmed,
} from "./poller.js";

/* ─── Active-run state ─── */

// Whether a router run is currently running on the given (or active) session.
export function isRouterActive(sessionId) {
  const id = sessionId || state.selectedSessionId;
  const s = state.router;
  if (!s || s.sessionId !== id) return false;
  return s.status === "launching" || s.status === "running";
}

// The active (or most-recent terminal) router state for the given session, or
// null. Used by the banner render.
export function routerForSession(sessionId) {
  const id = sessionId || state.selectedSessionId;
  const s = state.router;
  if (!s || s.sessionId !== id) return null;
  return s;
}

/* ─── Decision history (the #763 follow-up consumer) ─── */

/// Fetch the session's newest 20 router decisions (`GET .../router/runs`) into
/// `state.routerHistory` — the history modal's data. The list route has been
/// CLI-consumed since #763; this is the desktop side of the same read. Loaded
/// on demand (the summary card's "Decision history" button), never eagerly.
export async function loadRouterHistory(sessionId) {
  const result = await gateway(
    `/api/v1/sessions/${encodeURIComponent(sessionId)}/router/runs`,
  );
  state.routerHistory = {
    sessionId,
    runs: Array.isArray(result?.runs) ? result.runs : [],
  };
  requestRender();
}

function freshRouterState(sessionId, message) {
  return {
    sessionId,
    status: "launching", // launching | running | completed | failed | cancelled
    message,
    routerRunId: null,
    // R29: a Stop clicked before the 202 stamps the run id parks its intent
    // here; launchRouter fires the cancel the moment the id lands.
    cancelRequested: false,
    decision: null, // { chosen_agent, chosen_role, strategy, confidence, rationale, router_tokens?, router_latency_ms }
    result: null, // { status, content, agent, run_tokens, duration_ms, error? }
    error: null,
    subscribeError: null,
    startedAt: Date.now(),
    completedAt: null,
    tokensUsed: null,
    durationMs: null,
    seq: 0,
    // Pick-and-pin facts from the 202 body: the winner is pinned to the
    // session (the same pin /model writes), and `previousAgent` powers the
    // prefix-cache-reset note when the pick changes models mid-thread.
    pinned: false,
    previousAgent: null,
  };
}

/* ─── Launch ─── */

export async function launchRouter(message) {
  if (isRouterActive()) {
    state.error = "Stop the current Auto run before launching another.";
    requestRender();
    return;
  }

  // Auto-create a session if none is selected so the user can just start typing.
  let sessionId = state.selectedSessionId;
  if (!sessionId) {
    try {
      const session = await gatewayWithStatus("/api/v1/sessions", {
        method: "POST",
        body: { title: freshThreadTitle() },
      });
      sessionId = session.result.session_id;
      state.selectedSessionId = sessionId;
      localStorage.setItem("oxagent.selectedSession", sessionId);
      await loadCore();
    } catch (error) {
      state.error = error.message || String(error);
      requestRender();
      return;
    }
  }

  const trimmed = (message || "").trim();
  if (!trimmed) return;

  state.router = freshRouterState(sessionId, trimmed);
  state.lastUserMessageBySession[sessionId] = trimmed;
  state.error = null;
  state.lastFailedOp = null;
  state.drafts[sessionId] = "";
  state.attachments = [];
  localStorage.setItem("oxagent.drafts", JSON.stringify(state.drafts));
  requestRender(true);

  const agent = state.sessions.find((s) => s.session_id === sessionId)?.agent_id || undefined;
  let launch;
  try {
    const { status, result } = await gatewayWithStatus(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/router`,
      {
        method: "POST",
        body: { message: trimmed, agent },
      },
    );
    if (status !== 202) {
      finalizeWithError(sessionId, new Error(`Expected 202 Accepted for Auto launch, got ${status}`));
      return;
    }
    launch = result;
  } catch (error) {
    finalizeWithError(sessionId, error);
    return;
  }

  const routerRunId = launch?.router_run_id;
  if (!routerRunId) {
    finalizeWithError(sessionId, new Error("Gateway returned 202 without a router_run_id"));
    return;
  }

  if (state.router?.sessionId === sessionId) {
    state.router.routerRunId = routerRunId;
    // R29: honor a Stop that was clicked during the launch gap — the intent
    // must not be lost just because the id arrived late.
    if (state.router.cancelRequested) {
      state.router.cancelRequested = false;
      cancelRouter();
    }
    // The 202 body carries the decision inline — stamp it immediately so the
    // badge renders before the first SSE frame arrives, along with the pin
    // facts (pick-and-pin: the winner becomes the session's selected agent).
    if (launch.decision) {
      state.router.decision = launch.decision;
      state.router.status = "running";
    }
    state.router.pinned = launch.pinned === true;
    state.router.previousAgent = launch.previous_agent ?? null;
    requestRender(true);
  }

  // Auto is a one-shot action, not a sticky mode: the routed send disarms the
  // picker's Auto row — later messages run on the pinned model via the normal
  // path. Re-route by picking Auto again (or arming
  // /auto-pick-model-for-turn mid-thread).
  setPickerAuto(false, sessionId);

  subscribeRouterEvents(sessionId, routerRunId);
  pollRunSnapshot(sessionId, routerRunId);
}

// Subscribe to the per-run SSE stream via the Tauri bridge. The channel
// callback fires once per event; the terminal `router.completed` closes the
// stream. Mirrors `subscribeSwarmEvents`.
function subscribeRouterEvents(sessionId, routerRunId, attempt = 0) {
  const channel = new Channel();
  channel.onmessage = handleRouterEvent;
  const path = `/api/v1/sessions/${encodeURIComponent(sessionId)}/router/runs/${encodeURIComponent(routerRunId)}/events`;
  invoke("router_subscribe", {
    onEvent: channel,
    baseUrl: state.baseUrl,
    path,
    token: state.token,
  })
    .then(() => {
      // The SSE stream resolved without a terminal event — a
      // clean drop (gateway restart, idle keep-alive timeout). The snapshot
      // poll is the eventual fallback, but reconnect once (bounded) so a brief
      // blip doesn't leave the Auto banner stuck "running" waiting for the
      // 1.5s poll to catch up. Only reconnect if this run is still active and
      // we haven't exhausted the retry budget.
      const r = state.router;
      const stillActive =
        r?.sessionId === sessionId &&
        r?.routerRunId === routerRunId &&
        (r.status === "launching" || r.status === "running");
      if (stillActive) {
        // The run is still live and the stream is gone — re-arm the snapshot
        // poll FIRST (it is the recovery while the stream is down), then
        // reconnect within the bounded budget. Re-arming outside the budget
        // check keeps the "the snapshot poll reconciles" promise real even
        // after the retries run out.
        rearmRetiredSnapshotPoll(sessionId, routerRunId);
      }
      if (stillActive && attempt < MAX_SSE_RECONNECTS) {
        setTimeout(
          () => subscribeRouterEvents(sessionId, routerRunId, attempt + 1),
          SSE_RECONNECT_DELAY_MS,
        );
      }
    })
    .catch((error) => {
      if (state.router?.sessionId === sessionId) {
        state.router.subscribeError = error?.message || String(error);
        requestRender();
      }
    });
}

// Bounded SSE reconnect budget. One reconnect covers a brief
// gateway blip; beyond that the snapshot poll (every 3s, re-armed on any live
// event) reconciles from persisted state, so we don't retry indefinitely.
const MAX_SSE_RECONNECTS = 1;
const SSE_RECONNECT_DELAY_MS = 1000;

/// The Tauri Channel callback. Dispatches on `event.type` ∈
/// decision | delta | completed | error (the RouterEvent variants). Exported
/// so tests can drive the reducer directly without a live Tauri channel.
export function handleRouterEvent(event) {
  const r = state.router;
  if (!r) return;
  r.seq += 1;
  // Any live SSE event proves the run is alive — feed the stalled-run
  // watch's activity clock (mirrors the swarm feed) and re-arm the snapshot
  // poll if its silence lease retired it mid-run. A long delta stream never
  // touches the poll's fingerprint fields, so the lease can expire while
  // the chosen brain is still working.
  noteRunActivity(r.sessionId);
  if (r.routerRunId) {
    rearmRetiredSnapshotPoll(r.sessionId, r.routerRunId);
  }
  switch (event.type) {
    case "decision":
      // The routing decision (chosen brain + rationale + confidence).
      if (event.payload?.decision) {
        r.decision = event.payload.decision;
        if (r.status === "launching") r.status = "running";
      }
      requestRender(true);
      break;
    case "delta": {
      // The chosen brain's live oxloop deltas ride this event (the same
      // AgentActivityEvent payloads the chat stream carries). Fold them into
      // the shared streaming state so Auto mode renders the live bubble —
      // content AND the reasoning trace — instead of only bumping an activity
      // hint. The run's run_started/run_completed activities flow through the
      // same dispatch, so finalize/handoff behavior matches the chat path.
      const payload = event.payload;
      if (payload?.activity) {
        // Fold into THIS session's stream entry: a router run on a background
        // thread must never stomp the viewed thread's stream (parallel
        // streams).
        let s = state.streams[r.sessionId];
        if (!s) {
          s = freshStreamingState(r.sessionId);
          state.streams[r.sessionId] = s;
        }
        applyStreamActivityPayload(s, payload);
      }
      requestRender();
      break;
    }
    case "completed": {
      const payload = event.payload || {};
      r.status = payload.status === "failed" ? "failed" : payload.status === "cancelled" ? "cancelled" : "completed";
      r.completedAt = Date.now();
      r.tokensUsed = payload.run_tokens ?? r.tokensUsed;
      r.durationMs = payload.duration_ms ?? r.durationMs;
      r.error = payload.error || null;
      requestRender(true);
      // Reload the session so the chosen brain's final answer lands in the
      // transcript as a normal assistant message. If the oxloop stream never
      // delivered run_completed (e.g. a transport hiccup), clear the live
      // bubble here so it can't outlive the run. Identity-guarded: a newer
      // stream that started on this session meanwhile must not be cleared.
      const streamAtCompletion = state.streams[r.sessionId];
      loadSession(r.sessionId).finally(() => {
        if (state.streams[r.sessionId] === streamAtCompletion) clearStream(r.sessionId);
        requestRender(true);
      });
      break;
    }
    case "error":
      r.status = "failed";
      r.error = event.message || "Auto run failed";
      r.subscribeError = event.message || null;
      r.completedAt = Date.now();
      // Only splash the global error banner when the failing run is on the
      // viewed session; a background Auto failure keeps its error on the run's
      // own banner (`routerBanner` renders r.error) without interrupting the
      // thread the operator is reading.
      if (state.selectedSessionId === r.sessionId) {
        state.error = event.message || "Auto run failed";
      }
      requestRender(true);
      break;
    default:
      break;
  }
}

/// Snapshot poll as the reconnect fallback, via the shared run-snapshot
/// poller (same helper swarm's run poll uses). If the SSE stream dropped
/// without a terminal event, this still finalizes the run from the gateway's
/// persisted state. Lifetime is the silence lease (retired only after
/// `POLL_SILENCE_MS` with no observable change — a dead gateway ends the poll
/// on the same clock the old hard 30-min deadline did, and a legitimately
/// long routed turn keeps its recovery path alive). Re-armed on any live SSE
/// event and on a still-active reconnect (see handleRouterEvent /
/// subscribeRouterEvents). The old 1.5s while-loop with a hard deadline was
/// replaced by the shared 3s ticked poller (#751).
function pollRunSnapshot(sessionId, routerRunId) {
  const POLL_SILENCE_MS = 10 * 60 * 1000;
  armRunSnapshotPoll({
    sessionId,
    runId: routerRunId,
    intervalMs: 3000,
    idleSilenceMs: POLL_SILENCE_MS,
    isActive: () => {
      const r = state.router;
      return !!r
        && r.sessionId === sessionId
        && r.routerRunId === routerRunId
        && (r.status === "launching" || r.status === "running");
    },
    // The fingerprint covers only what this poll refreshes. All fields are
    // snapshot-derived; no heartbeat/seq fields (time passing is not run
    // activity — it must not renew the lease).
    fingerprint: () => {
      const r = state.router;
      return JSON.stringify({
        status: r.status,
        completedAt: r.completedAt,
        tokensUsed: r.tokensUsed,
        durationMs: r.durationMs,
        error: r.error,
        result: r.result,
      });
    },
    // The tick: fetch the durable snapshot and finalize when it's terminal.
    // Returning true stops the poll (the shared helper clears the interval).
    onTick: async () => {
      const r = state.router;
      const snapshot = await gateway(
        `/api/v1/sessions/${encodeURIComponent(sessionId)}/router/runs/${encodeURIComponent(routerRunId)}`,
      ).catch(() => null);
      const status = snapshot?.status;
      if (status === "completed" || status === "failed" || status === "cancelled") {
        r.status = status;
        r.completedAt = Date.now();
        r.tokensUsed = snapshot?.result?.run_tokens ?? r.tokensUsed;
        r.durationMs = snapshot?.result?.duration_ms ?? r.durationMs;
        r.error = snapshot?.result?.error || null;
        r.result = snapshot?.result || null;
        await loadSession(sessionId).finally(() => requestRender(true));
        return true;
      }
      return false;
    },
  });
}

/// Re-arm the router snapshot poll if its silence lease retired it.
/// `pollRunSnapshot` is idempotent per (session, run) — the shared poller
/// supersedes only a still-live poll for the same run — so the whole re-arm
/// is a guarded re-call. This is the router's half of the #749 pattern:
/// swarm re-arms on progress events; the router re-arms on any live SSE
/// event and on a still-active reconnect.
function rearmRetiredSnapshotPoll(sessionId, routerRunId) {
  if (!isRunSnapshotPollArmed(sessionId, routerRunId)) {
    pollRunSnapshot(sessionId, routerRunId);
  }
}

function finalizeWithError(sessionId, error) {
  const r = state.router;
  const message = error?.message || String(error);
  if (r && r.sessionId === sessionId) {
    r.status = "failed";
    r.error = message;
    r.completedAt = Date.now();
  }
  // Surface the failure on the viewed session only — a router run failing on a
  // background thread must not splash an error banner onto the thread the
  // operator is actually reading. The run's own state (r.status + r.error)
  // still carries the failure for its banner. When the failing session IS the
  // one being viewed, store a real retry closure — NOT the old "router-launch"
  // string, which the error banner's `typeof lastFailedOp === "function"` gate
  // treated as no retry at all.
  if (state.selectedSessionId === sessionId) {
    state.error = message;
    state.lastFailedOp = (r?.message || state.lastUserMessageBySession?.[sessionId])
      ? () => launchRouter(r?.message || state.lastUserMessageBySession?.[sessionId])
      : null;
  }
  requestRender(true);
}

/// Cancel the active router run.
export async function cancelRouter() {
  const r = state.router;
  if (!r) return;
  if (!r.routerRunId) {
    // R29: the launch POST is still in flight (the 202 carries the run id).
    // Without this the Stop was a silent no-op and the run went to
    // completion — the operator had no way to stop a launching Auto run.
    if (r.status === "launching" || r.status === "running") r.cancelRequested = true;
    return;
  }
  try {
    // Route through the proxy helper, not a raw cross-origin
    // fetch (which silently no-op'd under webview CORS enforcement).
    await gateway(
      `/api/v1/sessions/${encodeURIComponent(r.sessionId)}/router/runs/${encodeURIComponent(r.routerRunId)}/cancel`,
      { method: "POST" },
    );
  } catch {
    // The supervised task observes the cancel token; best-effort.
  }
}

/// Clear the router state for a session (called on mode switch).
export function clearRouter(sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (state.router?.sessionId === id) {
    state.router = null;
    requestRender();
  }
}
