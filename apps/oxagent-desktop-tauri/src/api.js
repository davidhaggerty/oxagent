 import { invoke } from "@tauri-apps/api/core";
 import { state, modal, maybeRender, markRendered, requestRender, requestChatRender, requestSessionRender, openSidePanelTab, anyStreamActive, contextFrame, reconcileContextFrame } from "./state.js";
import { isSheetViewport } from "./viewport.js";
import {
  dropDeadDiffScope,
  hasProjectDiff,
  isMissingPathError,
  projectDiffCacheKey,
} from "./state/project-diff.js";
import { showToast } from "./render/_internal.js";
import { isViewableImagePath, isPlayableAudioPath } from "./render/project.js";
import { base64ToBytes } from "./lib/base64.js";
import { recoverPendingApprovals, attachActiveRun } from "./state/streaming.js";
import { isLiveGoalStatus, subscribeGoalEvents } from "./state/goal.js";
import { mergeTailWindow } from "./state/history-window.js";
import { hydrateChatSubagents } from "./state/chat-subagents.js";
import { viewerLabel } from "./web/browser-transport.js";

let refreshTimer;
let benchmarkPollTimer;
let commandCenterPollTimer;

/// The session's pending (unresolved) command approvals from the gateway —
/// the read side of the approval surface, with each row's remaining lifetime.
export async function fetchPendingApprovals(sessionId) {
  const id = encodeURIComponent(sessionId);
  const payload = await gateway(`/api/v1/sessions/${id}/oxloop/approvals`);
  return Array.isArray(payload?.approvals) ? payload.approvals : [];
}

// One shared in-flight re-read so a burst of parallel 401s (loadCore's
// Promise.all) refreshes the token once instead of N times.
let tokenSelfHeal = null;

// A 401 means the page's token is stale — the gateway rotated under us (a
// dev-mode respawn, the rebuild-gateway flow, a gateway restart while this
// window stayed open). Re-read the shell's current token once and let the
// caller retry; if the new token is also rejected the original error
// surfaces as before.
function refreshedGatewayToken() {
  if (!tokenSelfHeal) {
    tokenSelfHeal = invoke("gateway_auth_token")
      .then((token) => {
        if (token) state.token = token;
        return state.token;
      })
      .finally(() => {
        tokenSelfHeal = null;
      });
  }
  return tokenSelfHeal;
}

export async function gateway(path, { method = "GET", body = null, raw = false } = {}) {
  const { status, text } = await gatewayText(path, { method, body });
  // A bare 5xx (no error body) is almost always the boot-race window: the
  // gateway is up but still running startup recovery (SQLite re-queue, worker
  // resets), so a session read can fail once and self-heal. Name the
  // situation instead of the generic "Request failed" wall — the banner's
  // Retry button is the self-heal affordance.
  const describeFailure = (status, detail) =>
    status >= 500 && !detail
      ? `Gateway error (HTTP ${status}) — it may still be starting up or recovering. Retry in a moment.`
      : `Request failed (HTTP ${status})${detail ? `: ${detail}` : ""}`;
  if (raw) {
    // Attachment downloads (e.g. session export) return the body as-is — the
    // caller saves the text to a file. Errors still surface: a missing session
    // returns a JSON error body, so only non-2xx statuses throw here.
    if (status >= 400) {
      const detail = typeof text === "string" ? text.slice(0, 300) : "";
      throw new Error(describeFailure(status, detail));
    }
    return text;
  }
  const result = parseJsonBody(text, status, path);
  if (result.error) {
    const details = Array.isArray(result.details) ? result.details : result.details ? [String(result.details)] : [];
    throw new Error([result.error, ...details].join(": "));
  }
  // A non-2xx response without an `error` key (e.g. a {"message": ...} body or a
  // generic proxy error page) would otherwise be treated as success. Surface it.
  if (status >= 400) {
    const detail = result?.message || (typeof text === "string" ? text.slice(0, 300) : "");
    throw new Error(describeFailure(status, detail));
  }
  return result;
}

/// Like `gateway`, but also returns the HTTP status code so callers can
/// distinguish e.g. 202 Accepted (async launched) from 200 OK (synchronous).
/// Voice dictation polish: one-shot rewrite of a raw transcript into the
/// prompt the operator meant (`runtime::voice_polish` behind the route).
/// Throws on any failure — voice.js falls back to the raw transcript, so
/// polish can never cost the operator their words.
export async function polishVoiceText(text) {
  const response = await gateway("/api/v1/voice/polish", { method: "POST", body: { text } });
  return response.text;
}

export async function gatewayWithStatus(path, { method = "GET", body = null } = {}) {
  const attempt = () =>
    invoke("gateway_request", {
      baseUrl: state.baseUrl,
      path,
      token: state.token,
      method,
      body: body === null ? null : JSON.stringify(body),
    });
  let res = await attempt();
  if ((typeof res === "string" ? 200 : res?.status ?? 0) === 401) {
    await refreshedGatewayToken();
    res = await attempt();
  }
  // res is { status, body } from the Rust GatewayResponse struct.
  const text = typeof res === "string" ? res : res?.body ?? "";
  const status = typeof res === "string" ? 200 : res?.status ?? 0;
  const result = parseJsonBody(text, status, path);
  if (result.error) {
    const details = Array.isArray(result.details) ? result.details : result.details ? [String(result.details)] : [];
    throw new Error([result.error, ...details].join(": "));
  }
  return { status, result };
}

export async function gatewayText(path, { method = "GET", body = null } = {}) {
  // The proxy returns { status, body }. Return both so `gateway` can surface
  // HTTP status errors (a non-2xx body without an `error` key would otherwise
  // be treated as success) and report the status in parse failures.
  const attempt = () =>
    invoke("gateway_request", {
      baseUrl: state.baseUrl,
      path,
      token: state.token,
      method,
      body: body === null ? null : JSON.stringify(body),
    });
  let res = await attempt();
  if ((typeof res === "string" ? 200 : res?.status ?? 0) === 401) {
    await refreshedGatewayToken();
    res = await attempt();
  }
  const text = typeof res === "string" ? res : res?.body ?? "";
  const status = typeof res === "string" ? 200 : res?.status ?? 0;
  return { status, text };
}

// Parse a response body defensively: a non-JSON body (a plain-text error page
// or a truncated proxy response) should surface a readable message including
// the status, not a bare `SyntaxError: Unexpected token ...`.
function parseJsonBody(text, status, path) {
  if (!text) return {};
  try {
    return JSON.parse(text);
  } catch {
    const snippet = String(text).slice(0, 300);
    throw new Error(`Invalid response from ${path} (HTTP ${status}): ${snippet}`);
  }
}

/// Apply a `GET /api/v1/sessions` payload to the thread list, keeping the
/// selected-session fallback in sync (a selection that left the list — deleted,
/// archived, or just created) falls back to the first remaining thread, or null
/// when empty. Shared by loadCore and refreshSessions so the two paths can
/// never drift.
function applySessionsList(sessionsPayload) {
  state.sessions = sessionsPayload.sessions || [];
  if (!state.sessions.some((session) => session.session_id === state.selectedSessionId)) {
    state.selectedSessionId = state.sessions[0]?.session_id || null;
  }
  localStorage.setItem("oxagent.selectedSession", state.selectedSessionId || "");
}

/// Refresh only the thread list — the sidebar's source of truth — without the
/// heavier loadCore payloads. Actions that create/delete threads and must show
/// the new row immediately call this alongside their other refresh work.
export async function refreshSessions() {
  applySessionsList(await gateway("/api/v1/sessions"));
}

export async function loadCore({ refreshFleet = false } = {}) {
  const [info, fleet, providerConfig, gatewaySettings, agentLoopSettings, securitySettings, configFile, personas, sessions] = await Promise.all([
    gateway("/api/v1/info"),
    // Loading the model selector must never wait on every configured provider.
    // In particular, a stopped LM Studio instance can make a health refresh
    // take several seconds. Health refresh is explicit; the normal UI path
    // reads the already-built fleet snapshot and stays immediately interactive.
    gateway(refreshFleet ? "/api/v1/fleet?refresh=1" : "/api/v1/fleet"),
    gateway("/api/v1/provider-config"),
    gateway("/api/v1/gateway-settings"),
    gateway("/api/v1/agent-loop-settings"),
    // The operator's network posture: whether a `network: true` call may be
    // asked for at all (Settings → Advanced → Network).
    gateway("/api/v1/security-settings"),
    // The live config file as text — Settings → Advanced → "Config file" is
    // the editor for every knob that has no control of its own.
    gateway("/api/v1/config-file"),
    // Persona options for Settings → Advanced: bundled + user + workspace
    // scopes, precedence-deduped by the gateway.
    gateway("/api/v1/personas"),
    gateway("/api/v1/sessions"),
  ]);
  state.info = info;
  state.fleet = fleet;
  state.providerConfig = providerConfig;
  state.gatewaySettings = gatewaySettings;
  state.agentLoopSettings = agentLoopSettings;
  state.securitySettings = securitySettings;
  state.configFile = configFile;
  state.personas = personas;
  applySessionsList(sessions);
}

/// Re-read the brief-budget knobs (GET /api/v1/agent-loop-settings) into
/// state.agentLoopSettings for the Settings → Advanced "Brief budget" card.
/// Called after a save so the modal re-renders from the applied config rather
/// than from the form the operator just submitted.
export async function loadAgentLoopSettings() {
  state.agentLoopSettings = await gateway("/api/v1/agent-loop-settings");
  return state.agentLoopSettings;
}

/// Save config text. The gateway validates it, applies it to the running
/// generation, and returns the bytes it wrote — a rejected save throws with the
/// parser's own message (line and column), which the caller shows as a toast.
export async function saveConfigFile(contents) {
  state.configFile = await gateway("/api/v1/config-file", {
    method: "PUT",
    body: { contents },
  });
  return state.configFile;
}

/// Run `fn` on the next idle slot so pill/modal-only hydration never sits on
/// the thread-open critical path. `requestIdleCallback` is missing in some
/// engines (older WebKit) — a short timeout keeps the hydration landing there.
function whenIdle(fn) {
  if (typeof requestIdleCallback === "function") requestIdleCallback(fn, { timeout: 1500 });
  else setTimeout(fn, 100);
}

/// One best-effort override read → keyed mirror write. Every mirror is keyed
/// by session id, so a fetch resolving after a thread switch still writes
/// correct data for its own session (read back when that thread is next
/// selected) — no cross-session bleed.
/// Hydrate the Grug Agents roster mirror (Agents pill + Workers screen).
/// A failed read leaves the mirror unset — the pill renders Auto and the
/// panel falls back to every Small Brain, never blocking the load.
async function hydrateGrugRoster(sessionId) {
  const payload = await getGrugRoster(sessionId);
  if (payload) {
    state.grugRosters = { ...(state.grugRosters || {}), [sessionId]: payload };
  }
}

async function hydrateOverride(key, sessionId, read) {
  try {
    const value = await read(sessionId);
    if (!state[key]) state[key] = {};
    state[key][sessionId] = value;
  } catch {
    /* leave existing mirror */
  }
}

/// Hydrate the per-message feedback map so the transcript thumbs reflect
/// persisted ratings on every load (a failed fetch leaves the previous
/// map — never blocks history).
async function hydrateFeedback(sessionId) {
  try {
    const feedback = await getSessionFeedback(sessionId);
    state.messageFeedback[sessionId] = new Map(
      (feedback?.feedback || []).map((item) => [item.message_id, item]),
    );
  } catch {
    /* keep prior mirror */
  }
}

/// Recover approvals that were pending when the page last died — a dev
/// reload or app relaunch mid-approval orphans the floater otherwise, leaving
/// the run busy on an invisible approval until the broker's 30-minute
/// timeout. The gateway is the source of truth: an empty list clears any
/// stale recovery. Best-effort; a failed fetch leaves the mirror as-is.
async function recoverApprovals(sessionId) {
  try {
    recoverPendingApprovals(sessionId, await fetchPendingApprovals(sessionId));
  } catch {
    /* leave existing approvals mirror */
  }
}

/// The permission pill and the Full Access mirror both derive from the
/// approval-policy override — one approval-policy GET plus the sandbox GET
/// feeds both (fetching getFullAccessState beside the pill's own read would
/// hit the same endpoint twice per open). Both GETs are read RAW (the
/// server's own shapes): a transformed `{value, default}` entry read the
/// approval half as null — Full Access derived false on every
/// session-open hydration even with both dials set server-side (the
/// relaunch-shows-OFF bug). Exported for tests.
export async function hydrateAccessMirrors(sessionId) {
  try {
    const id = encodeURIComponent(sessionId);
    const [approval, sandbox] = await Promise.all([
      gateway(`/api/v1/sessions/${id}/approval-policy`),
      gateway(`/api/v1/sessions/${id}/sandbox`),
    ]);
    if (!state.approvalPolicies) state.approvalPolicies = {};
    state.approvalPolicies[sessionId] = {
      value: approval.approval_policy ?? null,
      default: approval.configured_approval_policy ?? null,
    };
    const settings = composeFullAccessSettings(approval, sandbox);
    if (!state.fullAccess) state.fullAccess = {};
    state.fullAccess[sessionId] = deriveFullAccess(settings);
  } catch {
    /* leave existing mirrors */
  }
}

/// The thread's loop posture (`{value, default}`), hydrated like the other
/// composer mirrors so the trusted badge renders without opening Settings.
export async function hydrateLoopPosture(sessionId) {
  if (!sessionId) return;
  try {
    const res = await gateway(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/loop-posture`,
    );
    if (!state.loopPostures) state.loopPostures = {};
    state.loopPostures[sessionId] = {
      value: res.loop_posture ?? null,
      default: res.configured_loop_posture ?? null,
    };
  } catch {
    /* leave existing mirror */
  }
}

/// The deferred hydration tail: benchmark-mode, temperature, reasoning
/// effort, and the access mirrors feed only composer pills and modals —
/// nothing the operator can click within the first paint of a thread depends
/// on them, so they settle after first paint (one parallel burst, then a
/// chat-scoped render to land the pills).
function deferPillHydration(sessionId) {
  whenIdle(async () => {
    if (state.selectedSessionId !== sessionId) return;
    await Promise.allSettled([
      hydrateBenchmarkMode(sessionId),
      hydrateLoopPosture(sessionId),
      hydrateOverride("temperatureOverrides", sessionId, getTemperature),
      hydrateOverride("reasoningOverrides", sessionId, getReasoningEffort),
      hydrateOverride("autonomousModes", sessionId, getAutonomous),
      hydrateOverride("failoverRosters", sessionId, getRoster),
      hydrateAccessMirrors(sessionId),
      hydrateGrugRoster(sessionId),
    ]);
    if (state.selectedSessionId !== sessionId) return;
    requestChatRender();
  });
}

/// `skeleton` gates the pre-fetch loading paint. Cold opens and thread
/// switches have nothing on screen yet, so the transcript shows the skeleton
/// while history is in flight; background revalidations (the refresh tick's
/// full pass) pass false so the current paint stays up until the fresh
/// history lands — the tick re-runs this on every cycle, and a skeleton
/// there reads as the pane flickering grey.
///
/// `paint` picks that loading paint's scope: "full" (the default — boot and
/// every caller whose first paint must land every pane) or "session" (a
/// thread open, where the skeleton, the clicked row, and the chat chrome are
/// the only pixels that move; the click's settling render covers the rest).
/// One page of a session's persisted history — the newest `limit` rows. Shared by
/// the chat open path's window read and the Bench pane's cell transcript: both
/// want the same rows, only at different depths.
export async function fetchSessionHistory(sessionId, limit = 400) {
  if (!sessionId) return [];
  const page = await gateway(
    `/api/v1/sessions/${encodeURIComponent(sessionId)}/history?limit=${limit}`,
  );
  return Array.isArray(page?.history) ? page.history : [];
}

export async function loadSession({ skeleton = true, paint = "full" } = {}) {
  if (!state.selectedSessionId) {
    state.history = [];
    state.historyTotal = null;
    state.historyWindowSide = "tail";
    state.oxloop = null;
    state.objective = null;
    state.todos = [];
    state.lastRun = null;
    state.runUsageByMessageId = new Map();
    state.goal = null;
    return;
  }
  // Capture the target: a switch mid-load must leave the newer session's
  // state alone (an early return below), and the deferred tail re-checks it
  // before painting.
  const sessionId = state.selectedSessionId;
  if (skeleton) {
    state.historyLoading = true;
    if (paint === "session") requestSessionRender();
    else requestRender();
  }
  try {
    const id = encodeURIComponent(sessionId);
    const [history, oxloop, objective, todos, goal] = await Promise.all([
      // The tail window (W2.2, resized by F-DP-11): first paint carries only
      // the newest HISTORY_WINDOW messages, so open cost is bounded no matter
      // how long the thread is. A short page means the window IS the whole
      // transcript; otherwise the offset comes back with the page and
      // requestOlderHistory() loads the rest on scroll-up.
      gateway(`/api/v1/sessions/${id}/history?limit=${HISTORY_WINDOW}`),
      // detail=false: the open path reads only active_run + runs[0]
      // (status/run_id/error for the busy state and the run banner) — the
      // per-run step/event/approval children are dead weight here and the
      // largest open payload for a long-working session.
      gateway(`/api/v1/sessions/${id}/oxloop?detail=false`),
      gateway(`/api/v1/sessions/${id}/objective`).catch(() => null),
      gateway(`/api/v1/sessions/${id}/todos`).catch(() => null),
      gateway(`/api/v1/sessions/${id}/goal`).catch(() => null),
    ]);
    if (state.selectedSessionId !== sessionId) return;
    void refreshDelegations(sessionId);
    let replaced = true;
    if (state.historyWindowSide === "head" && state.historyOffset > 0) {
      // A refresh of a head window must not jump the reader back to the tail:
      // keep the loaded slice (a head window always starts at the first row)
      // and take only rows up to the newest id the slice ends on.
      const last = state.history?.at(-1);
      const incoming = Array.isArray(history.history) ? history.history : [];
      const position = last ? incoming.findIndex((row) => row.id === last.id) : -1;
      if (position >= 0) state.history = incoming.slice(0, position + 1);
      state.historyWindowSide = "head";
    } else {
      const merged = mergeTailWindow(state.history, history);
      state.history = merged.history;
      replaced = merged.replaced;
      state.historyWindowSide = "tail";
    }
    state.historyTotal = Number.isInteger(history.history_total) ? history.history_total : state.history.length + state.historyOffset;
    if (state.historyWindowSide === "head") {
      // A head window always starts at the transcript's first row, so its
      // unloaded rows are exactly total − loaded.
      state.historyOffset = Math.max(0, state.historyTotal - state.history.length);
    } else if (replaced) {
      state.historyOffset = Number.isInteger(history.history_offset) ? history.history_offset : 0;
    }
    // else: a merged page keeps the old window's first row, so the rows above
    // it cannot change and the previous offset stands — adopting the page's
    // offset here would resurrect unloaded rows the backfill already loaded.
    state.oxloop = oxloop.active_run || oxloop.activeRun || null;
    // A run that is already live gateway-side (the page reloaded mid-run, or
    // the operator switched to a thread with a running task) re-attaches to
    // the re-attach SSE so the live view resumes — no new POST, no duplicate
    // run. No-op when a native stream already owns the session or the run's
    // subscribe already failed (latched per run id).
    attachActiveRun(sessionId);
    // The most recent run (list_agent_runs is ORDER BY started_at DESC). Used
    // by the run-status banner to surface an interrupted / max_iterations /
    // failed run on cold load — otherwise a restarted-gateway death reads as a
    // transcript that just stops mid-task with no explanation.
    state.lastRun = Array.isArray(oxloop.runs) && oxloop.runs.length ? oxloop.runs[0] : null;
    // Durable per-run cost lines, keyed by each run's own answer row (the row
    // its `final_message_id` names). The payload's runs are bounded (20), so this map stays
    // small; a run that produced no answer text carries no message_id and
    // contributes nothing rather than hanging its line on a neighbouring turn.
    state.runUsageByMessageId = new Map(
      (Array.isArray(oxloop.run_usage) ? oxloop.run_usage : [])
        .filter((entry) => entry?.message_id != null && entry.usage)
        .map((entry) => [entry.message_id, entry.usage]),
    );
    // Cold-load the pinned objective + agent todo list so the Progress HUD
    // can render before any streaming activity arrives. During a run the
    // `todos_updated` activity keeps `state.streaming.todos` current; on
    // completion loadSession re-syncs from the persisted source of truth here.
    state.objective = objective?.objective ?? null;
    state.todos = todos?.todos ?? [];
    // Cold-load the goal row (row + latest verification). Arming rides every
    // non-terminal status, not just `active`: a parked goal still re-parks,
    // re-verifies and resumes, so a stream that retired on `paused` would
    // leave the card a stale snapshot of the moment it loaded. A null goal
    // leaves the legacy objective span in the plan strip.
    const goalRow = goal?.goal ?? null;
    if (goalRow) {
      state.goal = {
        sessionId,
        ...goalRow,
        latest_verification: goal?.latest_verification ?? null,
        blocked_by: goal?.blocked_by ?? null,
      };
      if (isLiveGoalStatus(goalRow.status)) subscribeGoalEvents(sessionId);
    } else {
      state.goal = null;
    }
    // Wave 1 carried everything the transcript renders — paint it now
    // instead of waiting for the hydration tail. The chat-scoped render
    // covers transcript + composer + header; pills settle via their own
    // scoped render when the deferred mirrors land.
    requestChatRender();
    // Critical hydration (feedback thumbs, the plan-mode composer toggle,
    // approval recovery) as ONE parallel wave — these were nine serial
    // round trips, each independent, so the open path paid the sum instead
    // of the max. A failure in any of them leaves that mirror as-is.
    await Promise.allSettled([
      hydrateFeedback(sessionId),
      // Plan mode is a composer-level toggle (not a modal setting), so it
      // rides the critical wave rather than lazy modal open.
      hydrateOverride("planMode", sessionId, getPlanMode),
      recoverApprovals(sessionId),
    ]);
    if (state.selectedSessionId !== sessionId) return;
  } finally {
    if (state.selectedSessionId === sessionId) {
      state.historyLoading = false;
    }
  }
  deferPillHydration(sessionId);
  // Older pages load on demand: the reader scrolling the transcript toward
  // its top fetches the next page (render/chat.js scroll hook →
  // requestOlderHistory). Nothing here walks the thread in the background —
  // an eager backfill re-rendered the whole transcript moments after every
  // open, and its cost grew with thread length exactly like the first paint
  // it was meant to relieve.
}

/// Page and jump sizes are bounded: navigation should never make the view's
/// cost grow with transcript length.
const HISTORY_WINDOW = 40;
export const NEAR_TOP_PX = 600;
let olderPagePromise = null;
let newerPagePromise = null;

export async function loadHistoryHead(sessionId) {
  if (!sessionId) return null;
  const id = encodeURIComponent(sessionId);
  return gateway(`/api/v1/sessions/${id}/history?limit=${HISTORY_WINDOW}&oldest_first=true`);
}

/// The tail window, for jump-to-latest out of a head window: one bounded
/// fetch that swaps the whole window (mirror of loadHistoryHead) instead of
/// chaining a page per scroll event across the unloaded middle.
export async function loadHistoryTail(sessionId) {
  if (!sessionId) return null;
  const id = encodeURIComponent(sessionId);
  return gateway(`/api/v1/sessions/${id}/history?limit=${HISTORY_WINDOW}`);
}

/// How far back a click-triggered tail re-read reaches. The scroll window is
/// 40 rows, but a live turn can spend that in a handful of tool calls, and the
/// row being clicked is the call that just ran — so this read is deeper than a
/// repaint's, and still one bounded page.
const CLICK_TAIL_WINDOW = HISTORY_WINDOW * 5;

/// Re-read the newest rows and fold them into the loaded transcript, without
/// the full loadSession round trip. Returns whether the window took the page.
///
/// The transcript is the store for what a tool call changed (each result's
/// `data.file_diffs`), and the run persists every result as the call lands —
/// but the client reloads history only at run boundaries, so mid-run the live
/// rows carry no result and `state.history` is still the pre-run window. A
/// click that needs that row (a patch chip asking for the change it made) asks
/// for it here; a head window, where the operator is reading the thread's
/// start, is left alone. Callers paint.
let tailRefresh = null;
export function refreshHistoryTail() {
  const sessionId = state.selectedSessionId;
  if (!sessionId) return Promise.resolve(false);
  // A head window is the operator reading the thread's start: a tail page
  // would swap the window out from under them, so do not even ask for it.
  if (state.historyWindowSide === "head" && state.historyOffset > 0) return Promise.resolve(false);
  if (tailRefresh) return tailRefresh;
  tailRefresh = (async () => {
    let page;
    try {
      page = await gateway(
        `/api/v1/sessions/${encodeURIComponent(sessionId)}/history?limit=${CLICK_TAIL_WINDOW}`,
      );
    } catch {
      return false;
    }
    // A thread switch or a dead page mid-read: nothing to fold in.
    if (!page || state.selectedSessionId !== sessionId) return false;
    if (!Array.isArray(page.history) || !page.history.length) return false;
    if (state.historyWindowSide === "head" && state.historyOffset > 0) return false;
    const merged = mergeTailWindow(state.history, page);
    state.history = merged.history;
    state.historyWindowSide = "tail";
    if (Number.isInteger(page.history_total)) state.historyTotal = page.history_total;
    // A page that continues the window keeps the rows above it, so their count
    // — the offset — cannot have changed.
    if (merged.replaced && Number.isInteger(page.history_offset)) {
      state.historyOffset = page.history_offset;
    }
    return true;
  })().finally(() => { tailRefresh = null; });
  return tailRefresh;
}

export function requestOlderHistory({ limit = HISTORY_WINDOW, paint = true } = {}) {
  if (olderPagePromise) return olderPagePromise;
  olderPagePromise = loadOlderPage({ limit, paint }).finally(() => { olderPagePromise = null; });
  return olderPagePromise;
}

async function loadOlderPage({ limit = HISTORY_WINDOW, paint = true } = {}) {
  const sessionId = state.selectedSessionId;
  if (!sessionId || state.historyWindowSide !== "tail" || !(state.historyOffset > 0)) return;
  const oldest = state.history?.[0];
  if (!Number.isInteger(oldest?.id)) return;
  try {
    const loaded = state.history;
    const page = await gateway(`/api/v1/sessions/${encodeURIComponent(sessionId)}/history?limit=${limit}&before_id=${oldest.id}`);
    if (state.selectedSessionId !== sessionId || state.history !== loaded) return;
    const older = Array.isArray(page?.history) ? page.history : [];
    if (!older.length) return;
    // The prepend lands entirely ABOVE the viewport: render/chat.js measures
    // the seam block (the oldest row already on screen) around its next patch
    // and writes the scroll offset back, so the rows the operator is reading
    // stay put — mid-gesture included, which is the reading anchor's own
    // hold-off window.
    state.pendingHistoryPrepend = true;
    state.history = older.concat(state.history);
    state.historyOffset = Number.isInteger(page.history_offset) ? page.history_offset : state.historyOffset - older.length;
    if (paint) requestChatRender();
  } catch (error) {
    console.warn("[oxagent] older-history page failed:", error);
  }
}

export function requestNewerHistory({ limit = HISTORY_WINDOW, paint = true } = {}) {
  if (newerPagePromise) return newerPagePromise;
  newerPagePromise = loadNewerPage({ limit, paint }).finally(() => { newerPagePromise = null; });
  return newerPagePromise;
}

async function loadNewerPage({ limit = HISTORY_WINDOW, paint = true } = {}) {
  const sessionId = state.selectedSessionId;
  if (!sessionId || state.historyWindowSide !== "head" || !(state.historyOffset > 0)) return;
  const newest = state.history?.at(-1);
  if (!Number.isInteger(newest?.id)) return;
  try {
    const loaded = state.history;
    const page = await gateway(`/api/v1/sessions/${encodeURIComponent(sessionId)}/history?limit=${limit}&after_id=${newest.id}&oldest_first=true`);
    if (state.selectedSessionId !== sessionId || state.history !== loaded) return;
    const newer = Array.isArray(page?.history) ? page.history : [];
    if (!newer.length) { state.historyOffset = 0; state.historyWindowSide = "tail"; return; }
    state.history = state.history.concat(newer);
    state.historyOffset = Math.max(0, state.historyOffset - newer.length);
    if (state.historyOffset === 0) state.historyWindowSide = "tail";
    if (paint) requestChatRender();
  } catch (error) {
    console.warn("[oxagent] newer-history page failed:", error);
  }
}



/// Fetch the per-section context-usage breakdown for the selected session
/// (GET /api/v1/sessions/:id/context — a chars/4 estimate over the assembled
/// prompt, no LLM call). On-demand: the header meter is driven by the live
/// `context_pressure` activity, but the category breakdown is fetched fresh
/// when the operator clicks the meter to open the donut panel.
export async function getContext(sessionId) {
  if (!sessionId) return null;
  const id = encodeURIComponent(sessionId);
  return gateway(`/api/v1/sessions/${id}/context`);
}

/// Fetch cumulative session usage (GET /api/v1/sessions/:id/stats — run count,
/// prompt/completion token totals, tool-call count, per-model and per-status
/// breakdowns). Pure DB aggregation, no LLM call. The gateway sibling of the
/// `/stats` slash command. `stats` is `null` when the session has no runs.
export async function getSessionStats(sessionId) {
  if (!sessionId) return null;
  const id = encodeURIComponent(sessionId);
  return gateway(`/api/v1/sessions/${id}/stats`);
}

/// List the session workspace's shadow-git checkpoints (GET
/// /api/v1/sessions/:id/checkpoints): hash + commit subject, newest first. The
/// baseline root commit is always present, so a never-snapshotted session
/// returns ≥1 entry. The desktop sibling of `oxagent sessions checkpoints`.
export async function getCheckpoints(sessionId) {
  if (!sessionId) return null;
  const id = encodeURIComponent(sessionId);
  return gateway(`/api/v1/sessions/${id}/checkpoints`);
}

/// Diff the session workspace against one checkpoint (GET
/// /api/v1/sessions/:id/checkpoints/:hash/diff) — what a restore to it would
/// change. Returns `{ hash, diff }`; the desktop sibling of the CLI `/diff`,
/// one hash per checkpoint row.
export async function getCheckpointDiff(sessionId, hash) {
  if (!sessionId || !hash) return null;
  const id = encodeURIComponent(sessionId);
  return gateway(`/api/v1/sessions/${id}/checkpoints/${encodeURIComponent(hash)}/diff`);
}

/// Search message content across sessions (GET /api/v1/sessions/search) — the
/// sidebar filter matches title/metadata only, so this finds what was *said*.
/// Returns `{ query, hits: [{session_id, title, role, snippet, timestamp}], count }`.
export async function searchMessages(query, limit = 20) {
  return gateway(`/api/v1/sessions/search?q=${encodeURIComponent(query)}&limit=${limit}`);
}

/// The text of a session's most recent user message, or null when the bounded
/// backward scan finds none.
///
/// The Command Center's Retry re-sends this. It reads the DURABLE transcript
/// rather than `state.lastUserMessageBySession` (the in-memory capture of what
/// THIS client sent): a run that ended in another client, or before the app
/// last restarted, has no in-memory capture at all, and a retry keyed on one
/// would be a button that silently does nothing. Text only — attachments are
/// not replayed, matching the thread banner's Retry.
///
/// One tail page is not enough: a long-horizon run buries the operator's
/// message under its own assistant/tool rows, so the newest-20 read finds no
/// user row and Retry reports "nothing to re-send" on a thread that plainly
/// has one. The read pages backward with the route's `limit` + `before_id`
/// cursor until a user turn lands, a short page arrives (the transcript's
/// start), or the page bound is hit — the caller falls back to a continue
/// nudge on null instead of refusing to send.
export async function lastUserMessageFor(sessionId) {
  if (!sessionId) return null;
  const id = encodeURIComponent(sessionId);
  const PAGE_SIZE = 100;
  const MAX_PAGES = 10;
  let beforeId = null;
  for (let page = 0; page < MAX_PAGES; page += 1) {
    const cursor = beforeId == null ? "" : `&before_id=${beforeId}`;
    const response = await gateway(`/api/v1/sessions/${id}/history?limit=${PAGE_SIZE}${cursor}`);
    const rows = Array.isArray(response?.history) ? response.history : [];
    for (let index = rows.length - 1; index >= 0; index -= 1) {
      const row = rows[index];
      if (row?.role !== "user") continue;
      const text = String(row.content || "").trim();
      if (text) return text;
    }
    if (rows.length < PAGE_SIZE) break;
    const oldest = rows[0]?.id;
    if (oldest == null) break;
    beforeId = oldest;
  }
  return null;
}

/// The session's message feedback (GET /api/v1/sessions/:id/feedback) — the
/// hydration read for the transcript thumbs. Returns
/// `{ session_id, feedback: [{message_id, rating, note?, created_at, updated_at}] }`,
/// oldest first. Best-effort in the caller (a stale/no gateway must not block
/// history rendering).
export async function getSessionFeedback(sessionId) {
  const id = encodeURIComponent(sessionId);
  return gateway(`/api/v1/sessions/${id}/feedback`);
}

/// The session's effective temperature (GET .../temperature): the per-session
/// override (null when unset) plus the configured default. The composer
/// temperature pill's read — one lightweight GET per session load, the same
/// route the Session Settings modal's temperature row uses.
export async function getTemperature(sessionId) {
  if (!sessionId) return { value: null, default: null };
  const id = encodeURIComponent(sessionId);
  const res = await gateway(`/api/v1/sessions/${id}/temperature`);
  return { value: res.temperature ?? null, default: res.default ?? null };
}

/// The session's autonomous flag (GET .../autonomous): whether the dispatch
/// ladder may reorder for provider health and demote a tripped primary, plus
/// the `work` block that decides whether arming it actually keeps the session
/// working — the work driver needs a goal to plan from and an open item to
/// work, so an armed session with neither launches nothing. One lightweight
/// GET per session load; the composer's Autonomous pill is its write surface
/// (PATCH, same route).
export async function getAutonomous(sessionId) {
  if (!sessionId) return { value: false, work: null };
  const id = encodeURIComponent(sessionId);
  const res = await gateway(`/api/v1/sessions/${id}/autonomous`);
  return { value: !!res.autonomous, work: res.work ?? null };
}

export async function setAutonomous(sessionId, autonomous) {
  if (!sessionId) return null;
  const id = encodeURIComponent(sessionId);
  return gateway(`/api/v1/sessions/${id}/autonomous`, {
    method: "PATCH",
    body: { autonomous },
  });
}

/// The session's failover roster (GET .../roster): the ordered profile names
/// an autonomous session dispatches through instead of the selected profile's
/// configured fallback chain. null (unset) = use the configured chain.
export async function getRoster(sessionId) {
  if (!sessionId) return { value: null };
  const id = encodeURIComponent(sessionId);
  const res = await gateway(`/api/v1/sessions/${id}/roster`);
  return { value: Array.isArray(res.roster) ? res.roster : null };
}

export async function setRoster(sessionId, roster) {
  if (!sessionId) return null;
  const id = encodeURIComponent(sessionId);
  return gateway(`/api/v1/sessions/${id}/roster`, {
    method: "PATCH",
    body: { roster: roster ?? null },
  });
}

/// Per-session reasoning-effort override for the composer's thinking picker
/// (GET reasoning-effort; same { value, default } shape as getTemperature).
export async function getReasoningEffort(sessionId) {
  if (!sessionId) return { value: null, default: null };
  const id = encodeURIComponent(sessionId);
  const res = await gateway(`/api/v1/sessions/${id}/reasoning-effort`);
  return { value: res.reasoning_effort ?? null, default: res.default ?? null };
}

/// Rate one assistant message (PUT .../messages/:message_id/feedback).
/// `note` omitted/empty clears a stored note; re-rating preserves the
/// original `created_at`. Returns `{ session_id, feedback }`.
export async function putMessageFeedback(sessionId, messageId, rating, note) {
  const id = encodeURIComponent(sessionId);
  const body = { rating };
  if (note !== undefined) body.note = note;
  // `gateway` stringifies the body itself (gatewayText JSON.stringifies).
  return gateway(`/api/v1/sessions/${id}/messages/${messageId}/feedback`, {
    method: "PUT",
    body,
  });
}

/// Remove one feedback row (DELETE .../messages/:message_id/feedback). Absent
/// rows are a no-op success server-side.
export async function deleteMessageFeedback(sessionId, messageId) {
  const id = encodeURIComponent(sessionId);
  return gateway(`/api/v1/sessions/${id}/messages/${messageId}/feedback`, {
    method: "DELETE",
    body: null,
  });
}

/// The session's `/feedback <text>` entries (GET .../session-feedback) —
/// newest first, `{ session_id, feedback: [{id, text, created_at}] }`. The
/// desktop Feedback modal's read.
export async function getSessionFeedbackEntries(sessionId) {
  const id = encodeURIComponent(sessionId);
  return gateway(`/api/v1/sessions/${id}/session-feedback`);
}

/// Add a guidance entry (POST /api/v1/sessions/:id/guidance) — the model's
/// brief renders it on future turns.
export async function addSessionGuidance(sessionId, { name, guidance, tags = [] }) {
  const id = encodeURIComponent(sessionId);
  return gateway(`/api/v1/sessions/${id}/guidance`, {
    method: "POST",
    body: { name, guidance, tags },
  });
}

/// The session's guidance entries (GET /api/v1/sessions/:id/guidance) —
/// `{ session_id, guidance: [{id, name, guidance, tags?}] }`.
export async function getSessionGuidance(sessionId) {
  const id = encodeURIComponent(sessionId);
  return gateway(`/api/v1/sessions/${id}/guidance`);
}

/// The session's "always allow" command-prefix grants (GET
/// .../approved-prefixes) — `{ session_id, prefixes: string[], count }`.
export async function getApprovedPrefixes(sessionId) {
  const id = encodeURIComponent(sessionId);
  return gateway(`/api/v1/sessions/${id}/approved-prefixes`);
}

/// Clear every always-allow grant for the session (DELETE
/// .../approved-prefixes). Absent grants are a no-op success.
export async function clearApprovedPrefixes(sessionId) {
  const id = encodeURIComponent(sessionId);
  return gateway(`/api/v1/sessions/${id}/approved-prefixes`, { method: "DELETE", body: null });
}

/// The session's system-prompt override (GET /api/v1/sessions/:id/system-prompt) —
/// `{ session_id, system_prompt: string|null, metadata_key }`. `null` = no
/// override (the agent's configured prompt applies).
export async function getSessionSystemPrompt(sessionId) {
  const id = encodeURIComponent(sessionId);
  return gateway(`/api/v1/sessions/${id}/system-prompt`);
}

/// Set or clear the per-session system-prompt override (PATCH
/// .../system-prompt). `null` clears it; the runner picks the change up on
/// the next turn.
export async function setSessionSystemPrompt(sessionId, systemPrompt) {
  const id = encodeURIComponent(sessionId);
  return gateway(`/api/v1/sessions/${id}/system-prompt`, {
    method: "PATCH",
    body: { system_prompt: systemPrompt },
  });
}

/* ─── Benchmark mode (the "Bench" composer pill) ───
 *
 * The mode is a system-prompt layer, not a dispatch path: ON pins the seeded
 * `benchmark-engineer` preset body as the session override (the same write
 * the System Prompt modal makes), OFF clears it — but only when the override
 * still IS the preset body. Both safety rules mirror `/benchmark-mode`
 * (runtime::slash): a custom override is never silently replaced (the toggle
 * confirms first) and never silently destroyed (off is a string-equality
 * clear). The pill's active state is hydrated by the same equality.
 */

const BENCHMARK_PRESET_ID = "benchmark-engineer";

/// Resolve the seeded preset body from the prompt catalog, loading the
/// catalog lazily (it is otherwise fetched only when the Providers modal
/// opens). Null when the preset is missing — callers surface the error.
/// The miss path force-refetches once before giving up: a cached list
/// (an empty array included — it is truthy) fetched from a since-replaced
/// gateway must not poison every later toggle, so a miss reads the gateway's
/// live catalog before declaring the preset gone.
async function benchmarkPresetBody() {
  let presets = state.promptPresets || await loadPromptPresets();
  let body = (presets || []).find((p) => p.id === BENCHMARK_PRESET_ID)?.body || null;
  if (!body) {
    presets = await loadPromptPresets();
    body = (presets || []).find((p) => p.id === BENCHMARK_PRESET_ID)?.body || null;
  }
  return body;
}

/// The session's current system-prompt override body (null when none) — the
/// toggle's "don't silently clobber a custom prompt" probe.
export async function currentSystemPromptOverride(sessionId) {
  const override = await getSessionSystemPrompt(sessionId);
  return override?.system_prompt || null;
}

/// Hydrate the benchmark-mode mirror: on iff the override body equals the
/// seeded preset body. Best-effort like the plan-mode hydration beside it —
/// a fetch failure leaves the mirror at its last known value. Never throws.
export async function hydrateBenchmarkMode(sessionId) {
  if (!sessionId) return;
  try {
    const [override, body] = await Promise.all([
      getSessionSystemPrompt(sessionId),
      benchmarkPresetBody().catch(() => null),
    ]);
    if (!state.benchmarkMode) state.benchmarkMode = {};
    state.benchmarkMode[sessionId] = Boolean(body) && override?.system_prompt === body;
  } catch {
    /* leave existing mirror */
  }
}

/// Turn benchmark mode ON: pin the seeded preset body as the session's
/// system-prompt override. The caller is responsible for the custom-override
/// confirm (see the toggle handler) — this writes unconditionally, the
/// desktop equivalent of an explicit `/benchmark-mode on`.
export async function enableBenchmarkMode(sessionId) {
  const body = await benchmarkPresetBody();
  if (!body) {
    throw new Error(`The ${BENCHMARK_PRESET_ID} preset is missing from the prompt catalog — the gateway may be stale or pointed at an older build; restart it (cargo build --release -p oxagent && gateway start), re-run npm run prepare:gateway for the desktop app, and check the gateway URL.`);
  }
  await setSessionSystemPrompt(sessionId, body);
  return body;
}

const benchPriorKey = (sessionId) => `oxagent.benchPrior.${sessionId}`;

/// Snapshot the operator's custom system-prompt override just before Bench
/// mode replaces it, so turning Bench off restores the session to where it
/// was instead of leaving it prompt-less. localStorage keeps the snapshot
/// across app restarts (the override itself lives server-side).
export function snapshotBenchPrior(sessionId, body) {
  try {
    localStorage.setItem(benchPriorKey(sessionId), body);
  } catch {
    /* storage unavailable — fall back to clear-on-disable */
  }
}

/// Drop a stale snapshot (fresh enable over no override — nothing to restore).
export function clearBenchPrior(sessionId) {
  try {
    localStorage.removeItem(benchPriorKey(sessionId));
  } catch {
    /* ignore */
  }
}

function readBenchPrior(sessionId) {
  try {
    return localStorage.getItem(benchPriorKey(sessionId));
  } catch {
    return null;
  }
}

/// Turn benchmark mode OFF: the override is only touched when it is still the
/// preset body (string-equality). A foreign override that appeared from
/// another surface (the System Prompt modal, the CLI) is left untouched.
/// When Bench mode was enabled over a custom prompt, the snapshotted body is
/// restored instead of clearing; otherwise the override clears to none.
/// Returns true when the override was cleared or restored, false when there
/// was nothing safe to touch (the caller re-hydrates in that case).
export async function disableBenchmarkMode(sessionId) {
  const [override, body] = await Promise.all([
    getSessionSystemPrompt(sessionId).catch(() => null),
    benchmarkPresetBody().catch(() => null),
  ]);
  if (!body || override?.system_prompt !== body) return false;
  const prior = readBenchPrior(sessionId);
  if (prior !== null) {
    await setSessionSystemPrompt(sessionId, prior);
    clearBenchPrior(sessionId);
  } else {
    await setSessionSystemPrompt(sessionId, null);
  }
  return true;
}

/// Remove one session-feedback entry (DELETE .../session-feedback/:id).
export async function deleteSessionFeedbackEntry(sessionId, feedbackId) {
  const id = encodeURIComponent(sessionId);
  return gateway(`/api/v1/sessions/${id}/session-feedback/${encodeURIComponent(feedbackId)}`, {
    method: "DELETE",
    body: null,
  });
}

/// Rewind the session workspace to a checkpoint commit (POST
/// /api/v1/sessions/:id/checkpoints/restore). Destructive by design — reverts
/// modified files, resurrects deleted ones, and removes untracked files created
/// after the snapshot. Returns `{ snapshot, reverted: [...] }`. The desktop
/// sibling of `oxagent sessions checkpoint-restore`.
export async function restoreCheckpoint(sessionId, hash) {
  if (!sessionId) return null;
  const id = encodeURIComponent(sessionId);
  return gateway(`/api/v1/sessions/${id}/checkpoints/restore`, {    method: "POST",
    body: { hash },
  });
}

/// Truncate the session transcript only (POST /api/v1/sessions/:id/clear) —
/// goal, settings, and work state survive. Returns `{ cleared, message }`. The
/// desktop sibling of the `/clear` slash command.
export async function clearSession(sessionId) {
  if (!sessionId) return null;
  const id = encodeURIComponent(sessionId);
  return gateway(`/api/v1/sessions/${id}/clear`, { method: "POST" });
}

/// Read the session workspace's project-memory file (GET
/// /api/v1/sessions/:id/memory): the model-curated `<workspace>/.oxagent/
/// project-memory.md`, injected into every context build. Returns
/// `{ content }` (content is a string, possibly empty when none is set). The
/// desktop sibling of `oxagent sessions memory`.
export async function getProjectMemory(sessionId) {
  if (!sessionId) return null;
  const id = encodeURIComponent(sessionId);
  return gateway(`/api/v1/sessions/${id}/memory`);
}

/// List the session's Big-Brain consults (GET /api/v1/sessions/:id/consults):
/// answer, profile, cost, status — newest first. Returns
/// `{ session_id, consults: [...], turn_budget }`. The desktop sibling of
/// `oxagent sessions consults` and the `/consult` slash read.
export async function getSessionConsults(sessionId) {
  if (!sessionId) return null;
  const id = encodeURIComponent(sessionId);
  return gateway(`/api/v1/sessions/${id}/consults`);
}

// Keep the roster off the transcript's first-paint path. An opener and a
// concurrent thread load can share a read without starting duplicate requests.
const delegationReads = new Map();
export function refreshDelegations(sessionId) {
  if (!sessionId) return Promise.resolve();
  if (delegationReads.has(sessionId)) return delegationReads.get(sessionId);
  const loads = state.delegationLoads ||= Object.create(null);
  loads[sessionId] = "loading";
  const load = gateway(`/api/v1/sessions/${encodeURIComponent(sessionId)}/delegations`)
    .then((body) => {
      hydrateChatSubagents(sessionId, body.children);
      delete loads[sessionId];
    })
    .catch(() => { loads[sessionId] = "error"; })
    .finally(() => {
      delegationReads.delete(sessionId);
      if (state.selectedSessionId === sessionId && state.floatWindows?.swarm?.open) requestRender();
    });
  delegationReads.set(sessionId, load);
  return load;
}

/// Scheduled background tasks (GET /api/v1/sessions/:id/schedules): recurring
/// cron prompts that fire into the session's checklist or inbox. Returns
/// `{ session_id, schedules: [...] }`. The gateway routes were the only
/// Surface — the desktop sibling renders them for the first time.
export async function getSessionSchedules(sessionId) {
  if (!sessionId) return null;
  return gateway(`/api/v1/sessions/${encodeURIComponent(sessionId)}/schedules`);
}

/// Export a session as one JSON document (session metadata + full message
/// transcript — GET /api/v1/sessions/:id/export). Returns the raw text so the
/// caller can save it as a file; the response is an attachment download.
export async function exportSession(sessionId) {
  if (!sessionId) return null;
  return gateway(`/api/v1/sessions/${encodeURIComponent(sessionId)}/export`, { raw: true });
}

/// Mid-run steering: POST /message with
/// delivery "inject" while a run is active — the message is appended to the
/// transcript for the active run's next iteration boundary. Text-only.
export async function sendSteer(sessionId, message) {
  return gateway(`/api/v1/sessions/${encodeURIComponent(sessionId)}/message`, {
    method: "POST",
    body: { message, delivery: "inject" },
  });
}

/// Light active-run read (GET /oxloop?detail=false): returns the session's
/// active run record, or null when nothing is in flight. The interrupt path
/// polls this — the cancel POST requests the stop but returns before the run
/// finalizes, and a fresh send that beats the clear bounces off the
/// one-active-run guard.
export async function getActiveRun(sessionId) {
  if (!sessionId) return null;
  const oxloop = await gateway(`/api/v1/sessions/${encodeURIComponent(sessionId)}/oxloop?detail=false`);
  return oxloop?.active_run ?? oxloop?.activeRun ?? null;
}

/// The in-flight turn's own text (GET /oxloop/live): the accumulated reasoning
/// and answer of the active model call, plus how old the reported phase is.
///
/// Token deltas are transient — nothing persists them and the re-attach stream
/// cannot replay them — so this is the only way a client that joins a run
/// mid-turn can paint what already streamed instead of waiting for the next
/// token, and the first delta it does get carries only a bounded prefix (the
/// text then appears to start mid-stream). Gateway memory only: `null` when the
/// session has no live turn.
export async function fetchLiveTurn(sessionId) {
  if (!sessionId) return null;
  const live = await gateway(`/api/v1/sessions/${encodeURIComponent(sessionId)}/oxloop/live`);
  return live?.active ? live : null;
}

/// Create a schedule (POST /api/v1/sessions/:id/schedules). `body` = the
/// `SessionScheduleRequest` shape: `{ title, prompt, schedule, delivery }` —
/// `schedule` is a 5-field cron expression, `delivery` is "task" (adds a
/// checklist item) or "inbox" (delivers to the session inbox). Returns
/// `{ session_id, schedule, schedules }`.
export async function createSessionSchedule(sessionId, body) {
  return gateway(`/api/v1/sessions/${encodeURIComponent(sessionId)}/schedules`, { method: "POST", body });
}

/// Update a schedule (PATCH /api/v1/sessions/:id/schedules/:schedule_id).
/// All fields optional — the enable/disable toggle sends `{ enabled }`.
export async function updateSessionSchedule(sessionId, scheduleId, body) {
  return gateway(
    `/api/v1/sessions/${encodeURIComponent(sessionId)}/schedules/${encodeURIComponent(scheduleId)}`,
    { method: "PATCH", body },
  );
}

/// Delete a schedule (DELETE /api/v1/sessions/:id/schedules/:schedule_id).
/// Returns `{ session_id, schedule_id, deleted, schedules }`.
export async function deleteSessionSchedule(sessionId, scheduleId) {
  return gateway(
    `/api/v1/sessions/${encodeURIComponent(sessionId)}/schedules/${encodeURIComponent(scheduleId)}`,
    { method: "DELETE" },
  );
}

/// The session's work state (GET /api/v1/sessions/:id/work): goal, checklist,
/// inbox, guidance, scheduled tasks. Returns `{ session_id, work }` — the
/// desktop Inbox modal reads `work.inbox`.
export async function getSessionWork(sessionId) {
  if (!sessionId) return null;
  return gateway(`/api/v1/sessions/${encodeURIComponent(sessionId)}/work`);
}

/// Dismiss an inbox item (DELETE /api/v1/sessions/:id/inbox/:item_id).
/// Returns `{ session_id, item_id, deleted, inbox }` — the surviving list.
export async function deleteInboxItem(sessionId, itemId) {
  return gateway(
    `/api/v1/sessions/${encodeURIComponent(sessionId)}/inbox/${encodeURIComponent(itemId)}`,
    { method: "DELETE" },
  );
}

/// Re-arm a parked inbox item (POST /api/v1/sessions/:id/inbox/:item_id/retry):
/// the queue's `failed` state is terminal until the operator says otherwise, and
/// this is the say-so — it clears the spent retry budget and wakes the session's
/// waiter, so the message launches on the next idle window.
export async function retryInboxItem(sessionId, itemId) {
  return gateway(
    `/api/v1/sessions/${encodeURIComponent(sessionId)}/inbox/${encodeURIComponent(itemId)}/retry`,
    { method: "POST" },
  );
}

/// Rewrite the project-memory file (PUT /api/v1/sessions/:id/memory,
/// body `{ content }`). The operator seeds or corrects what the model remembers.
/// The desktop sibling of seeding memory via the CLI. Returns `{ written: true }`.
export async function setProjectMemory(sessionId, content) {
  if (!sessionId) return null;
  const id = encodeURIComponent(sessionId);
  return gateway(`/api/v1/sessions/${id}/memory`, {
    method: "PUT",
    body: { content },
  });
}

/// Remove the project-memory file (DELETE /api/v1/sessions/:id/memory). Returns
/// `{ removed }` (true when a file existed and was deleted). The desktop sibling
/// of `oxagent sessions memory-clear`.
export async function clearProjectMemory(sessionId) {
  if (!sessionId) return null;
  const id = encodeURIComponent(sessionId);
  return gateway(`/api/v1/sessions/${id}/memory`, { method: "DELETE" });
}

/// Fetch all per-session generation-settings overrides + their configured
/// defaults (one GET per setting — temperature, send_reasoning_in_history,
/// compact_mode, max_history_window, max_tool_output_chars). Returns a map
/// keyed by field name: { field: { value, default } }. Used by the Session
/// Settings modal on open. Each endpoint returns null value when no override.
export async function getSessionSettings(sessionId) {
  if (!sessionId) return {};
  const id = encodeURIComponent(sessionId);
  const fields = [
    "temperature",
    "send-reasoning",
    "compact-mode",
    "max-history-window",
    "max-tool-output-chars",
    "recovery-profile",
    "approval-policy",
    "sandbox",
    "loop-posture",
  ];
  const responses = await Promise.all(
    fields.map((route) => gateway(`/api/v1/sessions/${id}/${route}`).catch(() => null))
  );
  // Map the route slug → the field name used by the modal.
  const keyFor = {
    "send-reasoning": "send_reasoning_in_history",
    "compact-mode": "compact_mode",
    "max-history-window": "max_history_window",
    "max-tool-output-chars": "max_tool_output_chars",
    temperature: "temperature",
    "recovery-profile": "recovery_profile",
    "approval-policy": "approval_policy",
    sandbox: "sandbox_mode",
    "loop-posture": "loop_posture",
  };
  // Most endpoints return { <field>: value, default } generically. A few return
  // a different shape and need an explicit value/default extractor.
  const extractors = {
    recovery_profile: (res) => ({ value: res.value ?? null, default: res.default ?? null }),
    approval_policy: (res) => ({
      value: res.approval_policy ?? null,
      default: res.configured_approval_policy ?? null,
    }),
    sandbox_mode: (res) => ({
      value: res.sandbox_mode ?? null,
      default: res.configured_sandbox_mode ?? null,
    }),
    loop_posture: (res) => ({
      value: res.loop_posture ?? null,
      default: res.configured_loop_posture ?? null,
    }),
  };
  const out = {};
  fields.forEach((route, idx) => {
    const res = responses[idx];
    if (!res) return;
    const key = keyFor[route];
    out[key] = extractors[key]
      ? extractors[key](res)
      : { value: res[key] ?? null, default: res.default ?? null };
  });
  return out;
}

/// PATCH a single per-session setting. `field` is the modal field name; `value`
/// is the new override (null/undefined clears it → fall back to provider default).
/// Returns the gateway response { current, previous }.
export async function patchSessionSetting(sessionId, field, value) {
  if (!sessionId) return null;
  const id = encodeURIComponent(sessionId);
  const routeFor = {
    send_reasoning_in_history: "send-reasoning",
    compact_mode: "compact-mode",
    max_history_window: "max-history-window",
    max_tool_output_chars: "max-tool-output-chars",
    temperature: "temperature",
    reasoning_effort: "reasoning-effort",
    recovery_profile: "recovery-profile",
    approval_policy: "approval-policy",
    sandbox_mode: "sandbox",
    loop_posture: "loop-posture",
  };
  const route = routeFor[field];
  if (!route) throw new Error(`unknown session setting: ${field}`);
  const selected = value === undefined ? null : value;
  const body = field === "recovery_profile"
    ? { profile: selected }
    : { [field]: selected };
  return gateway(`/api/v1/sessions/${id}/${route}`, { method: "PATCH", body });
}

/// Derive the Full Access state from the settings entries the session-settings
/// GETs return. Full Access is the COMPOSED state — the effective
/// approval-policy is "unattended" AND the effective sandbox-mode is
/// "full-access" — never a stored mode flag, so this derivation is the single
/// read for the pill and the modal. Pure; exported for tests.
export function deriveFullAccess(settings) {
  const effective = (entry) => {
    if (!entry || typeof entry !== "object") return entry ?? null;
    const override = "value" in entry ? entry.value : null;
    return override ?? entry.default ?? null;
  };
  return (
    effective(settings?.approval_policy) === "unattended" &&
    effective(settings?.sandbox_mode) === "full-access"
  );
}

/// Fetch just the two dials that compose Full Access
/// (GET …/approval-policy + GET …/sandbox) and derive the mode from the
/// effective pair. Throws when either GET fails so the hydration caller can
/// keep its previous mirror instead of wrongly clearing the pill.
/// Compose the Session-Settings Full Access pair from the two per-session
/// override reads. Pure — shared by the two-GET `getFullAccessState` and the
/// session-open hydration, which already holds the approval-policy body (one
/// fetch feeds both the permission pill and the Full Access mirror).
export function composeFullAccessSettings(approval, sandbox) {
  return {
    approval_policy: {
      value: approval.approval_policy ?? null,
      default: approval.configured_approval_policy ?? null,
    },
    sandbox_mode: {
      value: sandbox.sandbox_mode ?? null,
      default: sandbox.configured_sandbox_mode ?? null,
    },
  };
}

export async function getFullAccessState(sessionId) {
  if (!sessionId) return { settings: {}, active: false };
  const id = encodeURIComponent(sessionId);
  const [approval, sandbox] = await Promise.all([
    gateway(`/api/v1/sessions/${id}/approval-policy`),
    gateway(`/api/v1/sessions/${id}/sandbox`),
  ]);
  const settings = composeFullAccessSettings(approval, sandbox);
  return { settings, active: deriveFullAccess(settings) };
}

/// Enable or disable Full Access: write both per-session overrides through the
/// same PATCH routes the Session Settings selects use. Enable stamps
/// `unattended` + `full-access`; disable clears both, so the cascade restores
/// the configured defaults (no memory of previous values). Returns both PATCH
/// responses.
export async function setFullAccess(sessionId, enable) {
  return Promise.all([
    patchSessionSetting(sessionId, "approval_policy", enable ? "unattended" : null),
    patchSessionSetting(sessionId, "sandbox_mode", enable ? "full-access" : null),
  ]);
}

/// The operator's new-thread Full Access default (Settings → Advanced), applied
/// to a thread the app just created. `setFullAccess` is the write — the same
/// pair of PATCH routes the composer pill uses, so there is no third write path
/// and no stored mode — and `hydrateAccessMirrors` re-derives the pill from the
/// server afterwards, so the thread opens already showing what it will run.
/// Returns false when the default is off (nothing is written). Throws on a
/// failed PATCH; the caller names it, because the thread itself already exists.
export async function armNewThreadFullAccess(sessionId) {
  if (!state.fullAccessDefault || !sessionId) return false;
  await setFullAccess(sessionId, true);
  await hydrateAccessMirrors(sessionId);
  return true;
}

export async function loadSupporting() {
  const [benchmarks, authoring, skillsResult] = await Promise.all([
    // Isolate the benchmark fetches (skills pattern, benchmark
    // domain): a failure surfaces in the Benchmarks tab's own retryable error
    // state instead of rejecting the whole loadSupporting and leaving the lab
    // masquerading as a fresh account ("Create your first benchmark" over a
    // broken load, with only the global banner signaling trouble).
    gateway("/api/v1/benchmark-results?limit=20")
      .then((result) => ({ ok: true, result }))
      .catch((error) => ({ ok: false, error })),
    gateway("/api/v1/benchmark-authoring")
      .then((result) => ({ ok: true, result }))
      .catch((error) => ({ ok: false, error })),
    // Isolate the skills fetch so a catalog failure surfaces in the Skills tab
    // instead of rejecting the whole loadSupporting and leaving state.skills
    // at its initial [] (which masked the error as "No skill packages yet").
    gateway("/api/v1/skills")
      .then((result) => ({ ok: true, result }))
      .catch((error) => ({ ok: false, error })),
  ]);
  if (benchmarks.ok) {
    state.benchmarkResults = benchmarks.result;
    // `has_runs` arrives as a JSON array (a Set can't cross the wire);
    // normalize once at the fold so `definitionHasRuns` can `.has` it
    // directly. Window-independent — it scans the whole runs table, not the
    // ~20-run loaded window, so a definition whose only run fell outside the
    // window is still correctly Locked. Absent on older gateways: leave it
    // unset so the selector's window-scan fallback engages.
    if (Array.isArray(benchmarks.result.has_runs)) {
      state.benchmarkResults.has_runs = new Set(benchmarks.result.has_runs);
    }
    state.benchmarksError = null;
  } else {
    state.benchmarksError = benchmarks.error?.message || String(benchmarks.error);
  }
  if (authoring.ok) {
    state.benchmarkAuthoring = authoring.result;
  } else if (!state.benchmarksError) {
    // Authoring drives the create wizard; a failure is lab-domain too, but a
    // results failure already owns the flag — keep the first error surfaced.
    state.benchmarksError = authoring.error?.message || String(authoring.error);
  }
  if (skillsResult.ok) {
    state.skills = skillsResult.result.skills || [];
    state.skillsError = null;
  } else {
    state.skillsError = skillsResult.error?.message || String(skillsResult.error);
  }
  if (state.benchmarkResults) scheduleBenchmarkPoll();
}

/// Fetch the durable system-prompt catalog for the provider modal's
/// dropdown. Lazy (called when the modal opens) rather than in loadCore so the
/// app's initial paint isn't gated on a catalog that only the provider form
/// needs. Idempotent — safe to call repeatedly; the result replaces the slice.
export async function loadPromptPresets() {
  const result = await gateway("/api/v1/system-prompts");
  state.promptPresets = result.prompts || [];
  return state.promptPresets;
}

/// Fetch Brain Router (Auto mode) settings: the current engine, the cohort,
/// and the full configured-brain roster (`available_agents`) the panel renders
/// against. Lazy (called when the Auto settings modal opens) rather than in
/// loadCore so the initial paint isn't gated on a settings blob only the modal
/// reads. Idempotent — safe to call repeatedly; the result replaces the slice.
export async function loadBrainRouterSettings() {
  state.routerSettings = await gateway("/api/v1/brain-router-settings");
  return state.routerSettings;
}

/// Fetch the SQLite-backed OxLoop recovery profile catalog and active profile.
export async function loadRecoverySettings() {
  state.recoverySettings = await gateway("/api/v1/recovery-settings");
  return state.recoverySettings;
}

/// Fetch the memory retention knobs + live database size profile
/// (GET /api/v1/memory-settings) into state.memorySettings for the Settings
/// "Data & retention" card.
export async function loadMemorySettings() {
  state.memorySettings = await gateway("/api/v1/memory-settings");
  return state.memorySettings;
}

/// Run the retention sweep on demand (POST /api/v1/memory/purge). The gateway
/// re-scopes from the body: `daysOverride` applies one cutoff to every enabled
/// scope (0/undefined = the configured values); `vacuum` reclaims freed pages.
export async function purgeMemory({ daysOverride = 0, vacuum = true } = {}) {
  return gateway("/api/v1/memory/purge", {
    method: "POST",
    body: { days_override: daysOverride, vacuum },
  });
}

/// Fetch live [swarm] config (GET /api/v1/swarm-settings) into
/// state.swarmConfig so the worker-slot stepper's +/bounds reflect the
/// server's actual max_workers instead of the hardcoded 64 fallback. Fired
/// lazily when the user arms swarm mode; failures keep the previous value (or
/// null → the built-in default), so a settings blip never breaks arming.
export async function refreshSwarmSettings() {
  try {
    state.swarmConfig = await gateway("/api/v1/swarm-settings");
  } catch {
    // Leave whatever we had; the stepper falls back to 64.
  }
  return state.swarmConfig;
}

/// Saved swarm Crews (GET /api/v1/swarm-presets) into state.swarmCrews — the
/// Crews fieldset and the launch-bar picker both read the cache. Failures keep
/// the previous list and record the error so the modal can say so honestly.
export async function refreshSwarmCrews() {
  try {
    state.swarmCrews = await gateway("/api/v1/swarm-presets").then((data) => data.crews || []);
    state.swarmCrewsError = null;
  } catch (error) {
    state.swarmCrewsError = error?.message || String(error);
  }
  return state.swarmCrews;
}

/// Create (or upsert-by-name) a Crew. `payload` is the SwarmPresetPayload
/// shape; the gateway validates it at save time with the launch rules.
export function saveSwarmCrew(name, payload) {
  return gateway("/api/v1/swarm-presets", {
    method: "POST",
    body: { name, ...payload },
  });
}

/// Delete a Crew by id (idempotent server-side).
export function deleteSwarmCrew(id) {
  return gateway(`/api/v1/swarm-presets/${encodeURIComponent(id)}`, { method: "DELETE" });
}

/// Probe the session workspace's git state (GET /api/v1/sessions/:id/git-status)
/// into `state.workspaceGit = { sessionId, isRepo, checked }`. The gateway's
/// 404 is its own no-repo signal (git status is unavailable because the
/// workspace isn't a repository) — swarm's worktree isolation needs one (the
/// `git-bootstrap` route exists to fix it). Any OTHER failure (network blip,
/// proxy error, 5xx) leaves the cache unprobed: the workspace state is
/// UNKNOWN, and a false "no repository" hint on a gateway outage would be the
/// #482 family's sin. Fired lazily when the user arms swarm mode.
export async function refreshWorkspaceGitState() {
  const sessionId = state.selectedSessionId;
  if (!sessionId) return null;
  try {
    const { status } = await gatewayText(`/api/v1/sessions/${encodeURIComponent(sessionId)}/git-status`);
    if (status === 404) {
      state.workspaceGit = { sessionId, isRepo: false, checked: true };
      // The probe resolves AFTER the arming render — the hint (or the modal's
      // git note) must appear on its own, not on an unrelated render (the
      // Heartbeat only runs during an active swarm).
      requestRender();
      return false;
    }
    if (status === 200) {
      state.workspaceGit = { sessionId, isRepo: true, checked: true };
      requestRender();
      return true;
    }
    return null;
  } catch {
    // Invoke rejection / parse failure: unknown, not "no repository".
    return null;
  }
}

/// Initialize the session workspace as a Git repository with a baseline
/// commit (POST /api/v1/sessions/:id/git-bootstrap) so swarm worktree
/// isolation can branch from HEAD. No-op on an existing repo; the user's Git
/// config is never touched. Returns `{ initialized }` — the desktop sibling of
/// `oxagent sessions git-bootstrap`.
export async function bootstrapGit(sessionId) {
  if (!sessionId) return null;
  const id = encodeURIComponent(sessionId);
  return gateway(`/api/v1/sessions/${id}/git-bootstrap`, { method: "POST", body: {} });
}

export async function setRecoveryProfile(profile) {
  state.recoverySettings = await gateway("/api/v1/recovery-settings", {
    method: "PATCH",
    body: { active_profile: profile },
  });
  return state.recoverySettings;
}

/// Pin the GLOBAL operator persona (`[agent.loop] persona`): one persona
/// NAME for every session and every model — there is no per-model persona —
/// or `null` to clear the pin. The desktop's single persona control
/// (Settings → Basic), saving immediately.
export async function setPersona(persona) {
  state.agentLoopSettings = await gateway("/api/v1/agent-loop-settings", {
    method: "PATCH",
    body: { persona },
  });
  return state.agentLoopSettings;
}

/// GET the per-session plan-mode override (`oxagent.plan_mode`). Returns the
/// effective value (`true`/`false`) plus `previous` when updated; here we just
/// resolve the effective bool. Used to hydrate the composer toggle on session
/// load — plan mode is a first-class composer control, so it isn't gated
/// behind the Session Settings modal like the other overrides.
export async function getPlanMode(sessionId) {
  if (!sessionId) return false;
  const id = encodeURIComponent(sessionId);
  try {
    const res = await gateway(`/api/v1/sessions/${id}/plan-mode`);
    return res?.plan_mode === true;
  } catch {
    return false;
  }
}

/// PATCH the per-session plan-mode override. `true` enables plan mode
/// (read-only until the plan is approved); `false` clears it. The plan-
/// approval gate clears this server-side on approval; the desktop also clears
/// its local mirror when an approval resolves (see `state/streaming.js`) so the
/// toggle reflects "off" immediately after an approved plan resumes.
/// PATCH the session goal (`{objective?, status?, token_budget?, title?}`) —
/// the same write the `/goal` slash verb does. Returns the updated goal row.
export function patchGoal(sessionId, patch) {
  if (!sessionId) return Promise.resolve(null);
  const id = encodeURIComponent(sessionId);
  return gateway(`/api/v1/sessions/${id}/goal`, { method: "PATCH", body: patch });
}

/// DELETE the session goal (clear + unpin the objective).
export function clearGoal(sessionId) {
  if (!sessionId) return Promise.resolve(null);
  const id = encodeURIComponent(sessionId);
  return gateway(`/api/v1/sessions/${id}/goal`, { method: "DELETE" });
}

/// POST Retry verification — clear the verifier outage streak and wake the
/// drain, which re-verifies the last run before spending a turn. The recovery
/// verb for a goal parked by a verifier outage; a parked goal resumes through
/// the same server path (preflight included).
export function verifyGoal(sessionId) {
  if (!sessionId) return Promise.resolve(null);
  const id = encodeURIComponent(sessionId);
  return gateway(`/api/v1/sessions/${id}/goal/verify`, { method: "POST", body: {} });
}

export async function setPlanMode(sessionId, enabled) {
  if (!sessionId) return null;
  const id = encodeURIComponent(sessionId);
  return gateway(`/api/v1/sessions/${id}/plan-mode`, {
    method: "PATCH",
    body: { plan_mode: enabled === true || null },
  });
}

/// GET the session's Grug Agents roster (`oxagent.grug_roster`): the stored
/// payload plus the configured Big/Small profile offers the roster panel
/// renders. `null` on failure — every reader falls back to the defaults
/// (surface auto, all Small Brains eligible).
export async function getGrugRoster(sessionId) {
  if (!sessionId) return null;
  const id = encodeURIComponent(sessionId);
  try {
    return await gateway(`/api/v1/sessions/${id}/grug-roster`);
  } catch {
    return null;
  }
}

/// PATCH the session's Grug Agents roster (per-axis merge server-side):
/// `{surface}`, `{workers}`, `{worker_reasoning}`, `{direct_writes}` — an
/// empty `workers` array clears that axis. Returns the updated payload.
export function patchGrugRoster(sessionId, patch) {
  if (!sessionId) return Promise.resolve(null);
  const id = encodeURIComponent(sessionId);
  return gateway(`/api/v1/sessions/${id}/grug-roster`, {
    method: "PATCH",
    body: { roster: patch },
  });
}

/// Assemble a static-only preview of the system prompt the agent loop emits:
/// the base OxAgent preamble plus the selected catalog prompts. The dynamic
/// sections (session brief, workspace brief, the live tool list) are added at
/// run time and aren't part of this preview. `compactMode` mirrors the
/// provider's Tiny model mode (`compact_mode`) and selects short vs full base
/// preamble.
export async function previewPrompt(compactMode, systemPromptIds) {
  return gateway("/api/v1/system-prompts/preview", {
    method: "POST",
    body: { compact_mode: Boolean(compactMode), system_prompt_ids: systemPromptIds || [] },
  });
}

/**
 * Fetch the aggregate dashboard widgets (trend, leaderboard, failures, tokens)
 * for the Analytics tab. Kept separate from loadSupporting so the Benchmarks
 * tab isn't gated on it — the dashboard is a secondary surface and its data
 * is heavier than the recent-runs window.
 */
/* ─── Project Explorer API ─── */

// Child-fetches currently in flight, keyed by directory path. The sweep below
// fires un-awaited, so this is what keeps a tree fetch and a children fetch
// landing in the same tick from issuing the same request twice.
const inflightExplorerChildren = new Set();

/// Fetch the children of every expanded directory the given entries cover that
/// the per-directory cache doesn't hold yet. The expanded set deliberately
/// outlives the cache — it is a persisted preference while the cache resets on
/// refresh, reload, and session switches — so a restored directory renders its
/// "Loading…" placeholder with no fetch attached unless something sweeps it
/// here. Recursion through freshly cached children reaches nested expanded
/// directories (`src` fetched → `src/deep` discovered → its children fetched).
function fetchMissingExplorerChildren(entries) {
  for (const entry of entries || []) {
    if (entry.kind !== "dir" || !entry.path) continue;
    if (!state.explorerExpanded?.has?.(entry.path)) continue;
    if (state.projectTreeChildren[entry.path] || inflightExplorerChildren.has(entry.path)) continue;
    inflightExplorerChildren.add(entry.path);
    loadProjectTreeChildren(entry.path).finally(() => inflightExplorerChildren.delete(entry.path));
  }
}

/// Fetch the project tree for the active session. Cached in state.
export async function loadProjectTree(path = "") {
  const id = encodeURIComponent(state.selectedSessionId || "");
  if (!id) return null;
  state.projectTreeLoading = true;
  state.projectTreeError = null;
  requestRender();
  try {
    const query = path ? `?path=${encodeURIComponent(path)}` : "";
    const result = await gateway(`/api/v1/sessions/${id}/project/tree${query}`);
    state.projectTree = result;
    state.projectTreeLoading = false;
    requestRender();
    fetchMissingExplorerChildren(result.entries || result.dirs || []);
    return result;
  } catch (error) {
    state.projectTreeLoading = false;
    state.projectTreeError = error.message || String(error);
    requestRender();
    return null;
  }
}

/// Fetch a subdirectory's entries for the explorer tree. Stored in the
/// per-directory children cache (state.projectTreeChildren[path]) rather than
/// overwriting state.projectTree, so expanding one dir doesn't clobber the
/// root listing. Lazy-loaded on expand and cached thereafter; cleared on
/// refresh-project-tree.
export async function loadProjectTreeChildren(dirPath) {
  const id = encodeURIComponent(state.selectedSessionId || "");
  if (!id || !dirPath) return null;
  try {
    const query = `?path=${encodeURIComponent(dirPath)}`;
    const result = await gateway(`/api/v1/sessions/${id}/project/tree${query}`);
    const entries = result.entries || result.dirs || [];
    state.projectTreeChildren[dirPath] = entries;
    requestRender();
    fetchMissingExplorerChildren(entries);
    return result;
  } catch (error) {
    // Store an error marker so the renderer can surface it without refetching
    // on every render tick; a collapse+expand clears it via the Set.
    state.projectTreeChildren[dirPath] = { error: error.message || String(error) };
    requestRender();
    return null;
  }
}

/// Fetch the flat workspace file index that backs the composer's `@`-mention
/// picker (GET /project/files — files only, workspace-relative paths, capped).
/// Cached in state.projectFileIndex for the session's lifetime: the picker
/// filters client-side per keystroke, so one fetch per session is enough.
/// No requestRender() here — the picker is an imperative surface that
/// re-renders itself when the promise resolves.
export async function loadProjectFileIndex() {
  const id = encodeURIComponent(state.selectedSessionId || "");
  if (!id) return null;
  try {
    const result = await gateway(`/api/v1/sessions/${id}/project/files`);
    state.projectFileIndex = {
      sessionId: state.selectedSessionId,
      entries: result.entries || [],
      truncated: !!result.truncated,
    };
    return state.projectFileIndex;
  } catch {
    // Failure keeps the previous (possibly absent) index; the picker shows
    // its own empty hint rather than a toast per keystroke.
    state.projectFileIndex = state.projectFileIndex?.sessionId === state.selectedSessionId
      ? state.projectFileIndex
      : { sessionId: state.selectedSessionId, entries: [], truncated: false };
    return state.projectFileIndex;
  }
}

/// Fetch file content from the gateway. Caches by path in projectFileCache.
export async function loadProjectFile(filePath) {
  const id = encodeURIComponent(state.selectedSessionId || "");
  if (!id || !filePath) return null;
  state.projectFileLoading = true;
  state.projectFileError = null;
  state.selectedFilePath = filePath;
  // The Explorer tab is the dock surface holding the tree and the file viewer;
  // an unregistered type name opens nothing at all, so this call is also what
  // guarantees a caller that skipped the tab gets one.
  openSidePanelTab("explorer");
  requestRender();
  try {
    const result = await gateway(
      `/api/v1/sessions/${id}/project/file?path=${encodeURIComponent(filePath)}`
    );
    state.projectFileCache = { ...state.projectFileCache, [filePath]: result };
    state.projectFileLoading = false;
    requestRender();
    // The text route reports `binary: true` with no content, so a media
    // file's bytes come from the raw route — without this the viewer would
    // stop at "Binary file — preview not available." (Not awaited: the panel
    // paints the meta row now and the bytes when they land.)
    if (isViewableImagePath(filePath) || isPlayableAudioPath(filePath)) {
      loadProjectMedia(filePath);
    }
    return result;
  } catch (error) {
    state.projectFileLoading = false;
    state.projectFileError = error.message || String(error);
    // A path the gateway cannot resolve is gone, not unreachable: drop any
    // cached view of it so a later re-open refetches, and let the panel say so
    // (its renderer shows no Retry for this class).
    if (isMissingPathError(state.projectFileError)) {
      if (state.projectFileCache[filePath]) {
        const { [filePath]: _dropped, ...rest } = state.projectFileCache;
        state.projectFileCache = rest;
      }
      // A fetch that failed before the bytes landed leaves nothing to revoke;
      // one that did leave an object URL pinned, so the dead scope's media is
      // released with its text cache entry.
      revokeProjectMedia(state.projectMediaCache[filePath]);
      const { [filePath]: _droppedMedia, ...restMedia } = state.projectMediaCache;
      state.projectMediaCache = restMedia;
    }
    requestRender();
    return null;
  }
}

/// Release a media cache entry's bytes. An image hands back a data URL, which
/// the GC reclaims with the entry; audio hands back an object URL the browser
/// pins until revoked, so every path that drops an entry drops it here.
export function revokeProjectMedia(entry) {
  if (entry?.objectUrl) URL.revokeObjectURL(entry.objectUrl);
}

/// Fetch a media file's bytes for the Files panel viewer or player
/// (GET /project/file/raw — JSON base64, the auth token stays in the header)
/// and cache them by path. Images become a data URL; audio becomes an object
/// URL, which keeps a multi-megabyte base64 string out of an attribute morphdom
/// re-compares on every repaint. Refusals are cached too: the raw route
/// answers an unsupported type (415), an oversize file (413), a miss (404) and
/// masked state (403), and each is worth showing once rather than refetching on
/// every render tick.
export async function loadProjectMedia(filePath) {
  const id = encodeURIComponent(state.selectedSessionId || "");
  if (!id || !filePath) return null;
  const audio = isPlayableAudioPath(filePath);
  try {
    const result = await gateway(
      `/api/v1/sessions/${id}/project/file/raw?path=${encodeURIComponent(filePath)}`
    );
    const bytes = base64ToBytes(result.data_base64);
    const entry = audio
      ? {
          mime: result.mime,
          size: result.size,
          objectUrl: URL.createObjectURL(new Blob([bytes], { type: result.mime })),
        }
      : {
          mime: result.mime,
          size: result.size,
          dataUrl: `data:${result.mime};base64,${result.data_base64}`,
        };
    // A re-fetch of the same path replaces the entry, so the previous object
    // URL is released here rather than left pinned.
    revokeProjectMedia(state.projectMediaCache[filePath]);
    state.projectMediaCache = { ...state.projectMediaCache, [filePath]: entry };
    requestRender();
    return state.projectMediaCache[filePath];
  } catch (error) {
    revokeProjectMedia(state.projectMediaCache[filePath]);
    state.projectMediaCache = {
      ...state.projectMediaCache,
      [filePath]: { error: error.message || String(error) },
    };
    requestRender();
    return null;
  }
}

/// Fetch a session file's TEXT content for a transcript affordance (
/// the truncation notice's Load-full output — the spool path the gateway's
/// bridge marker names). Unlike loadProjectFile this has no panel side
/// effects and no cache: the caller owns the result's lifecycle. The route
/// serves up to 512 KiB and reports `truncated: true` past it.
export async function fetchSessionTextFile(filePath) {
  const id = encodeURIComponent(state.selectedSessionId || "");
  if (!id || !filePath) return null;
  return gateway(
    `/api/v1/sessions/${id}/project/file?path=${encodeURIComponent(filePath)}`
  );
}

/// Fetch diff from the gateway. Caches by path in projectDiffCache.
///
/// A load over already-cached content is a revalidation: the painted diff
/// stays up and is swapped when the fresh one lands. The loading and error
/// states belong to a first load — a failed refresh must not replace a diff the
/// operator is reading with an error panel.
export async function loadProjectDiff(filePath = null) {
  const id = encodeURIComponent(state.selectedSessionId || "");
  if (!id) return null;
  const cacheKey = projectDiffCacheKey(filePath);
  const firstLoad = !hasProjectDiff(filePath);
  if (firstLoad) state.projectDiffLoading = true;
  state.projectDiffError = null;
  requestRender();
  try {
    const query = filePath ? `?path=${encodeURIComponent(filePath)}` : "";
    const result = await gateway(`/api/v1/sessions/${id}/project/diff${query}`);
    state.projectDiffCache = { ...state.projectDiffCache, [cacheKey]: result };
    state.projectDiffLoading = false;
    // An explicit scope request supersedes the "that file is gone" line — but
    // the recovery's own whole-tree read must NOT clear it, or the panel swaps
    // the scope silently and the note explaining why never paints.
    if (filePath) state.projectDiffNotice = null;
    requestRender();
    return result;
  } catch (error) {
    state.projectDiffLoading = false;
    const message = error.message || String(error);
    // A scoped read of a path the gateway cannot resolve: the file the scope
    // names is gone (created and later removed by a run, most often). Drop the
    // dead scope, say why, and read the parent scope ONCE — a Retry button here
    // would ask the operator to re-request something that cannot come back, and
    // the live case left the panel stuck on "Path not found in workspace:
    // Scripts/last_crash.sh" with nothing to do about it.
    if (filePath && isMissingPathError(message)) {
      state.projectDiffError = null;
      state.projectDiffNotice = `${filePath} is not in the workspace any more — showing the whole working tree.`;
      if (dropDeadDiffScope(filePath)) {
        requestRender();
        loadProjectDiff(null);
        return null;
      }
    } else if (firstLoad) {
      state.projectDiffError = message;
    }
    requestRender();
    return null;
  }
}

/* ─── Canvas API ─── */

/// Draft a commit message for the session workspace's working-tree changes
/// (one-shot provider call over the diff on the gateway side; pure read).
/// The Review tab's "Draft message" button copies the result to the clipboard.
export async function draftCommitMessage(sessionId, note = null) {
  const id = encodeURIComponent(sessionId || state.selectedSessionId || "");
  return gateway(`/api/v1/sessions/${id}/commit-message`, {
    method: "POST",
    body: note ? { note } : {},
  });
}

/// The session's canvas tab snapshot (durable rows — the desktop panel reads
/// these; the agent's `canvas` tool writes them).
export async function getCanvas(sessionId) {
  const id = encodeURIComponent(sessionId || state.selectedSessionId || "");
  return gateway(`/api/v1/sessions/${id}/canvas`);
}

/// Operator push: open a tab without a model turn (URL or workspace file).
export async function pushCanvasTab(sessionId, body) {
  const id = encodeURIComponent(sessionId || state.selectedSessionId || "");
  return gateway(`/api/v1/sessions/${id}/canvas`, { method: "POST", body });
}

export async function closeCanvasTab(sessionId, tabId) {
  const id = encodeURIComponent(sessionId || state.selectedSessionId || "");
  return gateway(`/api/v1/sessions/${id}/canvas/${encodeURIComponent(tabId)}`, {
    method: "DELETE",
  });
}

/// An artifact tab's bytes as `{data_base64, mime, size, kind, ...}`. The
/// caller turns the base64 into a blob URL — the gateway token stays in the
/// request header, never an element attribute.
export async function canvasArtifact(sessionId, tabId) {
  const id = encodeURIComponent(sessionId || state.selectedSessionId || "");
  return gateway(`/api/v1/sessions/${id}/canvas/${encodeURIComponent(tabId)}/raw`);
}

/// Same route, decoded to text (markdown bodies).
export async function getCanvasRawText(sessionId, tabId) {
  const artifact = await canvasArtifact(sessionId, tabId);
  const binary = atob(artifact.data_base64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) bytes[i] = binary.charCodeAt(i);
  return new TextDecoder().decode(bytes);
}

/// The URL an HTML artifact is *loaded* from rather than injected into an
/// `srcdoc`. Served as a document it gets its own origin — and therefore its
/// own policy — so a generated page can pull the libraries it references. The
/// ticket rides the path: it names that one tab, and an iframe cannot send the
/// gateway token as a header. `null` when the tab carries no ticket, which the
/// caller surfaces rather than framing a dead URL.
export function canvasArtifactDocumentUrl(sessionId, tab) {
  if (!tab?.artifact_token) return null;
  const id = sessionId || state.selectedSessionId || "";
  // A benchmark page is addressed by its own path inside the ticket's scope:
  // the browser resolves the page's relative imports (`./fixtures/…/vendor/…`)
  // against this URL, and the same ticket serves them.
  return artifactDocumentUrl(
    state.baseUrl,
    id,
    tab.id,
    tab.artifact_token,
    tab.artifact_path ?? state.canvasArtifactPaths?.[tab.id],
  );
}

/// One artifact document URL, with an optional path inside its ticket's scope.
/// Exported so every surface that frames one (the dock, the compare stage)
/// encodes the path the same way — a page's spread-out imports depend on it.
export function artifactDocumentUrl(baseUrl, sessionId, tabId, token, artifactPath) {
  if (!token) return null;
  const session = encodeURIComponent(sessionId || "");
  const id = encodeURIComponent(tabId);
  const ticket = encodeURIComponent(token);
  const base = `${baseUrl || ""}/api/v1/canvas/artifacts/${session}/${id}/${ticket}`;
  if (!artifactPath) return base;
  const encoded = String(artifactPath)
    .split("/")
    .filter((segment) => segment && segment !== ".")
    .map((segment) => encodeURIComponent(segment))
    .join("/");
  return encoded ? `${base}/${encoded}` : base;
}

/* ─── Swarm Artifact API ─── */

/// Fetch a child's artifact summary.
export async function getChildArtifact(sessionId, runId, childIndex) {
  const id = encodeURIComponent(sessionId || state.selectedSessionId || "");
  const run = encodeURIComponent(runId || "");
  if (!id || !run) return null;
  return gateway(`/api/v1/sessions/${id}/swarm/runs/${run}/children/${childIndex}/artifact`);
}

/// Fetch a child's diff.
export async function getChildDiff(sessionId, runId, childIndex) {
  const id = encodeURIComponent(sessionId || state.selectedSessionId || "");
  const run = encodeURIComponent(runId || "");
  if (!id || !run) return null;
  return gateway(`/api/v1/sessions/${id}/swarm/runs/${run}/children/${childIndex}/diff`);
}

/// Apply a child's artifact. Returns { status, message, head } or throws.
export async function applyChildArtifact(sessionId, runId, childIndex, expectedHead) {
  const id = encodeURIComponent(sessionId || state.selectedSessionId || "");
  const run = encodeURIComponent(runId || "");
  if (!id || !run) throw new Error("Missing session or run id");
  return gateway(
    `/api/v1/sessions/${id}/swarm/runs/${run}/children/${childIndex}/apply`,
    { method: "POST", body: { expected_head: expectedHead } },
  );
}

/// Discard a child's artifact.
export async function discardChildArtifact(sessionId, runId, childIndex) {
  const id = encodeURIComponent(sessionId || state.selectedSessionId || "");
  const run = encodeURIComponent(runId || "");
  if (!id || !run) throw new Error("Missing session or run id");
  return gateway(
    `/api/v1/sessions/${id}/swarm/runs/${run}/children/${childIndex}/discard`,
    { method: "POST" },
  );
}

// The benchmark score dashboard (GET /api/v1/benchmark-analytics), backing the
// Benchmarks tab's Overview view.
export async function loadBenchmarkAnalytics() {
  try {
    state.benchmarkAnalytics = await gateway("/api/v1/benchmark-analytics");
    state.analyticsError = null;
  } catch (error) {
    // Keep benchmarkAnalytics at its prior value (or null) and record the
    // failure so the panel can show an inline error + retry instead of a
    // perpetual "Loading…" with no feedback.
    state.analyticsError = error.message || String(error);
    throw error;
  }
}

// Durable interactive-run telemetry (GET /api/v1/agent-analytics), backing
// the Individual usage tab's run-health section. Separate from
// loadBenchmarkAnalytics so a failure on the benchmark side leaves the
// operator's own run telemetry intact.
export async function loadAgentAnalytics() {
  try {
    state.agentAnalytics = await gateway("/api/v1/agent-analytics");
    state.agentAnalyticsError = null;
  } catch (error) {
    state.agentAnalyticsError = error.message || String(error);
    throw error;
  }
}

// One run's cost drill-down (GET /api/v1/agent-runs/:run_id/usage): the durable
// cost line the transcript shows for that run plus the per-call rows behind it.
// Returned rather than parked in state — the dialog that reads it is the only
// consumer, and a run the operator has already left has nothing to overwrite.
export async function loadRunCost(runId) {
  return gateway(`/api/v1/agent-runs/${encodeURIComponent(String(runId))}/usage`);
}

// Load the payloads the visible Analytics tab draws. `refresh` re-fetches what
// is already in state: the tab is a live read of a running agent's spend, so
// entering it (or pressing Refresh) must show NOW, not whatever arrived the
// first time the tab was ever opened. Existing data stays painted across a
// refresh — only the per-payload error field is cleared — so the panel never
// falls back to a skeleton over a good render.
export async function loadAnalyticsTab({ refresh = false } = {}) {
  const loads = [];
  // The rollup carries BOTH surfaces' spend and each tab draws one of them,
  // so it loads whichever tab is showing.
  if (refresh) state.usageStatsError = null;
  if (refresh || (state.usageStats === null && state.usageStatsError === null)) {
    loads.push(loadUsageStats());
  }
  if (state.analyticsTab === "benchmarks") {
    if (refresh) state.analyticsError = null;
    if (refresh || (state.benchmarkAnalytics === null && state.analyticsError === null)) {
      loads.push(loadBenchmarkAnalytics());
    }
    // A refresh restarts the explorer at page one: a list of runs is a read of
    // "what has run since I looked", and a stale deep page is worse than a
    // re-paged one.
    if (refresh || (state.analyticsRunsPage.runs.length === 0 && !state.analyticsRunsPage.loading)) {
      loads.push(loadAnalyticsRuns({ append: false }));
    }
  } else {
    if (refresh) state.agentAnalyticsError = null;
    if (refresh || (state.agentAnalytics === null && state.agentAnalyticsError === null)) {
      loads.push(loadAgentAnalytics());
    }
  }
  // allSettled: one payload failing must not skip the other's post-load render.
  await Promise.allSettled(loads);
  // The freshness stamp the hero's "Updated" line renders. It moves on every
  // completed attempt, not only successful ones, so a failed refresh reads as
  // "checked just now, still stale" rather than "never checked".
  state.analyticsRefreshedAt = Date.now();
}

/**
 * Fetch the operator usage rollup (GET /api/v1/usage-stats): interactive vs
 * benchmark token/cache spend, per model, plus the day series behind the
 * activity calendar. Companion to loadAnalytics — its own error field so a
 * usage failure doesn't blank the benchmark dashboard.
 */
export async function loadUsageStats() {
  try {
    state.usageStats = await gateway("/api/v1/usage-stats");
    state.usageStatsError = null;
  } catch (error) {
    state.usageStatsError = error.message || String(error);
    throw error;
  }
}

/**
 * Fetch one page of all runs for the Analytics explorer. `append` extends the
 * existing page (the "Load more" button); otherwise the page resets from
 * offset 0. Pages via /benchmark-runs offset/limit.
 */
export async function loadAnalyticsRuns({ append = false } = {}) {
  const page = state.analyticsRunsPage;
  // One walk at a time: the Load-more button only disables on the next
  // render, so a double-click inside that window would fetch the same page
  // twice and duplicate rows. Refreshes always run — they restart the walk.
  if (append && page.loading) return;
  // Every refresh bumps the epoch; an append that started before it discards
  // its result at land time instead of stitching stale deep rows onto page
  // one (a refresh is a read of "what has run since I looked").
  const epoch = append ? (page.epoch || 0) : (page.epoch || 0) + 1;
  if (!append) page.epoch = epoch;
  // The append offset comes from nextOffset — the first row index NOT yet
  // loaded. `page.offset + page.runs.length` double-counts: offset marks the
  // last page's START, runs.length the accumulated total, so every page
  // after the first append skips rows. nextOffset also stays exact when a
  // page returns fewer rows than the limit. The fallback covers page
  // objects created without the field (assumes full pages).
  const offset = append ? (page.nextOffset ?? page.offset + page.limit) : 0;
  page.loading = true;
  page.error = null;
  // A mid-flight render on the INITIAL load flips the explorer from skeleton
  // to a loading state. On an APPEND (Load more) it's harmful: it re-renders
  // against the existing (shorter) table before the new rows arrive, and the
  // browser can re-anchor scroll to the top — so after page 2 loads the user
  // is looking at the top of the table again. Append path: flip loading and
  // let the caller's single post-await render land the new rows in place.
  if (!append) requestRender();
  try {
    const limit = page.limit;
    const result = await gateway(`/api/v1/benchmark-runs?limit=${limit}&offset=${offset}`);
    if (append && (page.epoch || 0) !== epoch) return;
    const incoming = result.runs || [];
    page.runs = append ? [...page.runs, ...incoming] : incoming;
    page.offset = offset;
    page.nextOffset = offset + incoming.length;
    // A short page means we've reached the end; the explorer hides "Load more".
    page.hasMore = incoming.length >= limit;
  } catch (error) {
    if (append && (page.epoch || 0) !== epoch) return;
    page.error = error.message || String(error);
    throw error;
  } finally {
    page.loading = false;
  }
}

/**
 * Fetch a single benchmark run by id and pin it as the scorecard's fallback
 * source. Used when the scorecard target isn't in the recent window
 * (state.benchmarkResults.runs holds ~20 rows while the All-runs explorer
 * paginates past that) so an off-screen-but-existing run doesn't hit the
 * "no longer available" dead-end. Returns the run or null on failure; the
 * caller routes a 404/deleted run to the normal not-available notice.
 */
export async function fetchBenchmarkRun(runId) {
  if (!runId) return null;
  try {
    const res = await gateway(`/api/v1/benchmark-runs/${encodeURIComponent(runId)}`);
    const run = res?.run || res || null;
    // Only pin when the returned run actually matches the requested id (and the
    // operator is still viewing it) — never let a stale/racy response overwrite
    // the pin for a different run.
    if (run && run.run_id === runId) state.pinnedBenchmarkRun = run;
    return run;
  } catch {
    return null;
  }
}

/**
 * Bulk-purge terminal benchmark runs — the Storage modal's backend (the REST
 * reach of the CLI `benchmark purge`). Exactly one scope: `olderThanDays`
 * (age-based) or `keep` (each benchmark keeps its N newest terminal runs).
 * `dryRun` lists candidates without deleting (`{would_purge, count}`); the
 * real call returns `{purged, count}`.
 */
export function purgeBenchmarkRuns({ olderThanDays = null, keep = null, dryRun = false }) {
  const body = dryRun ? { dry_run: true } : {};
  if (olderThanDays !== null) body.older_than_days = olderThanDays;
  else if (keep !== null) body.keep = keep;
  return gateway("/api/v1/benchmark-runs/purge", { method: "POST", body });
}

/**
 * Fetch the pivot response for the explorer's current query. Reads the group-by
 * /metric/filter state directly from `state.pivot` so the explorer's controls
 * and the request stay in one place. Stores the response back onto
 * `state.pivot.data` (and `error` on failure), leaving render to the caller.
 *
 * Mirrors loadAnalyticsRuns' shape: sets `loading`, clears `error`, fires the
 * request, lands the data. The caller re-mounts the chart after the render that
 * follows this resolving.
 */
export async function loadPivot() {
  const p = state.pivot;
  p.loading = true;
  p.error = null;
  requestRender();
  try {
    const body = {
      group_by: p.groupBy,
      metric: p.metric,
      ...Object.fromEntries(
        Object.entries(p.filters).filter(([, v]) => v !== null && v !== "")
      ),
    };
    p.data = await gateway("/api/v1/benchmark-analytics/pivot", {
      method: "POST",
      body,
    });
  } catch (error) {
    p.error = error.message || String(error);
    throw error;
  } finally {
    p.loading = false;
  }
}

export const loadSkill = (name) => gateway(`/api/v1/skills/${encodeURIComponent(name)}`);
/// Open the native folder picker (Tauri `pick_project_folder` command). Returns
/// the chosen absolute path or null if the user cancelled. Used by the New
/// Project modal to bind a session to an existing repo.
export const pickProjectFolder = (title = "Choose project folder") => invoke("pick_project_folder", { title });
export const getSession = (id) => gateway(`/api/v1/sessions/${encodeURIComponent(id)}`);
export const loadReceipt = (receiptId) => gateway(`/api/v1/flight-recorder/receipts/${encodeURIComponent(receiptId)}`);
/// A benchmark cell's captured artifacts (what the cell built, copied before its
/// isolated workspace was torn down). Text artifacts come back inline; a cell
/// that never captured answers `{captured: false}`, which the panel states
/// plainly instead of showing an empty gallery.
export const benchmarkTaskArtifacts = (runId, taskRunId) =>
  gateway(
    `/api/v1/benchmark-runs/${encodeURIComponent(runId)}/tasks/${encodeURIComponent(taskRunId)}/artifacts`,
  );
/// One benchmark run's full record — the run row plus its task_runs — what the
/// compare stage needs to enumerate a run's cells.
export const benchmarkRun = (runId) =>
  gateway(`/api/v1/benchmark-runs/${encodeURIComponent(runId)}`);
/// Re-execute one failed cell of a finished run. The gateway drops the cell and
/// its sessions and requeues the run, so the retried cell lands in the SAME run
/// — same scorecard, same comparison — instead of a fresh run that measured
/// nothing else. Resolves to `{run, requeued}`; a refused retry (run still
/// running, cell not a failed attempt) rejects with the server's own sentence.
export const retryBenchmarkTask = (runId, taskRunId) =>
  gateway(
    `/api/v1/benchmark-runs/${encodeURIComponent(runId)}/tasks/${encodeURIComponent(taskRunId)}/retry`,
    { method: "POST", body: {} },
  );
export const createSkill = (body) => gateway("/api/v1/skills", { method: "POST", body });
export const updateSkill = (name, body) => gateway(`/api/v1/skills/${encodeURIComponent(name)}`, { method: "PUT", body });
export const deleteSkill = (name) => gateway(`/api/v1/skills/${encodeURIComponent(name)}`, { method: "DELETE" });
export const importSkills = (path, force) => gateway("/api/v1/skills/import", { method: "POST", body: { path, force } });
/// Global prompt drafts (composer recall): `q` is an optional
/// case-insensitive substring filter over title/body/tags.
export const loadPromptDrafts = (q) =>
  gateway(`/api/v1/prompt-drafts${q ? `?q=${encodeURIComponent(q)}` : ""}`);
export const createPromptDraft = (body) => gateway("/api/v1/prompt-drafts", { method: "POST", body });
export const updatePromptDraft = (id, body) =>
  gateway(`/api/v1/prompt-drafts/${encodeURIComponent(id)}`, { method: "PUT", body });
export const deletePromptDraft = (id) =>
  gateway(`/api/v1/prompt-drafts/${encodeURIComponent(id)}`, { method: "DELETE" });
/// Toggle a skill's enabled state. `scope` targets a
/// specific copy (bundled | user | workspace); omit to hit the active copy.
export const setSkillEnabled = (name, enabled, scope) =>
  gateway(`/api/v1/skills/${encodeURIComponent(name)}/enabled`, {
    method: "PATCH",
    body: scope ? { enabled, scope } : { enabled },
  });

/// MCP (Model Context Protocol) servers: the catalog read (configured servers
/// merged with live build-time state) plus the master and per-server toggles.
/// The toggles land through config reloads on the server side — the response
/// only confirms the new state, the reload is already live when it arrives.
export const loadMcpServers = () => gateway("/api/v1/mcp/servers");
export const setMcpEnabled = (enabled) =>
  gateway("/api/v1/mcp/enabled", { method: "PATCH", body: { enabled } });
export const setMcpServerEnabled = (name, enabled) =>
  gateway(`/api/v1/mcp/servers/${encodeURIComponent(name)}/enabled`, {
    method: "PATCH",
    body: { enabled },
  });

export async function loadArchivedSessions() {
  const response = await gateway("/api/v1/sessions?archived=true");
  state.archivedSessions = response.sessions || [];
}

/**
 * Full refresh: core, session, and supporting data, then a render. Always
 * renders (it's user-initiated or post-mutation); the signature cache is
 * updated so the next background tick can short-circuit.
 */
/// Re-fetch the sessions list and apply it — the background-finalize
/// refresh: a finished thread's status/title pill updates without
/// reloading the viewed thread's history or the app shell (the full
/// refreshAll() here re-fetched the world for one row's status change).
export async function refreshSessionsList() {
  const sessions = await gateway("/api/v1/sessions");
  applySessionsList(sessions);
}

// The light sessions watch: one `GET /api/v1/sessions` on a quiet cadence,
// independent of the heavy background refresh. A run started in ANOTHER
// client (the CLI, the phone, a second window) flips its session's `active`
// in the gateway immediately, but the rail's badge only learns it at the
// next list read — and the idle full-refresh interval is 60s, which read as
// "the task took forever to mark running". The bus watcher covers runs that
// announce themselves (terminals, the auto-title at the first tool call);
// this timer is the catch-all for the runs that don't. Cheap by design: one
// endpoint, signature-guarded render (identical payloads patch nothing),
// skipped while hidden, a modal is up, a load is in flight, or the heavy
// tick is mid-flight.
const SESSIONS_WATCH_INTERVAL_MS = 10000;
let sessionsWatchTimer;
let sessionsWatchInFlight = false;

export function scheduleSessionsWatch() {
  clearTimeout(sessionsWatchTimer);
  sessionsWatchTimer = setTimeout(async () => {
    if (
      !document.hidden
      && !modal.open
      && !state.loading
      && !sessionsWatchInFlight
      && !backgroundRefreshInFlight
    ) {
      sessionsWatchInFlight = true;
      try {
        await refreshSessionsList();
        maybeRender(requestRender);
      } catch {
        // Presence-grade cosmetics: the next tick retries.
      } finally {
        sessionsWatchInFlight = false;
      }
    }
    scheduleSessionsWatch();
  }, SESSIONS_WATCH_INTERVAL_MS);
}

/// `skeleton` passes through to loadSession: background callers (a swarm
/// run's terminal refresh) pass false so the revalidation never paints the
/// loading skeleton over the transcript the operator is reading. Foreground
/// callers (boot, post-mutation, the error-retry) keep the skeleton.
export async function refreshAll({ skeleton = true } = {}) {
  state.error = null;
  state.loading = true;
  requestRender();
  try {
    // loadSupporting has no dependency on loadCore's selectedSessionId settling,
    // so fan it out in parallel rather than waiting a full wave for it.
    await Promise.all([
      loadCore().then(() => loadSession({ skeleton })),
      loadSupporting(),
    ]);
    state.lastFailedOp = null;
  } catch (error) {
    state.error = error.message;
    // Remember this op so the error banner can retry it.
    state.lastFailedOp = () => refreshAll();
  } finally {
    state.loading = false;
    requestRender();
    markRendered();
    scheduleBackgroundRefresh();
    scheduleSessionsWatch();
    scheduleBenchmarkPoll();
  }
}

/// Seconds until the next background refresh. An ACTIVE run (gateway oxloop,
/// client stream, swarm, router) shortens the configured idle interval to 3s:
/// after a mid-stream reload the operator is watching for the completing
/// answer, and waiting out a 60s idle interval read as a dropped indicator
/// (the audit's A6.1 lag). A run live on any NON-selected thread counts too —
/// the rail's `running` badge renders from the sessions list, so the idle
/// cadence kept a healthy background run badge-less for up to a minute after
/// start (and stale for a minute after end). Pure — exported for the
/// contract test.
export function nextBackgroundRefreshSeconds(gatewaySettings, runs, sessions = []) {
  const seconds = Math.max(gatewaySettings?.background_refresh_seconds || 60, 5);
  const anyRunActive = !!runs?.oxloop
    || !!runs?.streaming
    || ["running", "streaming"].includes(runs?.swarm?.status)
    || ["running", "streaming"].includes(runs?.router?.status)
    || (Array.isArray(sessions) && sessions.some((session) => session?.active === true));
  return anyRunActive ? Math.min(seconds, 3) : seconds;
}

// One in-flight latch for the background tick: the timer body and the
// visibilitychange catch-up share it so a return-to-visible can't stack a
// second refresh on a tick that is still running.
let backgroundRefreshInFlight = false;

/// A run is live on the VIEWED thread — a native stream attached to it, or
/// the gateway-side oxloop run the tick's last full pass adopted. Other
/// threads' runs only light the rail badge, which the sessions list already
/// carries.
function selectedSessionHasLiveRun() {
  const sessionId = state.selectedSessionId;
  if (!sessionId) return false;
  const stream = state.streaming;
  if (stream?.sessionId === sessionId && stream.status !== "done" && stream.status !== "stopped" && stream.status !== "error") {
    return true;
  }
  return !!state.oxloop;
}

/// The live tick's refresh (F-DP-25): a run live on the viewed thread
/// mutates only its run mirrors — the transcript itself rides the SSE
/// stream, and the settings/supporting mirrors don't change mid-run. Four
/// requests instead of the full pass's ~20; the full pass stays for the
/// no-live-run case and the return-to-visible catch-up.
async function refreshLiveSessionMirrors(sessionId) {
  const id = encodeURIComponent(sessionId);
  const [sessions, oxloop, todos, goal] = await Promise.all([
    gateway("/api/v1/sessions"),
    gateway(`/api/v1/sessions/${id}/oxloop?detail=false`),
    gateway(`/api/v1/sessions/${id}/todos`).catch(() => null),
    gateway(`/api/v1/sessions/${id}/goal`).catch(() => null),
  ]);
  if (state.selectedSessionId !== sessionId) return;
  applySessionsList(sessions);
  state.oxloop = oxloop.active_run || oxloop.activeRun || null;
  state.lastRun = Array.isArray(oxloop.runs) && oxloop.runs.length ? oxloop.runs[0] : state.lastRun;
  attachActiveRun(sessionId);
  state.todos = todos?.todos ?? state.todos;
  const goalRow = goal?.goal ?? null;
  if (goalRow) {
    state.goal = {
      sessionId,
      ...goalRow,
      latest_verification: goal?.latest_verification ?? null,
      blocked_by: goal?.blocked_by ?? null,
    };
    if (isLiveGoalStatus(goalRow.status)) subscribeGoalEvents(sessionId);
  } else {
    state.goal = null;
  }
}

export async function runBackgroundRefreshTick({ full = false } = {}) {
  if (modal.open || state.loading || backgroundRefreshInFlight) return;
  backgroundRefreshInFlight = true;
  try {
    if (!full && selectedSessionHasLiveRun()) {
      await refreshLiveSessionMirrors(state.selectedSessionId);
    } else {
      await Promise.all([
        // skeleton: false — the tick re-runs this every cycle, and blanking
        // the painted transcript to the skeleton each time reads as a flicker.
        loadCore().then(() => loadSession({ skeleton: false })),
        loadSupporting(),
      ]);
    }
    // A background refresh that failed earlier shouldn't leave a stale error
    // banner up forever once the gateway recovers — clear errors this
    // background loop set (only those; a foreground run error stays).
    if (backgroundRefreshFailed) {
      backgroundRefreshFailed = false;
      state.error = null;
      state.lastFailedOp = null;
    }
    // Signature-guarded: if nothing visible changed (the common idle case),
    // skip the DOM rebuild entirely — no transcript re-parse, no focus loss.
    maybeRender(requestRender);
  } catch (error) {
    backgroundRefreshFailed = true;
    state.error = error.message;
    requestRender();
    markRendered();
  } finally {
    backgroundRefreshInFlight = false;
  }
}

export function scheduleBackgroundRefresh() {
  clearTimeout(refreshTimer);
  const seconds = nextBackgroundRefreshSeconds(state.gatewaySettings, {
    oxloop: state.oxloop,
    // Any thread's live stream keeps the poll fast — parallel streams make
    // this an any-active check, not the single slot.
    streaming: anyStreamActive(),
    swarm: state.swarm,
    router: state.router,
  }, state.sessions);
  // An ACTIVE run keeps the loop fast (see nextBackgroundRefreshSeconds); the
  // signature guard keeps these extra ticks cheap when nothing changed. A
  // HIDDEN window skips the tick entirely — ~21 endpoints of refresh traffic
  // competing with nothing (SSE terminal events still drive the
  // completing-answer refresh via finalizeStream, so a run finishing while
  // hidden is not lost) — and visibilitychange fires one catch-up refresh.
  refreshTimer = setTimeout(async () => {
    if (!document.hidden) await runBackgroundRefreshTick();
    scheduleBackgroundRefresh();
  }, seconds * 1000);
}

/// The catch-up half of the hidden suspension: one immediate background
/// refresh when the window becomes visible again. The tick's own guards
/// (modal open, foreground load in flight, in-flight latch) apply.
export function refreshOnVisible() {
  // Full pass: while hidden the webview's timers suspended, so the light
  // live path's mirrors may be stale — the full reload is the catch-up.
  void runBackgroundRefreshTick({ full: true });
}

// True while the last background refresh failed; cleared on the next success so
// the error banner self-heals. Lets the success path distinguish "error set by
// this background loop" from a foreground run-failure error the user should see.
let backgroundRefreshFailed = false;

export function scheduleBenchmarkPoll() {
  clearTimeout(benchmarkPollTimer);
  const runs = state.benchmarkResults?.runs || [];
  const active = runs.some((run) => run.status === "running" || run.status === "queued");
  if (!active && state.centerTab !== "benchmarks" && state.viewMode !== "benchmark-detail") return;
  benchmarkPollTimer = setTimeout(async () => {
    if (!modal.open && !state.loading && !document.hidden) {
      try {
        await loadSupporting();
        if (state.viewMode === "benchmark-detail" && state.selectedBenchmarkRunId) {
          const run = await fetchBenchmarkRun(state.selectedBenchmarkRunId);
          if (run) state.pinnedBenchmarkRun = run;
        }
        if (state.centerTab === "benchmarks") await loadAnalyticsTab({ surface: "runs" });
        maybeRender(requestRender);
      } catch (error) {
        state.error = error.message;
        requestRender();
        markRendered();
      }
    }
    scheduleBenchmarkPoll();
  }, 3000);
}

/**
 * Run `work`, then refresh. Pass `refresh` for a narrower loader+render on
 * scoped mutations so we don't re-fetch 11 endpoints after a one-field change
 * (e.g. selecting a thread's agent only needs the fleet). Omit it for the
 * default full refreshAll. Errors are captured into `state.error` with a retry
 * bound to the original op.
 */
export async function mutate(work, refresh) {
  try {
    state.error = null;
    await work();
    if (typeof refresh === "function") {
      await refresh();
    } else {
      await refreshAll();
    }
    state.lastFailedOp = null;
  } catch (error) {
    state.error = error.message;
    // Retry re-runs the work and its refresh. Bind a fresh closure each time.
    const workRef = work;
    const refreshRef = refresh;
    state.lastFailedOp = () => mutate(workRef, refreshRef);
    requestRender();
    // The error banner renders in the center pane and is covered by an open
    // modal (a native <dialog> in the top layer), so a failure from a modal
    // form — save provider, rename, settings — looks like "nothing happened".
    // Echo it as a toast too, which sits above the modal.
    if (modal?.open) showToast(error.message, "bad");
  }
}

/** Retry the last operation that set `state.error`. No-op if there's nothing to retry. */
export async function retryLastFailed() {
  const op = state.lastFailedOp;
  if (!op) return;
  await op();
}

/* ─── Command Center (cross-session in-flight surface) ─── */

/// Fetch the enriched in-flight snapshot (GET /api/v1/command-center) into
/// `state.commandCenter`. Failures land in `state.commandCenter.error` so the
/// panel shows an inline error + Retry instead of a perpetual spinner; the
/// previous snapshot stays visible (the poll keeps serving the last good
/// frame on a flaky gateway). The ended tail's filter + page depth ride the
/// request; the gateway clamps both and echoes the effective values, which
/// this adopts so paging continues from the server's truth.
export async function loadCommandCenter() {
  const params = new URLSearchParams();
  if (state.commandCenter.endedFilter && state.commandCenter.endedFilter !== "all") {
    params.set("ended_channel", state.commandCenter.endedFilter);
  }
  params.set("ended_limit", String(state.commandCenter.endedLimit || 40));
  const data = await gateway(`/api/v1/command-center?${params}`);
  state.commandCenter.runs = data.runs || [];
  state.commandCenter.attention = data.attention || [];
  state.commandCenter.recentlyEnded = data.recently_ended || [];
  state.commandCenter.lastRefresh = data.generated_at || new Date().toISOString();
  if (data.recently_ended_limit) state.commandCenter.endedLimit = data.recently_ended_limit;
  // `[command_center]`'s stall age: the age past which a waiting thread's pill
  // stops wearing warn ink. Adopted, never defaulted — the config is the
  // authority and a snapshot that omits the field (an older gateway) must not
  // be read as 0.
  if (typeof data.stalled_after_minutes === "number") {
    state.commandCenter.stalledAfterMinutes = data.stalled_after_minutes;
  }
  state.commandCenter.error = null;
  state.commandCenter.loading = false;
  state.commandCenter.viewers = await loadRunViewers(state.commandCenter.runs);
  // Context frames for the rows' context-left chips ride the same refresh,
  // fire-and-forget: the snapshot returns without waiting and the next poll
  // paints whatever landed.
  void loadRunContextFrames(state.commandCenter.runs);
  return data;
}

/// Viewer presence for the Command Center's run rows ("the phone is watching
/// this run"): one read-only GET per distinct thread-backed session, this
/// client's own label excluded from each list. GET never registers presence —
/// glancing at the Command Center must not make the operator look like a
/// watcher. Benchmark rows have no session and are skipped; a per-session
/// failure (a just-deleted thread, a flaky gateway) degrades to an empty
/// list, never a failed refresh — presence is cosmetic (render/watching.js).
async function loadRunViewers(runs) {
  const sessions = [
    ...new Set(runs.filter((run) => run.session_id).map((run) => run.session_id)),
  ].slice(0, 12);
  const entries = await Promise.all(
    sessions.map(async (sessionId) => {
      try {
        const result = await gateway(
          `/api/v1/sessions/${encodeURIComponent(sessionId)}/view-state`,
        );
        const others = (result?.viewers ?? []).filter(
          (entry) => entry?.viewer && entry.viewer !== viewerLabel(),
        );
        return [sessionId, others];
      } catch {
        return [sessionId, []];
      }
    }),
  );
  return Object.fromEntries(entries);
}

/// Context frames for the Command Center's run rows (the context-left chip):
/// one reconcile per distinct thread-backed session, throttled to
/// COMMAND_CENTER_CONTEXT_TTL_MS per session — the board polls every 2s but a
/// frame is a prompt assembly on the gateway, so the chips ride a slower truth
/// like every other background context read (the Context window's own poll is
/// 5s). The write goes through the one session-scoped store
/// (state/context-usage.js), so the chip can never disagree with the thread's
/// header meter. Benchmark rows are skipped: their `benchmark:` /
/// `benchmark-task:` session ids are harness namespaces (render/command-center.js
/// names the same rule), never operator threads. Capped like the viewer
/// fan-out; a session without a frame (a failed read, a row past the cap)
/// simply renders no chip.
const COMMAND_CENTER_CONTEXT_TTL_MS = 10_000;
const COMMAND_CENTER_CONTEXT_MAX = 12;
async function loadRunContextFrames(runs) {
  const sessions = [
    ...new Set(
      runs
        .map((run) => run.session_id)
        .filter((id) => id && !id.startsWith("benchmark:") && !id.startsWith("benchmark-task:")),
    ),
  ].slice(0, COMMAND_CENTER_CONTEXT_MAX);
  await Promise.all(
    sessions.map(async (sessionId) => {
      const frame = contextFrame(sessionId);
      if (frame?.at && Date.now() - frame.at < COMMAND_CENTER_CONTEXT_TTL_MS) return;
      try {
        await reconcileContextFrame(sessionId);
      } catch {
        // The chip is cosmetic pressure ink — a dead read keeps the last
        // frame (or renders nothing) rather than failing the refresh.
      }
    }),
  );
}

export async function pauseRun(runId) {
  return gateway(`/api/v1/runs/${encodeURIComponent(runId)}/pause`, { method: "POST" });
}

export async function resumeRun(runId) {
  return gateway(`/api/v1/runs/${encodeURIComponent(runId)}/resume`, { method: "POST" });
}

export async function cancelRun(runId) {
  return gateway(`/api/v1/runs/${encodeURIComponent(runId)}/cancel`, { method: "POST" });
}

/// Operator context compaction for `sessionId` (POST /api/v1/sessions/:id/compact):
/// summarizes the older message prefix and pins the checkpoint the session's
/// next run honors, returning the before/after receipt. This is the Command
/// Center's per-row Compact path — it posts the checkpoint directly (the same
/// `runtime::compact_session` core the `/compact` slash dispatch runs) and
/// needs no send channel, so it fires while a run is live. The thread-menu /
/// composer path sends the `/compact` line instead: one dispatch that leaves
/// the receipt as a transcript row.
export async function compactSession(sessionId) {
  return gateway(`/api/v1/sessions/${encodeURIComponent(sessionId)}/compact`, { method: "POST" });
}

/// Poll the Command Center while its floating window is open. Mirrors
/// scheduleBenchmarkPoll: a self-rescheduling timeout; `startCommandCenterPoll`
/// kicks it off on window-open and `stopCommandCenterPoll` clears it on close
/// so an idle app never polls in the background. A phone runs the slower
/// cadence: the sheet is a glanceable board on cellular, where 2s is battery
/// and data for a list that changes a few times a minute. The threshold is
/// the shared SHEET_VIEWPORT_MAX (viewport.js — no import cycle).
const COMMAND_CENTER_POLL_MS = 2000;
const COMMAND_CENTER_POLL_MS_PHONE = 5000;
export function startCommandCenterPoll() {
  stopCommandCenterPoll();
  commandCenterPollTimer = setTimeout(async () => {
    try {
      await loadCommandCenter();
      maybeRender(requestRender);
    } catch (error) {
      state.commandCenter.error = error.message;
      state.commandCenter.loading = false;
      maybeRender(requestRender);
    }
    // Keep polling only while the window is still open.
    if (state.floatWindows.command.open) startCommandCenterPoll();
  }, isSheetViewport() ? COMMAND_CENTER_POLL_MS_PHONE : COMMAND_CENTER_POLL_MS);
}

export function stopCommandCenterPoll() {
  clearTimeout(commandCenterPollTimer);
  commandCenterPollTimer = null;
}

/// Drop the Command Center's last snapshot on every close path (window ×,
/// outside-click dismissal, Escape, rail toggle). The board is a cross-session
/// working view, not a durable record — every row, viewer chip, context frame
/// and ended-run tail re-fetches on the next open. Leaving it resident after a
/// close was the overlay-close-retain audit's finding: a long session retained
/// the largest cross-session payload the desktop holds for a window nobody was
/// looking at. The two small persisted paging preferences (`endedFilter`,
/// `endedLimit`) are operator choices, not fetched data, so they survive — as
/// do the board's section folds (`sections`, also an operator choice) and
/// `[command_center]`'s `stalledAfterMinutes`, which is config rather than a
/// fetch and is re-echoed by every snapshot.
export function releaseCommandCenterSnapshot() {
  state.commandCenter.runs = [];
  state.commandCenter.attention = [];
  state.commandCenter.recentlyEnded = [];
  state.commandCenter.viewers = {};
  state.commandCenter.lastRefresh = null;
  state.commandCenter.loading = false;
  state.commandCenter.error = null;
}

/// The benchmark run-target roster (provider profiles + external `pier:`
/// targets). Fetched when the run wizard opens; a failed fetch yields an empty
/// roster so the wizard still opens — provider targets always render.
export async function refreshBenchmarkTargets() {
  try {
    const data = await gateway("/api/v1/benchmarks/targets");
    state.benchmarkTargets = Array.isArray(data?.targets) ? data.targets : [];
  } catch {
    state.benchmarkTargets = [];
  }
}

/// The external `pier:<name>` roster with the `[benchmark.pier]` harness
/// context it runs in: each target's `args` (which select the agent and the
/// model inside the container), its reasoning pin, and whether this host's
/// harness is armed at all. Externals are config, so this is the surface that
/// writes them — no `config.toml` hand-edit, no gateway restart.
export async function refreshPierTargets() {
  try {
    const data = await gateway("/api/v1/benchmarks/pier-targets");
    state.pierTargets = data && Array.isArray(data.targets) ? data : null;
  } catch {
    state.pierTargets = null;
  }
  return state.pierTargets;
}

/// Create (`previousName` empty) or replace one external target. The gateway
/// answers with the roster its save produced, so the caller re-renders from the
/// server's truth rather than the form's guess.
export async function savePierTarget({ name, model, args, env }, previousName = "") {
  const body = { name, model, args };
  if (env) body.env = env;
  const path = previousName
    ? `/api/v1/benchmarks/pier-targets/${encodeURIComponent(previousName)}`
    : "/api/v1/benchmarks/pier-targets";
  const data = await gateway(path, { method: previousName ? "PUT" : "POST", body });
  state.pierTargets = data && Array.isArray(data.targets) ? data : state.pierTargets;
  return state.pierTargets;
}

export async function deletePierTarget(name) {
  const data = await gateway(`/api/v1/benchmarks/pier-targets/${encodeURIComponent(name)}`, { method: "DELETE" });
  state.pierTargets = data && Array.isArray(data.targets) ? data : state.pierTargets;
  return state.pierTargets;
}
