// Command Center handlers: toggle the floating window, pause/resume/cancel a
// run, open the run's thread, re-run an ended one, and refresh the in-flight
// snapshot. The window chrome's own pin/close buttons are the generic
// float-window actions (actions/float-windows.js); this module owns the
// Command Center's toggle affordance (the rail "Command" entry) — opening
// loads the snapshot + starts the poll, closing stops it — plus the operator
// verbs. The panel itself is presentational (render/command-center.js).

import {
  state,
  setCenterTab,
  markRendered,
  requestRender,
  openFloatWindow,
  streamSend,
  CONTINUE_PROMPT,
} from "../state.js";
import { raiseFloatWindow } from "../state/float.js";
import { closeFloatWindowSurface } from "./float-windows.js";
import { loadCommandCenter, pauseRun, resumeRun, cancelRun, compactSession, loadSession, lastUserTurnFor, mutate, patchGoal, refreshDelegations, startCommandCenterPoll } from "../api.js";
import { reconcileContextFrame, compactionState, noteCompactionStarted, noteCompactionSettled } from "../state/context-usage.js";
import { showToast } from "../render.js";
import { toggleCommandCenterSection } from "../render/command-center.js";
import { clearSessionRenderState, reloadProjectTreeIfOpen } from "./sessions.js";

/// Apply a run control, then refresh the snapshot so the card flips
/// immediately. Errors toast instead of dropping into the global banner (the
/// banner lives in the center pane and is covered by the floating window).
async function control(work, successMessage) {
  try {
    await work();
    if (successMessage) showToast(successMessage, "info");
    await loadCommandCenter();
    requestRender();
    markRendered();
  } catch (error) {
    showToast(error.message, "bad");
  }
}

// Window-open bookkeeping: start the poll, drop into the last known geometry.
// The window opens non-focused (it never steals keyboard focus from the
// composer or a run), but its own controls remain fully interactive.
function openWindow() {
  if (state.floatWindows.command.open) return;
  openFloatWindow("command");
  loadCommandCenter().then(() => { requestRender(); markRendered(); }).catch(() => { requestRender(); markRendered(); });
  startCommandCenterPoll();
}

function closeWindow() {
  closeFloatWindowSurface("command");
}

// Open `sessionId` in the chat view — the same session-switch flow as
// selecting it from the sidebar, factored out because the re-run paths below
// need the thread open before they can send into it.
function openThread(sessionId) {
  state.selectedSessionId = sessionId;
  localStorage.setItem("oxagent.selectedSession", sessionId);
  state.attachments = [];
  clearSessionRenderState();
  setCenterTab("chat");
  return loadSession().then(() => {
    requestRender();
    markRendered();
    reloadProjectTreeIfOpen();
  });
}

// The same switch, exported for the app's other alert surfaces — the
// run-ended toast/banner (state/streaming.js) opens the thread it names on
// click, and this is that click. actions.js registers it once through
// state/streaming.js's setBannerThreadOpener, so the state layer carries no
// static actions import while the banner never waits on a lazy load.
export function openSessionThread(sessionId) {
  if (!sessionId) return Promise.resolve();
  return openThread(sessionId);
}

/// Start a new run in an ended thread: switch to it, then send `message`.
///
/// Two guards, both stated rather than half-done. A session that already has
/// a live run must not get a second send — the stream latch would bounce it
/// into an error the floating window hides, so the snapshot is checked first
/// and the operator is told. A failed transcript read toasts its error (a
/// send would fail against the same gateway). But a transcript that yields no
/// user message — a tail the bounded backward scan crossed without one, or
/// work that never began from an operator message — falls back to the
/// continuation nudge: Retry always moves the work forward; it never
/// dead-ends on "nothing to re-send". `appNudge` marks a caller whose
/// `resolveMessage` is already the app's own continuation prompt (the
/// Continue verb), so its send carries the fallback nudge's provenance.
async function restartSession(sessionId, resolveMessage, appNudge = false) {
  const alreadyRunning = (state.commandCenter.runs || []).some(
    (run) => run.session_id === sessionId && run.status !== "cancelled",
  );
  if (alreadyRunning) {
    showToast("That thread already has a run in flight.", "bad");
    return;
  }
  let message;
  let editMessageIndex;
  try {
    const resolved = await resolveMessage();
    // A turn resolver (Retry) hands back the durable user turn with its
    // persisted index: re-running it in place keeps ONE user bubble instead of
    // appending a duplicate on every retry click.
    if (resolved && typeof resolved === "object") {
      message = resolved.content;
      if (Number.isInteger(resolved.index)) editMessageIndex = resolved.index;
    } else {
      message = resolved;
    }
  } catch (error) {
    showToast(error.message, "bad");
    return;
  }
  const nudged = !message;
  if (nudged) message = CONTINUE_PROMPT;
  try {
    await openThread(sessionId);
  } catch (error) {
    showToast(error.message, "bad");
    return;
  }
  // The send is not awaited: it resolves when the RUN finishes, and this
  // handler must return (and repaint the board as running) long before that.
  // Its rejection is swallowed for the same reason — streamSend reports its own
  // failures into the session's error state.
  // A message the app authored — the no-user-message fallback or the Continue
  // verb's prompt — is the app's voice: `origin: "continue"` renders it as the
  // nudge chip, never a You-bubble. A replayed operator message keeps its bubble.
  streamSend(message, [], {
    sessionId,
    origin: nudged || appNudge ? "continue" : undefined,
    editMessageIndex,
  }).catch(() => {});
  if (nudged) showToast("No user message to re-send — sent a continue nudge instead.", "info");
  await loadCommandCenter();
  requestRender();
  markRendered();
}

export const clicks = {
  // Fold or unfold a board section. The fold lives in state (persisted under
  // `oxagent.ccSections`), so it survives a window close and an app restart and
  // the board repaints from it — a native disclosure's state would be
  // re-imposed by the template on the next 2-second poll.
  "command-section"({ target }) {
    const name = target.dataset.section;
    if (name) toggleCommandCenterSection(name);
    requestRender();
    markRendered();
  },
  // Rail "Command" entry + any launcher: toggle the floating window.
  "command-window"() {
    if (state.floatWindows.command.open) closeWindow();
    else openWindow();
  },
  "command-pause"({ target }) {
    const runId = target.dataset.run;
    if (runId) control(() => pauseRun(runId), "Run paused — it will stop after the current step.");
  },
  "command-resume"({ target }) {
    const runId = target.dataset.run;
    if (runId) control(() => resumeRun(runId), "Run resumed.");
  },
  "command-cancel"({ target }) {
    const runId = target.dataset.run;
    if (runId) control(() => cancelRun(runId), "Run cancelled.");
  },
  // Resume a stalled LOOP from the board — the same `PATCH {status:"active"}`
  // the Progress HUD's Resume sends, which grants a fresh window to a
  // cap-parked goal. A blocked-not-by-cap loop refuses the verb server-side
  // (budget spent, continuation off), so the refusal surfaces as a toast: a
  // board-level button must say why rather than appear to do nothing.
  async "command-resume-idle"({ target }) {
    const sessionId = target.dataset.session;
    if (!sessionId) return;
    await control(() => patchGoal(sessionId, { status: "active" }), "Loop resumed.");
  },
  // Compact a thread's context from the board (POST /api/v1/sessions/:id/compact)
  // — the janitor half of the context-left chip: fire it when a row is running
  // out of room and the thread's next run starts from the pinned summary
  // instead of re-reading the whole history. This is the SAME post the Context
  // window's button and the thread menu's item make, so the three entry points
  // cannot compact differently, and it is safe mid-run: the live turn keeps its
  // already-built context and the pin lands for what comes next.
  //
  // In-flight state lives in the one session-scoped store
  // (state/context-usage.js), so the claim shows on every surface at once and
  // the gateway refuses a duplicate regardless.
  async "command-compact"({ target }) {
    const sessionId = target.dataset.session;
    if (!sessionId || compactionState(sessionId).in_flight) return;
    noteCompactionStarted(sessionId);
    requestRender();
    markRendered();
    try {
      const result = await compactSession(sessionId);
      // The receipt is the gateway's own text — the exact wording of the
      // receipt row it just persisted, so the toast and the transcript record
      // cannot report the same event differently.
      showToast(result?.receipt ?? "Compacted.", "info");
      // The authoritative read lands the drop immediately (GET /context
      // reflects the pinned compaction the moment the command completes), so
      // the row's context-left chip falls with the toast instead of at the
      // next snapshot.
      await reconcileContextFrame(sessionId).catch(() => {});
      await loadCommandCenter();
    } catch (error) {
      showToast(error.message, "bad");
    } finally {
      // Release the local claim: the surfaces fall back to the served truth,
      // which is false again once the compaction has landed.
      noteCompactionSettled(sessionId);
      requestRender();
      markRendered();
    }
  },
  "command-refresh"() {
    control(() => Promise.resolve(), null);
  },
  // Narrow the ended tail to one side of the chat/benchmarks split. The
  // filter rides the snapshot request (the gateway owns the channel
  // vocabulary, so the classification lives server-side), persists like the
  // small prefs, and the re-fetch repaints with the chosen side.
  "command-ended-filter"({ target }) {
    const filter = target.dataset.filter;
    if (!filter || filter === state.commandCenter.endedFilter) return;
    state.commandCenter.endedFilter = filter;
    localStorage.setItem("oxagent.ccEndedFilter", filter);
    control(() => Promise.resolve(), null);
  },
  // Page the ended tail deeper into the audit. The gateway clamps the bound
  // and echoes the effective limit back into state, so repeated clicks
  // retire at the server's ceiling.
  "command-ended-more"() {
    state.commandCenter.endedLimit = (state.commandCenter.endedLimit || 40) + 40;
    control(() => Promise.resolve(), null);
  },
  // Re-run a failed/interrupted thread straight from its ended row: the same
  // send the run banner offers, one click from the row that names the
  // failure, so reaching it never requires opening the thread first.
  "command-retry"({ target }) {
    const sessionId = target.dataset.session;
    return sessionId ? restartSession(sessionId, () => lastUserTurnFor(sessionId)) : undefined;
  },
  // Carry on from a run that stopped at its turn bound (the same split the
  // thread banner draws: re-sending the original request would redo the work
  // and hit the same budget).
  "command-continue"({ target }) {
    const sessionId = target.dataset.session;
    return sessionId ? restartSession(sessionId, () => Promise.resolve(CONTINUE_PROMPT), true) : undefined;
  },
  // Click-through: open the run's thread in the chat view, exactly like
  // selecting it from the sidebar (same session-switch flow). The window stays
  // open (it overlays the thread) unless unpinned — see the outside-click
  // handler in actions.js.
  "command-open-delegations"({ target }) {
    const sessionId = target.dataset.session;
    if (!sessionId) return;
    return mutate(async () => {
      await openThread(sessionId);
      if (state.selectedSessionId !== sessionId) return;
      openFloatWindow("swarm");
      raiseFloatWindow("swarm");
      await refreshDelegations(sessionId);
    }, async () => { requestRender(); });
  },
  "command-open-thread"({ target }) {
    const sessionId = target.dataset.session;
    if (!sessionId) return;
    // Same switch, same error surface: a failed load lands in the global
    // banner with the op bound for retry.
    mutate(
      () => openThread(sessionId),
      async () => {
        requestRender();
        markRendered();
      },
    );
  },
};

export const submits = {};
