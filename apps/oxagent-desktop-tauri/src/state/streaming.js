// Streaming chat client: drives in-flight assistant turns from
// `invoke("stream_agent_activity")` → Tauri Channel → state reducer →
// throttled render.
//
// Threads stream in PARALLEL: every send installs its own entry into
// `state.streams` (keyed by session id) and folds its channel's frames into
// that entry, so a run on thread B never touches thread A's live bubble. The
// render layer reads the VIEWED session's entry through the `state.streaming`
// accessor (state/core.js). The gateway enforces one run per session, which
// is what the same-thread queue is for.
//
// The channel callback fires once per typed AgentActivityEvent; we coalesce
// deltas and schedule at most one render per animation frame so a fast stream
// (100+ tokens/sec) never reflows the DOM per token. Markdown re-parse is also
// throttled — it's the single most expensive part of the render, so we
// re-parse on a fixed cadence (every ~80ms) rather than per token, and always
// once on completion.
//
// Lifecycle: thinking → streaming → done | error | stopped. The terminal
// states are sticky until the next send clears them. A stopped stream keeps
// whatever partial text accumulated.

import { invoke, Channel } from "@tauri-apps/api/core";
import { fetchLiveTurn } from "../api.js";
import { isLiveStreamStatus, selectedSession, state } from "./core.js";
import { absoluteHistoryLength, messageAtIndex } from "./history-window.js";
import { requestRender, requestTranscriptRender, requestChatRender, requestBenchTranscriptRender, requestSidebarRender, maybeRender } from "./render-scheduling.js";
import { isLiveTraceOpen, resetLiveTraceOpen, armReasoningCarry } from "./live-trace-open.js";
import { handleCanvasActivity } from "./canvas.js";
import { openFloatWindow } from "./float.js";
import { invalidateProjectDiffs } from "./project-diff.js";
import {
  applyContextPressure,
  reconcileContextFrame,
  unwatchContextFrame,
  watchContextFrame,
} from "./context-usage.js";
import { freshThreadTitle } from "./format.js";
import { isBenchmarkSessionId } from "./benchmarks.js";
import { noteRunActivity, fetchActiveRun } from "./run-watch.js";
import { noteStreamEnded, noteStreamStarted, maybeFireRecycle } from "./webview-recycle.js";
import { playRunSound, playRetryBlip, playApprovalSound, primeAudioContext } from "./sounds.js";
import { noteRunSettled } from "./run-settled.js";
import { applyChatSubagentEnvelope } from "./chat-subagents.js";
import { gateway, loadCore, loadSession, refreshSessionsList, lastUserTurnFor } from "../api.js";
import { renderMarkdown } from "../lib/markdown.js";
import { parseLiveMarkdown } from "../lib/live-markdown.js";
import { noteStreamActivity } from "../lib/perf-hud.js";
import { pollSessionTitle } from "../render/messaging.js";
import { showToast } from "../render/_internal.js";

// Pressure threshold above which the meter turns red and a warning toast fires.
// Below this the meter just reflects usage silently.
const CONTEXT_PRESSURE_WARN = 0.9;

// Transcript depth past which the drift nudge fires once per
// session: the ledger's wrong-task streak ran at 260 messages and the control
// landed first try in an empty one. The nudge is advisory — one toast, then a
// per-session latch so it never nags.
const DRIFT_NUDGE_MIN_MESSAGES = 100;
const driftNudgedBySession = new Set();

// Approvals that were pending when the page last died (a dev full-reload, an
// app relaunch) — recovered from the gateway's pending-approvals route on
// session load. The live cards on `state.streaming` die with the page, and a
// reload mid-approval used to orphan the floater entirely: the run sat busy on
// an invisible approval until the 30-minute broker timeout. These cards live
// at module level, render through the same floater, and retire on a resolve,
// an `approval_resolved` event, or the run's terminal. Every successful
// `recoverPendingApprovals` call replaces the session's set wholesale, so a
// set can never outlive the approval rows it mirrors.
const recoveredApprovals = new Map();

/// Store gateway approval rows (`GET /sessions/:id/oxloop/approvals`) as
/// floater cards for `sessionId`. An empty list clears — the gateway is the
/// source of truth for what is still pending. `question` approvals are
/// recoverable: the listing carries the row's structured `arguments_json`
/// (the question/options payload), so a recovered question card is fully
/// answerable, not a half-usable ask.
export function recoverPendingApprovals(sessionId, rows) {
  const cards = (Array.isArray(rows) ? rows : [])
    .filter((row) => row?.id)
    .map((row) => ({
      approvalId: row.id,
      toolCallId: null,
      toolName: row.tool_name,
      preview: row.command || "",
      reason: row.reason || null,
      argumentsJson: row.arguments_json ?? null,
      // A delegation child's row (swarm wave / `grug_agent` subagent): the
      // parent's approvals listing folds it in, tagged with its owning
      // session, so the operator sees (and can resolve) the stop the child
      // is parked on.
      child: !!row.child,
      childSessionId: row.child ? row.session_id || null : null,
      recovered: true,
    }));
  recoveredApprovals.set(sessionId, cards);
  // A viewed thread's own approvals drive the floater; cards for any OTHER
  // thread feed the header's waiting chip (render/chat.js pendingDecisionChip)
  // and the rail's needs-you chips. Either way the paint is what carries the
  // change — the header has no signature gate of its own, so a non-viewed
  // recovery renders too.
  if (cards.length) requestRender();
}

/// Every approval waiting on a decision for `sessionId` — recovered cards
/// first, then the live stream's (a live card wins on the same approvalId: it
/// carries the richer event payload, e.g. raw arguments for file writes). The
/// stream's singular `pendingApproval` mirror backs the batch the way the
/// floater always has, for surfaces that predate it.
export function approvalsForSession(sessionId) {
  const s = streamFor(sessionId);
  const liveBatch = s ? s.pendingApprovals || [] : [];
  const live = liveBatch.length
    ? liveBatch
    : s?.pendingApproval
      ? [s.pendingApproval]
      : [];
  const recovered = (recoveredApprovals.get(sessionId) || []).filter(
    (card) => !live.some((l) => l.approvalId === card.approvalId),
  );
  return [...recovered, ...live];
}

/// Drop one recovered card (its resolve path ran without a live stream to
/// emit `approval_resolved`).
export function retireRecoveredApproval(sessionId, approvalId) {
  const before = (recoveredApprovals.get(sessionId) || []).length;
  const remaining = (recoveredApprovals.get(sessionId) || []).filter(
    (card) => card.approvalId !== approvalId,
  );
  recoveredApprovals.set(sessionId, remaining);
  if (remaining.length !== before) requestRender();
}

/// Drop every recovered card for `sessionId` — the run reached a terminal
/// state, which resolves or times out all of its approvals server-side.
export function clearRecoveredApprovals(sessionId) {
  recoveredApprovals.delete(sessionId);
}

// ─── Run re-attach ───
// A page reload (a vite full-reload in the oxdev loop, an app relaunch)
// orphaned the live view: the run kept going gateway-side while the window
// showed only the busy composer + run-watch banner. `attachActiveRun` adopts
// a gateway-active run into THIS reducer through the re-attach SSE
// (`GET /sessions/:id/oxloop/events`), so the live bubble, tool timeline, and
// approvals resume with no new POST and no duplicated run.
const attachInFlight = new Set();
// Sessions whose subscribe failed, keyed to the run that failed and when. The
// guard exists so a dead route is not hammered on every background refresh — it
// is a BACKOFF, not a ban, because the attach is the only liveness source a
// watched bench cell has: a permanent record would leave that pane feedless for
// the whole run with nothing able to clear it. Past the window the same run is
// retried; a new run id retries immediately, and an explicit open clears it.
const ATTACH_RETRY_MS = 10_000;
const attachFailedRun = new Map();

/// True while the last failed subscribe for this session still holds off a
/// retry. `Date.now` (not a timer) so a poll tick is what re-arms the attach.
function attachHeldOff(sessionId, runId) {
  const failed = attachFailedRun.get(sessionId);
  if (!failed || failed.runId !== runId) return false;
  return Date.now() - failed.at < ATTACH_RETRY_MS;
}

/// Drop the failed-subscribe record so the next attach may try at once. An
/// explicit operator act — opening a cell's transcript, opening a thread — is
/// exactly the moment a retry is worth spending.
export function clearAttachFailure(sessionId) {
  if (sessionId) attachFailedRun.delete(sessionId);
}

/// Clear the in-flight/latch mirrors — test isolation only.
export function resetAttachLatchesForTest() {
  attachInFlight.clear();
  attachFailedRun.clear();
  oxloopSubscribed.clear();
}

// Own sends subscribe the oxloop events stream BESIDE their local activity
// stream: the gate frames (`oxloop.*` nudges, exhausted-context, …) ride only
// that stream, and `attachActiveRun` refuses to double-attach a live local
// stream — without this, an own-send run's hold family never reaches the
// reducer (the spiral drill's invisible-nudge finding). Activity envelopes
// arriving on both paths are dropped by the reducer's sequence hardening;
// the gate frames fold into the nudge ledger.
const oxloopSubscribed = new Set();
export function subscribeOxloopGateFrames(sessionId) {
  if (!sessionId || oxloopSubscribed.has(sessionId)) return;
  oxloopSubscribed.add(sessionId);
  const channel = new Channel();
  channel.onmessage = (event) => {
    if (event?.type === "error") return;
    // Gate frames only matter while THIS session's run is live; late frames
    // after the stream finalized have nowhere to go.
    if (!isStreaming(sessionId)) return;
    handleStreamEvent(event, sessionId);
  };
  invoke("stream_oxloop_events", {
    onEvent: channel,
    baseUrl: state.baseUrl,
    path: `/api/v1/sessions/${encodeURIComponent(sessionId)}/oxloop/events`,
    token: state.token,
  })
    .catch(() => {
      // Bridge failure: no gate frames this run; the send stream still works.
    })
    .finally(() => oxloopSubscribed.delete(sessionId));
}

export function attachActiveRun(sessionId) {
  // Per-session guard: another thread's live stream is no reason to refuse
  // this session's re-attach (parallel streams).
  if (!sessionId || isStreaming(sessionId) || attachInFlight.has(sessionId)) return;
  const activeRun = state.oxloop;
  if (!activeRun) return;
  const runId = activeRun.run_id || activeRun.runId;
  if (!runId) return;
  attachRunStream(sessionId, runId);
}

/// Subscribe to ONE run's `oxloop` event stream, folding its frames into that
/// session's own `state.streams` entry.
///
/// Session-scoped rather than view-scoped on purpose: the reducer routes every
/// frame by the id captured here, so a stream can belong to a session the
/// operator is NOT viewing — a parallel chat run, or a benchmark cell being
/// watched in the Bench pane — without touching the view mirror
/// `state.streaming` (which the chat pane, the composer, and the run strips
/// read as "the thread on screen").
export function attachRunStream(sessionId, runId) {
  if (!sessionId || !runId) return;
  if (isStreaming(sessionId) || attachInFlight.has(sessionId)) return;
  if (attachHeldOff(sessionId, runId)) return;
  attachInFlight.add(sessionId);
  // The stream state must exist before the first channel event lands — the
  // reducer reads it on every frame.
  const installed = { ...freshStreamingState(sessionId), attached: true, runId };
  state.streams[sessionId] = installed;
  // BG-1: a run joined mid-flight must not be blind to everything emitted
  // before the subscribe. The gateway's cursor-gated replay (`?since_seq=0`,
  // bounded by REPLAY_WINDOW_ROWS) first delivers the persisted `oxloop.*`
  // frames — the nudge-ledger/efficiency folds read the `event:{...}` shape
  // natively — then the live tail continues seamlessly; a run that finished
  // while the client was away closes with its terminal frame. Activity
  // envelopes (content/tool deltas) are not persisted, so the strip's target
  // for an in-flight call comes from the run-watch summary instead
  // (run-activity.js reads `state.oxloop`'s steps).
  const channel = new Channel();
  // Keep the snapshot and subscription join atomic for the watched cell.
  // Buffer only while its best-effort read is outstanding, with a hard cap.
  const joiningCell = benchWatchedSessionId() === sessionId;
  let queued = joiningCell ? [] : null;
  let seedStarted = false;
  let seedDeadline;
  const drain = (snapshot = null) => {
    const events = queued || [];
    queued = null;
    if (streamFor(sessionId) !== installed) return;
    const seeded = snapshot && seedLiveTurn(sessionId, snapshot);
    if (seeded && snapshot.run_id === runId) installed.seedSequence = snapshot.sequence;
    for (const event of events) {
      if (streamFor(sessionId) !== installed) break;
      handleStreamEvent(event, sessionId);
    }
  };
  const readSeed = () => {
    if (seedStarted || streamFor(sessionId) !== installed) return;
    seedStarted = true;
    void fetchLiveTurn(sessionId).then((snapshot) => drain(snapshot), () => drain())
      .finally(() => clearTimeout(seedDeadline));
  };
  channel.onmessage = (event) => {
    if (streamFor(sessionId) !== installed) return;
    if (event?.payload?.attach_ready) {
      readSeed();
      return;
    }
    if (event?.type === "error") {
      // Losing the subscription is not the run failing — tear the attached
      // view down quietly (the run-watch poll keeps the busy/Stop state
      // honest) and hold off the next retry briefly. The hold is a backoff:
      // a watched cell's own poll re-attaches once it expires.
      if (state.streams[sessionId] === installed && installed.attached) {
        clearStream(sessionId);
        attachFailedRun.set(sessionId, { runId, at: Date.now() });
      }
      attachInFlight.delete(sessionId);
      requestRender();
      return;
    }
    if (queued && event?.payload?.activity?.type !== "run_completed") {
      queued.push(event);
      if (queued.length >= 256) drain();
      return;
    }
    if (queued) drain();
    handleStreamEvent(event, sessionId);
    // The terminal activity cleared the stream through the reducer's
    // finalize path; release the in-flight latch so a later run can attach.
    if (!state.streams[sessionId]) attachInFlight.delete(sessionId);
  };
  invoke("stream_oxloop_events", {
    onEvent: channel,
    baseUrl: state.baseUrl,
    path: `/api/v1/sessions/${encodeURIComponent(sessionId)}/oxloop/events?since_seq=0${joiningCell ? "&attach_ready=1" : ""}`,
    token: state.token,
  })
    .catch(() => {
      // The invoke itself rejected (bridge failure) — same quiet teardown
      // and backoff as a transport error frame.
      if (state.streams[sessionId] === installed && installed.attached) {
        clearStream(sessionId);
      }
      attachFailedRun.set(sessionId, { runId, at: Date.now() });
      requestRender();
    })
    .finally(() => {
      attachInFlight.delete(sessionId);
    });
  // Seed the bubble with what already streamed before this client arrived.
  if (joiningCell) {
    // Older gateways don't send readiness. Fall back to the best-effort join
    // without holding live output beyond the deadline.
    seedDeadline = setTimeout(() => { drain(); readSeed(); }, 1000);
  } else {
    readSeed();
  }
  scheduleRender();
}

/// Paint the in-flight turn a client joined mid-flight (`GET /oxloop/live`).
///
/// Reasoning and content deltas are transient, so an attach has no history to
/// replay: without this the bubble stays empty until the next token, and the
/// first delta that arrives carries only the agent's bounded prefix — the text
/// then appears to start mid-stream. The seed paints the turn's own rows, oldest
/// first — text phases AND the tool calls between them, so a wall of thoughts
/// never hides what each one did — with each text row clocked by its own span
/// and each running call by its age. When the gateway had to drop rows to stay
/// inside its bound, the bubble says so rather than letting a trimmed thought
/// read as one that began mid-sentence.
///
/// Never clobbers live text: a delta that beat this read already owns the row.
export function seedLiveTurn(sessionId, snapshot) {
  if (!snapshot) return;
  const s = streamFor(sessionId);
  if (!s || s.terminalSeen || (s.runId && snapshot.run_id && s.runId !== snapshot.run_id)
    || (s.events || []).length > 0) return false;
  const now = Date.now();
  const phaseAge = Number.isFinite(snapshot.elapsed_ms)
    ? Math.max(0, snapshot.elapsed_ms)
    : 0;
  const rows = Array.isArray(snapshot.rows) ? snapshot.rows : [];
  if (rows.length) {
    if (snapshot.dropped_rows > 0 || rows.some((row) => row.truncated)) {
      foldEventRow(s, {
        kind: "advisory",
        text: "Earlier text from this turn was not retained — these rows are the newest the gateway still holds.",
      });
    }
    for (const row of rows) {
      const startedAt = now - (Number.isFinite(row.elapsed_ms) ? Math.max(0, row.elapsed_ms) : 0);
      if (row.kind === "content") seedTextRow(s, row.text, startedAt);
      else if (row.kind === "tool") seedToolRow(s, row, startedAt);
      else seedReasoningRow(s, row.text, row.chars, startedAt, seededReasoningEnd(row, startedAt, now));
      const assistantId = row.kind === "tool" ? row.assistant_message_id : row.message_id;
      if (assistantId != null) s.assistantMessage = { attempt: row.transcript_attempt, id: assistantId };
      Object.assign(s.events.at(-1), {
        attempt: row.transcript_attempt,
        messageId: row.message_id,
        assistantMessageId: row.assistant_message_id,
      });
    }
  } else {
    // A gateway that carries only the open phase: paint it alone.
    if (snapshot.reasoning) {
      seedReasoningRow(s, snapshot.reasoning, snapshot.reasoning_chars, now - phaseAge, now);
    }
    if (snapshot.content) seedTextRow(s, snapshot.content, now);
  }
  s.status = seededStatus(snapshot.phase);
  s.lastEventAt = now;
  s.rowsStructureDirty = true;
  maybeReparseStreaming(s, true);
  scheduleRender();
  return true;
}

/// Where a seeded reasoning row's clock stops. The gateway reports each row's own
/// span (`span_ms`) beside its age, because a closed row's age keeps growing for
/// the rest of the turn: clocking a settled `thought for Ns` to the age reports
/// how long ago the phase BEGAN, so eleven thoughts of 0–90 s read as
/// 8m → 1m → … → 1s. A row still open, or a gateway that predates the field,
/// keeps the reading that end: now.
function seededReasoningEnd(row, startedAt, now) {
  return Number.isFinite(row.span_ms) ? startedAt + Math.max(0, row.span_ms) : now;
}

/// One seeded tool row — the cell a re-attaching bubble paints between the
/// thoughts that produced it. A call the gateway still shows running comes back
/// live (`done: false`) so the row keeps its spinner instead of claiming a
/// result no client has seen.
function seedToolRow(s, row, startedAt) {
  foldEventRow(s, {
    kind: "tool",
    // A seeded row has no arguments and no output: the gateway's bounded
    // summary is its whole label, so the row says so.
    seeded: true,
    toolCallId: row.tool_call_id ?? null,
    name: row.tool_name || "tool",
    summary: row.tool_summary || row.tool_name || "tool",
    argumentsJson: null,
    error: null,
    outputPreview: null,
    success: row.tool_success ?? null,
    durationMs: Number.isFinite(row.tool_duration_ms) ? row.tool_duration_ms : null,
    startedAt: Number.isFinite(row.elapsed_ms) ? startedAt : null,
    done: row.tool_done !== false,
  });
}

/// One seeded reasoning row. `startedAt` is the row's own first delta, which is
/// where the think row's clock reads from.
function seedReasoningRow(s, text, chars, startedAt, lastDeltaAt) {
  const row = foldEventRow(s, { kind: "reasoning", text: "", parsed: "", stats: null });
  row.traceKey = `reasoning:live:${s.sessionId}:${s.events.length - 1}`;
  row.text = text;
  row.textDirty = true;
  row.stats = {
    chars: Number.isFinite(chars) ? chars : text.length,
    startedAt,
    lastDeltaAt,
  };
  // The compat fields describe the newest reasoning row, which is what the
  // legacy whole-run shape reads.
  s.reasoning = text;
  s.reasoningStats = row.stats;
}

/// One seeded answer row.
function seedTextRow(s, text, startedAt) {
  const row = foldEventRow(s, { kind: "text", text: "", parsedText: "", parsedAt: 0 });
  row.text = text;
  row.textDirty = true;
  row.stats = { startedAt, lastDeltaAt: startedAt };
  s.content = text;
}

/// The reducer's own status vocabulary for a seeded snapshot's phase name.
function seededStatus(phase) {
  if (phase === "reasoning") return "reasoning";
  if (phase === "writing") return "streaming";
  if (phase === "executing") return "executing";
  return "thinking";
}

/// Fire an OS notification + in-app toast when a run finishes while the
/// window is hidden (the user backgrounded the app or switched tabs) — or
/// while it finished on a thread the operator isn't looking at (parallel
/// streams: a background thread completing is exactly when a heads-up
/// matters). No-op when the completed run is the thread on screen — the live
/// transcript already shows completion, so a desktop notification would just
/// spam. The Web Notification API is used (Tauri's webview surfaces it
/// natively); permission is requested lazily on the first send. Best-effort:
/// any Notification failure is swallowed so it can never break the
/// run-completion path.
function notifyRunCompletion(status, sessionId) {
  const ok = status === "completed";
  // Severity follows the message: every non-completed terminal reaching here
  // is a failure (cancelled never calls this — the reducer's stop path does
  // not notify), so the toast reads as one beside the error tone.
  raiseBanner({
    sessionId,
    lead: ok ? "OxAgent run complete" : "OxAgent run ended",
    sentence: ok ? "the agent finished its task" : `the run ended (${status})`,
    severity: ok ? "good" : "bad",
  });
}

// The approval banner's coalescing window: the ask chime's own 4 s (the
// APPROVAL_CHIME_MIN_INTERVAL_MS in sounds.js — parity pinned in
// approval-sound.test.js), so a batch of questions is one knock and one
// banner even though the two clocks are independent.
const APPROVAL_BANNER_COALESCE_MS = 4_000;
let lastCoalescedBannerAt = 0;

/// The approval ask's banner: the chime is audio (preference-gated, silenced
/// by mute, blockable by autoplay policy) and the phone push needs a paired
/// phone — a backgrounded desktop window had no durable channel for the one
/// moment a run stops and waits on the operator. Same guards and copy shape
/// as the completion banner, coalesced so one burst of asks is one banner.
function notifyApproval(sessionId) {
  raiseBanner({
    sessionId,
    lead: "Approval needed",
    sentence: "the agent is waiting on you",
    severity: "info",
    coalesceMs: APPROVAL_BANNER_COALESCE_MS,
  });
}

// One banner path for the two moments worth walking back for. The copy
// names the thread — two parallel threads must not raise identical
// heads-ups; an untitled session keeps the generic copy rather than a bare
// uuid. The toast always lands (mute silences the noise floor, not
// messages); `state.muted` gates only the OS notification, and `silent:
// true` keeps the chime the app's one sound. A moment on the thread on
// screen while the window is visible needs no banner — the operator is
// already looking at it.
function raiseBanner({ sessionId, lead, sentence, severity, coalesceMs = 0 }) {
  const viewingThisRun = sessionId === state.selectedSessionId;
  if (typeof document !== "undefined" && !document.hidden && viewingThisRun) return;
  const thread = state.sessions?.find((s) => s.session_id === sessionId)?.title?.trim() || "";
  const title = `${lead}${thread ? ` — ${thread}` : ""}`;
  const body = thread ? `${thread}: ${sentence}.` : `${sentence[0].toUpperCase()}${sentence.slice(1)}.`;
  // Every banner names a thread, so every banner is one click from that
  // thread — a failed run's alert is the door to the failed transcript, not
  // a dead end. The action layer is imported lazily at click time: state is
  // transport/agent state and must not statically reach into actions/.
  showToast(body, severity, {
    label: "Open thread",
    onClick: () => openBannerThread(sessionId),
  });
  if (state.muted) return;
  if (coalesceMs) {
    if (Date.now() - lastCoalescedBannerAt < coalesceMs) return;
    lastCoalescedBannerAt = Date.now();
  }
  try {
    if (typeof Notification !== "undefined" && Notification.permission === "granted") {
      // silent: the OS notification must never add its own alert sound — the
      // chime is the one sound this app may make, and the preference gates it.
      // Where the webview routes notification clicks, a click lands on the
      // same thread the toast's action opens.
      const notification = new Notification(title, { body, silent: true });
      notification.onclick = () => openBannerThread(sessionId);
    }
  } catch {
    // Notification unavailable (test/headless) — the toast already covered it.
  }
}

// The action layer installs the banner's click-through at boot (actions.js
// registers actions/command-center.js's openSessionThread). State stays free of
// a static actions edge, and the edge is a one-time registration instead of a
// per-click dynamic import of a module the boot graph already loads — which is
// why that import could never split and only ever warned.
let openThreadFromBanner = null;

/// Install the action layer's thread opener for banner clicks. One call at
/// boot; until then, and if it is ever cleared, a banner click is a no-op.
export function setBannerThreadOpener(opener) {
  openThreadFromBanner = typeof opener === "function" ? opener : null;
}

/// Click-through shared by the banner toast and the OS notification: switch
/// to the named thread. Best-effort — a failed open must never turn a
/// heads-up into a second error.
function openBannerThread(sessionId) {
  if (!sessionId || !openThreadFromBanner) return;
  try {
    Promise.resolve(openThreadFromBanner(sessionId)).catch(() => {});
  } catch {
    // The opener's own error path owns the report; the banner has none.
  }
}

/// Lazily request OS notification permission on the first send, so completion
/// notifications can fire later without a prompt interrupting the run. No-op if
/// unsupported, already granted, or already denied.
function ensureNotificationPermission() {
  try {
    if (typeof Notification !== "undefined" && Notification.permission === "default") {
      Notification.requestPermission().catch(() => {});
    }
  } catch {
    // Notification API unavailable — silently skip.
  }
}

// Whether a stream is currently active on the given (or viewed) session.
// Parallel streams live in `state.streams` — the arg form scopes to one
// thread, the no-arg form to the viewed one; `anyStreamActive()` covers
// "anything running anywhere".
export function isStreaming(sessionId) {
  const s = streamFor(sessionId);
  return !!s && isLiveStreamStatus(s.status);
}

/// The session's stream entry — live or in its terminal keep-alive window —
/// or null. `sessionId` defaults to the viewed session. This is the read
/// accessors every cross-thread surface (attach, stop, approvals, finalize)
/// must use instead of the view-scoped `state.streaming`.
export function streamFor(sessionId) {
  const id = sessionId || state.selectedSessionId;
  return (id && state.streams[id]) || null;
}

/// Drop a session's stream entry (the explicit teardown for a specific,
/// possibly background, session).
export function clearStream(sessionId) {
  if (sessionId) delete state.streams[sessionId];
  // A dropped stream takes its replay latch with it: a stale latch on a
  // session that is later re-attached would hold the first live paints of the
  // new run for the full bound instead of issuing them at the live handoff.
  if (sessionId) replayLatched.delete(sessionId);
}

/// Whether any thread has a live stream right now. The single-slot guards
/// this replaces ("the window holds one stream slot") are gone — a stream on
/// another thread is no reason to block a send, a drain, or an attach.
export function anyStreamActive() {
  return Object.values(state.streams).some((s) => isLiveStreamStatus(s.status));
}

// Active error on the current session's last stream, if any (for the composer
// and inline error card to read).
export function streamError() {
  const s = state.streaming;
  if (s && s.sessionId === state.selectedSessionId && s.status === "error") {
    return s.error;
  }
  // Durable fallback: the history reload clears state.streaming, and a
  // CLIENT-side failure (dropped stream, invoke rejection) leaves no gateway
  // run record for the run banner to surface — so the error card would flash
  // ~300 ms and vanish with no explanation. Keep those errors per-session
  // until the user retries, stops, or dismisses them. Provider-side failures
  // (auth/llm_error/…) are NOT stored — the run banner is their durable
  // surface (#311). `durable` tells the card to render the Dismiss affordance.
  const stored = lastClientErrorBySession.get(state.selectedSessionId);
  return stored ? { ...stored, durable: true } : null;
}

// Client-side stream errors that have no other durable surface. Provider-side
// categories are deliberately excluded — the gateway persists a run record for
// them and the run-status banner surfaces it after a reload. "network" is a
// client-side category by the same standard: the gateway never accepted the
// send (unreachable / non-2xx before the stream opened), so no run record
// exists and the durable card is the only thing that survives a reload.
const CLIENT_ERROR_CATEGORIES = new Set(["dropped", "unknown", "network"]);
const lastClientErrorBySession = new Map();

// Returns whether the card took ownership, so the caller can hand the failure
// to exactly one surface. Provider-side categories are deliberately excluded —
// the gateway persists a run record for them and the run-status banner is
// their durable surface (#311).
function rememberClientError(sessionId, error) {
  if (!error || !CLIENT_ERROR_CATEGORIES.has(error.category)) return false;
  lastClientErrorBySession.set(sessionId, error);
  return true;
}

function clearClientError(sessionId) {
  lastClientErrorBySession.delete(sessionId);
}

/// The shell's stream command returns the instant it forwards the terminal
/// `summary` frame, while the run's `run_completed` activity crosses the Tauri
/// channel as its own message — so it can land one task behind the invoke
/// resolution. Observed live: a completed run (answer persisted, row intact)
/// wore the dropped card because the guard read the still-live status before
/// the terminal folded. Yield a few task turns before calling the stream dead;
/// a stream that settled on its own is no longer this send's live surface and
/// needs no card. Turns (not wall-clock) on purpose — a polled deadline hangs
/// under a frozen clock and stretches under fake timers.
const TERMINAL_SETTLE_TURNS = 8;

async function terminalFrameSettled(stream, sessionId) {
  const settled = () =>
    !isLiveStreamStatus(stream.status) || state.streams[sessionId] !== stream;
  for (let turn = 0; turn < TERMINAL_SETTLE_TURNS && !settled(); turn += 1) {
    await new Promise((resolve) => setTimeout(resolve, 0));
  }
  return settled();
}

/// e2e soak F10: the send clears the draft optimistically; if the run never
/// reached the gateway (nothing streamed) and the user hasn't started typing
/// a replacement, put their words back. Shared by every transport-failure
/// terminal — the invoke-rejection catch, error events (the shell and the web
/// harness both emit category "network" when the gateway is unreachable), and
/// dropped streams — so the restore can't regress on one path alone.
///
/// An ACTIVITY already having arrived means the gateway accepted the run: the
/// message is persisted in the transcript and the error card's Retry/Resend
/// covers re-running. Restoring there re-stuffs words the transcript already
/// has — the operator's next send concatenates onto them and lands a
/// Duplicated, mangled message (probe: "…blow up/status" sent as one
/// row). Only transport-dead sends (no activity ever) get the restore.
/// Whether any assistant text has landed this run. The folded rows are the
/// authority (content deltas no longer feed s.content — see the content_delta
/// case); the whole-run mirror still counts, for the legacy producers and the
/// terminal frame's full content. Transport-failure guards ("did anything
/// arrive?") must read this instead of s.content alone, or a row-fed run
/// counts as never-started and the operator's words get re-stuffed over a
/// transcript that already has them.
export function hasStreamedText(s) {
  if (!s) return false;
  if ((s.content || "").trim()) return true;
  return (s.events || []).some((row) => (row.text || "").trim());
}

/// Put the operator's words back when a delivery never landed. The composer
/// gives the draft up at dispatch — that instant clear is what makes a
/// delivery feel acknowledged, and it is also the double-submit guard, so it
/// cannot simply wait for the round-trip. The other half of that contract is
/// this: until something confirms the message was accepted, the words are
/// still the operator's. Shared by the send path's transport-failure restore
/// and the mid-run delivery actions (steer / queue / interrupt), so the two
/// halves cannot drift apart.
///
/// A replacement the operator typed or re-staged while the request was in
/// flight always wins — the failed text only fills an empty composer. Returns
/// whether anything was restored, so a receipt can say so honestly.
export function restoreComposerWords(sessionId, message, attachments = []) {
  if (!sessionId || !String(message || "").trim()) return false;
  let restored = false;
  if (!String(state.drafts[sessionId] || "").trim()) {
    state.drafts[sessionId] = message;
    restored = true;
  }
  if (!state.attachments.length && attachments.length) {
    state.attachments = [...attachments];
    restored = true;
  }
  if (restored) localStorage.setItem("oxagent.drafts", JSON.stringify(state.drafts));
  return restored;
}

function restoreSwallowedDraft(sessionId, s) {
  if (!s) return;
  if (s.lastSequence != null) return;
  if (hasStreamedText(s)) return;
  // A keepComposer send never gave up the composer's words — and its own
  // programmatic line must not fill an empty draft it never owned.
  if (s.composerKept) return;
  restoreComposerWords(sessionId, s.lastMessage, s.sentAttachments);
}

/// Drop the durable client-side error card (the card's Dismiss button). The
/// run-status banner mirrored this failure into `state.lastRun` before the
/// card owned it, so the mirror is cleared here too — otherwise dismissing the
/// card left the banner standing and the operator had to dismiss one failure
/// twice.
export function dismissStreamError(sessionId = state.selectedSessionId) {
  clearClientError(sessionId);
  if (state.lastRun?.clientError) state.lastRun = null;
  requestRender();
}

let renderScheduled = false;
let renderTimer = null;
let lastStreamRenderAt = 0;
let queueSequence = 0;
const PARSE_THROTTLE_MS = 80;
// Self-monitoring parse backpressure: when a row parse measures expensive,
// the next one waits proportionally longer, so total parse work stays a bounded
// fraction of the main thread no matter how large the live segments grow.
// Cheap parses (≤20ms) keep the 80ms cadence; a 250ms parse stretches the
// cadence to 1s; PARSE_BACKOFF_MAX_MS is the ceiling. Without this, a
// megabyte-scale reasoning segment re-parsed every 80ms and starved the
// webview's event loop — the input-death freeze (four app instances in a row
// on 2026-09-14).
const PARSE_BACKOFF_FACTOR = 4;
const PARSE_BACKOFF_MAX_MS = 2000;
// Stream-driven renders cap paint frequency — one floor for every stream
// scope, 30 fps: the wider diff surfaces (sidebar, header, footer, inspector,
// tool cells) and the transcript's text deltas both advance at the same
// cadence, so a burst of token activity can never render the shell slower
// than 30 frames a second (a render per animation frame per token activity
// bought nothing and the constant in-place DOM mutation is what defeats
// clicks on stable surfaces mid-stream — the e2e audit F3 symptom that
// patch()'s identical-HTML skip only half-covers — while 10 fps read as
// blocky chunks on fast providers). A delta paint's fast path patches just
// the live row's children (O(tail)); the visible-tail render advances the
// text one paint per floor. `force` (status flips, approvals, terminal
// frames) still renders immediately.
const STREAM_RENDER_MIN_MS = 32;
const DELTA_RENDER_MIN_MS = 32;

// Which surface the pending paint must cover. Scope ladder, smallest first:
//   "transcript" — streaming TEXT deltas (reasoning/content) only change the
//     live bubble inside #transcript; the composer, sidebar, header, footer,
//     and inspector are never re-diffed by token arrivals (the per-delta
//     full-app pass is what stripped the composer textarea's inline height
//     every frame and read as the composer "twerking" mid-stream).
//   "chat" — discrete high-frequency activities whose render target sits in
//     the chat pane but outside the transcript: the header's status label
//     and pressure meter. They must not take the FULL render — re-diffing the
//     sidebar, footer, and inspector on every iteration boundary / LLM call is
//     the flash-frame amplifier behind the streaming UX symptoms.
//   "full" — everything else (approvals and their floater, run_started,
//     terminal frames) — plus tool cells WHEN the operator has the inspector's
//     Activity tab open (it renders the live tool timeline outside the chat
//     pane; see `toolCellScope` below).
// The scope only ever upgrades transcript→chat→full, never downgrades, so a
// delta arriving while a bigger paint is pending is covered by it.
let pendingScope = "transcript";
const SCOPE_ORDER = { transcript: 0, chat: 1, full: 2 };

// The dispatch-session clamp. While a BACKGROUND
// session's stream event is being folded, wide paint scopes clamp to the rail
// rung on their own slot: the reducer's changes for that session live on its
// own transcript rows (painted when the thread is opened) and its rail row
// (fed by the sessions slice) — the full shell has nothing to show for them.
// Measured on the desktop-perf fixture with four parallel runs: background
// nudge and terminal frames asked for 24 full-scope paints in one churn
// window (8 landed after coalescing) where the viewed surface needed zero.
//
// The clamp is synchronous-scoped: `dispatchSessionId` is cleared in a
// microtask, so timers, rAF flushes, and everything after the dispatch's
// stack unwinds schedule with the normal viewed ladder.
let dispatchSessionId = null;
let pendingRailScope = false;
let pendingViewedScope = false;
// A paint whose target is the watched bench cell's transcript section (the
// Bench pane's own #transcript) rather than the viewed chat's. Exclusive of
// pendingViewedScope per fold — the dispatch clamp routes a fold to exactly one
// live surface — but a bench delta may land while a viewed paint is pending, in
// which case both fire (different sections, both correct).
let pendingBenchScope = false;

/// The session the Bench pane's cell transcript is watching, when that pane is
/// the center surface. A watched cell streams into `state.streams[<cell>]` —
/// never `state.streaming` — so every clamp below must treat it as a live
/// surface of its own rather than "a background session with nothing on
/// screen". Read straight off state: importing bench-transcript here would
/// cycle (it attaches streams through this module).
function benchWatchedSessionId() {
  if (state.viewMode !== "benchmark-cell") return null;
  return state.benchTranscript?.sessionId || null;
}

// The replay latch. `attachActiveRun` re-attaches with `?since_seq=0`, and the
// gateway first redelivers the live run's PERSISTED history as
// `replayed: true` frames before the live tail continues. Those frames are past
// tense: the operator gains nothing watching them repaint one per throttle
// window, and the replay of a multi-minute run spans SECONDS — measured on the
// desktop-perf fixture, opening a thread with a live run spent ~38
// transcript-scoped paints on catch-up alone (37.7 mean, max 74).
//
// So a paint requested while the VIEWED thread is still replaying is HELD: the
// scope keeps upgrading (upgrade-only, never downgrade), but no timer is armed.
// It is issued the moment the live tail resumes. The hold is time-bounded by
// REPLAY_HOLD_MAX_MS so a replay that never ends — the run finished while the
// client was away, making a replayed terminal the last frame — still paints;
// without that bound the pane would keep the catch-up's last intermediate state
// forever.
const REPLAY_HOLD_MAX_MS = 250;
const replayLatched = new Set();
const submittingSessions = new Set();
let paintHeld = false;

/// Reset the render scheduler, replay latch and in-flight send latch between
/// tests. Pending frame callbacks would otherwise survive a fake-timer
/// teardown and leave `renderScheduled` true for the next test; a failed
/// streaming test must not leave its session latch blocking every later send.
export function resetStreamRenderForTest() {
  renderScheduled = false;
  if (renderTimer != null) {
    if (typeof cancelAnimationFrame === "function") cancelAnimationFrame(renderTimer);
    clearTimeout(renderTimer);
  }
  renderTimer = null;
  lastStreamRenderAt = 0;
  pendingScope = "transcript";
  pendingRailScope = false;
  pendingViewedScope = false;
  pendingBenchScope = false;
  replayLatched.clear();
  submittingSessions.clear();
  paintHeld = false;
}

// The transport's own mark, read the same way the retry-sound guard reads it
// (`noteOxloopNudgeFrame`): a replayed frame carries `replayed: true` beside the
// event or on the payload the Channel wraps.
function isReplayedFrame(event) {
  if (!event || typeof event !== "object") return false;
  if (event.replayed === true) return true;
  if (event.payload?.replayed === true) return true;
  return event.payload?.event?.replayed === true;
}

function viewReplaying() {
  const viewed = state.streaming?.sessionId;
  if (viewed && replayLatched.has(viewed)) return true;
  // A watched bench cell catches up the same way (its attach replays from
  // since_seq=0); its paints hold through the same bounded window.
  const bench = benchWatchedSessionId();
  return Boolean(bench && replayLatched.has(bench));
}

function holdOrScheduleThrottledPaint() {
  if (!viewReplaying()) {
    scheduleThrottledPaint();
    return;
  }
  paintHeld = true;
  setTimeout(() => {
    if (!paintHeld) return;
    paintHeld = false;
    scheduleThrottledPaint();
  }, REPLAY_HOLD_MAX_MS);
}

// Tool cells paint in the transcript (the row list) and the plan strip sits in
// the chat header — chat scope covers both without re-diffing the whole shell.
// The live consumer outside the chat pane is the Progress HUD float window —
// while it is deliberately open, keep the full render so it stays live.
function toolCellScope() {
  return state.floatWindows.progress?.open ? "full" : "chat";
}

function paintStream() {
  renderScheduled = false;
  lastStreamRenderAt = Date.now();
  // The rail slot releases on its own: clamped background frames never touch
  // the viewed ladder's scope, so a rail-only window skips the transcript.
  if (pendingRailScope) {
    pendingRailScope = false;
    requestSidebarRender();
  }
  // The watched bench cell's section: same "deltas never leave their region"
  // contract as the chat transcript's scoped paint above.
  if (pendingBenchScope) {
    pendingBenchScope = false;
    requestBenchTranscriptRender();
  }
  if (!pendingViewedScope) return;
  pendingViewedScope = false;
  const scope = pendingScope;
  pendingScope = "transcript";
  if (scope === "transcript") requestTranscriptRender();
  else if (scope === "chat") requestChatRender();
  else requestRender();
}

function scheduleThrottledPaint() {
  renderScheduled = true;
  // The window follows the scope being scheduled: a transcript-scoped delta
  // paint rides its fast-path floor (O(live row)); a chat/full paint shares
  // the same 30fps floor. An upgrade absorbed
  // into an already-pending delta timer paints early at the wider scope —
  // discrete events, not the churn path.
  const windowMs = pendingScope === "transcript" ? DELTA_RENDER_MIN_MS : STREAM_RENDER_MIN_MS;
  if (typeof requestAnimationFrame !== "function") {
    // Plain Node (test teardown can strip rAF): a timer at the floor paints.
    renderTimer = setTimeout(() => {
      renderTimer = null;
      paintStream();
    }, Math.max(0, windowMs - (Date.now() - lastStreamRenderAt)));
    return;
  }
  // Frame-locked floor. The earlier shape waited out the window in a timer and
  // then asked for the next animation frame, so the timer's window plus the
  // rest of the frame stacked to ~48 ms a paint at a 32 ms floor (20 fps). Ask
  // on each frame instead and paint on the first frame past the floor: a burst
  // lands one paint per floor, and an isolated frame whose floor has already
  // elapsed paints on that very frame.
  const tick = () => {
    renderTimer = null;
    const elapsed = Date.now() - lastStreamRenderAt;
    // A clock step backward (sleep/wake, NTP, a restored test clock) leaves
    // lastStreamRenderAt in the future: never defer past one horizon for it.
    if (elapsed < 0 || elapsed >= windowMs) {
      paintStream();
      return;
    }
    renderTimer = requestAnimationFrame(tick);
  };
  renderTimer = requestAnimationFrame(tick);
}

/// The scope scheduler. Scheduling a fresh paint assigns its scope directly;
/// when a paint is ALREADY pending, a wider scope upgrades it (a pending chat
/// paint covers a delta that arrived meanwhile) and a narrower one is absorbed.
function scheduleScoped(scope) {
  // The clamp: a background session's wide frames land on the rail slot (see
  // the clamp's note above); transcript-scoped ones paint nowhere live — the
  // viewed transcript is not that session's surface.
  if (dispatchSessionId && dispatchSessionId !== state.selectedSessionId) {
    // …unless the background session IS the bench pane's watched cell: that
    // pane is a live surface of its own. Its deltas paint the cell section
    // through the bench-scoped callback; its wide frames (tool rows, status,
    // terminal) ride the normal viewed ladder — renderChat routes by view mode
    // to the bench pane, and a watched run warrants the full shell exactly as
    // a viewed thread's run does.
    if (benchWatchedSessionId() === dispatchSessionId) {
      if (scope === "transcript") {
        pendingBenchScope = true;
        if (!renderScheduled && !viewReplaying()) scheduleThrottledPaint();
        return;
      }
    } else {
      if (SCOPE_ORDER[scope] >= SCOPE_ORDER.chat) {
        pendingRailScope = true;
        if (!renderScheduled && !viewReplaying()) scheduleThrottledPaint();
      }
      return;
    }
  }
  if (renderScheduled || viewReplaying()) {
    if (SCOPE_ORDER[scope] > SCOPE_ORDER[pendingScope]) pendingScope = scope;
    pendingViewedScope = true;
    if (viewReplaying()) holdOrScheduleThrottledPaint();
    return;
  }
  pendingScope = scope;
  pendingViewedScope = true;
  holdOrScheduleThrottledPaint();
}

/// Schedule a full re-render (whole app shell). Discrete streaming events and
/// every former `force` call site land here — see the scope note above.
///
/// Full-scope paints share the 30fps throttle window: a frame arriving less
/// than STREAM_RENDER_MIN_MS after the last one waits for that window instead
/// of rendering immediately. The window is a minimum spacing, not a delay, so
/// an ISOLATED frame still lands on the very next animation frame — while the
/// frames that actually arrive in bursts (a re-attach's replayed `since_seq=0`
/// activity: `run_started`, status flips, tool rows, the terminal) collapse
/// into one paint per window.
function scheduleRender() {
  scheduleScoped("full");
}

/// Schedule the chat-pane-scoped paint (header + transcript + composer, no
/// sidebar/footer/inspector). Shares the 30fps cadence (and the
/// pending-paint coalescing) with scheduleRender.
function scheduleChatScopedRender() {
  scheduleScoped("chat");
}

/// Schedule the transcript-scoped paint for streaming text deltas. Shares the
/// 30fps cadence (and the pending-paint coalescing) with scheduleRender; a
/// delta arriving while any paint is pending is covered by that paint (which
/// is at least transcript-scoped — an upgrade stays an upgrade).
function scheduleDeltaRender(sessionId) {
  // A background thread's live bubble costs nothing while it is not on
  // screen: its parse results are applied to the row (the bubble renders
  // from them when the operator switches back), but repainting the VIEWED
  // transcript for another session's delta rebuilt an unchanged string at
  // ~10 Hz (F-DP-27). Real changes for that session — finalize, switch —
  // arrive through their own scopes.
  //
  // The exception is the Bench pane's watched cell: its transcript IS on
  // screen — the cell pane's section — so its deltas paint that section
  // through the bench-scoped rung instead of being dropped. Without this a
  // watched cell only moved on the pane's 3 s liveness poll.
  if (sessionId && sessionId !== state.selectedSessionId) {
    if (benchWatchedSessionId() !== sessionId) return;
    pendingBenchScope = true;
    if (!renderScheduled) holdOrScheduleThrottledPaint();
    return;
  }
  scheduleScoped("transcript");
}

/// Send a message via the streaming endpoint and drive the live bubble.
///
/// Mirrors `sendMessage` (messaging.js): auto-creates a session if none is
/// selected, sets the streaming state, invokes `stream_agent_activity`, and on
/// the terminal event finalizes + refreshes history once so the persisted
/// message lands. Returns a promise that resolves when the stream completes.
///
/// `options.keepComposer` marks a programmatic send that carries its own line
/// instead of the operator's draft (the Context window's Compact action
/// dispatches `/compact`): the draft, attachment tray, and edit latch stay
/// untouched, and a transport failure never stuffs that line back into the
/// composer the send never took words from.
// Per-session "a send is in flight" latch, set before any await in streamSend.
// Closes the double-send window: between the submit click and the stream entry
// landing (which happens after the session-auto-create await), isStreaming()
// is false, so a fast second Enter/requestSubmit re-entered streamSend. The
// latch is checked at the very top — before any await — so a second send on
// the SAME thread bounces immediately; a send on ANOTHER thread carries its
// own latch and runs beside it (parallel streams). The "__creating__" key
// covers the no-selected-session window so two racing submits can't mint two
// threads. Declared with the replay/render test-reset state above.
export async function streamSend(message, attachments = [], options = {}) {
  // Auto-create a session if none is selected so the user can just start typing.
  let sessionId = options.sessionId || state.selectedSessionId;
  const creating = !sessionId;
  const latchKey = creating ? "__creating__" : sessionId;
  if (submittingSessions.has(latchKey) || isStreaming(sessionId)) {
    // The composer normally routes active-turn sends through queueMessage. Keep
    // this guard as a transport invariant for programmatic callers too — and
    // it is per-thread: another thread streaming is none of this send's
    // business.
    state.error = "Stop the current response before sending another message.";
    requestRender();
    return;
  }
  // Set synchronously before the first await so a re-entrant call (fast double
  // submit, or a programmatic caller firing before the session resolves) sees
  // the latch and bounces. Cleared on every exit path below.
  submittingSessions.add(latchKey);

  if (creating) {
    try {
      const session = await gateway("/api/v1/sessions", { method: "POST", body: { title: freshThreadTitle() } });
      sessionId = session.session_id;
      state.selectedSessionId = sessionId;
      localStorage.setItem("oxagent.selectedSession", sessionId);
      await loadCore();
    } catch (error) {
      submittingSessions.delete(latchKey);
      state.error = error.message || String(error);
      requestRender();
      return;
    }
    // The session exists now — move the latch onto it. "__creating__" only
    // needs to cover the create round-trip itself.
    submittingSessions.delete(latchKey);
    submittingSessions.add(sessionId);
  }

  const paths = [...attachments];
  const uploads = paths.map((path) => ({ path, text_excerpt: null }));
  const body = JSON.stringify({
    message,
    channel: "desktop",
    user_id: "tauri",
    attachments: uploads,
    // The session dropdown is persisted per thread. The fleet selection is a
    // global default and must not override the user's explicit thread choice.
    agent: selectedSession()?.agent_id || undefined,
    edit_message_index: options.editMessageIndex,
    // Send provenance (e.g. "continue" for a Continue button / retry
    // fallback): persists on the row so the transcript renders it as a nudge
    // chip instead of a bubble wearing the operator's words.
    origin: options.origin || undefined,
  });

  // Enter the thinking state: a live bubble shows before the first token.
  // A new attempt supersedes any durable client-side error card.
  clearClientError(sessionId);
  state.streams[sessionId] = {
    ...freshStreamingState(sessionId),
    lastMessage: message,
    sentAttachments: paths,
    // The operator's own turn, echoed in the transcript while the run is in
    // flight. The composer clears on send and the persisted row only lands at
    // the run's end (the terminal history reload), so without this the message
    // they just sent is invisible for the whole turn — and a failed reload left
    // it out entirely. `sendHistoryLength` is the handoff watermark: once
    // history grows past it the persisted row owns the turn and the echo stands
    // down (the same invariant the live assistant bubble rides).
    optimisticUser: {
      role: "user",
      content: message,
      attachments: paths.map((path) => ({ path })),
      timestamp: new Date().toISOString(),
      origin: options.origin || null,
    },
    sendHistoryLength: absoluteHistoryLength(),
    composerKept: Boolean(options.keepComposer),
    editMessageIndex: Number.isInteger(options.editMessageIndex) ? options.editMessageIndex : null,
    editedMessage: Number.isInteger(options.editMessageIndex)
      ? { role: "user", content: message, attachments: paths.map((path) => ({ path })) }
      : null,
  };
  state.lastUserMessageBySession[sessionId] = message;
  // The stream object THIS send owns. The dropped-guard at invoke resolution
  // requires identity: a newer run that adopted the surface meanwhile (a
  // goal-drain continuation re-attach) must never be read as this stream's
  // status.
  const stream = state.streams[sessionId];
  if (!state.sendingSessions.includes(sessionId)) state.sendingSessions.push(sessionId);
  // The composer-owned globals (edit latch, error banner, attachment tray)
  // belong to the VIEWED thread — a background send must not touch them.
  if (sessionId === state.selectedSessionId) {
    state.error = null;
    // keepComposer sends dispatched their own line, never the operator's
    // words, so the edit latch and tray are theirs to keep.
    if (!options.keepComposer) {
      state.editingMessageIndex = null;
      state.attachments = [];
    }
  }
  // Lazily request OS notification permission so a later completion (while the
  // window is hidden) can fire a desktop notification. No-op if already decided.
  ensureNotificationPermission();
  // Prime the AudioContext inside this user gesture, so the webview has it
  // running long before a completion chime needs it (WKWebView suspends
  // contexts created outside a gesture). Best-effort; no-op without Web Audio.
  primeAudioContext();
  // Clear the draft now (matches sendMessage's behavior); the viewed
  // thread's attachment tray was cleared above. A keepComposer send never
  // took either — there is nothing to hand over.
  if (!options.keepComposer) {
    state.drafts[sessionId] = "";
    localStorage.setItem("oxagent.drafts", JSON.stringify(state.drafts));
  }
  scheduleRender();

  // delta_mode=delta (perf plan W2.6): the server blanks the `accumulated`
  // recovery snapshot on every transient delta — roughly a kilobyte repeated
  // per token — because this client accumulates `delta` itself. Frames from
  // the re-attach stream (and from any gateway that ignores the parameter)
  // stay full and are handled per frame, so a mixed stream is safe.
  const path = `/api/v1/sessions/${encodeURIComponent(sessionId)}/stream?delta_mode=delta`;

  // Construct a Channel so the Tauri runtime forwards each
  // ActivityStreamEvent from the Rust stream_agent_activity command to our
  // handler. The Channel's onmessage callback fires once per event, routed
  // to THIS send's session — with parallel streams, a bare dispatch would
  // fold another thread's frames into the wrong run.
  const channel = new Channel();
  channel.onmessage = (event) => handleStreamEvent(event, sessionId);

  try {
    const activityDone = invoke("stream_agent_activity", {
      onEvent: channel,
      baseUrl: state.baseUrl,
      path,
      token: state.token,
      body,
    });
    // Fold this run's gate frames into the nudge ledger while it streams —
    // after the send invoke so the activity stream owns the first call slot.
    subscribeOxloopGateFrames(sessionId);
    await activityDone;
    // invoke resolves when the stream command returns (after the terminal
    // event). The handler has already set the final state — UNLESS the SSE
    // stream dropped without a terminal event (a clean EOF from a gateway
    // restart or idle keep-alive timeout). RELIABILITY-015: a dropped stream
    // must NOT be silently treated as "done" — the user would see a half-
    // finished answer with no indication it was cut. Surface it as an error
    // with the partial content preserved and a "dropped" category so the UI
    // can offer reconnect (re-attach to the active run) rather than Retry
    // (which hits 409 if the run is still active gateway-side).
    // RELIABILITY-015 identity guard: only THIS send's stream may be declared
    // dropped. A mismatch means a newer run owns the surface (finalizeStream's
    // attachActiveRun adoption on a goal session) — reading the newer
    // stream's status as this one's declared a live run dropped, filed a
    // durable error onto it, and could stomp another thread.
    if (state.streams[sessionId] === stream) {
      const inFlight = isLiveStreamStatus(stream.status);
      // An operator stop that lost the IPC race (invoke resolving ahead of the
      // terminal frames, or a hung cancel POST) finalizes quietly — an
      // intentional stop is never a "dropped" transport error. streamStop's
      // local "stopped" is not a terminal event, so without this branch a
      // stop-raced stream would never finalize at all.
      if (stream.stopRequested) {
        stream.status = "stopped";
        finalizeStream(stream);
        scheduleRender();
      } else if (inFlight) {
        // Ask the gateway before declaring the run dead. This side owns one
        // negative signal — its own socket ended — and the cheap positive
        // check; a clean EOF says nothing about the run (a gateway restart's
        // keep-alive, a response the server closed while the loop kept
        // working). The card is sticky until dismissed, so filing it over a
        // run that survived leaves the operator reading a failure beside a
        // live, working run — and "try reconnecting" is an action this client
        // can take itself.
        const activeRun = await fetchActiveRun(sessionId).catch(() => null);
        if (activeRun) {
          // Transport swap, not a lost turn. This stream stops being the
          // surface (so the composer frees and the adopt can claim the
          // session), the run mirror re-arms for the thread on screen, and the
          // re-attach subscribes the live run — attached here rather than left
          // to finalizeStream's own adoption, which runs after the history
          // reload and would miss a snapshot that has not caught up yet.
          const runId = activeRun.run_id || activeRun.runId;
          stream.status = "detached";
          if (sessionId === state.selectedSessionId) state.oxloop = activeRun;
          finalizeStream(stream);
          if (runId) attachRunStream(sessionId, runId);
          scheduleRender();
        } else if (!(await terminalFrameSettled(stream, sessionId))) {
          state.streams[sessionId] = {
            sessionId,
            status: "error",
            content: stream.content || "",
            error: {
              message: "The connection to the gateway dropped before the run finished. The run may still be active — try reconnecting.",
              category: "dropped",
            },
            lastMessage: message,
            sentAttachments: stream.sentAttachments || [],
            lastSequence: stream.lastSequence ?? null,
            // The echo survives the rebuild: a dropped stream is post-acceptance
            // (the row IS persisted), and the bubble is what shows the operator's
            // turn until the terminal reload lands it.
            optimisticUser: stream.optimisticUser ?? null,
            sendHistoryLength: stream.sendHistoryLength,
            composerKept: stream.composerKept,
          };
          // Client-side failure: no gateway run record exists for the banner to
          // surface after the reload — keep the card visible (durable).
          restoreSwallowedDraft(sessionId, state.streams[sessionId]);
          rememberClientError(sessionId, state.streams[sessionId].error);
          finalizeStream(state.streams[sessionId]);
          scheduleRender();
        }
      }
    }
  } catch (error) {
    // Command-level error (the invoke promise rejected) — the handler normally
    // emits an Error event before this, but guard against a hard failure.
    if (state.streams[sessionId] === stream && stream.status !== "error") {
      state.streams[sessionId] = {
        sessionId,
        status: "error",
        content: stream.content || "",
        error: { message: error.message || String(error), category: "unknown" },
        lastMessage: message,
        sentAttachments: paths,
        lastSequence: stream.lastSequence ?? null,
        optimisticUser: stream.optimisticUser ?? null,
        sendHistoryLength: stream.sendHistoryLength,
        composerKept: stream.composerKept,
      };
      rememberClientError(sessionId, state.streams[sessionId].error);
    }
    // The send failed before the gateway ever accepted it — put the message
    // back so the user's words aren't swallowed by a transport failure
    // (e2e soak F10); see restoreSwallowedDraft for the shared guard.
    restoreSwallowedDraft(sessionId, state.streams[sessionId]);
    finalizeStream(state.streams[sessionId]);
    scheduleRender();
  } finally {
    // Safety net: the terminal-event handler normally clears the latch via
    // finalizeStream, but if the invoke resolved/rejected without one (e.g. a
    // test that short-circuits, or a dropped stream), release it here so the
    // composer isn't wedged busy. Idempotent — finalizeStream already cleared
    // it on the happy path. Other threads' latches are untouched.
    submittingSessions.delete(sessionId);
    submittingSessions.delete(latchKey);
  }
}

/// Messages submitted while a turn is active wait in the desktop-owned queue.
/// The gateway deliberately allows one active run per session, so this keeps
/// rapid follow-ups useful without weakening that server-side invariant.
export function queuedMessages(sessionId = state.selectedSessionId) {
  if (!sessionId) return [];
  return state.messageQueue?.[sessionId] || [];
}

/// Add a message to the live queue. ONE queued draft per session: queuing
/// again replaces it, because the queued words stay in the composer — a
/// second entry would be a second copy of text the operator can already see
/// and edit. A steer keeps its priority kind so the chip names it.
export function queueMessage(message, attachments = [], kind = "queued", sessionId = state.selectedSessionId) {
  const text = String(message || "").trim();
  const paths = [...attachments];
  if (!sessionId || (!text && !paths.length)) return null;
  const priority = kind === "steer";
  const item = {
    id: `queued-${Date.now()}-${queueSequence++}`,
    message: text,
    attachments: paths,
    kind: priority ? kind : "queued",
  };
  state.messageQueue[sessionId] = [item];
  requestRender();
  // No confirmation popup: the composer itself is the receipt — the words
  // stay in the box under the queue highlight, so a toast would restate what
  // the operator is looking at.
  return item.id;
}

/// Keep the queued draft in step with the composer while it is queued. The
/// queued message lives IN the composer (under the queue highlight), so the
/// box is the truth: edits update the entry, and an emptied box disarms the
/// queue — there is no separate list to prune. A session with nothing queued
/// is untouched.
export function syncQueuedDraft(sessionId = state.selectedSessionId) {
  const entry = queuedMessages(sessionId)[0];
  if (!entry) return;
  const text = String(state.drafts?.[sessionId] || "").trim();
  const attachments = [...(state.attachments || [])];
  if (!text && !attachments.length) {
    removeQueuedMessage(entry.id, sessionId);
    return;
  }
  entry.message = text;
  entry.attachments = attachments;
}

export function removeQueuedMessage(queueId, sessionId = state.selectedSessionId) {
  if (!sessionId || !state.messageQueue?.[sessionId]) return;
  state.messageQueue[sessionId] = state.messageQueue[sessionId].filter((item) => item.id !== queueId);
  requestRender();
}

function takeNextQueuedMessage(sessionId) {
  const current = queuedMessages(sessionId);
  if (!current.length) return null;
  const [next, ...rest] = current;
  state.messageQueue[sessionId] = rest;
  requestRender();
  return next;
}

/// A bounced drain-send's retry budget and per-attempt backoff. Bounded so a
/// dead endpoint ends in the existing error surface rather than looping.
const DRAIN_SEND_ATTEMPTS = 3;
const DRAIN_RETRY_BACKOFF_MS = 1500;

/// Send the next queued message for a session, if any and no stream is live.
/// Exported because the swarm finalize paths share the queue: a submit during
/// a swarm run queues (the live Big Brain bubble owns the composer), and the
/// swarm's terminal handoff drains it as a normal chat send.
///
/// The drain owns its retries: a queued message that fails before the gateway
/// accepted it (provider unreachable, transport blip — the failure that used
/// to bounce the words back to the composer for a manual resend) is re-sent
/// on a short backoff, up to DRAIN_SEND_ATTEMPTS tries, before the existing
/// failure surface (error card + words restored) stands. A failure AFTER the
/// gateway accepted the run is never retried here — the run owns its own
/// retry ladder, and a blind second send would duplicate the turn.
export async function drainQueuedMessage(sessionId) {
  // A session switch during a run should not let a hidden queue overwrite the
  // visible session's stream. It remains queued until the user returns.
  if (state.selectedSessionId !== sessionId || isStreaming()) return;
  const next = takeNextQueuedMessage(sessionId);
  if (!next) return;
  // The queued words live in the composer until this moment, so the send
  // takes them out of the box along with the queue entry.
  if (state.drafts[sessionId]) {
    state.drafts[sessionId] = "";
    localStorage.setItem("oxagent.drafts", JSON.stringify(state.drafts));
  }
  for (let attempt = 1; ; attempt += 1) {
    await streamSend(next.message, next.attachments, { sessionId });
    const s = state.streams[sessionId];
    // Bounced = the send failed before the gateway ever accepted it: an error
    // state with no frames (no sequence, no text) and not the dropped-stream
    // case — that one is post-acceptance (the run may still be live
    // gateway-side) and its surface is reconnect, not a second send.
    const bounced = s?.status === "error"
      && s.lastSequence == null
      && !hasStreamedText(s)
      && s.error?.category !== "dropped";
    if (!bounced || attempt >= DRAIN_SEND_ATTEMPTS) return;
    await new Promise((resolve) => setTimeout(resolve, DRAIN_RETRY_BACKOFF_MS * attempt));
    // Something else took the thread while we waited out the backoff (the
    // operator sent, an adopted run attached) — the queue stays drained; the
    // live run is the more current intent.
    if (isStreaming(sessionId) || submittingSessions.has(sessionId)) return;
  }
}

/// Fire `sessionId`'s queue only when its send window is open: the operator
/// is viewing the thread and the thread itself is idle. Queues are per-thread
/// (a message submitted while THAT thread streamed), so another thread's
/// stream is irrelevant — the drain never waits on it.
export async function drainQueuedWhenIdle(sessionId) {
  if (!sessionId) return;
  if (isStreaming(sessionId) || submittingSessions.has(sessionId)) return;
  await drainQueuedMessage(sessionId);
}

/// The channel callback: one call per ActivityStreamEvent. Mutates state and
/// schedules a coalesced render. Terminal activities finalize the turn.
///
/// The Tauri bridge forwards three event types:
/// - `{ type: "activity", payload: {...AgentActivityEvent...} }` — the payload
///   carries `activity.type` (the snake_case variant tag), `sequence`, and the
///   variant-specific fields. We dispatch on `payload.activity.type`.
/// - `{ type: "summary", agent, tokens_used, routed? }` — post-run metadata.
///   `routed` is present only when the turn was Auto-routed (an armed
///   `/auto-pick-model-for-turn` send): the decision + pin facts.
/// - `{ type: "error", message, category }` — transport-level failure.
///
/// Markdown re-parse is throttled to PARSE_THROTTLE_MS during the stream: a
/// fast stream (100+ tokens/sec) would otherwise re-parse the *entire*
/// accumulated content on every animation frame, pegging the main thread for
/// the duration of the turn. The throttled `s.parsedContent` is what the
/// render layer reads; between throttle windows it reuses the last-parsed
/// HTML. A terminal event always forces a fresh parse so the final frame is
/// exact.
/// A fresh live-turn streaming state. Shared by the chat stream (streamSend)
/// and Auto mode (the router folds the chosen brain's oxloop deltas into it
/// so the live bubble — content + reasoning trace — renders in Auto mode too).
export function freshStreamingState(sessionId) {
  // A new run's trace keys are index-based; drop THIS session's previous run
  // expansion records so no live row inherits a stale "operator expanded
  // this" — without touching another thread's expanded traces.
  resetLiveTraceOpen(sessionId);
  noteStreamStarted();
  return {
    sessionId,
    status: "thinking",
    // The two wall-clock stamps the honest phase label reads
    // (render/run-activity.js's `liveTurnPhase`). `sentAt` dates the turn's
    // dispatch — the age of a wait that has produced nothing at all — and
    // `lastEventAt` is the newest frame folded into this stream of ANY kind
    // (token, tool, approval, and the provider's own silence heartbeats), so
    // the gap it measures is a real absence of news rather than a stale paint
    // between renders. Seeded equal: at dispatch nothing has arrived yet.
    sentAt: Date.now(),
    lastEventAt: Date.now(),
    content: "",
    reasoning: "",
    activity: null,
    // The live OxLoop turn, mirrored off `oxloop.iteration.started` frames
    // (one per turn boundary). The goal HUD's current-run line reads this —
    // the goal row's own `iteration` counts continuation windows, a different
    // unit that once read as a stuck counter while turns climbed (F3).
    turn: 0,
    activeTool: null,
    toolTimeline: [],
    // Chronological event rows (streaming-order plan Phase 2): the bubble
    // renders THIS list in arrival order — reasoning phases, text segments,
    // and tool rows stay where they landed instead of collapsing into four
    // fixed slots. `activeTool`/`toolTimeline`/`content`/`reasoning` stay as
    // derived/compat views for the surfaces that read them.
    events: [],
    // The per-run oxloop nudge ledger (C1): raw `oxloop.*` gate frames
    // folded by name — count, last iteration, tier mode, and message —
    // so the hold family reaches the screen instead of dying at the
    // activity guard.
    nudges: {},
    // The latest hold-class gate frame (`{name, message, iteration}`), or
    // null. Latched by a hold-class nudge frame and cleared on the next
    // content_delta — the strip's held label lives exactly while the hold
    // does.
    hold: null,
    // The latest `stream_waiting` frame (`{silentMs, at}`), or null — the
    // provider has said "connection alive, model silent Ns" mid-call. Set by
    // a stream_waiting frame, cleared the moment any other activity arrives
    // (output, tools, status), and rendered as the run strip's waiting
    // detail so a minutes-long thinking pause (GLM observed) never reads as
    // a frozen app.
    streamWaiting: null,
    // All approvals currently waiting on a decision for this run. The question
    // tool's N-question ask emits N approval_requested activities (one per
    // batched question); shell/file-write/plan approvals hold one.
    pendingApprovals: [],
    // The most recent pending approval — the singular mirror kept for the
    // inspector surface and any code that predates the batch. Always equal to
    // `pendingApprovals.at(-1)` (or null when empty).
    pendingApproval: null,
    // Transient: set by the resolve-oxloop action between the optimistic clear
    // of pendingApproval and the run emitting its next activity. Lets the live
    // bubble show a subtle "resuming…" state so the operator sees the approve
    // click registered. Cleared on the next activity / run_completed.
    resolvingApproval: null,
    // Set (on the live stream object) by every operator stop path the moment
    // the stop is requested — streamStop, cancelActiveRun, the raw
    // cancel-oxloop action. The dropped-stream guard reads it at invoke
    // resolution: a stream the operator stopped finalizes quietly as
    // "stopped", never as a "dropped" transport error.
    stopRequested: false,
    agent: null,
    tokensUsed: null,
    // Set by the terminal `summary` event: the workspace-relative files this
    // run's patch tools changed ([] = none), or null when unknown. Rendered
    // As the bubble's terminal "changed files" line.
    filesChanged: null,
    // Set by the terminal `summary` event: the session's persisted message
    // Count at terminal. Feeds the drift nudge; null keeps
    // older gateways render-identical.
    historyMessages: null,
    // Set by the terminal `summary` event: the commits this run landed
    // (["<sha> <subject>"]) — the landing as a visible
    // transcript fact, not prose buried in command output.
    commits: null,
    lastSequence: null,
    // Legacy whole-run mirrors of the parsed content/reasoning. NOT maintained
    // per delta anymore — a no-rows producer (older gateway) gets them parsed
    // lazily at render time; the folded-rows path never reads them. See
    // maybeReparseStreaming for the why.
    parsedContent: "",
    parsedAt: 0,
    // Next-parse backoff derived from measured parse cost (see noteParseCost).
    parseBackoffMs: 0,
    // Pending trailing-edge parse timer (see maybeReparseStreaming).
    trailingParseTimer: null,
    // Reasoning is markdown-rendered too (inline code, lists, etc. show up as
    // raw text otherwise). Throttled alongside content via parsedReasoningAt so
    // a long trace doesn't re-parse at ~12Hz.
    parsedReasoning: "",
    parsedReasoningAt: 0,
    error: null,
    lastMessage: null,
    // Per-run latch for the context-pressure warning toast. Scoped to the
    // stream object (not module-level) so a background run on session A can't
    // suppress the warning for a later run on session B, and a toast about A
    // can't fire while the user is viewing B.
    pressureWarned: false,
    // Per-run latch for the Progress HUD auto-open (see the todos_updated
    // fold): the first non-empty update opens the window; after that — or
    // after the operator closes it mid-run — updates never auto-open again.
    progressHudAutoOpened: false,
    todos: null,
    editMessageIndex: null,
    editedMessage: null,
  };
}

/// Fold one raw oxloop frame into the streaming state: count it in the
/// per-run nudge ledger and, when it is a hold-class nudge, latch the
/// strip's held label. Advisory frames (the trusted-tier ladder, mode
/// "advisory") are recorded but never latch a hold — they never hold.
/// The efficiency family the run inspector timelines: everything the loop
/// measures about itself (prefix stability, compaction, request shrinks,
/// pressure levels, truncation pressure) — gate/nudge frames excluded.
export function isEfficiencyFrame(name) {
  return name.startsWith("oxloop.prefix.")
    || name.startsWith("oxloop.compaction.")
    || name === "oxloop.request.shrunk"
    || name === "oxloop.context.pressure"
    || name === "oxloop.tool_output.truncation_pressure";
}

/// Captured efficiency rows for one session (live + attach-replay window).
/// Empty when nothing streamed yet — callers render the honest empty state.
export function runEfficiencyFor(sessionId) {
  if (!state.runEfficiency || !sessionId) return [];
  return state.runEfficiency.get(sessionId) || [];
}

// The provider-trouble frames that pop up mid-run: the transient-failure
// backoff ladder, empty-response retries, decode/stream recovery, and the
// failure-class escalation. Each earns the low retry blip (throttled inside
// sounds.js — these frames can arrive twice, once per subscription, and a
// ladder bursts).
const RETRY_SOUND_FRAMES = new Set([
  "oxloop.llm.retry",
  "oxloop.empty_response.retry",
  "oxloop.recovery",
  "oxloop.provider_unhealthy",
]);

function noteOxloopNudgeFrame(s, payload) {
  // Live and replayed oxloop frames nest the event under `event:{name,
  // iteration, message, payload}` beside scalar session/run fields; normalize
  // before the fold. Activity envelopes and unknown shapes fall through.
  const frame = payload && typeof payload === "object" && payload.event
    ? payload.event
    : payload;
  if (!frame || typeof frame.name !== "string" || !frame.name.startsWith("oxloop.")) return;
  // Only a LIVE retry is news. `attachActiveRun` re-attaches with
  // `?since_seq=0`, so the gateway replays a run's persisted history as
  // `replayed: true` frames — a retry that already healed, sounding now as if
  // it were happening. The fold below still counts them: the nudge ledger wants
  // the history, the blip wants only the present.
  const replayed = payload?.replayed === true || frame.replayed === true;
  if (RETRY_SOUND_FRAMES.has(frame.name) && !replayed) playRetryBlip();
  const mode = frame.payload?.mode ?? null;
  const entry = s.nudges[frame.name]
    || { count: 0, iteration: null, mode: null, message: null };
  entry.count += 1;
  entry.iteration = frame.iteration ?? entry.iteration;
  entry.mode = mode;
  entry.message = frame.message ?? entry.message;
  s.nudges[frame.name] = entry;
  // The runner emits this frame at every turn boundary, so its iteration is
  // the live turn counter — mirrored beside the ledger rather than read out
  // of a nudge entry, which would conflate the gate ledger with liveness.
  if (frame.name === "oxloop.iteration.started") {
    s.turn = Number(frame.iteration ?? s.turn);
  }
  // Failover mirror (the model picker's "serving" indicator): a run that
  // walked past the picked agent onto a fallback announces it once at start.
  // `oxloop.started` clears the mirror for a fresh run — a run with no
  // failover leaves no stale marker — and the failover frame sets it. Replayed
  // frames ride the same order, so an attach re-derives the same state.
  if (s.sessionId && state.servingAgent) {
    if (frame.name === "oxloop.started") {
      delete state.servingAgent[s.sessionId];
    } else if (frame.name === "oxloop.agent.failover") {
      const selected = frame.payload?.selected_agent ?? null;
      if (selected) {
        state.servingAgent[s.sessionId] = {
          requested_agent: frame.payload?.requested_agent ?? null,
          selected_agent: selected,
        };
      }
    }
  }
  // The efficiency family (run inspector): prefix/compaction/shrink/pressure
  // frames the gate ledger ignores. They accumulate per session — including
  // the replay window delivered on attach — bounded so a soak session cannot
  // grow without limit. Attached to `state` (not exported) so render modules
  // read it without importing this file's edge back.
  if (isEfficiencyFrame(frame.name)) {
    if (!state.runEfficiency) state.runEfficiency = new Map();
    const sessionId = s.sessionId;
    let rows = state.runEfficiency.get(sessionId);
    if (!rows) {
      rows = [];
      state.runEfficiency.set(sessionId, rows);
    }
    rows.push({
      name: frame.name,
      iteration: frame.iteration ?? null,
      message: frame.message ?? "",
      level: frame.payload?.level ?? null,
    });
    if (rows.length > 400) rows.shift();
  }
  const holdClass = (frame.name.endsWith(".nudge")
      || frame.name === "oxloop.context.exhausted")
    && mode !== "advisory";
  if (holdClass) {
    s.hold = {
      name: frame.name,
      message: frame.message ?? null,
      iteration: frame.iteration ?? null,
    };
  }
  if (mode === "advisory") {
    // C6: advisory observations belong in the transcript, muted and
    // coalesced — one live row per event kind that updates in place (the
    // thrash ladder advances 3 → 5 → 8; a retried provider call reports
    // its own attempt count). Different kinds get different rows: a
    // retry note must never overwrite a thrash note or vice versa.
    const repeat = frame.payload?.repeat_count ?? null;
    entry.lastRepeat = repeat;
    const text = repeat != null
      ? `${repeat} identical calls — the loop reminded it to change approach`
      : (frame.message || "the loop noted this run");
    const last = s.events[s.events.length - 1];
    if (last && last.kind === "advisory" && last.name === frame.name) {
      last.text = text;
    } else {
      s.events.push({ kind: "advisory", name: frame.name, text });
    }
    s.rowsStructureDirty = true;
  }
  scheduleRender();
}

export function handleStreamEvent(event, sessionId = null) {
  // Route by the transport's captured session: with parallel streams each
  // Channel delivers exactly its own session's events, and the reducer must
  // fold them into THAT entry — not whatever thread the operator is viewing.
  // A bare call (no session) keeps the view-scoped read for direct callers.
  const s = sessionId ? streamFor(sessionId) : state.streaming;
  if (!s) return;
  if (sessionId && s.sessionId !== sessionId) return;
  // Arm the dispatch-session clamp for this synchronous fold (cleared in a
  // microtask — see the clamp's note above).
  dispatchSessionId = s.sessionId;
  queueMicrotask(() => { dispatchSessionId = null; });
  // Catch-up vs live. The latch is armed by a `replayed` frame and released by
  // the first frame WITHOUT one — the gateway's replay-then-live handoff — so
  // the paints the replay asked for are held (see the latch's note above) and
  // issued once as soon as the run is actually happening.
  if (isReplayedFrame(event)) replayLatched.add(s.sessionId);
  else if (replayLatched.delete(s.sessionId) && paintHeld
    && (state.streaming?.sessionId === s.sessionId || benchWatchedSessionId() === s.sessionId)) {
    paintHeld = false;
    scheduleThrottledPaint();
  }
  // Any event (token delta, tool, approval, pressure) proves the run lives —
  // feed the stalled-run watch's activity clock for this session.
  noteRunActivity(s.sessionId);
  // The same fact, one frame more precise: the phase label measures its
  // silence from THIS stamp, so a heartbeat-only stretch reads as quiet while
  // a stretch with no frames at all reads as a run that may be gone.
  s.lastEventAt = Date.now();

  // Transport-level events (summary, error) come as top-level types.
  switch (event.type) {
    case "summary":
      s.agent = event.agent || null;
      s.tokensUsed = event.tokens_used ?? null;
      s.routed = event.routed || null;
      // The run's actually-changed files (empty array = none). Present for
      // every terminal run, so the bubble's final frame shows the honest
      // "what did this touch" fact beside the prose.
      s.filesChanged = Array.isArray(event.files_changed) ? event.files_changed : null;
      // The run's landed commits — visible even when the agent
      // narrates around them.
      s.commits = Array.isArray(event.commits) ? event.commits : null;
      // Budget-death unverified suites — the banner's honest
      // "this tree may be broken" data, forwarded by both transports.
      const unverified = Array.isArray(event.budget_unverified_suites)
        ? event.budget_unverified_suites
        : null;
      s.budgetUnverifiedSuites = unverified;
      if (state.lastRun) state.lastRun.budgetUnverifiedSuites = unverified;
      // Transcript depth at terminal: a long thread is the
      // drift vector — the ledger watched three consecutive wrong-task runs
      // at 260 messages land first try in a fresh one. Nudge once per
      // session past the threshold; the operator, not a guard, decides.
      s.historyMessages = Number.isFinite(event.history_messages) ? event.history_messages : null;
      if (
        s.historyMessages !== null
        && s.historyMessages >= DRIFT_NUDGE_MIN_MESSAGES
        && !driftNudgedBySession.has(s.sessionId)
      ) {
        driftNudgedBySession.add(s.sessionId);
        showToast(
          `This thread is ${s.historyMessages} messages deep — long threads drift off-task. Starting a fresh thread keeps the agent on your question.`,
          "info",
        );
      }
      if (event.routed?.chosen_agent) {
        // An armed `/auto-pick-model-for-turn` send routed this turn — say
        // which model the router picked and that it stays pinned (a model
        // change resets the provider prefix cache).
        const changed = event.routed.previous_agent
          && event.routed.previous_agent !== event.routed.chosen_agent;
        showToast(
          `Auto: routed to ${event.routed.chosen_agent} (${event.routed.strategy ?? "router"}) — pinned for this chat` +
            (changed ? "; model changed, prefix cache resets" : ""),
          "info",
        );
      }
      scheduleRender();
      return;
    case "error":
      s.status = "error";
      s.error = { message: event.message, category: event.category };
      // One failure, one surface. A client-side failure leaves no gateway run
      // record, so the error card owns it and keeps it across the reload —
      // mirroring it here too gave one dropped send two Retry/Dismiss pairs,
      // and the banner's dismissal could not retire the card. `clientError`
      // records who owns the failure, and the banner yields to the card.
      // A provider failure keeps the mirror: its card is transient, so the
      // banner is where that run record survives a reload.
      const cardOwnsFailure = rememberClientError(s.sessionId, s.error);
      state.lastRun = {
        status: event.category || "error",
        error: event.message,
        clientError: cardOwnsFailure,
      };
      // The transport failure arrives as an event (not an invoke rejection),
      // so without this the draft stays optimistically cleared with no error
      // surfaced anywhere — the exact soak-F10 silent-loss shape.
      restoreSwallowedDraft(s.sessionId, s);
      finalizeStream(s);
      scheduleRender();
      return;
    case "activity": {
      // The payload is the full AgentActivityEvent. Dispatch on the variant tag.
      const payload = event.payload;
      if (!payload || !payload.activity) {
        // Raw oxloop.* gate frames carry `{name, iteration, message,
        // payload}` with no activity variant — fold them into the nudge
        // ledger instead of dropping them (the audit's dead-end: the hold
        // family's operator-facing half did not exist).
        noteOxloopNudgeFrame(s, payload);
        return;
      }
      applyStreamActivityPayload(s, payload);
      return;
    }
    default:
      return;
  }
}

/// Apply a full AgentActivityEvent payload onto a live streaming state — the
/// shared dispatch both the chat stream and (via Auto mode) the router's
/// forwarded oxloop deltas use, so the two surfaces can't drift.
///
/// Sequence hardening (streaming-order plan Phase 5): a stale or duplicate
/// sequence is dropped (a reordering transport must never repaint history
/// backwards), and a gap logs once per run — diagnosability for any future
/// transport that buffers. This also protects the swarm planner fold, whose
/// envelopes arrive on a different subscription but feed this same reducer.
/// The Rust shell IS a buffering transport now: it coalesces consecutive
/// delta frames into one event (16 ms hold window), and each merged payload
/// carries `delta_coalesced` — how many frames were folded — so a gap of
/// exactly that size is the fold, not a dropped frame.
const SNAPSHOT_ACTIVITY = new Set([
  "reasoning_delta", "content_delta", "tool_started", "tool_completed", "transcript_committed",
]);

export function applyStreamActivityPayload(s, payload) {
  if (!payload || !payload.activity) return;
  // Perf HUD meter: one line per activity event, plus how many frames the
  // Rust shell's delta coalescing folded into it.
  noteStreamActivity(payload.delta_coalesced || 0);
  // Child emitters have independent clocks. Their events never advance the
  // parent's sequence or reach the parent's terminal reducer.
  if (payload.swarm && payload.session_id !== s.sessionId) {
    if (payload.parent_session_id === s.sessionId) applyChatSubagentEnvelope(s.sessionId, payload);
    return;
  }
  if (s.runId && payload.run_id && payload.run_id !== s.runId) return;
  const seq = payload.sequence;
  if (seq != null && s.seedSequence != null && seq <= s.seedSequence
    && SNAPSHOT_ACTIVITY.has(payload.activity.type)) return;
  if (seq != null && s.lastSequence != null) {
    if (seq <= s.lastSequence) return;
    const folded = Number(payload.delta_coalesced) || 0;
    if (seq > s.lastSequence + 1 + folded && !s.sequenceGapWarned) {
      s.sequenceGapWarned = true;
      console.warn(
        `[stream] activity sequence gap on session ${s.sessionId}: ${s.lastSequence} -> ${seq}`,
      );
    }
  }
  s.lastSequence = seq ?? s.lastSequence;
  handleActivity(s, payload.activity, payload.transcript_attempt);
}

/// Whether a delta frame's text arrives as an INCREMENT to append rather than
/// a full snapshot to replace. True when the runner capped the snapshot (the
/// 1024-char live window — past it the client's own text is the authority) and
/// when the frame is marked `delta_only`, which is what this client asks for
/// on its own send stream so the server can drop the repeated tail entirely
/// (perf plan W2.6). Both cases mean the same thing to the reducer: append.
function isIncremental(activity) {
  return Boolean(activity.accumulated_truncated || activity.delta_only);
}

/// The live bubble's chronological rows (streaming-order plan Phase 2).
/// Fold rules: a reasoning phase is one row in place (a new phase starts when
/// something else landed after the previous one); text segments append while
/// contiguous and start a new row after any tool event; tool rows are keyed
/// by tool_call_id and mutated in place by tool_completed — a running row
/// never jumps to the top.
///
/// One exception, and only one: prose that resumes after a reasoning phase
/// with nothing but reasoning rows between (a provider that thinks again
/// mid-sentence — GLM 5.3 on an aggregator emits a lone reasoning token in the
/// middle of a word) keeps its open segment. The reasoning row moves above it,
/// so the paragraph stays whole and the prose row is the tail again — which is
/// what keeps the delta fast path available. A tool row is a real boundary and
/// still ends the segment.
function foldEventRow(s, row) {
  if (!s.events) s.events = [];
  s.events.push(row);
  return row;
}

function lastRowOfKind(s, kind) {
  const events = s.events || [];
  return events.length && events[events.length - 1].kind === kind
    ? events[events.length - 1]
    : null;
}

/// Index of the open text row when the ONLY rows after it are reasoning
/// phases (the interleaved-thinking shape foldEventRow's exception describes).
/// -1 when no text row is open, or a tool row sits between them — a tool call
/// ends the segment, as it always has.
function openTextRowIndex(s, attempt) {
  const events = s.events || [];
  let index = events.length - 1;
  while (index >= 0 && events[index].kind === "reasoning" && events[index].attempt === attempt) index -= 1;
  return index >= 0 && events[index].kind === "text" && events[index].attempt === attempt ? index : -1;
}

function sealLastTextRow(s) {
  const row = lastRowOfKind(s, "text");
  if (!row) return;
  // `textDirty` marks text that landed while the parse throttle was skipping
  // — without it a sealed row keeps the parse of its first chunk forever
  // (the fast-provider burst: "All" parses, the rest arrives <80ms later,
  // no delta reparse ever runs, and the row renders its first word).
  if (!row.parsedText || row.textDirty) {
    row.parsedText = renderMarkdown(row.text || "", { cache: false });
    row.parsedAt = Date.now();
    row.textDirty = false;
  }
  // The seal parse is authoritative and whole-text: record its coverage and
  // drop the incremental state even when no re-parse was needed, so a sealed
  // row never carries dead frozen-prefix bookkeeping.
  row.parsedTextSource = row.text || "";
  row.streamState = null;
}

function sealLastReasoningRow(s) {
  const row = lastRowOfKind(s, "reasoning");
  if (!row) return;
  if (!row.parsed || row.textDirty) {
    row.parsed = renderMarkdown(row.text || "", { cache: false });
    row.textDirty = false;
  }
  row.parsedTextSource = row.text || "";
  row.streamState = null;
}

/// Seal the chronological rows at the run's terminal: the streamed partial
/// segments collapse into one final text row holding exactly what the
/// persisted transcript will show — so the bubble's last frame and the
/// post-reload transcript agree (the finalize handoff stays invisible). Tool
/// and reasoning rows stay in place; the final text row appends after them.
///
/// `content` is the terminal frame's own content when it carries one. A stop
/// or a failure carries none (the harness cancel note is model context for
/// the NEXT run, never the bubble's words), and a completed frame can arrive
/// empty — the streamed segments are then the run's only words, so they are
/// joined rather than dropped.
function sealEventsToFinal(s, content) {
  if (!s) return;
  sealLastTextRow(s);
  sealLastReasoningRow(s);
  if (!s.events) s.events = [];
  const streamed = s.events
    .filter((row) => row.kind === "text")
    .map((row) => row.text || "")
    .join("");
  const final = content || streamed;
  s.events = s.events.filter((row) => row.kind !== "text");
  if (final) {
    s.events.push({
      kind: "text",
      text: final,
      parsedText: renderMarkdown(final, { cache: false }),
      parsedTextSource: final,
      parsedAt: Date.now(),
      // Parsed whole and authoritative at push time — nothing is pending on
      // this row, and the cancel contract asserts exactly that.
      textDirty: false,
      final: true,
    });
  }
}

/// Dispatch one typed agent activity variant onto the streaming state.
function handleActivity(s, activity, attempt) {
  if (activity.type === "transcript_committed") {
    if (attempt == null) return;
    if (activity.tool_call_id == null) s.assistantMessage = { attempt, id: activity.message_id };
    for (const row of s.events || []) {
      if (row.attempt !== attempt) continue;
      if (activity.tool_call_id == null
        ? row.kind === "reasoning" || row.kind === "text"
        : row.kind === "tool" && row.toolCallId === activity.tool_call_id) {
        row.messageId = activity.message_id;
      }
    }
    if (benchWatchedSessionId() === s.sessionId) {
      s.historyDirty = true;
      requestBenchTranscriptRender();
    }
    return;
  }
  // Any activity other than the approval lifecycle itself means the run moved
  // past the resolve, so clear the transient "resuming" flag set by the
  // resolve-oxloop action. (approval_requested starts a new prompt; the action
  // already cleared pendingApproval and set resolvingApproval.)
  if (s.resolvingApproval && activity.type !== "approval_requested" && activity.type !== "approval_resolved") {
    s.resolvingApproval = null;
  }
  // The waiting fact lives exactly while the silence does: any activity that
  // is not itself a waiting announcement — output, tools, status, terminal —
  // proves the model spoke again and retires the strip's waiting detail.
  if (s.streamWaiting && activity.type !== "stream_waiting") {
    s.streamWaiting = null;
  }
  switch (activity.type) {
    case "run_started":
      // A run just began on this session — drop any stale edit-mode latch so
      // the "Editing a message" banner + prefilled draft don't persist over a
      // busy session (the Send is already blocked by the composer's busy gate,
      // but the banner is confusing). Viewed-only: a background thread's run
      // must not close the composer's edit state on the thread being viewed.
      // The new run supersedes whatever the last one ended with — a stale
      // Banner about a previous failure must not survive it.
      if (s.sessionId === state.selectedSessionId) {
        state.editingMessageIndex = null;
        state.lastRun = null;
      }
      // Already in thinking; the label is available at activity.label.
      scheduleRender();
      break;
    case "status":
      s.activity = activity.message || null;
      // The label renders in the chat pane only (header chip / bubble head)
      // — no sidebar/footer/inspector diff per iteration boundary.
      scheduleChatScopedRender();
      break;
    case "reasoning_delta": {
      s.status = "reasoning";
      s.reasoning = isIncremental(activity)
        ? `${s.reasoning || ""}${activity.delta || ""}`
        : activity.accumulated || s.reasoning || "";
      // Chronological fold: a contiguous reasoning phase updates its row in
      // place; a phase after text/tools starts a new row at its position.
      let row = lastRowOfKind(s, "reasoning");
      if (!row || row.attempt !== attempt) {
        // A text segment preceded this phase — seal it once here (row
        // boundary), never per delta: a seal parses synchronously, so
        // sealing on every append made each delta pay a full-row parse and
        // defeated the throttle below (the choppy-fast-stream freeze).
        sealLastTextRow(s);
        row = foldEventRow(s, { kind: "reasoning", attempt, text: "", parsed: "", stats: null });
        row.traceKey = `reasoning:live:${s.sessionId}:${s.events.length - 1}`;
      }
      row.text = isIncremental(activity)
        ? `${row.text || ""}${activity.delta || ""}`
        : activity.accumulated || row.text || "";
      row.textDirty = true;
      {
        const now = Date.now();
        // The phase's own clock. The emitter stamps `elapsed_ms` (time since
        // this reasoning phase's first chunk), so a row built after attaching
        // mid-phase — a reopened bench transcript, a reloaded window adopting a
        // live run — dates the phase by when the model started thinking, not by
        // when this client happened to subscribe. A frame without the stamp
        // (older gateway) keeps the historical reading: clock starts here.
        const phaseAge = Number.isFinite(activity.elapsed_ms)
          ? Math.max(0, activity.elapsed_ms)
          : 0;
        row.stats = {
          chars: (activity.delta || "").length + (row.stats?.chars || 0),
          startedAt: row.stats?.startedAt ?? now - phaseAge,
          lastDeltaAt: now,
        };
        // The run-level mirror powers the usage line + settled label for
        // surfaces that predate the per-row stats.
        s.reasoningStats = row.stats;
      }
      // Throttled reparse shared with content deltas (leading + trailing
      // edge, parse-cost backoff) — see maybeReparseStreaming. While the
      // trace is collapsed its parsed body is never mounted, so the reparse
      // is skipped entirely (the row stays textDirty; it parses on expand or
      // at seal).
      maybeReparseStreaming(s, /*force*/ false);
      // Transcript-scoped paint: reasoning only changes the live bubble, so
      // the composer/shell are never re-diffed by the thinking stream.
      scheduleDeltaRender(s.sessionId);
      break;
    }
    case "content_delta": {
      s.status = "streaming";
      // The model is producing text again — the hold (if any) has been
      // answered; drop the strip's held label.
      s.hold = null;
      // The folded rows own the text — s.content is NOT appended per delta
      // (that kept the whole run's text resident twice; the legacy fixed-slot
      // render reading s.content never mounts once rows exist). The whole-run
      // mirror is fed only by the terminal frame's full content below.
      // Chronological fold: contiguous text appends to the current segment;
      // text after a tool event starts a new segment in place. The sealed
      // (non-last) segment's markdown is parsed once, eagerly — at the row
      // boundary, not on every append (a per-append seal paid a synchronous
      // full-row parse per delta at high token rates).
      let row = lastRowOfKind(s, "text");
      if (!row || row.attempt !== attempt) {
        sealLastReasoningRow(s);
        const openAt = openTextRowIndex(s, attempt);
        if (openAt >= 0) {
          // Prose resumed after a reasoning phase: the open segment goes back
          // to the tail so the sentence stays whole (foldEventRow's single
          // exception). One structural paint pays for the move; the delta fast
          // path is available again on the very next delta.
          const [open] = s.events.splice(openAt, 1);
          row = foldEventRow(s, open);
          s.rowsStructureDirty = true;
        } else {
          row = foldEventRow(s, { kind: "text", attempt, text: "", parsedText: "", parsedAt: 0 });
        }
      }
      row.text = isIncremental(activity)
        ? `${row.text || ""}${activity.delta || ""}`
        : activity.accumulated || row.text || "";
      row.textDirty = true;
      maybeReparseStreaming(s, /*force*/ false);
      // Transcript-scoped paint — same contract as the reasoning delta above.
      scheduleDeltaRender(s.sessionId);
      break;
    }
    case "tool_started": {
      // A tool event ends whatever text/reasoning segment was growing — seal
      // both once (their parses are final) and mark the row structure dirty
      // so the bubble's last-row fast path takes a full patch (a tool row may
      // mutate or insert anywhere, not just the tail).
      sealLastTextRow(s);
      sealLastReasoningRow(s);
      s.rowsStructureDirty = true;
      s.status = "executing";
      s.activeTool = {
        toolCallId: activity.tool_call_id,
        name: activity.tool_name,
        summary: activity.summary,
        startedAt: Date.now(),
      };
      // Chronological fold: the row is inserted where the event arrived and
      // stays there — a running row never jumps to the top. A re-emitted
      // start for the same call id updates its existing row.
      if (!s.events) s.events = [];
      const existing = s.events.find(
        (r) => r.kind === "tool" && r.attempt === attempt && r.toolCallId === activity.tool_call_id,
      );
      if (existing) {
        existing.done = false;
        existing.summary = activity.summary;
        existing.startedAt = Date.now();
      } else {
        foldEventRow(s, {
          kind: "tool",
          attempt,
          assistantMessageId: s.assistantMessage?.attempt === attempt ? s.assistantMessage?.id : undefined,
          toolCallId: activity.tool_call_id,
          name: activity.tool_name,
          summary: activity.summary,
          argumentsJson: activity.arguments_json || null,
          error: null,
          outputPreview: null,
          success: null,
          durationMs: null,
          startedAt: Date.now(),
          done: false,
        });
      }
      scheduleScoped(toolCellScope());
      break;
    }
    case "tool_completed": {
      // Same boundary contract as tool_started: seal the growing segments,
      // flag the structure change for the bubble's last-row fast path.
      sealLastTextRow(s);
      sealLastReasoningRow(s);
      s.rowsStructureDirty = true;
      const completed = {
        toolCallId: activity.tool_call_id,
        name: activity.tool_name,
        summary: activity.summary,
        success: activity.success,
        durationMs: activity.duration_ms,
        exit_code: activity.exit_code ?? null,
      };
      s.toolTimeline = [...(s.toolTimeline || []), completed];
      // Chronological fold: mutate the running row in place; a completion
      // without a matching start (the rejection emits — undeclared tool,
      // plan-mode hold, inspection budget) lands a completed row directly.
      if (!s.events) s.events = [];
      const row = s.events.find(
        (r) => r.kind === "tool" && r.attempt === attempt && r.toolCallId === activity.tool_call_id,
      );
      if (row) {
        row.done = true;
        row.success = activity.success;
        row.durationMs = activity.duration_ms;
        row.summary = activity.summary;
        row.argumentsJson = activity.arguments_json || row.argumentsJson || null;
        row.error = activity.error || null;
        row.outputPreview = activity.output_preview || null;
        row.exit_code = activity.exit_code ?? row.exit_code ?? null;
      } else {
        foldEventRow(s, {
          kind: "tool",
          attempt,
          assistantMessageId: s.assistantMessage?.attempt === attempt ? s.assistantMessage?.id : undefined,
          toolCallId: activity.tool_call_id,
          name: activity.tool_name,
          summary: activity.summary,
          argumentsJson: activity.arguments_json || null,
          error: activity.error || null,
          outputPreview: activity.output_preview || null,
          success: activity.success,
          durationMs: activity.duration_ms,
          exit_code: activity.exit_code ?? null,
          startedAt: null,
          done: true,
        });
      }
      // A parallel wave leaves sibling rows running: the slot this completion
      // vacated falls to whichever folded row is still live, so the "running"
      // label names real work instead of going blank while a sibling spins.
      if (s.activeTool && s.activeTool.toolCallId === activity.tool_call_id) {
        const next = (s.events || []).find((r) => r.kind === "tool" && !r.done);
        s.activeTool = next
          ? {
              toolCallId: next.toolCallId,
              name: next.name,
              summary: next.summary,
              startedAt: next.startedAt,
            }
          : null;
      }
      // Once no tool is running, the next model call is in flight (the
      // generation window): drop the stale "executing" so the window stays
      // represented in every surface. "thinking" is live in all consumers
      // (LIVE_STREAM_STATUSES, activeStreamStatus) — busy-gating is unchanged.
      if (!s.activeTool && !(s.events || []).some((r) => r.kind === "tool" && !r.done)) {
        s.status = "thinking";
      }
      scheduleScoped(toolCellScope());
      break;
    }
    case "approval_requested":
      // A batch (the question tool's N-question ask) emits one activity per
      // approval; each becomes its own floater card. Dedup by id so a
      // re-emitted activity never doubles a card. The singular mirror is the
      // most recent (the inspector surface renders one).
      {
        const approval = {
          approvalId: activity.approval_id,
          toolCallId: activity.tool_call_id,
          toolName: activity.tool_name,
          preview: activity.preview,
          // The plan-mode approval gate sends the full plan text as `reason`.
          // Command approvals don't set it. The floater renders the plan body
          // (markdown) when toolName === "plan", and the command preview
          // otherwise.
          reason: activity.reason,
          // Raw tool-call arguments for file-write approvals (workspace_patch)
          // so the floater can show the actual content being written.
          argumentsJson: activity.arguments_json || null,
        };
        s.pendingApprovals = [
          ...(s.pendingApprovals || []).filter((a) => a.approvalId !== approval.approvalId),
          approval,
        ];
        s.pendingApproval = s.pendingApprovals[s.pendingApprovals.length - 1];
        // The agent is now blocked on the operator, which is the one moment
        // worth walking back to the window for — say so the same way the run
        // terminal does: chime plus banner. A replayed frame is not news: a
        // re-attach (`?since_seq=0`) redelivers a run's persisted history, so
        // a recovered approval that has been sitting there since the page
        // died must not knock as if it just arrived. Both batches coalesce —
        // the chime inside sounds.js, the banner on its own window — so N
        // questions are one knock and one banner.
        if (activity.replayed !== true) {
          playApprovalSound();
          notifyApproval(s.sessionId);
        }
      }
      scheduleRender();
      break;
    case "approval_resolved":
      // Drop only the resolved card — the rest of a batch stays up until each
      // is decided. The singular mirror follows the last remaining.
      retireRecoveredApproval(s.sessionId, activity.approval_id);
      s.pendingApprovals = (s.pendingApprovals || []).filter(
        (a) => a.approvalId !== activity.approval_id,
      );
      s.pendingApproval = s.pendingApprovals.length
        ? s.pendingApprovals[s.pendingApprovals.length - 1]
        : null;
      // If the resolved approval was a plan approval, the backend has cleared
      // the `oxagent.plan_mode` override (on approve) — sync the local mirror so
      // the composer toggle reflects "off" immediately. On deny the override
      // stays; the toggle should remain on so the operator can retry. We don't
      // know the decision here, only that it resolved — leave the mirror alone
      // and let the next session load reconcile. (The approve path already
      // cleared the server override; deny leaves it set.)
      scheduleRender();
      break;
    case "run_completed": {
      // One terminal per run. The send stream and the oxloop events
      // subscription BOTH deliver run.completed, and the re-attach stream
      // replays it for a run that finished while this client was away — the
      // synthesized copies carry no `sequence`, so the frame-level dedup
      // cannot drop them. Without this latch every duplicate chimed, toasted,
      // and re-finalized (the "random sounds" loop).
      if (s.terminalSeen) break;
      s.terminalSeen = true;
      // sealEventsToFinal replaces the row list (filter + push) — the row
      // count alone can't tell the bubble's fast path a full patch is due.
      s.rowsStructureDirty = true;
      // The run is over — any approval cards still up belong to it. A cancel
      // denies them server-side without an approval_resolved event (and the
      // 30-min timeout flips rows silently), so retire the cards with the
      // turn instead of leaving dead floaters over a finished run.
      clearRecoveredApprovals(s.sessionId);
      s.pendingApprovals = [];
      s.pendingApproval = null;
      s.resolvingApproval = null;
      const status = activity.status;
      const benchTail = benchWatchedSessionId() === s.sessionId;
      if (benchTail) state.benchTranscript.finalStream = s;
      // A replayed terminal is the re-attach stream's catch-up close for a
      // run that already finished — the operator did not watch it end, so it
      // gets no chime and no completion toast. The finalize still runs: the
      // adopted bubble must settle and the history reload must land.
      const witnessed = activity.replayed !== true;
      // The viewed session's active-run mirror is stale the instant this
      // terminal lands. Clearing it here keeps finalizeStream's re-attach and
      // the run-watch poll from adopting the run that just ended — the
      // attach→replay-terminal→finalize loop driver when the history reload
      // fails or races the gateway's registry. A run that started meanwhile
      // re-arms the mirror on the next snapshot poll.
      if (s.sessionId === state.selectedSessionId) state.oxloop = null;
      // Drop the model picker's serving mirror at the run's terminal so the
      // pin and the "serving" indicator agree once the run settles.
      if (s.sessionId) delete state.servingAgent[s.sessionId];
      // The durable run-status banner (runStatusBanner) keys off this — it was
      // never populated before, so the max_iterations Resume/Continue
      // Affordance it renders was dead code.
      state.lastRun = { status, error: activity.error || null };
      if (status === "completed") {
        s.status = "done";
        s.content = activity.content || s.content;
        if (!benchTail) sealEventsToFinal(s, activity.content);
        maybeReparseStreaming(s, /*force*/ true);
        finalizeStream(s);
        // A benchmark cell is harness bookkeeping, not a thread the operator
        // walked away from: its lane already reports the verdict, so a banner
        // and a chime per cell would turn a 12-cell run into 12 interruptions.
        if (witnessed && !isBenchmarkSessionId(s.sessionId)) {
          notifyRunCompletion(status, s.sessionId);
          playRunSound(status);
          // The rail's completion settle (F-DEL-2) — exactly where the chime
          // fires, so the two surfaces never disagree: a run the operator
          // watched end settles its row, a replayed catch-up settles nothing,
          // and an operator-initiated stop (no chime) washes nothing either —
          // they just clicked, so there is nothing to announce.
          noteRunSettled(s.sessionId);
        }
      } else if (status === "cancelled") {
        // Operator-initiated — the operator stopped it, so no completion chime.
        // The terminal content is the harness cancel note, persisted for the
        // NEXT run's transcript tail ("treat the task as abandoned") — model
        // context, not the agent's words. Adopting it here put the note in the
        // bubble's text; the seal joins the streamed rows instead, and the
        // stop reads from this terminal frame + a toast when the stop was not
        // this client's click, then the history reload lands the tick.
        s.status = "stopped";
        if (!s.stopRequested) {
          showToast("Run stopped — the task was cancelled before completion.", "info");
        }
        // Seal the streamed segments into the one final row a completed turn
        // settles to: a stop is terminal without a content-bearing frame, so
        // the segments would otherwise stay split at every phase boundary
        // (a reasoning phase that interrupted a sentence leaves it chopped
        // forever). The note is never adopted.
        if (!benchTail) sealEventsToFinal(s, null);
        // The whole-run mirror carries the partial text — the row-fed render
        // never reads it once rows exist, but legacy readers and
        // hasStreamedText do. Never the note: the rows are the run's words.
        s.content = (s.events || [])
          .filter((row) => row.kind === "text")
          .map((row) => row.text || "")
          .join("");
        maybeReparseStreaming(s, /*force*/ true);
        finalizeStream(s);
      } else {
        // llm_error, max_iterations — treat as error. A failed run has
        // stopped and awaits the operator, so it sounds like one: the
        // descending error tone (sounds.js), beside the toast and the
        // silent OS notification.
        s.status = "error";
        s.error = {
          message: activity.error || `Run ended: ${status}`,
          category: status,
        };
        // A failed run's streamed words are still the run's words: seal them
        // (joining any split segments) before the bubble settles, and prefer
        // the terminal content when the frame carries one.
        sealEventsToFinal(s, activity.content || null);
        if (activity.content) s.content = activity.content;
        finalizeStream(s);
        scheduleRender();
        // Same rule as the completed branch: a failed cell is the lane's news.
        if (witnessed && !isBenchmarkSessionId(s.sessionId)) {
          notifyRunCompletion(status, s.sessionId);
          playRunSound(status);
          // The rail's completion settle (F-DEL-2) — exactly where the chime
          // fires, so the two surfaces never disagree: a run the operator
          // watched end settles its row, a replayed catch-up settles nothing,
          // and an operator-initiated stop (no chime) washes nothing either —
          // they just clicked, so there is nothing to announce.
          noteRunSettled(s.sessionId);
        }
      }
      break;
    }
    case "context_pressure": {
      // Live context-usage snapshot from the OxLoop. The session-scoped
      // context store (state/context-usage.js) adopts it so the header meter,
      // the composer ring, and the Context window all read one frame; a
      // threshold crossing or a compression event fires a one-shot toast.
      const pressure = activity.pressure ?? 0;
      const tokens = activity.estimated_tokens ?? 0;
      const budget = activity.budget_tokens ?? 0;
      const compressed = !!activity.compressed;
      const window = activity.window_tokens ?? null;
      // The store owns the compaction-drop refetch: the projection only grows
      // between frames, so a material drop means a compaction landed
      // mid-iteration — and this frame is the PRE-compact reading (the loop
      // emits at run start + iteration boundaries only). Painting it pins the
      // red ring over a context that already collapsed, so the store
      // refetches the authoritative totals instead. Deliberately NOT keyed on
      // `compressed` — that flag stays true for the rest of the run that
      // compacted, which would refetch every frame.
      const { compacted } = applyContextPressure(s.sessionId, { pressure, tokens, budget, compressed, window });
      // Keep the meter honest between boundary frames: the loop only reports
      // at run start and iteration boundaries, so a long single iteration
      // would otherwise hold the last frame for minutes.
      watchContextFrame(s.sessionId);
      // Only surface the pressure toast for the session the operator is viewing.
      // A background run compressing its own history shouldn't toast about a
      // thread the user isn't looking at.
      const viewingThisRun = s.sessionId === state.selectedSessionId;
      if (compressed && !s.pressureWarned && viewingThisRun) {
        showToast("Compressed history to fit the context window.", "info");
        s.pressureWarned = true;
      } else if (pressure >= CONTEXT_PRESSURE_WARN && !s.pressureWarned && viewingThisRun) {
        showToast("Context is almost full — compact now to free room.", "info");
        s.pressureWarned = true;
      } else if (pressure < CONTEXT_PRESSURE_WARN * 0.8) {
        // Reset once pressure drops back well below the threshold so a later
        // rise can warn again (e.g. after a compact).
        s.pressureWarned = false;
      }
      // Fires on EVERY iteration boundary — chat-scoped (the header meter),
      // never a sidebar/footer/inspector re-diff. The store paints the viewed
      // session itself; this keeps the pressure ladder on the same scope.
      scheduleChatScopedRender();
      break;
    }
    case "todos_updated": {
      // The agent updated its todo list. Carries the full current list so the
      // Progress HUD re-renders without a round-trip. `state.todos` is the
      // cold-loaded source of truth; `state.streaming.todos` shadows it during
      // a run and is cleared on the next loadSession(). The progress chip
      // renders in the chat header — chat scope covers it.
      s.todos = Array.isArray(activity.todos) ? activity.todos : [];
      // Progress HUD: auto-open on the first NON-EMPTY todos update of a run
      // on the VIEWED session (a background run must not hijack the window;
      // the settings gate `oxagent.progressHud = "off"` declines for
      // operators who find auto-open pushy). Auto-open never pins — a window
      // the operator didn't ask for must not squat over the transcript, and
      // the per-run latch keeps later updates from re-opening after the
      // operator closes it mid-run. While the HUD is open it must repaint on
      // every update — a body-level float window is invisible to the
      // chat-scoped render, so an open HUD escalates to the full render.
      const hudOpen = state.floatWindows.progress?.open === true;
      if (
        !s.progressHudAutoOpened
        && state.progressHud !== "off"
        && s.sessionId === state.selectedSessionId
        && state.floatWindows.progress
        && !hudOpen
        && s.todos.length > 0
      ) {
        s.progressHudAutoOpened = true;
        openFloatWindow("progress"); // full render included
      } else if (hudOpen) {
        scheduleRender();
      } else {
        scheduleChatScopedRender();
      }
      break;
    }
    case "usage_captured": {
      // Per-turn provider usage (the typed mirror of oxloop.usage.captured).
      // Accumulated so the transcript's run-cost line reflects the whole run,
      // not just the last turn; cache hit rate is derived at render time as
      // Σ cached ÷ Σ prompt (only when the provider reported a breakdown).
      // Retry counts sum across the run's model calls (one event per call).
      //
      // The rates read ONE cohort: a rate's numerator holds the tokens of the
      // calls whose windows form its denominator. A call that measured no
      // window contributed no time, so its tokens may not inflate a speed it
      // was never measured against. The durable reducer
      // (runtime::run_usage::reduce_run) applies the same rule, so the live
      // line and the persisted one read the same cohort.
      //
      // firstTokenMs keeps the RUN's first token (the earliest call), not the
      // latest's. Provider latency averages over one cohort: calls that
      // measured BOTH the connect window and the first-token window (the
      // streaming path measures them as a set). A call missing either window
      // is excluded whole — padding it with a zero window would understate
      // the wait.
      const prev = s.usage || {
        prompt: 0, completion: 0, total: 0, cached: 0, writes: 0, reasoning: 0, retries: 0,
        calls: 0,
        decodeMs: 0, reasoningMs: 0, contentMs: 0, firstTokenMs: null,
        decodeTokens: 0, decodeCalls: 0, phaseReasoningTokens: 0, phaseContentTokens: 0,
        latencySumMs: 0, connectSumMs: 0, firstTokenSumMs: 0, latencyCalls: 0,
      };
      const turnOpen = Number.isFinite(activity.stream_open_ms)
        ? activity.stream_open_ms
        : null;
      const turnFirstToken = Number.isFinite(activity.first_token_ms)
        ? activity.first_token_ms
        : null;
      const latencyMeasured = turnOpen !== null && turnFirstToken !== null;
      // The call's own windows and tokens: a whole-turn response carries no
      // window at all, and its tokens join no rate.
      const turnDecodeMs = Number.isFinite(activity.stream_decode_ms) ? activity.stream_decode_ms : 0;
      const turnReasoningMs = Number.isFinite(activity.reasoning_decode_ms) ? activity.reasoning_decode_ms : 0;
      const turnContentMs = Number.isFinite(activity.content_decode_ms) ? activity.content_decode_ms : 0;
      const turnCompletion = activity.completion_tokens || 0;
      const turnReasoning = activity.reasoning_tokens || 0;
      // The cohort: a call joins a rate only when it carried that rate's
      // positive window AND its usage was actually counted. A turn whose
      // provider never sent the terminal usage chunk reports "unknown" and
      // carries ZERO tokens, and a zero numerator over a real window is a
      // fabricated speed, not a slow one — so the window leaves with the
      // tokens. The durable reducer applies the same rule
      // (runtime::run_usage::reduce_run), so the live line and the persisted
      // one read the same cohort.
      const usageCounted = activity.total_tokens_source != null
        && activity.total_tokens_source !== "unknown";
      s.usage = {
        prompt: prev.prompt + (activity.prompt_tokens || 0),
        completion: prev.completion + turnCompletion,
        total: prev.total + (activity.total_tokens || 0),
        cached: prev.cached + (activity.cached_input_tokens || 0),
        writes: prev.writes + (activity.cache_write_tokens || 0),
        reasoning: prev.reasoning + turnReasoning,
        retries: prev.retries + (activity.provider_retry_count || 0),
        calls: prev.calls + 1,
        decodeMs: prev.decodeMs + (usageCounted ? turnDecodeMs : 0),
        reasoningMs: prev.reasoningMs + (usageCounted ? turnReasoningMs : 0),
        contentMs: prev.contentMs + (usageCounted ? turnContentMs : 0),
        decodeTokens: prev.decodeTokens + (turnDecodeMs > 0 && usageCounted ? turnCompletion : 0),
        // The cohort the blended rate covers: the calls that carried a
        // decode window AND a counted usage. The line prints it beside the
        // rate when it covers only part of the run's calls, so a speed
        // measured over three of forty calls never reads as the run's whole
        // speed.
        decodeCalls: prev.decodeCalls + (turnDecodeMs > 0 && usageCounted ? 1 : 0),
        phaseReasoningTokens: prev.phaseReasoningTokens + (turnReasoningMs > 0 && usageCounted ? turnReasoning : 0),
        phaseContentTokens: prev.phaseContentTokens
          + (turnContentMs > 0 && usageCounted ? Math.max(0, turnCompletion - turnReasoning) : 0),
        firstTokenMs: prev.firstTokenMs ?? turnFirstToken,
        latencySumMs: prev.latencySumMs + (latencyMeasured ? turnOpen + turnFirstToken : 0),
        connectSumMs: prev.connectSumMs + (latencyMeasured ? turnOpen : 0),
        firstTokenSumMs: prev.firstTokenSumMs + (latencyMeasured ? turnFirstToken : 0),
        latencyCalls: prev.latencyCalls + (latencyMeasured ? 1 : 0),
      };
      // The run-cost line renders inside the live bubble (transcript) — the
      // same scope text deltas take, one per-LLM-call full render saved.
      scheduleDeltaRender(s.sessionId);
      break;
    }
    case "canvas_updated": {
      // The agent opened/closed a Canvas tab. Only the VIEWED session
      // auto-opens the panel (a background session must not hijack the
      // window); the fold re-fetches the durable snapshot rather than
      // trusting the activity's thin fields. Full render: the dock is
      // outside the chat pane.
      handleCanvasActivity(activity, s.sessionId);
      break;
    }
    case "stream_waiting": {
      // The provider connection is provably warm but the model has been
      // silent for silent_ms (the loop announces mid-thinking pauses that
      // otherwise render as a frozen app). Latched for the run strip's
      // detail; cleared by the next real activity (the handleActivity head).
      // The label sits in the chat pane — chat scope, not the full render.
      s.streamWaiting = {
        silentMs: Number(activity.silent_ms) || 0,
        at: Date.now(),
      };
      scheduleChatScopedRender();
      break;
    }
    default:
      break;
  }
}

/// The effective minimum interval between streaming parses: the base throttle
/// stretched by whatever the last measured parse cost implied. `force` callers
/// (terminal frames) bypass it.
function effectiveParseWaitMs(s) {
  return Math.max(PARSE_THROTTLE_MS, s.parseBackoffMs || 0);
}

/// Record one measured row parse and derive the next backoff window. The
/// factor keeps worst-case parse occupancy at ~25% of the main thread; the
/// cap bounds the stretch so a pathological segment still repaints (slowly)
/// instead of appearing dead.
function noteParseCost(s, elapsedMs) {
  if (elapsedMs <= 0) return;
  s.parseBackoffMs = Math.min(
    PARSE_BACKOFF_MAX_MS,
    Math.max(PARSE_THROTTLE_MS, elapsedMs * PARSE_BACKOFF_FACTOR),
  );
}

/// Reparse the LAST text/reasoning row at most every PARSE_THROTTLE_MS
/// during an active stream. `force` bypasses the throttle (used on terminal
/// events so the final frame reflects the complete content exactly — the
/// seal paths parse synchronously and never come through here).
///
/// The throttle is leading + trailing edge: a parse skipped by the window
/// schedules the trailing one, so the LAST delta of a burst always gets a
/// parse. A leading-edge-only throttle froze a segment on its first chunk
/// whenever the rest arrived inside the window (fast providers) — the row's
/// parsedText stayed at the first chunk ("All", "En") while row.text held
/// the full sentence, and no later event ever re-parsed it.
///
/// The parse itself runs through parseLiveMarkdown: on the worker when one
/// is available (a long growing segment's re-parse never blocks input,
/// scroll, or paint), inline synchronously otherwise (tests, old webviews).
/// Each request captures the row's text; the response applies only if the
/// row is still current (same object, same text) — a burst that outpaces the
/// parse leaves the row dirty and the trailing edge re-requests.
///
/// Only the LAST text segment and LAST reasoning row request parses —
/// earlier rows were sealed (parsed once) when a later row landed. The
/// legacy whole-run mirrors (`s.parsedContent` / `s.parsedReasoning`) are
/// parsed lazily at render time, in the branch that actually renders them:
/// parsing the ENTIRE accumulated content on every throttle window was the
/// superlinear main-thread burn behind the 2026-09-14 freezes — per delta it
/// scaled with the whole message, not the growing tail.
function maybeReparseStreaming(s, force) {
  const now = Date.now();
  if (!force && s.parsedAt && now - s.parsedAt < effectiveParseWaitMs(s)) {
    scheduleTrailingParse(s);
    return;
  }
  // Parsing while the window is hidden is pure waste — no paint can show
  // the HTML, and paint is quiesced anyway (F-DP-30). The rows stay dirty;
  // the visibility listener re-kicks the trailing parse on return, so the
  // operator never sees the gap.
  if (!force && document.hidden) {
    deferParseUntilVisible(s);
    return;
  }
  // A parse is starting now — any trailing parse it scheduled is obsolete.
  if (s.trailingParseTimer) {
    clearTimeout(s.trailingParseTimer);
    s.trailingParseTimer = null;
  }
  // Last-of-kind scans without the two full filter() allocations the old
  // form built per tick just to take .pop() (F-DP-30).
  const events = s.events || [];
  let textRow = null;
  let reasoningRow = null;
  for (let i = events.length - 1; i >= 0; i--) {
    const row = events[i];
    if (row.kind === "text") {
      if (textRow === null) textRow = row;
    } else if (row.kind === "reasoning") {
      if (reasoningRow === null) reasoningRow = row;
    }
    if (textRow !== null && reasoningRow !== null) break;
  }
  const requestedText = requestRowParse(s, textRow, "parsedText");
  const requestedReasoning = requestRowParse(s, reasoningRow, "parsed");
  if (!requestedText && !requestedReasoning) {
    // Nothing dirty (or the only dirty row is a closed trace) — relax the
    // backoff to the base cadence so a later expand isn't gated by a
    // stretch from work that no longer happens.
    s.parseBackoffMs = PARSE_THROTTLE_MS;
  }
  s.parsedAt = now;
}

/// Request one live-row parse. Returns true when a parse was requested (or
/// is already in flight for this row). The result callback applies the HTML
/// only if the row is unchanged since the request; superseded responses arm
/// the trailing parse so the newer text is picked up on the next tick.
///
/// The request carries the row's incremental-parser state (frozen-prefix
/// bookkeeping, markdown-blocks.js): each cycle parses only the tail past the
/// frozen prefix. Superseded responses STILL advance the state — deltas
/// append, so the frozen prefix of the older text is a prefix of the newer
/// text, and the prefixHash check revalidates that on the next cycle.
function requestRowParse(s, row, field) {
  if (!row || !row.textDirty || !row.text) return false;
  // A collapsed live trace mounts no body (see streamingRowHtml) — parsing
  // it is work over HTML the operator cannot see. Skip while closed; the
  // row stays dirty and parses on expand (the render fallback's one-off) or
  // at seal.
  if (field === "parsed" && !isLiveTraceOpen(row.traceKey)) return false;
  if (row.parseInFlight) return true;
  row.parseInFlight = true;
  const text = row.text;
  parseLiveMarkdown(text, ({ html, offloaded, mainThreadMs, aborted, state: parserState }) => {
    row.parseInFlight = false;
    if (aborted) {
      // Worker failover answered without parsing — re-request via the
      // trailing edge (the inline fallback serves it).
      scheduleTrailingParse(s);
      return;
    }
    // Only parses that blocked the main thread stretch the cadence; worker
    // latency is free as far as the UI is concerned.
    if (!offloaded && mainThreadMs > 0) noteParseCost(s, mainThreadMs);
    // The frozen-prefix state describes text that is a prefix of whatever
    // the row holds next (deltas append) — advance it regardless of whether
    // THIS html lands.
    row.streamState = parserState ?? null;
    if (state.streams[s.sessionId] !== s || row.text !== text) {
      // Superseded: a newer delta landed or the stream ended. The row stays
      // dirty; the trailing parse picks up the newer text.
      if (state.streams[s.sessionId] === s) scheduleTrailingParse(s);
      return;
    }
    row[field] = html;
    // The exact text this HTML covers — the render tail (streamingRowHtml)
    // shows the uncovered suffix as plain text until the next parse lands.
    row.parsedTextSource = text;
    row.textDirty = false;
    scheduleDeltaRender(s.sessionId);
  }, { state: row.streamState ?? null });
  return true;
}

/// Schedule the trailing-edge parse ≥ the effective wait after the last delta,
/// then paint it — the model moving on to a tool call means no later delta
/// would otherwise trigger the render that shows the full text.
function scheduleTrailingParse(s) {
  if (s.trailingParseTimer) return;
  const wait = Math.max(1, effectiveParseWaitMs(s) - (Date.now() - (s.parsedAt || 0)));
  s.trailingParseTimer = setTimeout(() => {
    s.trailingParseTimer = null;
    // A terminal frame (or a torn-down stream) already parsed everything;
    // the captured `s` may be dead by now.
    if (state.streams[s.sessionId] !== s) return;
    maybeReparseStreaming(s, /*force*/ false);
    scheduleDeltaRender(s.sessionId);
  }, wait);
}

/// Streams whose parses were deferred because the window was hidden. One
/// module-level visibility listener re-kicks their trailing parses on
/// return — the rows are still dirty, so the parse output is identical to
/// what an unthrottled path would have produced.
const parseDeferredStreams = new Set();
let visibilityParseListenerInstalled = false;
function deferParseUntilVisible(s) {
  parseDeferredStreams.add(s);
  if (visibilityParseListenerInstalled) return;
  visibilityParseListenerInstalled = true;
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) return;
    for (const stream of [...parseDeferredStreams]) {
      parseDeferredStreams.delete(stream);
      if (state.streams[stream.sessionId] !== stream) continue;
      scheduleTrailingParse(stream);
    }
  });
}

/// The reasoning texts of a finalizing stream's USER-EXPANDED live traces, in
/// arrival order — the handoff carry's payload (live-trace-open.js). Closed
/// traces arm nothing: the carry must never open a row the operator hadn't
/// opened themselves. Pure over the stream object so the rows-vs-legacy
/// branches are unit-testable.
export function expandedTraceTexts(stream) {
  const texts = [];
  for (const row of stream?.events || []) {
    if (row.kind === "reasoning" && row.text && isLiveTraceOpen(row.traceKey)) {
      texts.push(row.text);
    }
  }
  if (!texts.length && stream?.reasoning
      && isLiveTraceOpen(`reasoning:live:${stream.sessionId}`)) {
    texts.push(stream.reasoning);
  }
  return texts;
}

/// On a terminal success/stop: clear the sending flag and refresh history once
/// so the persisted assistant message + metadata land in state.history, then
/// clear the live streaming bubble. Preserves scroll. Scoped to the stream
/// that finalized — a background thread's teardown must not disturb the
/// viewed thread's stream (or its queue).
function finalizeStream(stream) {
  stream = stream || state.streaming;
  if (!stream || stream.finalizing) return;
  stream.finalizing = true;
  const sessionId = stream.sessionId;
  // Resting-ring truth: read the authoritative totals once so a run that ended
  // red doesn't leave the meter pinned at its last boundary frame. The store
  // is session-scoped, so this survives the stream teardown below — the old
  // per-stream copy had nowhere to land once `clearStream` ran, which is why
  // the stale reading outlived the run.
  void reconcileContextFrame(sessionId).catch(() => {});
  unwatchContextFrame(sessionId);
  // The run's wall time closes into the webview-recycle churn accumulator —
  // every teardown path funnels through here (stop, error, completion).
  noteStreamEnded();
  // A run finishing while the window is already hidden is the ideal recycle
  // moment (the reload is invisible) — try it now; visibilitychange covers
  // the hide-later case.
  maybeFireRecycle({ hidden: document.visibilityState === "hidden" });
  // The turn is over, and it probably wrote to the tree — every cached
  // working-tree diff is now a pre-run view, so drop them and re-read the one
  // the Review tab is showing. Scoped to the session being viewed: a
  // background run finishing must not blank the diff on screen.
  if (sessionId === state.selectedSessionId) invalidateProjectDiffs();
  // Snapshot the history length at finalization start. The render layer hides
  // the live bubble once history grows past this — i.e. the persisted assistant
  // message has landed — so there's no window where both the bubble and the
  // real message render (a brief double of the final text).
  stream.finalHistoryLength = absoluteHistoryLength();
  // The live→persisted handoff carry: a thought the
  // operator expanded mid-stream re-keys at the handoff
  // (`reasoning:live:…` → `reasoning:msg:<id>`) and would snap shut at
  // exactly the moment the run ends. Arm the carry BEFORE the history
  // reload renders the persisted rows; closed traces arm nothing.
  const carriedTraces = expandedTraceTexts(stream);
  if (carriedTraces.length) {
    armReasoningCarry(sessionId, carriedTraces, stream.finalHistoryLength);
  }
  state.sendingSessions = state.sendingSessions.filter((id) => id !== sessionId);
  // The send is no longer in flight — release this session's double-send
  // latch so the next submit can proceed. Paired with the synchronous set at
  // the top of streamSend; other threads' latches are untouched.
  submittingSessions.delete(sessionId);
  // Refresh the session history so the persisted message is authoritative.
  // We keep the stream entry set until the history load resolves, then clear
  // it and render ONCE — the loadSession render already swapped the persisted
  // message in (showLiveBubble yields once history grows past the snapshot),
  // so the clear ride-along folds the old 50ms-later second full render into
  // the same paint (the finalize handoff lands as one visible change).
  (async () => {
    try {
      if (sessionId === state.selectedSessionId) {
        await loadSession();
      } else {
        // A background thread's terminal only changes its own row in the
        // sessions list (status pill, rail badge) — the viewed thread's
        // history is untouched, so the full-app refreshAll() here was an
        // uncoalesced escalation (F-DP-28).
        await refreshSessionsList();
        // Signature-guarded: the terminal's delta is its sessions-slice row
        // alone, so the rail-scope rule picks the two-pane paint.
        maybeRender(requestRender);
      }
    } catch {
      // A refresh failure shouldn't lose the streamed text — leave it visible.
    } finally {
      // Compare against the captured `stream` reference, not whatever the map
      // entry currently is: a new send on this session may have already
      // installed a NEW streaming object, and clearing that would kill the
      // follow-up run's live bubble mid-stream.
      if (state.streams[sessionId] === stream) {
        clearStream(sessionId);
        // A runtime-launched run (a goal-drain continuation) that registered
        // while the loadSession above was in flight was seen by its snapshot
        // — but its re-attach call bounced off this still-set streaming
        // state. Adopt it now: the idle adopt path only fires while
        // state.oxloop is null, so without this the live view sits on the
        // run-watch banner with no stream until the next poll re-attaches.
        if (state.oxloop && sessionId === state.selectedSessionId) {
          attachActiveRun(sessionId);
        }
        // Signature-guarded: the viewed thread's composer swap (stream entry
        // dropped) is the delta this paint exists for; a background entry's
        // removal carries no full-render delta at all.
        maybeRender(requestRender);
      }
      // The gateway generates a session title asynchronously after the turn;
      // poll for it so the header updates from the placeholder without a reload.
      pollSessionTitle(sessionId).catch(() => {});
      // Drain this session's same-thread queue — a message submitted while
      // THIS thread streamed. Other threads' queues drain on their own
      // terminals (parallel streams: no cross-thread queue exists).
      await drainQueuedMessage(sessionId);
    }
  })();
}

/// Stop the active stream on the given (or viewed) session: calls the
/// cancellation endpoint, which the agent loop honors mid-stream. The partial
/// text is kept and marked "stopped". Other threads' streams are untouched.
export async function streamStop(sessionId = state.selectedSessionId) {
  const s = streamFor(sessionId);
  if (!s) return;
  // Latched BEFORE the POST so a hung cancel call still exempts this stop
  // from the dropped-stream guard — the stop was requested no matter what the
  // transport does next.
  s.stopRequested = true;
  clearClientError(s.sessionId);
  const id = encodeURIComponent(s.sessionId);
  try {
    await gateway(`/api/v1/sessions/${id}/oxloop/cancel`, { method: "POST", body: {} });
    // The agent loop will emit a "stopped" terminal event via the stream; we
    // also set a local flag so the UI reflects the stop immediately even before
    // the backend acknowledges.
    s.status = "stopped";
    scheduleRender();
  } catch (error) {
    state.error = error.message || String(error);
    requestRender();
  }
}

/// Cancel a run the gateway reports as active when this desktop has no
/// in-flight stream (e.g. after a reload while the gateway kept the run going).
/// Mirrors streamStop's POST but keys off the selected session + state.oxloop
/// rather than state.streaming, then reloads so the now-terminal run's status
/// surfaces via the run-status banner.
export async function cancelActiveRun() {
  const sid = state.selectedSessionId;
  if (!sid) return;
  // Same stop latch as streamStop: cancelling the viewed session's live run
  // exempts this client's own stream from the dropped-guard.
  const stream = streamFor(sid);
  if (stream) stream.stopRequested = true;
  const id = encodeURIComponent(sid);
  try {
    await gateway(`/api/v1/sessions/${id}/oxloop/cancel`, { method: "POST", body: {} });
    // No live stream to update locally; reload to reflect the finalized run.
    await loadSession();
  } catch (error) {
    state.error = error.message || String(error);
    requestRender();
  }
}

/// Tear down a stream whose terminal frame never arrived (the run-watch calls
/// this when its stall watchdog finds the gateway reports no active run for the
/// streaming session — a dropped SSE can otherwise pin the composer busy, the
/// stalled banner, and the transcript's live-call cut forever, since
/// isStreaming() stand-down also blocks run-watch's own snapshot poll).
/// Runs the SAME finalize a real terminal event would have run: settled
/// "stopped" bubble frame → history reload → streaming state cleared.
export function abandonOrphanedStream(sessionId) {
  const s = streamFor(sessionId);
  if (!s || s.finalizing) return false;
  s.status = "stopped";
  finalizeStream(s);
  return true;
}

/// The continuation prompt for a run whose state is persisted: carry the
/// work onward rather than replay the original request, which would redo it
/// from scratch and hit the same bound. Shared by the thread banner's
/// Continue, the Command Center's Continue verb, and both Retry fallbacks —
/// one string, so "continue" means the same message everywhere.
export const CONTINUE_PROMPT = "Continue from where you stopped, and finish the task.";

/// The absolute persisted-history index of the nearest user turn before
/// `beforeIndex` in the loaded transcript window, or null when the window does
/// not hold one.
function precedingUserIndex(beforeIndex) {
  const floor = state.historyOffset || 0;
  for (let index = beforeIndex - 1; index >= floor; index -= 1) {
    if (String(messageAtIndex(index)?.role || "").toLowerCase() === "user") return index;
  }
  return null;
}

/// Regenerate the assistant answer at `assistantIndex`: re-run the user turn
/// that produced it through the edit path (`edit_message_index`), so the
/// transcript keeps ONE user bubble and swaps in ONE fresh answer instead of
/// appending a duplicate exchange. The prompt resolves from the loaded
/// transcript window first (the regenerate affordance rides the newest
/// persisted answer, so its prompt is normally in view); a turn long enough to
/// push its prompt above the window falls back to the durable backward scan.
export async function regenerateAnswer(assistantIndex) {
  const sessionId = state.selectedSessionId;
  if (!sessionId) return;
  const loadedIndex = Number.isInteger(assistantIndex) ? precedingUserIndex(assistantIndex) : null;
  if (Number.isInteger(loadedIndex)) {
    const prompt = messageAtIndex(loadedIndex);
    const attachments = (prompt.attachments || [])
      .map((attachment) => attachment.path)
      .filter(Boolean);
    clearStream(sessionId);
    await streamSend(prompt.content || "", attachments, { editMessageIndex: loadedIndex });
    return;
  }
  let turn = null;
  try {
    turn = await lastUserTurnFor(sessionId);
  } catch (error) {
    showToast(error.message, "bad");
    return;
  }
  if (!turn) {
    showToast("Couldn't find a user message to regenerate.", "bad");
    return;
  }
  clearStream(sessionId);
  await streamSend(turn.content, turn.attachments, { editMessageIndex: turn.index });
}

/// The turn a Retry re-sends and the durable index to re-run it at. Retry is a
/// second attempt at the SAME turn, never a new send: the failed attempt
/// already wrote its user row, so an ordinary resend appended a duplicate
/// "You" bubble on every click. The turn's persisted index rides
/// `edit_message_index`, so the gateway truncates and re-appends ONE row.
/// When the failed attempt never persisted (its text differs from the durable
/// tail), the resend stays an ordinary append — editing then would delete an
/// earlier turn's answer. Null when neither source has a user message.
async function retryTurnFor(sessionId, captured) {
  let turn = null;
  try {
    turn = await lastUserTurnFor(sessionId);
  } catch (error) {
    // The durable read is this client's only source of the index; a failed
    // read must not block a retry it could still send from the capture.
    if (!captured) throw error;
    return { message: captured, editMessageIndex: null, origin: null };
  }
  const message = captured ?? turn?.content ?? null;
  if (!message) return null;
  const persisted = turn && turn.content.trim() === String(message).trim();
  return {
    message,
    editMessageIndex: persisted ? turn.index : null,
    origin: persisted ? turn.origin : null,
  };
}

/// Retry the last failed send. Re-sends the message captured for the CURRENTLY
/// selected session (per-session map — Retry must never replay another thread's
/// last message onto the thread being viewed).
///
/// The capture is in-process, so it is empty for a run that ended in another
/// client, before the app last restarted, or that never began from an operator
/// message (scheduled work). Retry must still do work: fall back to the durable
/// transcript read, and when that finds no user message either, send the
/// continuation nudge — a silent no-op leaves the red run exactly where it was.
export async function retryLastStream() {
  const sessionId = state.selectedSessionId;
  if (!sessionId) return;
  const captured = state.lastUserMessageBySession?.[sessionId];
  let turn;
  try {
    turn = await retryTurnFor(sessionId, captured);
  } catch (error) {
    showToast(error.message, "bad");
    return;
  }
  clearStream(sessionId);
  if (!turn) {
    showToast("No user message to re-send — sent a continue nudge instead.", "info");
    await streamSend(CONTINUE_PROMPT, [], { origin: "continue" });
    return;
  }
  await streamSend(turn.message, [], {
    origin: turn.origin || undefined,
    editMessageIndex: Number.isInteger(turn.editMessageIndex) ? turn.editMessageIndex : undefined,
  });
}

/// Continue a run that ended at max_iterations: the runner
/// stopped mid-task with its partial state persisted, so the honest move is
/// a continuation prompt — not re-sending the original request, which would
/// redo the work from scratch and hit the same budget.
export async function continueLastStream() {
  const sessionId = state.selectedSessionId;
  if (!sessionId) return;
  clearStream(sessionId);
  await streamSend(CONTINUE_PROMPT, [], { origin: "continue" });
}
