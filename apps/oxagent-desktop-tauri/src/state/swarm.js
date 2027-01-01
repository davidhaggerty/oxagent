// Grug Swarm client: the per-session Chat/Swarm mode + the live wave-progress
// reducer that drives the swarm banner above the chat transcript.
//
// This module is the swarm analog of `state/streaming.js`. Where streaming
// drives one in-flight assistant turn from the `/sessions/:id/stream` SSE
// endpoint through a Tauri Channel into `state.streaming`, swarm drives one
// in-flight Grug Swarm run from the `/sessions/:id/swarm/progress` SSE
// endpoint (per-child wave updates + one terminal `swarm.completed`) through
// a Tauri Channel into `state.swarm`.
//
// Lifecycle of a swarm run:
//   launching  → (subscribe opens + POST /swarm fires) → running
//             → (swarm.progress events accumulate children into waves)
//             → completed | error | cancelled
//
// The synchronous `POST /sessions/:id/swarm` blocks until the whole swarm
// finishes (the Big Brain's OxLoop turn fans out children via its `delegate` /
// `swarm_investigate` tools and integrates the results). Live per-child
// progress comes only from the SSE subscription — the POST response is just
// the integrated final answer. So `launchSwarm` opens the subscription first,
// then fires the POST; when the POST resolves, the final answer lands in
// history via `loadSession`, and the `swarm.completed` SSE event finalizes
// status. A POST error still lets the subscription drain any progress that
// arrived before the failure.

import { invoke, Channel } from "@tauri-apps/api/core";
import { state, providers } from "./core.js";
import { requestRender } from "./render-scheduling.js";
import { freshThreadTitle } from "./format.js";
import { gateway, gatewayWithStatus, loadCore, loadSession, loadReceipt, refreshAll } from "../api.js";
import {
  applyStreamActivityPayload,
  clearStream,
  drainQueuedMessage,
  freshStreamingState,
} from "./streaming.js";
import { noteRunActivity } from "./run-watch.js";
import {
  armRunSnapshotPoll,
  isRunSnapshotPollArmed,
} from "./poller.js";
import { toggleFloatWindow } from "./float.js";
import { childPhaseIsLive } from "./chat-subagents.js";

/* ─── Per-session dials ─── */

export function swarmWorkerCount(sessionId) {
  const id = sessionId || state.selectedSessionId;
  const max = state.swarmConfig?.max_workers || 64;
  // The SERVER-side roster count (the worker-slot dial as saved) wins when
  // hydrated: it is what delegated waves and implicit launches from this
  // session resolve, so the knob must read it back on any client.
  const serverCount = Number(grugRosterMirror(id)?.roster?.worker_count);
  const stored = Number(state.swarmWorkerCounts?.[id]);
  const explicit = Number.isFinite(serverCount) && serverCount >= 1
    ? serverCount
    : (Number.isFinite(stored) && stored >= 1 ? stored : null);
  // No stored count: honor the operator's configured [swarm] default_workers
  // (the gateway's own unwrap_or default) instead of a hardcoded 4 — the
  // Configured default must reach the UI.
  const base = explicit ?? (Number(state.swarmConfig?.default_workers) || 4);
  // Explicit counts may be 1 — the gateway's single-child swarm (Big plans,
  // one worker carries the task; `worker_count` clamps to [1, max_workers]).
  // Only the implicit `[swarm] default_workers` fallback floors at 2, matching
  // the gateway's implicit path. Clamp the READ to the gateway's live bounds:
  // a stale stored count would otherwise display "20" beside "2–12" while the
  // launch clamps to 12 — the Knob must say what the run will do.
  return Math.max(explicit === null ? 2 : 1, Math.min(max, Math.floor(base)));
}

export function setSwarmWorkerCount(value, sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (!id) return;
  const count = Math.max(1, Math.min(state.swarmConfig?.max_workers || 64, Math.floor(Number(value) || 1)));
  state.swarmWorkerCounts = { ...(state.swarmWorkerCounts || {}), [id]: count };
  localStorage.setItem("oxagent.swarmWorkerCounts", JSON.stringify(state.swarmWorkerCounts));
  requestRender();
}

/// Per-session swarm approval mode: "prompt" | "workspace" | "unattended".
/// Mirrors the worker-count pattern: persisted in localStorage. The default
/// chain follows the thread: the session's effective approval policy (the
/// composer pill), then the gateway's [swarm] default_approval_policy, then
/// "workspace". A swarm launched from a thread should behave like that
/// thread — a hardcoded "workspace" default made an unattended thread's
/// children stop for every network exec anyway.
export function swarmApprovalPolicy(sessionId) {
  const id = sessionId || state.selectedSessionId;
  const valid = ["prompt", "workspace", "unattended"];
  const stored = state.swarmApprovalPolicies?.[id];
  if (valid.includes(stored)) return stored;
  const effective = state.approvalPolicies?.[id]?.value;
  if (valid.includes(effective)) return effective;
  const configured = state.swarmConfig?.default_approval_policy;
  if (valid.includes(configured)) return configured;
  return "workspace";
}

export function setSwarmApprovalPolicy(value, sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (!id) return;
  const valid = ["prompt", "workspace", "unattended"];
  if (!valid.includes(value)) return;
  state.swarmApprovalPolicies = { ...(state.swarmApprovalPolicies || {}), [id]: value };
  localStorage.setItem("oxagent.swarmApprovalPolicies", JSON.stringify(state.swarmApprovalPolicies));
  requestRender();
}

/// Per-session child sandbox override for swarm launches (PR #910 dial).
/// "" inherits the configured `[security] sandbox_mode`; "full-access" runs
/// every child of the run directly on the host. Arming it is consent-gated in
/// the actions layer — this setter persists only after the consent confirm.
/// A session that never touched the dial inherits the thread: a Full Access
/// thread (unattended + full-access) launches its children full-access too,
/// so the fleet isn't strictly less capable than its parent — the inherited
/// value shows in the settings form before launch and an explicit set
/// (either way) wins from then on.
export function swarmChildSandbox(sessionId) {
  const id = sessionId || state.selectedSessionId;
  const stored = state.swarmChildSandbox?.[id];
  if (stored === "full-access" || stored === "") return stored;
  return state.fullAccess?.[id] ? "full-access" : "";
}

export function setSwarmChildSandbox(value, sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (!id) return;
  const next = value === "full-access" ? "full-access" : "";
  state.swarmChildSandbox = { ...(state.swarmChildSandbox || {}), [id]: next };
  localStorage.setItem("oxagent.swarmChildSandbox", JSON.stringify(state.swarmChildSandbox));
  requestRender();
}

/// Per-session child apply policy ("agent" default | "manual"). Under
/// "manual" the gateway refuses swarm_apply at the tool level and the planner
/// is told to report artifacts instead.
export function swarmApplyPolicy(sessionId) {
  const id = sessionId || state.selectedSessionId;
  return state.swarmApplyPolicy?.[id] === "manual" ? "manual" : "agent";
}

export function setSwarmApplyPolicy(value, sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (!id) return;
  const next = value === "manual" ? "manual" : "agent";
  state.swarmApplyPolicy = { ...(state.swarmApplyPolicy || {}), [id]: next };
  localStorage.setItem("oxagent.swarmApplyPolicy", JSON.stringify(state.swarmApplyPolicy));
  requestRender();
}

/// The session's Grug Agents roster mirror — the
/// `GET /sessions/:id/grug-roster` payload (`{roster, surface,
/// available_workers, available_bigs}`), hydrated on session load and updated
/// by the Agents pill and the Workers screen. `null` when not yet
/// hydrated: every reader falls back to the all-Smalls default.
export function grugRosterMirror(sessionId) {
  const id = sessionId || state.selectedSessionId;
  return state.grugRosters?.[id] || null;
}

/// Write the roster mirror (no network — the callers own the PATCH).
export function setGrugRosterMirror(sessionId, payload) {
  const id = sessionId || state.selectedSessionId;
  if (!id) return;
  state.grugRosters = { ...(state.grugRosters || {}), [id]: payload };
  requestRender();
}

/// The session's Subagents surface ("auto" default): the stored
/// `oxagent.grug_roster.surface` or "auto" when unset/unhydrated.
export function grugSurface(sessionId) {
  const id = sessionId || state.selectedSessionId;
  const surface = state.grugRosters?.[id]?.surface;
  return ["auto", "on", "off"].includes(surface) ? surface : "auto";
}

/// The effective swarm worker roster for a session: the SERVER-side
/// `oxagent.grug_roster` selection when hydrated (the Workers screen's
/// checkboxes), else the legacy localStorage selection, else the first two
/// Small-marked profiles — each filtered down to live profiles that still
/// exist (any role is eligible; the Small mark only seeds the default crew).
/// The bare fallback is capped at two so a fresh session delegates to a small
/// default crew; an explicit all-Smalls choice stores `[]` server-side and
/// still resolves to every profile (the `!server.length` branch below).
const DEFAULT_ROSTER_SIZE = 2;

export function swarmWorkerRoster(sessionId) {
  const id = sessionId || state.selectedSessionId;
  // Archived profiles are not workers: a retired upstream never joins the
  // roster, the checklist, or the readiness counts.
  const allIds = providers()
    .filter((provider) => provider.agent_id && !provider.archived)
    .map((provider) => provider.agent_id);
  const smallIds = allIds.filter((agentId) =>
    providers().some((provider) => provider.agent_id === agentId && provider.role === "small"),
  );
  // The server roster may name ANY configured profile (the composer's picks
  // — an explicit session pick outranks the role taxonomy).
  const server = state.grugRosters?.[id]?.roster?.workers;
  if (Array.isArray(server)) {
    if (!server.length) return smallIds.length ? smallIds : allIds;
    const serverSet = new Set(server);
    const known = allIds.filter((agentId) => serverSet.has(agentId));
    if (known.length) return known;
  }
  const stored = state.swarmWorkerRosters?.[id];
  if (Array.isArray(stored) && stored.length) {
    const storedSet = new Set(stored);
    const known = allIds.filter((agentId) => storedSet.has(agentId));
    if (known.length) return known;
  }
  if (!smallIds.length) return allIds;
  return smallIds.slice(0, DEFAULT_ROSTER_SIZE);
}

export function setSwarmWorkerRoster(agentIds, sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (!id) return;
  state.swarmWorkerRosters = { ...(state.swarmWorkerRosters || {}), [id]: [...new Set(agentIds)] };
  localStorage.setItem("oxagent.swarmWorkerRosters", JSON.stringify(state.swarmWorkerRosters));
  requestRender();
}

/// Per-worker thinking levels for a session: {agent_id → effort}, the raw
/// stored map. Absent keys inherit each profile's configured effort. Values
/// are canonical effort strings — a toggle-shaped worker's "On" is stored as
/// "medium" (the same wire value the composer's thinking toggle writes).
export function swarmWorkerReasoningFor(sessionId) {
  const id = sessionId || state.selectedSessionId;
  return state.swarmWorkerReasoning?.[id] || {};
}

export function setSwarmWorkerReasoning(agentId, effort, sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (!id || !agentId) return;
  const current = { ...(state.swarmWorkerReasoning?.[id] || {}) };
  if (effort) {
    const valid = ["off", "minimal", "low", "medium", "high"];
    if (!valid.includes(effort)) return;
    current[agentId] = effort;
  } else {
    delete current[agentId];
  }
  state.swarmWorkerReasoning = { ...(state.swarmWorkerReasoning || {}), [id]: current };
  localStorage.setItem("oxagent.swarmWorkerReasoning", JSON.stringify(state.swarmWorkerReasoning));
  requestRender();
}

/// Replace a session's whole per-worker map (Crew load). Keys not naming a
/// still-configured profile (any role) are dropped, so a deleted profile id
/// can't poison the stored map (the same filter the roster applies on read).
export function setSwarmWorkerReasoningMap(map, sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (!id) return;
  const valid = new Set(["off", "minimal", "low", "medium", "high"]);
  const liveIds = new Set(
    providers()
      .filter((provider) => provider.agent_id && !provider.archived)
      .map((provider) => provider.agent_id),
  );
  const next = {};
  for (const [agentId, effort] of Object.entries(map || {})) {
    if (liveIds.has(agentId) && valid.has(effort)) next[agentId] = effort;
  }
  state.swarmWorkerReasoning = { ...(state.swarmWorkerReasoning || {}), [id]: next };
  localStorage.setItem("oxagent.swarmWorkerReasoning", JSON.stringify(state.swarmWorkerReasoning));
  requestRender();
}

/// The `worker_reasoning` launch payload for a session: explicit levels only,
/// filtered to the effective roster. `null` when nothing is pinned — the
/// launch body omits the field entirely and every worker runs its profile's
/// configured effort.
export function swarmWorkerReasoningPayload(sessionId) {
  const id = sessionId || state.selectedSessionId;
  const roster = new Set(swarmWorkerRoster(id));
  const levels = {};
  for (const [agentId, effort] of Object.entries(swarmWorkerReasoningFor(id))) {
    if (roster.has(agentId)) levels[agentId] = effort;
  }
  return Object.keys(levels).length ? levels : null;
}

/// The saved-Crew payload snapshot of a session's current swarm dials — the
/// exact `SwarmPresetPayload` shape the gateway stores and validates. The
/// roster is saved explicitly (not empty) so the per-worker thinking keys
/// always name roster members; load filters it to still-existing profiles.
export function crewPayloadForSession(sessionId) {
  const id = sessionId || state.selectedSessionId;
  return {
    workers: swarmWorkerRoster(id),
    worker_reasoning: swarmWorkerReasoningPayload(id) || {},
    worker_count: swarmWorkerCount(id),
    approval_policy: swarmApprovalPolicy(id),
    child_sandbox: swarmChildSandbox(id) === "full-access" ? "full-access" : null,
    apply_policy: swarmApplyPolicy(id),
    child_channel: state.swarmConfig?.child_channel !== false,
  };
}

/// Human-readable one-liner for the selected approval mode, shown in the
/// launch bar so the operator understands what each mode does.
export function approvalPolicyDescription(policy) {
  switch (policy) {
    case "prompt":
      return "File writes and commands require approval.";
    case "workspace":
      return "File writes are automatic; commands require approval.";
    case "unattended":
      return "Files and authorized commands run automatically. Applying to your branch still requires confirmation.";
    default:
      return "";
  }
}

/* ─── Active-run state ─── */

// Whether a swarm is currently running on the given (or active) session. Used
// by the composer (Stop button) and by the render-signature/background-refresh
// guard so a live run isn't clobbered by a background history reload.
export function isSwarmActive(sessionId) {
  return isActiveStatus(swarmForSession(sessionId)?.status);
}

export function swarmForSession(sessionId) {
  return state.swarms.get(sessionId || state.selectedSessionId) ?? null;
}

// Object identity distinguishes attempts even before the POST returns a run id.
function ownsRun(run) {
  return !!run && swarmForSession(run.sessionId) === run;
}

function liveRun(run) {
  return ownsRun(run) && isActiveStatus(run.status);
}

const SWARM_RENDER_MIN_MS = 32;
let renderScheduled = false;
let lastSwarmRenderAt = 0;

// Swarm events are bursty — a child streaming tool call can fire several
// activity frames per animation frame, and a naive per-event schedule stacks
// one rAF (one full render) per frame. Coalesce to a minimum-spacing beat:
// an isolated event paints on the next macrotask, a burst collapses to one
// full render per window. Full scope is correct here — swarm state surfaces
// in the subagents strip, the banner, the float, and the rail's queue chip,
// across three rungs.
function scheduleRender() {
  if (renderScheduled) return;
  renderScheduled = true;
  // Elapsed clamps at 0: minimum spacing defers a beat by at most one
  // spacing window. Date.now() is wall-clock — a backward step (sleep/wake,
  // NTP, a restored test clock) leaves lastSwarmRenderAt in the future, and
  // an unclamped subtraction would schedule the beat out by the whole skew.
  const elapsed = Math.max(0, Date.now() - lastSwarmRenderAt);
  const wait = Math.max(0, SWARM_RENDER_MIN_MS - elapsed);
  setTimeout(() => {
    renderScheduled = false;
    lastSwarmRenderAt = Date.now();
    requestRender();
  }, wait);
}

/* ─── Liveness heartbeat ─── */

// A 1s ticker started while a swarm is active so the live elapsed time in the
// banner keeps advancing even when no wave event arrives (the Big Brain's
// planning phase can take tens of seconds with no SSE traffic, making the UI
// look frozen). Bumping `seq` flips the render signature so a frame fires.
// Idempotent: startHeartbeat no-ops if a timer is already running, and
// stopHeartbeat is safe to call when none is. Cleared on every terminal path.
let heartbeatTimer = null;

function startHeartbeat() {
  if (heartbeatTimer) return;
  heartbeatTimer = setInterval(() => {
    const s = state.swarm;
    if (!liveRun(s)) {
      stopHeartbeat();
      return;
    }
    // Only bump the render signature when the swarm banner is
    // actually visible (chat tab + an active swarm). The 1s heartbeat exists
    // to advance the banner's elapsed-time readout; when the user is on the
    // benchmarks/analytics tab the full-app re-render is wasted DOM diffing
    // — skip it. The seq still advances so a tab switch back to chat renders
    // the correct elapsed time on the next frame.
    if (state.centerTab === "chat") {
      s.seq += 1;
      scheduleRender();
    }
  }, 1000);
}

function stopHeartbeat() {
  if ([...state.swarms.values()].some(liveRun)) return;
  if (heartbeatTimer) {
    clearInterval(heartbeatTimer);
    heartbeatTimer = null;
  }
}

/// Launch a Grug Swarm run for `goal` on the active session.
///
/// Auto-creates a session if none is selected (same UX as `streamSend`), then
/// fires `POST /swarm` which returns `202 Accepted { swarm_run_id }` immediately.
/// The Big Brain turn runs in a supervised background task on the gateway; we
/// open the per-run SSE stream (`GET .../swarm/runs/:run_id/events`) to receive
/// live wave progress, child activity, and the terminal `swarm.completed`.
/// The integrated final answer lands via `loadSession` after the run finishes.
export async function launchSwarm(goal) {
  if (isSwarmActive()) {
    state.error = "Stop the current swarm before launching another.";
    requestRender();
    return;
  }

  // Auto-create a session if none is selected so the user can just start typing.
  let sessionId = state.selectedSessionId;
  if (!sessionId) {
    try {
      const session = await gateway("/api/v1/sessions", { method: "POST", body: { title: freshThreadTitle() } });
      sessionId = session.session_id;
      state.selectedSessionId = sessionId;
      localStorage.setItem("oxagent.selectedSession", sessionId);
      await loadCoreSafe();
    } catch (error) {
      state.error = error.message || String(error);
      requestRender();
      return;
    }
  }

  const trimmed = (goal || "").trim();
  if (!trimmed) return;

  // Enter the launching state: the banner shows a "Big Brain is planning…"
  // shimmer before the first swarm.progress event lands.
  const owner = freshSwarmState(sessionId, trimmed);
  state.swarms.set(sessionId, owner);
  state.lastUserMessageBySession[sessionId] = trimmed;
  state.error = null;
  state.lastFailedOp = null;
  // Clear the draft + attachments now (matches streamSend's behavior).
  state.drafts[sessionId] = "";
  state.attachments = [];
  localStorage.setItem("oxagent.drafts", JSON.stringify(state.drafts));
  startHeartbeat();
  scheduleRender();

  // Fire the POST — it returns 202 immediately with the run id. The Big Brain
  // turn starts in a background task on the gateway; we get the run id back to
  // subscribe to the per-run events stream before the first wave fires.
  const agent = state.sessions.find((session) => session.session_id === sessionId)?.agent_id
    || state.fleet?.selected_agent_id
    || undefined;
  let launch;
  try {
    // Use the status-aware variant: POST /swarm returns 202 Accepted (async
    // launched), not 200. Branch on the status so a non-202 is surfaced as an
    // error rather than silently treated as a launched run. See [P3] proxy status.
    const { status, result } = await gatewayWithStatus(`/api/v1/sessions/${encodeURIComponent(sessionId)}/swarm`, {
      method: "POST",
      body: {
        goal: trimmed,
        agent,
        worker_count: swarmWorkerCount(sessionId),
        approval_policy: swarmApprovalPolicy(sessionId),
        // PR #910 launch dials. Omitted unless armed — the gateway treats
        // absent/empty as "inherit the config sandbox" and "agent" applies.
        ...(swarmChildSandbox(sessionId) === "full-access"
          ? { sandbox_mode: "full-access" }
          : {}),
        ...(swarmApplyPolicy(sessionId) === "manual" ? { apply_policy: "manual" } : {}),
        // The curated worker roster (Swarm Settings), resolved — the
        // two-model default included. The gateway treats an absent/empty list
        // as "every Small Brain", so this only pins when the resolution
        // produced workers: an unloaded provider list resolves to none and
        // the field stays omitted.
        ...(swarmWorkerRoster(sessionId).length
          ? { workers: swarmWorkerRoster(sessionId) }
          : {}),
        // Per-worker thinking levels (PR-C6). Omitted unless at least one
        // roster member has an explicit level — absent keys inherit each
        // profile's configured effort, and the gateway validates keys against
        // the resolved roster.
        ...(swarmWorkerReasoningPayload(sessionId)
          ? { worker_reasoning: swarmWorkerReasoningPayload(sessionId) }
          : {}),
      },
    });
    if (status !== 202) {
      finalizeWithError(owner, new Error(`Expected 202 Accepted for swarm launch, got ${status}`));
      return;
    }
    launch = result;
  } catch (error) {
    finalizeWithError(owner, error);
    return;
  }

  const swarmRunId = launch?.swarm_run_id;
  if (!swarmRunId) {
    finalizeWithError(owner, new Error("Gateway returned 202 without a swarm_run_id"));
    return;
  }

  // Stash the run id so cancelSwarm can target it and the banner can link to it.
  if (!liveRun(owner)) return;
  owner.swarmRunId = swarmRunId;
  owner.status = "running";
  scheduleRender();
  subscribeSwarmEvents(owner, 0);
  armRunPoll(sessionId, swarmRunId);
}

/// Re-arm a retired run poll after an SSE progress transition — the poll
/// carries the operator's Wave channel feed, so the moment a child shows new
/// activity the feed should come back even if a silence lease retired it.
/// Uses the shared poller's armed-probe: the probe is keyed by (session, run),
/// so this can only re-arm an actually-retired + still-named run.
export function rearmRetiredRunPoll(sessionId, swarmRunId) {
  if (!isRunSnapshotPollArmed(sessionId, swarmRunId)) {
    armRunPoll(sessionId, swarmRunId);
  }
}

/// Subscribe to the per-run events SSE stream with auto-reconnect (P5.14).
/// On a subscription failure, retries with exponential backoff: 1s, 2s, 4s,
/// 8s, capped at 15s. Shows a "reconnecting" state in the banner so the user
/// knows progress is being recovered. Stops retrying once the run is terminal.
function subscribeSwarmEvents(s, attempt) {
  const { sessionId, swarmRunId } = s;
  const path = `/api/v1/sessions/${encodeURIComponent(sessionId)}/swarm/runs/${encodeURIComponent(swarmRunId)}/events`;
  const channel = new Channel();
  channel.onmessage = event => handleSwarmEvent(event, s);
  // Clear any previous subscribeError on a fresh attempt.
  if (attempt > 0 && liveRun(s)) {
    s.reconnecting = true;
    scheduleRender();
  }
  invoke("swarm_subscribe", {
    onEvent: channel,
    baseUrl: state.baseUrl,
    path,
    token: state.token,
  }).then(() => {
    // The invoke resolved — the stream ended (terminal event or clean close).
    if (liveRun(s)) {
      s.reconnecting = false;
    }
  }).catch((error) => {
    if (!liveRun(s)) return;
    // Give up after too many consecutive failures so we don't hammer a
    // recovering gateway forever; surface a terminal recovery state instead.
    const MAX_RECONNECT_ATTEMPTS = 20;
    if (attempt >= MAX_RECONNECT_ATTEMPTS) {
      s.reconnecting = false;
      s.subscribeError = "Live updates failed to recover — reload the run to refresh its snapshot.";
      scheduleRender();
      return;
    }
    // Exponential backoff with ±50% jitter (1s, 2s, 4s, 8s, cap 15s, jittered)
    // so clients that lose the stream together don't reconnect in lockstep and
    // thundering-herd the recovering gateway. See AUDIT_REPORT.md [P2] no jitter.
    const base = Math.min(15000, 1000 * Math.pow(2, attempt));
    const delay = Math.round(base * (0.5 + Math.random()));
    s.reconnecting = true;
    s.subscribeError = attempt === 0
      ? (error.message || String(error))
      : `Reconnecting… (attempt ${attempt + 1})`;
    scheduleRender();
    setTimeout(() => {
      // Only re-subscribe if the run is still active and we haven't navigated away.
      if (liveRun(s)) subscribeSwarmEvents(s, attempt + 1);
    }, delay);
  });
}

/// Poll `GET .../swarm/runs/:run_id` as a fallback for runs whose SSE stream
/// dropped or never delivered a terminal event. Stops once the run is terminal
/// or the user navigated away. Lightweight: 3s interval, silence lease (the
/// lifetime rule from #749 — retired only after this long with NO observable
/// change (todos, board, waves, status all stable), renewed by any change).
/// A legitimately long swarm keeps its Wave channel feed (#747) for as long as
/// it keeps producing observable state; a dead gateway or a stuck run goes
/// silent and the poll retires on the same clock — the forgotten-poll bound
/// the old absolute 10-minute cap guarded, kept without the mid-run feed loss.
const POLL_SILENCE_MS = 10 * 60 * 1000;

/// Arm (or keep) the 3s run-snapshot poll for one swarm run — a thin wrapper
/// over the shared [`armRunSnapshotPoll`]. Fetches the todos plan, the wave
/// board, and the run snapshot — the ONLY recovery path when live SSE events
/// are lost, and the sole carrier of the operator's Wave channel feed. Stops
/// on terminal/navigate (self-clearing) or on the silence lease. Exported for
/// tests and the progress re-arm path.
///
/// [`armRunSnapshotPoll`]: ./poller.js
export function armRunPoll(sessionId, swarmRunId) {
  const s = swarmForSession(sessionId);
  if (!liveRun(s) || s.swarmRunId !== swarmRunId) return;
  armRunSnapshotPoll({
    sessionId,
    runId: swarmRunId,
    intervalMs: 3000,
    idleSilenceMs: POLL_SILENCE_MS,
    isActive: () => liveRun(s),
    fingerprint: () => {
      return JSON.stringify({ todos: s.todos, board: s.board, waves: s.waves, status: s.status });
    },
    // The tick: refresh the operator-visible surfaces, then the snapshot.
    onTick: async () => {
      await refreshSwarmTodos(s);
      if (!liveRun(s)) return true;
      await refreshWaveBoard(s);
      if (!liveRun(s)) return true;
      const snap = await gateway(
        `/api/v1/sessions/${encodeURIComponent(sessionId)}/swarm/runs/${encodeURIComponent(swarmRunId)}`,
      );
      // Hydrate child state (cards + tool timeline + pending approval) from
      // the snapshot. This is the ONLY recovery path when live SSE events are
      // lost (the per-run stream is live-only), so it must also schedule a
      // render — mutated-but-unrendered state is invisible to the operator.
      // See AUDIT_REPORT.md [P3] toolTimeline/pendingApproval persistence.
      if (!liveRun(s)) return true;
      if (Array.isArray(snap?.children)) {
        hydrateChildrenFromSnapshot(s, snap.children);
        s.seq = (s.seq || 0) + 1;
        scheduleRender();
      }
      const terminal = terminalSwarmStatus(snap?.status);
      if (terminal) {
        // Terminal — finalize from the snapshot. `finalizeCompleted` is
        // idempotent so this is safe even if the SSE already finalized.
        // Returning true stops the poll (the shared helper clears the
        // interval). A paused/queued/running snapshot is not terminal.
        finalizeCompleted(s, {
          status: terminal,
          tokens_used: snap.result?.tokens_used ?? null,
          duration_ms: snap.result?.duration_ms ?? null,
          error: snap.result?.error ?? null,
          token_rollup: snap.result?.token_rollup ?? null,
        });
        return true;
      }
      return false;
    },
  });
}

/// Keep the parent Big Brain's todo plan visible while the asynchronous swarm
/// run is active. Swarm progress events describe child work, not the parent's
/// todo tool updates, so the session todo endpoint is the authoritative live
/// source here. The comparison avoids a render on every poll when nothing
/// changed.
async function refreshSwarmTodos(s) {
  const result = await gateway(`/api/v1/sessions/${encodeURIComponent(s.sessionId)}/todos`);
  if (!liveRun(s) || !Array.isArray(result?.todos)) return;
  const previous = JSON.stringify(s.todos || []);
  const next = JSON.stringify(result.todos);
  if (previous === next) return;
  s.todos = result.todos;
  s.seq = (s.seq || 0) + 1;
  scheduleRender();
}

/// Keep the wave board's notes visible while the swarm runs — the operator's
/// READ side of the wave channel: sibling file claims, interface contracts,
/// and the operator's own steers (`operator (steer)` author) land on the
/// board mid-wave and are invisible without this poll. Same 3s loop as the
/// todos (the board has no SSE events of its own); the JSON comparison avoids
/// a render on every poll when nothing changed. Exported for tests.
export async function refreshWaveBoard(s) {
  const result = await gateway(`/api/v1/sessions/${encodeURIComponent(s.sessionId)}/swarm/board`);
  // Sync BEFORE the unchanged-waves early-return: post-run the same waves
  // arrive marked `historical` (the durable trail, #758) and the flag must
  // land even when the note list itself matches the last live snapshot.
  if (!ownsRun(s)) return;
  s.boardHistorical = result?.historical === true;
  const previous = JSON.stringify(s.board ?? null);
  const next = JSON.stringify(result?.waves ?? []);
  if (previous === next) return;
  s.board = result?.waves ?? [];
  s.seq = (s.seq || 0) + 1;
  scheduleRender();
}

/// Cancel the active swarm run. POSTs to the cancel endpoint; the gateway
/// aborts in-flight children, resolves pending approvals as denied, emits a
/// terminal `swarm.completed{status:"cancelled"}`, and marks the run cancelled.
/// The SSE stream (if open) will deliver the terminal event and finalize.
export async function cancelSwarm() {
  const s = state.swarm;
  if (!s || !s.swarmRunId || !isActiveStatus(s.status)) return;
  try {
    await gateway(
      `/api/v1/sessions/${encodeURIComponent(s.sessionId)}/swarm/runs/${encodeURIComponent(s.swarmRunId)}/cancel`,
      { method: "POST" },
    );
    // The SSE stream should deliver the terminal event shortly. If it doesn't
    // (no bus, stream dropped), the poll fallback or this explicit finalize
    // flips the status so the banner doesn't hang.
    if (liveRun(s)) {
      finalizeCompleted(s, { status: "cancelled", error: "Cancelled by operator" });
    }
  } catch (error) {
    if (!liveRun(s)) return;
    s.error = error.message || String(error);
    if (state.selectedSessionId === s.sessionId) state.error = s.error;
    requestRender();
  }
}

function isActiveStatus(status) {
  return status === "launching" || status === "running";
}

/// The terminal run statuses the snapshot route reports (mirrors
/// `supervisor_status` in `swarm_routes.rs`). `queued`, `running` and
/// `paused` are still in flight — a paused run is recoverable, so the poll
/// must keep running instead of finalizing it.
const TERMINAL_SWARM_STATUSES = new Set([
  "completed", "failed", "cancelled", "interrupted", "timed_out",
]);

function terminalSwarmStatus(raw) {
  return TERMINAL_SWARM_STATUSES.has(raw) ? raw : null;
}

function freshSwarmState(sessionId, goal) {
  return {
    sessionId,
    status: "launching",
    goal,
    swarmRunId: null,
    waves: {}, // waveIndex (string) → { waveIndex, size, children: [] }
    result: null,
    error: null,
    subscribeError: null,
    reconnecting: false,
    startedAt: Date.now(),
    completedAt: null,
    tokensUsed: null,
    durationMs: null,
    // Finalize rollup from `result_json.token_rollup` (3-up plan Phase 3b):
    // planner/child/per-wave totals + coverage-gated cache rate. Rendered as
    // the terminal banner's "1.2M tok · 91% cache" line.
    tokenRollup: null,
    // The plan belongs to the parent Big Brain session. It is refreshed by
    // the run poll (armRunPoll) while the run is active and reloaded
    // authoritatively on completion by loadSession().
    todos: Array.isArray(state.todos) ? state.todos : [],
    // Activity is intentionally collapsed for a new run. The compact banner
    // still shows status and the plan; the operator can open child activity on
    // demand without losing the transcript's vertical space.
    activityExpanded: false,
    seq: 0, // monotonic counter bumped on every event (drives change-detection)
    // Expanded child cards: waveKey (string) → { childIndex → expand state }.
    // `expand state` is { loading, error, receipt } — null entries mean "fetch
    // pending". Transient (not persisted) — clearing the swarm nulls it.
    expanded: {},
  };
}

/// Each subscription closes over its launch, independent of the visible thread.
/// and schedules a throttled render. Only `Completed` is terminal.
export function handleSwarmEvent(event, s = state.swarm) {
  if (!liveRun(s)) return;
  // Any live run event proves the run lives — feed the stalled-run watch's
  // activity clock. The parent's deltas ride THIS channel, not a client
  // stream; without the feed a long silent model call (a Big planning for
  // minutes) reads as a stuck run and raises the stalled banner mid-work.
  noteRunActivity(s.sessionId);

  switch (event.type) {
    case "progress":
      ingestProgress(s, event.payload);
      scheduleRender();
      break;
    case "activity": {
      // A launched worker's text lives in its own transcript. It proves
      // liveness but changes neither the banner nor the persisted tool rows.
      const type = event.payload?.activity?.type;
      if (event.payload?.swarm && (type === "reasoning_delta" || type === "content_delta")) {
        if (s.status === "launching") {
          s.status = "running";
          scheduleRender();
        }
        if (s.swarmRunId) rearmRetiredRunPoll(s.sessionId, s.swarmRunId);
        break;
      }
      ingestActivity(s, event.payload);
      scheduleRender();
      break;
    }
    case "wave_note":
      // An operator note landed on a live wave board (steer or the direct
      // board post) — fold it into the feed so the Wave channel updates
      // without waiting for the next 3s snapshot poll.
      foldBoardNote(s, Number(event.payload?.wave), event.payload?.note);
      scheduleRender();
      break;
    case "completed":
      finalizeCompleted(s, event.payload);
      break;
    case "error":
      // Transport-level error from the Tauri side (connection broke, gateway
      // non-2xx). The POST may still succeed; we surface this softly and let
      // the POST path finalize.
      s.subscribeError = event.message || "Swarm progress stream failed";
      scheduleRender();
      break;
    default:
      break;
  }
}

/// Upsert one note into the live board feed (`s.board`), keyed by the wave's
/// true index. Dedupes by (wave, seq) so a note that arrives both live (SSE)
/// and on the next snapshot poll renders once. Marks the feed live (a folded
/// note is proof a wave is in flight) and re-arms the retired poll.
function foldBoardNote(s, waveIndex, note) {
  if (!s || !Number.isFinite(waveIndex) || !note || typeof note !== "object") return;
  const board = Array.isArray(s.board) ? s.board : [];
  s.board = board;
  let wave = board.find((w) => Number(w.wave) === waveIndex);
  if (!wave) {
    wave = { wave: waveIndex, notes: [] };
    board.push(wave);
    board.sort((a, b) => Number(a.wave) - Number(b.wave));
  }
  const notes = Array.isArray(wave.notes) ? wave.notes : [];
  wave.notes = notes;
  if (notes.some((n) => Number(n.seq) === Number(note.seq))) return;
  notes.push({
    seq: note.seq,
    author: note.author || "unknown",
    at: note.at || null,
    message: note.message || "",
  });
  s.boardHistorical = false;
  s.seq = (s.seq || 0) + 1;
  if (s.swarmRunId) {
    rearmRetiredRunPoll(s.sessionId, s.swarmRunId);
  }
}

/// Post an operator note directly onto the session's live wave board(s) —
/// the lightweight mid-wave control: no transcript append, no planner turn
/// (that's the Steer path). The gateway fans the note to every live wave and
/// echoes each landing as a `swarm.wave_note` SSE frame, which folds it into
/// the feed above; children receive it through their `swarm_channel` reads
/// and the runner's iteration-boundary injection.
export async function postWaveNote(message, sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (!id || !(message || "").trim()) return false;
  try {
    const result = await gateway(
      `/api/v1/sessions/${encodeURIComponent(id)}/swarm/board`,
      { method: "POST", body: { message } },
    );
    return result?.posted === true;
  } catch (error) {
    state.error = error.message || String(error);
    requestRender();
    return false;
  }
}

/// Fold one swarm.progress event into `s.waves`. Each event describes one
/// child's transition (started/completed/failed) within a wave; we upsert the
/// child and update the wave's known size.
function ingestProgress(s, payload) {
  if (!payload || typeof payload !== "object") return;
  const waveIndex = Number(payload.wave_index);
  const childIndex = Number(payload.child_index);
  const waveSize = Number(payload.wave_size);
  if (!Number.isFinite(waveIndex) || !Number.isFinite(childIndex)) return;

  // Promote to "running" on the first real event.
  if (s.status === "launching") s.status = "running";

  const key = String(waveIndex);
  const wave = s.waves[key] || { waveIndex, size: 0, children: [] };
  if (Number.isFinite(waveSize) && waveSize > 0) wave.size = waveSize;
  if (!s.waves[key]) s.waves[key] = wave;

  let child = wave.children.find((c) => c.childIndex === childIndex);
  if (!child) {
    child = {
      childIndex,
      specialist: payload.specialist || "specialist",
      taskPreview: payload.task_preview || "",
      phase: "started",
      // The child's own session id, populated by the orchestrator on the
      // `started` event. Authoritative — the click-to-expand receipt load
      // resolves the child by this id rather than guessing from alphabetical
      // order of session ids (which is fragile when a child fails to persist).
      childSessionId: payload.child_session_id || null,
    };
    wave.children.push(child);
  }
  child.specialist = payload.specialist || child.specialist;
  child.taskPreview = payload.task_preview || child.taskPreview;
  child.phase = payload.phase || child.phase;
  // Prefer the freshest child_session_id (the started event carries it; later
  // completed/failed events re-send it). Don't overwrite a known id with null.
  if (payload.child_session_id) child.childSessionId = payload.child_session_id;
  // The terminal event's artifact summary is the honest integration state: a
  // child that captured nothing (denied write, read-only, clean worktree) is
  // "no_changes" — never "pending_review" (which implies reviewable work).
  if (payload.artifact) {
    child.integrationState = payload.artifact.status === "captured" ? "pending_review" : "no_changes";
  }
  // Keep children ordered by child_index for stable rendering.
  wave.children.sort((a, b) => a.childIndex - b.childIndex);
  s.seq += 1;
  // A phase transition is proof the run is alive: re-arm the run poll if its
  // silence lease retired the feed mid-run (long grind, quiet board). The
  // poll's own fingerprint renewal can't see SSE-side changes that happen
  // with zero fetchable delta — this is the other half of the lease.
  if (s.swarmRunId) {
    rearmRetiredRunPoll(s.sessionId, s.swarmRunId);
  }
}

/// Restore child state (cards + tool timeline + pending approval) from a
/// `get_swarm_run` snapshot's `children` array into the in-memory swarm state.
/// Upsert semantics: the per-run SSE is live-only (no replay), so a child
/// whose `started` event fired before the subscription attached would never
/// exist in `s.waves` — the snapshot creates it (same shape as
/// ingestProgress). The snapshot's `pending_approval` is derived server-side
/// from the authoritative broker row, so a lost `approval_requested` event is
/// healed within one poll tick (3s) and the card clears when the row resolves.
/// Missing fields are filled in, and a terminal `status` settles a card still
/// reading live; otherwise live events stay authoritative for the active view.
/// See AUDIT_REPORT.md [P3] toolTimeline/pendingApproval.

/// Child phases a snapshot can settle a card to: the child's run ended.
const SETTLED_SWARM_PHASES = new Set([
  "completed", "failed", "cancelled", "max_iterations", "interrupted",
]);

export function hydrateChildrenFromSnapshot(s, children) {
  if (!s || !Array.isArray(children)) return;
  for (const c of children) {
    const childIndex = Number(c.child_index);
    const waveIndex = Number(c.wave_index);
    if (!Number.isFinite(childIndex) || !Number.isFinite(waveIndex)) continue;
    const key = String(waveIndex);
    const wave = s.waves[key] || { waveIndex, size: 0, children: [] };
    if (!s.waves[key]) s.waves[key] = wave;
    let child = (wave.children || []).find((ch) => ch.childIndex === childIndex);
    if (!child) {
      child = {
        childIndex,
        specialist: c.specialist || "specialist",
        taskPreview: c.task || "",
        phase: c.status || "started",
        childSessionId: c.child_session_id || null,
        integrationState: c.integration_state || null,
      };
      wave.children.push(child);
      wave.children.sort((a, b) => a.childIndex - b.childIndex);
    } else {
      // Fill gaps — never overwrite a live-known id with null.
      if (!child.childSessionId && c.child_session_id) child.childSessionId = c.child_session_id;
      if (!child.taskPreview && c.task) child.taskPreview = c.task;
      if (!child.integrationState && c.integration_state) child.integrationState = c.integration_state;
      // A terminal snapshot status settles a card still reading live. The
      // per-run stream is live-only (no replay), so a `completed` frame that
      // lands while the subscription is reattaching — or after it dropped —
      // is gone for good; without this the card spins, offers Stop, and holds
      // the wave counter short forever. A non-terminal status never downgrades
      // a settled card: live events stay authoritative in that direction.
      if (SETTLED_SWARM_PHASES.has(String(c.status || "")) && childPhaseIsLive(child.phase)) {
        child.phase = String(c.status);
        child.activeTool = null;
      }
    }
    if ((!child.toolTimeline || child.toolTimeline.length === 0) && Array.isArray(c.tool_timeline)) {
      child.toolTimeline = c.tool_timeline;
    }
    if (!child.pendingApproval && c.pending_approval) {
      child.pendingApproval = {
        ...c.pending_approval,
        // Ensure the child session id is present for the resolve handler.
        childSessionId: c.pending_approval.child_session_id
          || c.pending_approval.childSessionId
          || child.childSessionId
          || null,
      };
    }
  }
}

/// Fold one `swarm.activity` event into the swarm state. The payload carries
/// a typed `AgentActivity` (`tool_started`, `tool_completed`,
/// `approval_requested`, `approval_resolved`, `run_started`, `run_completed`,
/// etc.) plus a `swarm` ref (`{ wave_index, child_index, worker_slot,
/// profile_id }`) identifying the child. We route tool milestones and approval
/// state to the matching child card so the parent swarm UI is actionable
/// without navigating to the child's thread.
function ingestActivity(s, payload) {
  if (!payload || typeof payload !== "object") return;
  // Promote to "running" on the first real event (same as ingestProgress).
  if (s.status === "launching") s.status = "running";

  // Resolve the child this event belongs to via the swarm ref. An event with
  // NO swarm ref is the Big Brain's own planning turn (the streaming planner
  // sink stamps `swarm: null` on its envelopes) — it feeds the live chat
  // bubble, not a child card.
  const swarm = payload.swarm;
  const activity = payload.activity;
  if (!swarm && activity) {
    ingestPlannerActivity(s, payload);
    return;
  }
  if (!swarm || !activity) {
    s.seq += 1;
    return;
  }
  const waveIndex = Number(swarm.wave_index);
  const childIndex = Number(swarm.child_index);
  if (!Number.isFinite(waveIndex) || !Number.isFinite(childIndex)) {
    s.seq += 1;
    return;
  }
  // A child's `swarm_channel` post: fold the note into the live board feed
  // immediately (the board has no SSE of its own — this activity frame IS
  // its live push) before the child-card routing below. The post still shows
  // on the child's tool timeline via its own tool_started/completed rows.
  if (activity?.type === "wave_note_posted") {
    foldBoardNote(s, waveIndex, activity);
    scheduleRender();
    return;
  }
  const waveKey = String(waveIndex);
  const wave = s.waves[waveKey];
  if (!wave) {
    s.seq += 1;
    return;
  }
  const child = wave.children.find((c) => c.childIndex === childIndex);
  if (!child) {
    s.seq += 1;
    return;
  }

  // Initialize per-child activity fields if needed.
  if (!child.toolTimeline) child.toolTimeline = [];
  if (!child.pendingApproval) child.pendingApproval = null;

  switch (activity.type) {
    case "tool_started":
      child.activeTool = {
        toolCallId: activity.tool_call_id,
        name: activity.tool_name,
        summary: activity.summary,
        // Raw call arguments (Phase-1 evidence) — merged into the completed
        // timeline row so the child card's expandable row shows what ran even
        // if the completion event's own arguments are absent.
        argumentsJson: activity.arguments_json || null,
      };
      break;
    case "tool_completed": {
      const started = child.activeTool && child.activeTool.toolCallId === activity.tool_call_id
        ? child.activeTool
        : null;
      child.toolTimeline = [...child.toolTimeline, {
        toolCallId: activity.tool_call_id,
        name: activity.tool_name,
        summary: activity.summary,
        success: activity.success,
        durationMs: activity.duration_ms,
        // Execution evidence (streaming-order plan Phase 1 on the child wire):
        // the expandable row renders the error line, output preview, and raw
        // arguments — same shape the chat live bubble shows.
        argumentsJson: activity.arguments_json || started?.argumentsJson || null,
        error: activity.error || null,
        outputPreview: activity.output_preview || null,
      }];
      if (started) {
        child.activeTool = null;
      }
      break;
    }
    case "approval_requested":
      child.pendingApproval = {
        approvalId: activity.approval_id,
        toolCallId: activity.tool_call_id,
        toolName: activity.tool_name,
        preview: activity.preview,
        // Raw tool-call arguments for file-write approvals (workspace_patch)
        // so the child card shows the actual content, like the chat floater.
        argumentsJson: activity.arguments_json || null,
        // The child session id — needed to resolve the approval against the
        // authoritative child session, not the parent.
        childSessionId: child.childSessionId || null,
      };
      break;
    case "approval_resolved":
      child.pendingApproval = null;
      break;
    default:
      // status, run_started, run_completed —
      // bump seq so the render tick reflects live activity but don't store
      // per-child deltas (the child's own transcript shows those in detail).
      break;
  }
  // Persist the child's live activity (tool timeline + pending approval) so a
  // reload mid-run restores what the operator was looking at. Fire-and-forget,
  // debounced per child — never blocks the render path. See [P3] toolTimeline.
  persistChildActivity(s, waveIndex, childIndex, child);
  s.seq += 1;
  // Any folded child activity proves the run is alive — re-arm the run poll
  // if its silence lease retired the feed mid-phase. A child grinding one
  // tool (or resolving approvals) never changes the poll's fingerprint
  // fields, so this is the same liveness mirror the router got in #752;
  // together with ingestProgress's transition re-arm, the feed survives
  // every kind of live child work.
  if (s.swarmRunId) {
    rearmRetiredRunPoll(s.sessionId, s.swarmRunId);
  }
}

/// Fold one Big Brain activity envelope (no `swarm` ref) into the shared
/// live-bubble streaming state — the same reducer the chat stream and Auto
/// mode feed, so the planning turn renders as a live bubble in the transcript
/// (reasoning trace, content, tool cells) while the banner tracks the
/// children. `run_started` reseeds: the planner failover loop re-emits it
/// after the server rewinds the failed attempt's transcript rows, and the
/// shared reducer deliberately does NOT reset buffers on run_started (a chat
/// run never re-emits it mid-bubble) — the swarm fold owns the reset.
function ingestPlannerActivity(s, payload) {
  // A terminal run must not resurrect the bubble: late frames (or a stale
  // subscription draining after finalizeCompleted cleared it) stop here.
  if (!isActiveStatus(s.status)) return;
  // Fold into THIS session's stream entry: a swarm launched on a background
  // thread must never stomp the viewed thread's stream (parallel streams).
  let stream = state.streams[s.sessionId];
  if (payload.activity?.type === "run_started" || !stream) {
    // First frame after launch or a reload (the run_started frame itself may
    // have been lost while the subscription attached) — seed the bubble from
    // wherever the stream now is.
    stream = freshStreamingState(s.sessionId);
    state.streams[s.sessionId] = stream;
  }
  applyStreamActivityPayload(stream, payload);
  s.seq += 1;
  // Any planner activity proves the run is alive — same liveness mirror as
  // the child path above (the shared lull while children grind is exactly
  // when the silence lease would otherwise retire the poll).
  if (s.swarmRunId) {
    rearmRetiredRunPoll(s.sessionId, s.swarmRunId);
  }
}

/// Terminal handoff for the Big Brain's live bubble (router parity): once the
/// persisted history has reloaded, drop the streaming state so the integrated
/// answer renders as a normal transcript message instead of a stuck bubble,
/// then drain anything the operator queued while the swarm ran.
function releasePlannerBubble(sessionId) {
  clearStream(sessionId);
  requestRender(true);
  drainQueuedMessage(sessionId).catch(() => { /* best-effort */ });
}

/// Debounced, best-effort persistence of a child's live activity. Each child
/// has its own timeout so rapid tool events coalesce into one PATCH. Failures
/// are swallowed (the in-memory state is the source of truth for the live view).
const activityPersistTimers = new Map();
function persistChildActivity(s, waveIndex, childIndex, child) {
  if (!s?.sessionId || !s?.swarmRunId) return;
  const key = JSON.stringify([s.sessionId, s.swarmRunId, childIndex]);
  clearTimeout(activityPersistTimers.get(key));
  activityPersistTimers.set(key, setTimeout(() => {
    activityPersistTimers.delete(key);
    if (!ownsRun(s)) return;
    const sessionId = encodeURIComponent(s.sessionId);
    const runId = encodeURIComponent(s.swarmRunId);
    const path = `/api/v1/sessions/${sessionId}/swarm/runs/${runId}/children/${childIndex}/activity`;
    gateway(path, {
      method: "PATCH",
      body: {
        tool_timeline: child.toolTimeline || null,
        pending_approval: child.pendingApproval || null,
      },
    }).catch(() => { /* best-effort; live view is the source of truth */ });
  }, 500));
}

/// Mark the run complete and capture totals. Called from the swarm.completed
/// SSE event (preferred — authoritative status) and as a fallback from the
/// POST resolve path. Idempotent: once terminal, later calls are no-ops.
function finalizeCompleted(s, payload) {
  if (!liveRun(s)) return;
  const { sessionId } = s;

  // Map the authoritative terminal status through: "cancelled" must survive
  // (R26), and so must "interrupted"/"timed_out" (D2) — collapsing any of
  // them into "completed" rendered "Swarm completed" for a run the operator
  // had just stopped, for a run a gateway restart interrupted, or one the
  // host timed out. Unknown/absent statuses (the POST resolve path) stay
  // "completed".
  const status = terminalSwarmStatus(payload?.status) ?? "completed";
  s.status = status;
  s.completedAt = Date.now();
  if (payload && typeof payload === "object") {
    if (payload.tokens_used != null) s.tokensUsed = payload.tokens_used;
    if (payload.duration_ms != null) s.durationMs = payload.duration_ms;
    if (payload.error) s.error = payload.error;
    if (payload.token_rollup != null) s.tokenRollup = payload.token_rollup;
  }
  s.seq += 1;
  stopHeartbeat();
  scheduleRender();
  // Release the Big Brain's live bubble only after the persisted history has
  // reloaded, so the integrated answer swaps in without a flash; then drain
  // the queue the live bubble was holding.
  refreshHistory(sessionId).then(() => {
    if (ownsRun(s)) releasePlannerBubble(sessionId);
  });
  // The wave board's live registration dies at drain — BEFORE run-finalize —
  // so the last poll tick's board refresh already saw `[]`. The durable trail
  // (#758) serves it: one fetch at finalize keeps the Wave channel populated
  // for the terminal banner, the closed-loop story of claims, contracts, and
  // steers. Best-effort; a failure leaves whatever was last rendered.
  refreshWaveBoard(s).catch(() => {});
}

/// POST-failure finalizer. Mirrors finalizeCompleted but forces failed status.
function finalizeWithError(s, error) {
  if (!liveRun(s)) return;
  const { sessionId } = s;
  s.status = "failed";
  s.completedAt = Date.now();
  s.error = error?.message || String(error);
  s.seq += 1;
  stopHeartbeat();
  scheduleRender();
  // Surface the failure on the viewed session only — a swarm failing on a
  // background thread must not splash an error banner onto the thread the
  // operator is reading. The run's own state (s.status + s.error) still
  // carries the failure for its banner.
  if (state.selectedSessionId === sessionId) state.error = s.error;
  requestRender();
  refreshHistory(sessionId).then(() => {
    if (ownsRun(s)) releasePlannerBubble(sessionId);
  });
}

/// Refresh history for the run's session so the Big Brain's integrated answer
/// (and any child-session messages) land in state.history. No-op if the user
/// has since navigated away. Both legs are revalidations of an already-loaded
/// view, so neither may paint the loading skeleton (skeleton: false).
async function refreshHistory(sessionId) {
  try {
    if (sessionId === state.selectedSessionId) {
      await loadSession({ skeleton: false });
    } else {
      await refreshAll({ skeleton: false });
    }
  } catch {
    // A refresh failure shouldn't lose the run's outcome.
  }
}

async function loadCoreSafe() {
  try {
    await loadCore();
  } catch {
    // ignore — the caller surfaces its own error
  }
}

/// Stop the active swarm: cancels the run via its dedicated cancel endpoint
/// (the swarm_run_id is always set on an active run — the 202 launch flow
/// guarantees it). The gateway emits swarm.completed with a cancelled status;
/// cancelSwarm also flips locally so the UI reflects the stop immediately.
export async function swarmStop() {
  const s = state.swarm;
  if (!s) return true;
  // If the run already finished naturally between the Stop click and the
  // confirm, there's nothing to cancel — don't fire a wasted POST against a
  // terminal run.
  if (!isActiveStatus(s.status)) return true;
  const cancelled = await cancelSwarm();
  return cancelled !== false;
}

/// Clear the active swarm state for the active session. Called when the user
/// dismisses the summary card or starts a new turn — keeps the banner from
/// lingering after the run is long over.
export function clearSwarm(sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (state.swarms.delete(id)) {
    stopHeartbeat();
    requestRender();
  }
}

/// Toggle the verbose child activity panel. New and recovered runs start
/// collapsed so an empty planning phase cannot occupy most of the chat.
export function toggleSwarmActivity() {
  // The expanded activity lives in a floating window now, not inline in the
  // banner: an inline expanded body grew the workspace's first grid row past
  // the transcript and pushed the composer out of view (§6). The compact
  // banner keeps summary state, so a closed window never hides status.
  toggleFloatWindow("swarm");
  const s = state.swarm;
  if (s) s.seq = (s.seq || 0) + 1;
  requestRender();
}

/* ─── Expanded child cards (lazy-load a child's final response) ─── */

// The flight recorder indexes receipts by the *child* session id (a swarm-task
// row's own session_id), not the Big-Brain parent's. The list endpoint accepts
// `?session_id=<child>` and returns summaries; we take the first receipt's id
// and fetch its full record to surface `final_response`.
//
// We key expand state by waveKey + childIndex (the card identity the render
// layer knows) rather than child session id directly, because the child id is
// only resolvable via the session list — a second hop we'd rather not do until
// the user actually expands. On first expand we resolve the child id (matching
// the authoritative parent_session_id link, B3), fetch, and cache.

function expandedKey(waveKey, childIndex) {
  return `${waveKey}:${childIndex}`;
}

// Find this run's child sessions — those whose parent_session_id matches this
// parent. The gateway stamps parent_session_id on every child session at
// creation, so this is the sole, authoritative match. Dedup by session_id.
export function childSessionsFor(parentSessionId) {
  const sessions = state.sessions || [];
  const seen = new Set();
  const merged = [];
  for (const s of sessions) {
    const id = s.session_id;
    if (!id || seen.has(id)) continue;
    if (s.parent_session_id === parentSessionId) {
      seen.add(id);
      merged.push(s);
    }
  }
  return merged;
}

// Resolve the child session id for a given wave + child index from the
// authoritative child_session_id the orchestrator stamps on every swarm.progress
// event (stored on the child entry). For a CHAT run's subagents (no swarm
// run state) the same lookup runs against the chat-subagents mirror — the
// child-card actions are shared, so the state resolution is too. Returns
// null only if the entry is gone.
function childSessionIdFor(s, waveKey, childIndex) {
  const wave = s?.waves?.[String(Number(waveKey))];
  return wave?.children?.find((c) => c.childIndex === Number(childIndex))?.childSessionId || null;
}

function childCardState(source) {
  const swarm = swarmForSession();
  const chat = state.chatSubagents?.[state.selectedSessionId] || null;
  return source === "chat" ? chat : source === "swarm" ? swarm : (swarm || chat);
}

/// Toggle the expand state of a child card. On expand, lazy-load the child's
/// flight receipt (final_response + token counts) and cache it. On collapse,
/// drop the cached state so the next expand re-fetches. No-op if the swarm is
/// gone or the child can't be resolved.
export async function toggleChildExpand(waveKey, childIndex, source) {
  const s = childCardState(source);
  if (!s) return;
  s.expanded = s.expanded || {};
  const key = expandedKey(waveKey, childIndex);
  if (s.expanded[key]) {
    delete s.expanded[key];
    s.seq += 1;
    scheduleRender();
    return;
  }
  await fetchChildReceipt(s, key, waveKey, childIndex);
}

/// Re-fetch a failed child receipt from its inline Retry button. The expand slot
/// already exists (the row is open showing the error), so this re-runs only the
/// fetch instead of collapsing.
export async function retryChildReceipt(waveKey, childIndex, source) {
  const s = childCardState(source);
  if (!s || !s.expanded?.[expandedKey(waveKey, childIndex)]) return;
  await fetchChildReceipt(s, expandedKey(waveKey, childIndex), waveKey, childIndex);
}

async function fetchChildReceipt(s, key, waveKey, childIndex) {
  // Reserve the slot with a loading marker so the card shows a spinner.
  s.expanded[key] = { loading: true, error: null, receipt: null };
  s.seq += 1;
  scheduleRender();

  const childSessionId = childSessionIdFor(s, waveKey, childIndex);
  if (!childSessionId) {
    // The child session is gone, so re-asking cannot find it: the panel says so
    // and offers no Retry.
    s.expanded[key] = { loading: false, error: "Child session not found", retryable: false, receipt: null };
    s.seq += 1;
    scheduleRender();
    return;
  }
  try {
    const list = await gateway(
      `/api/v1/flight-recorder/receipts?session_id=${encodeURIComponent(childSessionId)}&limit=1`
    );
    const receiptId = list?.receipts?.[0]?.receipt_id;
    if (!receiptId) {
      // A finished child whose session recorded no receipt will not grow one:
      // receipts are immutable, and re-running the lookup finds the same empty
      // answer. An absence, not a failure to reach.
      s.expanded[key] = { loading: false, error: "No receipt recorded for this child", retryable: false, receipt: null };
      s.seq += 1;
      scheduleRender();
      return;
    }
    const full = await loadReceipt(receiptId);
    s.expanded[key] = { loading: false, error: null, receipt: full?.receipt || null };
  } catch (error) {
    s.expanded[key] = { loading: false, error: error.message || String(error), receipt: null };
  }
  // Guard: the run may have been dismissed during fetch.
  if (childCardState(s.cardSource || "swarm") === s) {
    s.seq += 1;
    scheduleRender();
  }
}
