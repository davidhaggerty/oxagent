// Sessions-domain handlers: thread CRUD (select/create/rename/archive/delete,
// unarchive, archive-list), the workspace-root modal, attachments, oxloop
// cancel/resolve. The rename-session and workspace form submits live here too.
// Each click handler receives { event, target, sessionId }; each submit
// receives { event, form, data, id }.

import { invoke } from "@tauri-apps/api/core";
import { state, esc, getSwarmLaunchArmed, setSwarmLaunchArmed, selectedSession, markRendered, streamSend, streamStop, cancelActiveRun, retryLastStream, regenerateAnswer, continueLastStream, isStreaming, streamFor, queuedMessages, queueMessage, removeQueuedMessage, midRunSendBehavior, drainQueuedWhenIdle, restoreComposerWords, isSwarmActive, isRouterActive, launchSwarm, launchRouter, getPickerAuto, setPickerAuto, getComposingSlashCommand, setComposingSlashCommand, setCenterTab, setPlanModeMirror, freshThreadTitle, currentDraft, closeSidePanel, toggleFloatWindow, requestRender, requestSessionRender, sidePanelTabByType } from "../state.js";
import { mutate, gateway, loadSession, patchGoal, clearGoal, verifyGoal, loadArchivedSessions, refreshAll, refreshSessions, pickProjectFolder, loadProjectTree, getCheckpoints, getCheckpointDiff, restoreCheckpoint, clearSession, getSessionConsults, getProjectMemory, setProjectMemory, clearProjectMemory, getSessionSchedules, createSessionSchedule, updateSessionSchedule, deleteSessionSchedule, getSessionWork, deleteInboxItem, retryInboxItem, exportSession, sendSteer, putMessageFeedback, deleteMessageFeedback, getSessionFeedbackEntries, deleteSessionFeedbackEntry, getSessionSystemPrompt, setSessionSystemPrompt, loadPromptPresets, getSessionFeedback, getApprovedPrefixes, clearApprovedPrefixes, getSessionGuidance, addSessionGuidance, loadPromptDrafts, createPromptDraft, updatePromptDraft, deletePromptDraft, fetchSessionTextFile, revokeProjectMedia, compactSession, armNewThreadFullAccess, armBenchmarkMode, hydrateAccessMirrors } from "../api.js";
import { copyCodeFromButton } from "../lib/markdown.js";
import { writeClipboardText } from "../lib/clipboard-write.js";
import { transcriptToMarkdown } from "../render/markdown-export.js";
import { refreshInboxBadge } from "../state/inbox-badge.js";
import { isNarrowViewport } from "../state/viewport.js";
import { messageAtIndex } from "../state/history-window.js";
import { canvasSessionChanged } from "../state/canvas.js";
import { dismissRun } from "../state/run-dismissals.js";
import { OPERATOR_ACCEPTANCE_NOTE, setGoalPendingAction, subscribeGoalEvents, isLiveGoalStatus } from "../state/goal.js";
import { retireRecoveredApproval } from "../state/streaming.js";
import { registerPanelScopeChange } from "../state/panel-session.js";
import { reconcileContextFrame, compactionState, noteCompactionStarted, noteCompactionSettled } from "../state/context-usage.js";
import { maybeFireRecycle } from "../state/webview-recycle.js";
import { toggleContextWindow, refreshContextWindow } from "../render/context-window.js";
import { toggleApprovalStackFold } from "../render/chat.js";
import {
  renderChat,
  renderContextMenu,
  threadMenuItems,
  simpleModal,
  showModal,
  beginModalLoad,
  modalLoadAlive,
  modalHead,
  modalLoadError,
  confirmModal,
  closeModal,
  archiveModal,
  attachFiles,
  showToast,
  checkpointsModal,
  lastCheckpointsState,
  consultsModal,
  projectMemoryModal,
  resetMemoryDraft,
  schedulesModal,
  inboxModal,
  feedbackModal,
  systemPromptModal,
  approvedPrefixesModal,
  guidanceModal,
  promptDraftsModal,
  lastPromptDraftsState,
  resetPromptDraftModalState,
  freshDraftEditor,
  setPromptDraftEditor,
  insertPromptDraftBody,
  invalidatePromptDraftCache,
  togglePromptDraftGrouping,
} from "../render.js";
import { render } from "./shell.js";
import { registerOnModalClose, pushSettingsReturnLayer } from "./_internal.js";

// Whether the archived-threads modal is currently showing. Lets the delete
// handler refresh the archive list in place (right-click → Delete Permanently
// must not leave a stale row). Cleared on any modal close.
let archiveModalOpen = false;
registerOnModalClose(() => { archiveModalOpen = false; });

// Drop the New Project modal's working state on every close path (backdrop,
// Escape, ×, Cancel) so a stale `projectModalState` can't bleed into a later
// reopen or paint on orphaned chrome. Registered once at module load.
registerOnModalClose(resetProjectModalState);
// Same for the project-memory editor's draft — a stale draft (or a stale
// "loaded" flag) would otherwise make a later reopen show the previous edit
// instead of fetching fresh content.
registerOnModalClose(resetMemoryDraft);
// And the prompt-drafts modal's editor/filter working state — a stale editor
// (mid-edit row) or filter must not bleed into a later reopen.
registerOnModalClose(resetPromptDraftModalState);

/// A draft row from the open Drafts modal by id (null when absent).
function findPromptDraft(id) {
  if (!id) return null;
  return lastPromptDraftsState().drafts.find((d) => d.id === id) || null;
}

/// Refetch the global draft list and repaint the open Drafts modal (keeping
/// its filter; optionally resetting the editor after a save).
async function refreshPromptDraftsModal({ resetEditor = false } = {}) {
  try {
    const result = await loadPromptDrafts();
    state.promptDrafts = result?.drafts || [];
    const { filter } = lastPromptDraftsState();
    promptDraftsModal({
      drafts: state.promptDrafts,
      filter,
      ...(resetEditor ? { editor: { id: null, title: "", tags: "", body: "" } } : {}),
    });
  } catch (err) {
    showToast(`Couldn't refresh prompt drafts: ${esc(String(err?.message ?? err))}`, "error");
  }
}

/// Whether the session being left has a live run of any flavor: a client
/// stream, a gateway-driven oxloop run, an in-flight swarm, or a router run.
/// Switching away (thread switch, archive-restore, new thread/project, or a
/// rail tab change away from chat) doesn't cancel the run — it keeps going
/// in the background — but the operator loses the live bubble + Stop control and
/// may not realize it's still going. The shell warns with an info toast.
function leavingActiveRun() {
  const id = state.selectedSessionId;
  if (!id) return false;
  return isStreaming(id) || !!state.oxloop || isSwarmActive(id) || isRouterActive(id);
}

// In-flight latch for thread creation (e2e audit F6): a click that LOOKED like
// it timed out can still have dispatched, and the retry then minted a second
// empty thread. While a create POST + refresh is in flight, further
// create-session / create-session-here clicks are ignored. The latch is
// shared by both entry points and always releases (success, failure, or
// retry), so it can never wedge thread creation.
let threadCreateInFlight = false;
function beginThreadCreate() {
  if (threadCreateInFlight) return false;
  threadCreateInFlight = true;
  return true;
}
function endThreadCreate() {
  threadCreateInFlight = false;
}

// The create POST races a client-side timeout so a hung gateway request can
// never hold the latch past this bound (2026-09-18: a degraded app instance
// wedged thread creation while a run was active — the POSTs that DID succeed
// minted orphaned empty threads the user was never landed in). Racing (not
// aborting) means a late server-side success still lands the row in the
// list on some later refresh; the client just stops waiting on it.
const THREAD_CREATE_TIMEOUT_MS = 15_000;
function withTimeout(promise, label) {
  let timer;
  const timeout = new Promise((_, reject) => {
    timer = setTimeout(
      () => reject(new Error(`${label} timed out after ${THREAD_CREATE_TIMEOUT_MS / 1000}s`)),
      THREAD_CREATE_TIMEOUT_MS,
    );
  });
  return Promise.race([promise, timeout]).finally(() => clearTimeout(timer));
}

/// Leaving the current thread: drop per-session render state so a new thread's
/// plan strip and run-status banner don't briefly show the PREVIOUS session's
/// objective/todos/last-run while its history loads. Exported for the Command
/// Center's open-thread action, which switches sessions from outside the
/// thread sidebar.
export function clearSessionRenderState() {
  state.objective = null;
  state.todos = [];
  state.lastRun = null;
  // Explorer + inspector pin to the PREVIOUS session's repo: the sidebar tree,
  // the selected file, and the file/diff caches all key off session_root, so
  // they must not leak the old project into a freshly selected thread. The tree
  // reloads when Explorer next opens; the inspector reverts to its default
  // (nothing) instead of showing a stale file/activity pane. explorerExpanded
  // is a persisted user preference and intentionally survives.
  resetExplorerState();
  // Cancel any in-progress edit-and-resend: if the operator clicked "Edit &
  // resend" on a message (setting editingMessageIndex) then switched threads,
  // the stale index would target the wrong message when they return and send.
  // Clearing it here ensures a resend always targets a message in the current
  // thread (or none).
  state.editingMessageIndex = null;
}

// Drop the Project Explorer's session-scoped state. The tree, the selected
// file, and the file/diff caches all key off session_root, and the children
// cache is keyed by RELATIVE path (not unique across projects) — so switching
// threads or rebinding a workspace without this would keep serving the old
// project's tree and file content under the new project's paths. Exporting for
// tests (the select-session / workspace handlers call it).
export function resetExplorerState() {
  state.projectTree = null;
  state.projectTreeLoading = false;
  state.projectTreeError = null;
  // Clear the per-directory children cache so Project A's expanded subdirectory
  // listings don't leak into Project B.
  state.projectTreeChildren = {};
  state.selectedFilePath = null;
  state.projectFileCache = {};
  state.projectDiffCache = {};
  // The media cache holds data URLs and object URLs keyed by workspace-RELATIVE
  // path — the heaviest resident data the explorer accumulates, and like the
  // children cache its keys collide across projects, so leaving it set would
  // serve the old project's media under the new project's paths (F-DP-29).
  // Dropped entries are revoked first: an object URL stays pinned in the
  // webview for the process's lifetime once created.
  for (const entry of Object.values(state.projectMediaCache)) {
    revokeProjectMedia(entry);
  }
  state.projectMediaCache = {};
  // The "this path is gone" line belongs to the session whose file went
  // missing; against another session's tree it would be a lie.
  state.projectDiffNotice = null;
  // A swarm child's artifact review belongs to the session that spawned it —
  // its child index and run id mean nothing against another session's swarm,
  // and leaving it set keeps the Review tab off the new session's diff.
  state.artifactReview = null;
  // The per-call diff view names a call id in THIS session's transcript; held
  // across a switch it would render another session's call as the new one.
  state.reviewCallDiff = null;
  // The panel's scope stamp belongs to the caches just dropped; the next
  // Explorer read re-stamps it against the session on screen
  // (state/panel-session.js).
  state.explorerScopeId = null;
  closeSidePanel();
  // Canvas tabs are per-session: drop the previous session's strip (the
  // content nodes are pruned when the new snapshot lands).
  canvasSessionChanged();
}

// Reload the explorer tree for the just-selected session when the panel's
// Explorer tab is open. loadSession/refreshAll never touch the tree, so
// without this a thread switch while Explorer is open renders the stale
// null-tree empty state ("No files in this project.") until a manual refresh.
// Exporting for tests.
export function reloadProjectTreeIfOpen() {
  if (sidePanelTabByType("explorer")) loadProjectTree();
}

// The Explorer reads ONE session at a time (state/panel-session.js): the
// benchmark cell whose transcript is on screen, else the selected thread. When
// that scope moves — a cell drill-in opens or closes — the panel's tree, viewer,
// media and diff caches belong to another workspace and are dropped by the
// notifier; this repaints the dock and re-reads the tree under the new scope.
// `resetExplorerState` is deliberately not the tool here: it closes the panel
// and drops canvas tabs, which a scope change inside the dock must not do.
registerPanelScopeChange(() => {
  requestRender();
  reloadProjectTreeIfOpen();
});

// An expanded spool read holds the FULL tool output as resident text, and a
// long session can stack dozens of them. The map is capped, evicting the
// OLDEST entry (plain-object key order is insertion order): its notice button
// just re-offers Load — a re-fetch away (F-DP-29).
const MAX_SPOOL_OUTPUTS = 8;

function setSpoolOutput(callId, entry) {
  const next = { ...state.spoolOutputs, [callId]: entry };
  const overflow = Object.keys(next).length - MAX_SPOOL_OUTPUTS;
  for (const key of Object.keys(next).slice(0, Math.max(0, overflow))) delete next[key];
  state.spoolOutputs = next;
}

/// The narrow post-mutation refresh for thread-list changes: paint the
/// mutation's already-applied state effects, re-fetch the list, then
/// reconcile once. The full `refreshAll` re-fetches ~11 endpoints
/// (fleet, providers, settings, benchmarks, skills, …) and renders
/// twice — overkill for a single-thread archive/rename/delete, and
/// the extra full renders were a freeze source when the thread list
/// is large.
/// `viewedChanged` (default true) marks a mutation that hit the viewed
/// thread or moved the selection. Those paint from cache BEFORE the
/// fetches — the handler already applied the effect (a cleared or
/// moved selection), so the operator sees the new pane state now, not
/// after the list+history round-trips — and re-hydrate the viewed
/// history once the list lands. A background-thread archive/delete
/// leaves the viewed history byte-identical, so it skips both: the
/// session rung has nothing new to paint, and one fetch + one render
/// is the whole cost.
async function refreshThreadListAndRender({ viewedChanged = true } = {}) {
  if (viewedChanged) requestSessionRender();
  await refreshSessions();
  if (viewedChanged) {
    await loadSession();
    // The selection may have fallen back to another thread here
    // (applySessionsList's first-remaining fallback). With the Explorer open,
    // the new thread's tree must load — otherwise the pane renders the stale
    // null-tree empty state ("No files in this project.") over files that
    // exist; the same contract select-session serves via reloadProjectTreeIfOpen.
    if (state.selectedSessionId) reloadProjectTreeIfOpen();
  }
  render();
  markRendered();
}

/// Post-creation reveal for the two thread-create flows: make the new row
/// VISIBLE where it landed, not just present in state. Un-collapse its group
/// (creating into a collapsed group looked like nothing happened), paint once,
/// bring the row into view, and — for project-bound threads — say which
/// project it started in, so "create here" is confirmable at a glance.
function revealNewThread(sessionId, { projectRoot, label } = {}) {
  state.collapsedProviderGroups.delete(projectRoot ? `project:${projectRoot}` : "project:__default_workspace__");
  render();
  markRendered();
  const row = document.querySelector(`#threadSidebar .thread-card[data-session="${sessionId}"]`);
  if (row?.scrollIntoView) row.scrollIntoView({ block: "nearest" });
  if (label) showToast(`New thread in “${label}”`, "info");
}

// The transcript rows for a markdown transfer (F-UI-151): the selected
// session renders from its live state.history; any OTHER row fetches its own
// transcript from the same endpoint the chat view loads — rendering the open
// thread's text under another row's name was exactly the wrong-thread export.
async function transcriptForTransfer(targetSessionId) {
  // A windowed open paints a tail first and backfills (W2.2); transferring a
  // half-loaded transcript would silently export a truncated thread, so the
  // local array is only trusted once the window covers the whole session.
  if (targetSessionId === state.selectedSessionId && !state.historyOffset) {
    return state.history || [];
  }
  const res = await gateway(`/api/v1/sessions/${encodeURIComponent(targetSessionId)}/history`);
  return res.history || [];
}

// A narrow viewport (≤880px) renders the sidebar as a transient overlay
// drawer. Once the operator's destination thread is set — picked from the
// list, or freshly created — the drawer steps aside so the transcript it
// navigated to is actually visible. The persisted flag mirrors the desktop
// collapse path so a later wide window restores the docked choice.
function closeSidebarDrawer() {
  if (!isNarrowViewport() || !state.sidebarOpen) return;
  state.sidebarOpen = false;
  localStorage.setItem("oxagent.sidebarOpen", "false");
}

// The failure receipt for a delivery action: what went wrong, plus where the
// operator's words went — but only when they really came back. Claiming a
// restore that a fast keystroke superseded would be a lie in the one surface
// the operator has left.
function deliveryFailedToast(prefix, error, restored) {
  const detail = `${prefix}: ${esc(String(error?.message ?? error))}`;
  return restored ? `${detail} — your message is back in the composer.` : detail;
}

/// Stamp the operator's new-thread Full Access default (Settings → Advanced)
/// onto a just-created thread. It writes the SAME per-session pair the composer
/// pill writes, through the same two PATCH routes (`armNewThreadFullAccess`), so
/// the thread's stored overrides and its derived pill can never disagree, and
/// no third write path exists. Best-effort by design: the thread already exists
/// server-side, so a failed stamp names itself and the thread opens on the
/// configured policy instead of stranding the operator mid-create.
async function stampNewThreadAccess(sessionId) {
  try {
    await armNewThreadFullAccess(sessionId);
  } catch (error) {
    showToast(
      `Thread created, but Full Access did not stick: ${esc(String(error?.message ?? error))}`,
      "error",
    );
  }
}

/// Acknowledge a copy in place on a bubble's own copy glyph — the `copied`
/// state swaps the copy mark for a check for ~1.2s. A toast on every bubble
/// copy would be noise, so the button answers itself; a refused write still
/// surfaces through the caller's toast. The state is re-applied each frame
/// because the transcript patches (morphdom) at ~12Hz while a run streams and
/// would revert a one-shot change within a tick. Returns false for any other
/// button, so the caller keeps its own acknowledgement (the thread menu's Copy
/// message item has no button to flash).
function flashCopiedGlyph(button) {
  if (!button?.classList?.contains("message-copy-btn")) return false;
  const label = button.getAttribute("aria-label") || "Copy message";
  const until = Date.now() + 1200;
  const apply = () => {
    if (!button.isConnected || Date.now() > until) return;
    button.classList.add("copied");
    button.setAttribute("aria-label", "Copied");
    requestAnimationFrame(apply);
  };
  apply();
  // The clear rides a timer: the last applied frame leaves the state on, so
  // the restore has to run after the window instead of inside the loop.
  setTimeout(() => {
    if (!button.isConnected) return;
    button.classList.remove("copied");
    button.setAttribute("aria-label", label);
  }, 1300);
  return true;
}

/// Arm benchmark mode on a just-created thread, best-effort like the Full
/// Access stamp: the thread already exists server-side, so a failed arm names
/// itself and the thread still opens instead of stranding the operator.
async function stampBenchmarkMode(sessionId) {
  try {
    await armBenchmarkMode(sessionId);
  } catch (error) {
    showToast(
      `Thread created, but benchmark mode did not arm: ${esc(String(error?.message ?? error))}`,
      "error",
    );
  }
}

/// Put text in a thread's composer draft before its first paint and persist it
/// with the rest of the drafts map (the same storage the input handler writes).
function seedComposerDraft(sessionId, draft) {
  state.drafts[sessionId] = draft;
  localStorage.setItem("oxagent.drafts", JSON.stringify(state.drafts));
}

/// Seat the caret at the end of a just-seeded draft once the thread paints —
/// the operator can type straight after the prefill.
function focusComposerDraftEnd() {
  requestAnimationFrame(() => {
    const draft = document.querySelector('textarea[data-input="draft"]');
    if (!draft) return;
    draft.focus();
    draft.setSelectionRange(draft.value.length, draft.value.length);
  });
}

/// Create a thread and land in it — the one flow behind New Thread, New Thread
/// in Folder, and the Bench tab's chat-first authoring entry. Returns the new
/// session id (null when a create was already in flight). `armBenchmark`
/// stamps the benchmark-engineer prompt + domain tools before the thread is
/// selected so the very first send is already in benchmark mode; `draft`
/// seeds the composer once the thread loads.
export async function createThread({
  projectRoot = null,
  armBenchmark = false,
  draft = "",
  reveal = null,
} = {}) {
  if (!beginThreadCreate()) return null;
  if (leavingActiveRun()) {
    showToast("Run still active in the previous thread — it keeps running in the background.", "info");
  }
  let sessionId = null;
  try {
    await mutate(
      async () => {
        const body = { title: freshThreadTitle() };
        if (projectRoot) body.project_root = projectRoot;
        const result = await withTimeout(
          gateway("/api/v1/sessions", { method: "POST", body }),
          "Thread creation",
        );
        sessionId = result.session_id;
        await stampNewThreadAccess(sessionId);
        if (armBenchmark) await stampBenchmarkMode(sessionId);
        state.selectedSessionId = sessionId;
        localStorage.setItem("oxagent.selectedSession", sessionId);
        state.attachments = [];
        clearSessionRenderState();
        closeSidebarDrawer();
        // Suppress the tab-switch render — the refresh callback renders once
        // with the new thread already in the list (no stale-sidebar flash).
        setCenterTab("chat", { render: false });
        if (draft) seedComposerDraft(sessionId, draft);
      },
      // loadSession alone leaves state.sessions stale, so a brand-new thread
      // stays invisible in the sidebar ("No threads yet", count 0) until some
      // unrelated refreshAll. Fetch the list alongside the session load so the
      // row appears immediately. The reveal runs even when a refresh leg
      // fails — the thread exists server-side and the user must land in it;
      // a partial failure downgrades to a toast instead of stranding them.
      async () => {
        const settled = await Promise.allSettled([refreshSessions(), loadSession()]);
        if (reveal) reveal(sessionId);
        else revealNewThread(sessionId);
        if (draft) focusComposerDraftEnd();
        if (settled.some((entry) => entry.status === "rejected")) {
          showToast("Thread created — it appears on the next sidebar refresh.", "info");
        }
      },
    );
  } finally {
    endThreadCreate();
  }
  return sessionId;
}

export const clicks = {
  // Copy a failed tool row's error text. The button lives in the
  // row's <summary>, whose own behavior is to fold the cell: copying must
  // not also fold the row it came from — same guard as open-workspace-path.
  async "copy-tool-error"({ event, target }) {
    event?.preventDefault();
    const text = target.dataset.error || "";
    if (!text) return;
    const copied = await writeClipboardText(text);
    showToast(
      copied ? "Error copied to clipboard." : "Couldn't copy the error.",
      copied ? "good" : "bad",
    );
  },
  // Load a truncated tool result's full output from the spool.
  // The path rides the notice button (the bridge marker names it,
  // workspace-relative); the text lands in state.spoolOutputs keyed by the
  // call id and the cell re-renders with the full output.
  "load-spool-output"({ target }) {
    const callId = target.dataset.callId;
    const path = target.dataset.path;
    if (!callId || !path || !state.selectedSessionId) return;
    if (state.spoolOutputs[callId]?.status === "loading") return;
    setSpoolOutput(callId, { status: "loading" });
    requestRender();
    fetchSessionTextFile(path)
      .then((file) => {
        if (!file) throw new Error("the spool file could not be read");
        if (file.binary) throw new Error("the spool file is not text");
        const text = (file.content || "")
          + (file.truncated ? "\n… (the spool read stopped at the file route's cap)" : "");
        setSpoolOutput(callId, { status: "loaded", text });
      })
      .catch((error) => {
        setSpoolOutput(callId, { status: "failed", error: error.message || String(error) });
      })
      .finally(() => requestRender());
  },
  // The rail thread-card kebab: open the shared thread item list as the FIXED
  // floating context menu, anchored just below the button. Same menu the
  // right-click path renders (threadMenuItems), so the two surfaces can't
  // drift — and unlike the earlier in-list dropdown it never gets clipped by
  // the thread list's scroll bounds. Clicking the kebab while its menu is
  // open toggles it closed.
  "open-thread-menu"({ target }) {
    const sessionId = target.dataset.session;
    if (!sessionId) return;
    if (state.contextMenu && state.contextMenu.trigger === target) {
      state.contextMenu = null;
      renderContextMenu();
      return;
    }
    const rect = target.getBoundingClientRect();
    state.contextMenu = {
      kind: "thread",
      x: rect.left,
      y: rect.bottom + 4,
      items: threadMenuItems(sessionId),
      trigger: target,
    };
    renderContextMenu();
  },
  "select-session"({ target }) {
    const nextSessionId = target.dataset.session;
    // The Context window is session-scoped; close it on a switch so a stale
    // breakdown never lingers over another thread.
    if (state.floatWindows.context.open) closeContextWindow();
    // If the session being left has an active run (client stream or gateway-
    // driven), warn that it keeps running in the background — switching away
    // doesn't cancel it, but the operator loses the live bubble + Stop control
    // and may not realize the run is still going. A toast is the right weight
    // here: the action isn't destructive (the run continues), just disorienting.
    const leavingActive = nextSessionId !== state.selectedSessionId && leavingActiveRun();
    state.selectedSessionId = nextSessionId;
    localStorage.setItem("oxagent.selectedSession", state.selectedSessionId);
    // The thread you switch INTO must tell the truth about its own queue now,
    // not up to a poll later: the rail's queued marker reads this count, and a
    // marker that says nothing while a followup is waiting is an
    // under-report at the exact moment it matters.
    refreshInboxBadge();
    state.attachments = [];
    clearSessionRenderState();
    // A pending webview recycle (webview-recycle.js) may fire here once it has
    // waited out its age floor — a thread switch repaints everything anyway.
    maybeFireRecycle({ sessionSwitched: true, hidden: document.visibilityState === "hidden" });
    if (leavingActive) {
      showToast("Run still active in the previous thread — it keeps running in the background.", "info");
    }
    // Selecting a thread from the nav rail routes into the chat view so the
    // transcript + composer are immediately visible (not the benchmark tab or
    // settings-routed skills view). On a narrow viewport the drawer also steps
    // aside — it was the way here, and it must not cover the destination.
    closeSidebarDrawer();
    // render: false — this switch is painted by the click's own renders (the
    // loading skeleton below, then the settling render()). Asking for a render
    // here re-diffs all nine panes one frame before the skeleton paints them
    // again.
    setCenterTab("chat", { render: false });
    // One hydration per open: the refresh callback is the single loadSession.
    // Passing it as `work` as well would run the whole fetch burst twice
    // (~13 duplicate requests and a second skeleton render per click).
    mutate(async () => {}, async () => {
      // paint: "session" — the skeleton, the clicked row, and the chat chrome
      // are the only pixels this click moves; the settling render() below owns
      // the frame-level panes.
      await loadSession({ paint: "session" });
      // Arriving on a thread whose queue holds a message sent while another
      // thread streamed: this is its send window (viewed + no stream live
      // anywhere) — fire it. Not awaited; the drain's stream owns its own
      // lifecycle and render scheduling.
      void drainQueuedWhenIdle(state.selectedSessionId);
      render();
      markRendered();
      reloadProjectTreeIfOpen();
    });
  },
  "create-session"() {
    // Create a plain chat thread, then select + load it so the composer is
    // immediately ready (createThread owns the latch, selection, and reveal).
    void createThread();
  },
  // Create a sibling thread bound to the same project folder as the group the
  // user right-clicked: threads the project_root through so the new session
  // lands in the same group immediately, with the where-it-landed reveal
  // (un-collapse the group, scroll to the row, name the project in a toast).
  "create-session-here"({ target }) {
    const projectRoot = target.dataset.projectRoot;
    if (!projectRoot) return;
    void createThread({
      projectRoot,
      reveal: (sessionId) => revealNewThread(sessionId, {
        projectRoot,
        label: projectGroupLabel(projectRoot),
      }),
    });
  },
  // Open the New Project modal. Two paths: pick an existing folder (native
  // picker) or name a new folder under a user-selected parent. The configured
  // workspace is only the initial parent suggestion. The
  // resolved path is shown live so the user confirms before creating.
  "create-project"() {
    // `projects_root` is where real repositories belong; `workspace` is the
    // scratch root that holds ephemeral per-thread folders, so it is only a
    // fallback for a gateway too old to report the former.
    const defaultWorkspace = state.info?.projects_root || state.info?.workspace || "";
    projectModal({ defaultWorkspace });
  },
  "rename-session"({ target }) {
    const targetSessionId = target.dataset.session || state.selectedSessionId;
    const session = state.sessions.find((candidate) => candidate.session_id === targetSessionId);
    if (!session) return;
    state.contextMenu = null;
    renderContextMenu();
    simpleModal("Rename Thread", "Choose a clear name for this thread.", `<form class="form-stack" data-form="rename-session"><input name="title" value="${esc(session.title)}" aria-label="Thread name" required autofocus><input type="hidden" name="session_id" value="${esc(targetSessionId)}"><button class="primary" type="submit">Rename</button></form>`);
  },
  // (Per-session approval-policy and sandbox-mode are managed in the Session
  // Settings modal via the generic `set-session-setting` handler in shell.js —
  // they share the same PATCH-through-the-modal flow as the other overrides.)
  "archive-session"({ target }) {
    const targetSessionId = target.dataset.session || state.selectedSessionId;
    if (!targetSessionId) return;
    state.contextMenu = null;
    renderContextMenu();
    confirmModal({
      title: "Archive thread?",
      message: "This thread will be hidden from the main list. You can restore it from Archived.",
      confirmLabel: "Archive",
      destructive: true,
      onConfirm: () => {
        const viewedWasTarget = state.selectedSessionId === targetSessionId;
        if (viewedWasTarget) {
          state.selectedSessionId = null;
          localStorage.setItem("oxagent.selectedSession", "");
        }
        state.contextMenu = null;
        mutate(() => gateway(`/api/v1/sessions/${encodeURIComponent(targetSessionId)}/archive`, { method: "POST", body: {} }), async () => {
          await refreshThreadListAndRender({ viewedChanged: viewedWasTarget });
          showToast("Thread archived.", "info", {
            label: "Undo",
            onClick: () => {
              mutate(() => gateway(`/api/v1/sessions/${encodeURIComponent(targetSessionId)}/unarchive`, { method: "POST", body: {} }), async () => {
                await refreshThreadListAndRender({ viewedChanged: false });
                showToast("Thread restored.", "good");
              });
            },
          });
        });
      },
    });
  },

  //: a new thread bound to the same
  // workspace, seeded with this transcript up to its last completed turn
  // (an interrupted tail is trimmed server-side). After the fork the app
  // switches to the new thread.
  "fork-session"({ target }) {
    const targetSessionId = target.dataset.session || state.selectedSessionId;
    if (!targetSessionId) return;
    state.contextMenu = null;
    renderContextMenu();
    let forked = null;
    mutate(
      async () => {
        forked = await gateway(`/api/v1/sessions/${encodeURIComponent(targetSessionId)}/fork`, { method: "POST", body: {} });
      },
      async () => {
        if (!forked) return;
        state.selectedSessionId = forked.session_id;
        localStorage.setItem("oxagent.selectedSession", forked.session_id);
        state.attachments = [];
        clearSessionRenderState();
        setCenterTab("chat");
        await refreshThreadListAndRender();
        reloadProjectTreeIfOpen();
        showToast(
          `Thread forked — “${forked.title}”${forked.forked_from_title ? ` from “${forked.forked_from_title}”` : ""}${forked.messages_trimmed ? ` (${forked.messages_trimmed} interrupted message(s) trimmed)` : ""}.`,
          "good",
        );
      },
    );
  },
  "delete-session"({ target }) {
    const targetSessionId = target.dataset.session;
    if (!targetSessionId) return;
    state.contextMenu = null;
    renderContextMenu();
    confirmModal({
      title: "Delete thread?",
      message: "This thread and all its messages will be permanently deleted.",
      confirmLabel: "Delete",
      destructive: true,
      onConfirm: () => {
        const viewedWasTarget = state.selectedSessionId === targetSessionId;
        if (viewedWasTarget) {
          state.selectedSessionId = null;
          localStorage.setItem("oxagent.selectedSession", "");
        }
        // Reap the deleted thread's draft so it doesn't linger as an orphan
        // key in localStorage["oxagent.drafts"] forever (the drafts map is only
        // ever assigned "", never deleted, so without this it grows unbounded).
        if (state.drafts && state.drafts[targetSessionId] !== undefined) {
          delete state.drafts[targetSessionId];
          localStorage.setItem("oxagent.drafts", JSON.stringify(state.drafts));
        }
        state.contextMenu = null;
        mutate(() => gateway(`/api/v1/sessions/${encodeURIComponent(targetSessionId)}`, { method: "DELETE", body: {} }), async () => {
          await refreshThreadListAndRender({ viewedChanged: viewedWasTarget });
          // Deleting from the archive modal (right-click → Delete Permanently)
          // must re-render the list so the row vanishes, not linger stale.
          if (archiveModalOpen) {
            await loadArchivedSessions();
            archiveModal();
          }
          showToast("Thread deleted.", "good");
        });
      },
    });
  },
  // Truncate the transcript only (the `/clear` slash command's desktop
  // sibling): messages are removed, but the goal, session settings, and work
  // state survive. Confirmed before it fires (destructive-lite).
  /// Export the session as a JSON document (session metadata + full message
  /// transcript — GET /api/v1/sessions/:id/export. Fetched through the gateway
  /// proxy and saved client-side as an attachment download.
  async "export-session"({ target, sessionId }) {
    const targetSessionId = target?.dataset?.session || sessionId;
    if (!targetSessionId) return;
    try {
      const json = await exportSession(targetSessionId);
      const blob = new Blob([json], { type: "application/json" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = `oxagent-session-${targetSessionId}.json`;
      document.body.appendChild(a);
      a.click();
      a.remove();
      URL.revokeObjectURL(url);
      showToast("Session exported.", "good");
    } catch (err) {
      showToast(`Couldn't export session: ${esc(String(err?.message ?? err))}`, "error");
    }
  },

  /// The thread-menu Feedback… item: fetch the session's `/feedback` entries
  /// and open the modal.
  async "open-feedback-modal"({ target, sessionId }) {
    const targetSessionId = target?.dataset?.session || sessionId || state.selectedSessionId;
    if (!targetSessionId) return;
    try {
      const [{ feedback }, messageFeedback] = await Promise.all([
        getSessionFeedbackEntries(targetSessionId),
        getSessionFeedback(targetSessionId).catch(() => ({ feedback: [] })),
      ]);
      feedbackModal(feedback || [], {
        sessionId: targetSessionId,
        messageRatings: messageFeedback?.feedback || [],
        history: state.history || [],
      });
    } catch (error) {
      showToast(`Couldn't load feedback: ${esc(String(error?.message ?? error))}`, "error");
    }
  },

  /// Delete one per-message rating from the modal, then re-fetch both
  /// feedback kinds and re-render so the lists stay current.
  async "delete-message-rating"({ target }) {
    const messageId = Number.parseInt(target.dataset.messageId, 10);
    const targetSessionId = target.dataset.sessionId || state.selectedSessionId;
    if (!Number.isInteger(messageId) || !targetSessionId) return;
    try {
      await deleteMessageFeedback(targetSessionId, messageId);
      const [{ feedback }, messageFeedback] = await Promise.all([
        getSessionFeedbackEntries(targetSessionId),
        getSessionFeedback(targetSessionId).catch(() => ({ feedback: [] })),
      ]);
      feedbackModal(feedback || [], {
        sessionId: targetSessionId,
        messageRatings: messageFeedback?.feedback || [],
        history: state.history || [],
      });
    } catch (error) {
      showToast(`Couldn't delete rating: ${esc(String(error?.message ?? error))}`, "error");
    }
  },

  /// The thread-menu System Prompt… item: fetch the session's override and
  /// open the editor modal.
  async "open-system-prompt-modal"({ target, sessionId }) {
    const targetSessionId = target?.dataset?.session || sessionId || state.selectedSessionId;
    if (!targetSessionId) return;
    try {
      const [{ system_prompt }, presets] = await Promise.all([
        getSessionSystemPrompt(targetSessionId),
        loadPromptPresets().catch(() => []),
      ]);
      systemPromptModal({ current: system_prompt ?? null, sessionId: targetSessionId, presets });
    } catch (error) {
      showToast(`Couldn't load system prompt: ${esc(String(error?.message ?? error))}`, "error");
    }
  },

  /// Preset picker in the System Prompt modal: fill the textarea with the
  /// chosen preset's text (the catalog entries carry it as `body` — the
  /// GET /api/v1/system-prompts shape: {id, name, description, body,
  /// built_in, source_path}). The write still happens on Save — picking never
  /// persists.
  "fill-system-prompt-preset"({ target }) {
    const presetId = target.value;
    if (!presetId) return;
    const preset = (state.promptPresets || []).find((p) => String(p.id || p.name || "") === presetId);
    if (!preset) return;
    const textarea = document.querySelector('textarea[name="system_prompt"]');
    if (!textarea) return;
    textarea.value = String(preset.body ?? "");
  },

  /// Clear the override (PATCH null) and show the empty editor state.
  async "clear-system-prompt"({ target }) {
    const sessionId = state.selectedSessionId;
    if (!sessionId) return;
    try {
      await setSessionSystemPrompt(sessionId, null);
      showToast("System prompt override cleared.", "good");
      systemPromptModal({ current: null, sessionId });
    } catch (error) {
      showToast(`Couldn't clear system prompt: ${esc(String(error?.message ?? error))}`, "error");
    }
  },

  /// Delete one session-feedback entry from the modal, then re-render the
  /// list in place so the remaining rows stay current.
  async "delete-session-feedback"({ target }) {
    const feedbackId = target.dataset.feedbackId;
    const targetSessionId = target.dataset.sessionId || state.selectedSessionId;
    if (!feedbackId || !targetSessionId) return;
    try {
      await deleteSessionFeedbackEntry(targetSessionId, feedbackId);
      const { feedback } = await getSessionFeedbackEntries(targetSessionId);
      feedbackModal(feedback || [], { sessionId: targetSessionId });
    } catch (error) {
      showToast(`Couldn't delete feedback: ${esc(String(error?.message ?? error))}`, "error");
    }
  },

  /// Copy the visible transcript as Markdown to the clipboard — the paste-
  /// ready sibling of the download export (same renderer, same ratings
  /// appendix).
  async "copy-transcript-markdown"({ target, sessionId }) {
    const targetSessionId = target?.dataset?.session || sessionId || state.selectedSessionId;
    if (!targetSessionId) return;
    const session = state.sessions?.find((s) => s.session_id === targetSessionId);
    const title = session?.title || targetSessionId;
    const ratings = state.messageFeedback?.[targetSessionId]
      ? [...state.messageFeedback[targetSessionId].values()]
      : [];
    let transcript;
    try {
      transcript = await transcriptForTransfer(targetSessionId);
    } catch (err) {
      showToast(`Couldn't load the transcript: ${esc(String(err?.message ?? err))}`, "error");
      return;
    }
    const markdown = transcriptToMarkdown(transcript, { title, messageRatings: ratings });
    // One write path for every copy action — see lib/clipboard-write.js. The
    // webview's async clipboard API is refused in the packaged app, so the
    // outcome is the helper's return value, never the promise's.
    const copied = await writeClipboardText(markdown);
    showToast(
      copied ? "Transcript copied as Markdown." : "Couldn't copy transcript.",
      copied ? "good" : "error",
    );
  },
  /// Export the visible transcript as a Markdown document (client-side
  /// rendering — the JSON export stays the lossless form).
  async "export-thread-markdown"({ target, sessionId }) {
    const targetSessionId = target?.dataset?.session || sessionId || state.selectedSessionId;
    if (!targetSessionId) return;
    const session = state.sessions?.find((s) => s.session_id === targetSessionId);
    const title = session?.title || targetSessionId;
    const ratings = state.messageFeedback?.[targetSessionId]
      ? [...state.messageFeedback[targetSessionId].values()]
      : [];
    let transcript;
    try {
      transcript = await transcriptForTransfer(targetSessionId);
    } catch (err) {
      showToast(`Couldn't load the transcript: ${esc(String(err?.message ?? err))}`, "error");
      return;
    }
    const markdown = transcriptToMarkdown(transcript, { title, messageRatings: ratings });
    const blob = new Blob([markdown], { type: "text/markdown" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `oxagent-session-${targetSessionId}.md`;
    document.body.appendChild(a);
    a.click();
    a.remove();
    URL.revokeObjectURL(url);
    showToast("Markdown export downloaded.", "good");
  },

  /// Mid-run steering: inject the draft into
  /// the active gateway run's next iteration boundary instead of waiting for
  /// the run to finish. Text-only; the transcript shows the message right
  /// away and the run's next step sees it. The draft is given up at dispatch
  /// (the instant clear is the double-click guard), so a refused injection
  /// hands it straight back.
  async "steer-active-run"({ sessionId }) {
    const targetSessionId = sessionId || state.selectedSessionId;
    const composing = getComposingSlashCommand(targetSessionId);
    const message = currentDraft().trim();
    if (!targetSessionId || !message) return;
    if (composing) setComposingSlashCommand(null);
    state.drafts[state.selectedSessionId] = "";
    localStorage.setItem("oxagent.drafts", JSON.stringify(state.drafts));
    renderChat();
    try {
      await sendSteer(targetSessionId, message);
      // The receipt is the transcript row: the gateway appended the operator's
      // words server-side before answering, so pull the history now — the
      // steered message shows immediately, not at the run's terminal reload.
      if (state.selectedSessionId === targetSessionId) {
        await loadSession(targetSessionId).catch(() => {});
        renderChat();
      }
    } catch (err) {
      const restored = restoreComposerWords(state.selectedSessionId, message);
      renderChat();
      showToast(deliveryFailedToast("Couldn't steer", err, restored), "error");
    }
  },

  /// The mid-run Send's single entry point. It takes the behavior the
  /// operator's Settings pick names (state.sendWhileRunning) and a per-send
  /// `mode` overrides it for the hold-Send gesture:
  ///
  /// - "interrupt" (the default): stop the run, keep the partial output, and
  ///   deliver the draft right after it.
  /// - "queue": leave the run alone; the draft waits for its natural end.
  ///
  /// Either way the words + staged files wait in the session queue and the
  /// run's terminal drain fires them as the fresh turn — the queue is the
  /// delivery vehicle because a direct send would race the finalize (a
  /// mid-run submit 409s), and the drain owns the retry ladder for free. The
  /// entry is written BEFORE any stop is requested, so a failed stop leaves
  /// the message queued and visible rather than dropped. ⌘Enter stays the
  /// path that says something WITHOUT ending the turn (steer at the next
  /// step).
  async "busy-send"({ sessionId, message, mode }) {
    const targetSessionId = sessionId || state.selectedSessionId;
    const text = (message ?? currentDraft()).trim();
    const attachments = [...(state.attachments || [])];
    if (!targetSessionId || (!text && !attachments.length)) return;
    const behavior = midRunSendBehavior(mode);
    if (!queueMessage(text, attachments, "queued", targetSessionId)) return;
    renderChat();
    // Queue: the run owns its own end and the terminal drain is the delivery
    // window — nothing here may touch the live run.
    if (behavior === "queue") return;
    // The stop paths surface their own failures (cancelActiveRun →
    // state.error; streamStop → the stream's error state); the queue entry
    // outlives either and delivers at the run's actual end.
    if (isStreaming(targetSessionId)) {
      await streamStop(targetSessionId);
    } else if (state.oxloop) {
      await cancelActiveRun();
    }
    renderChat();
  },

  "clear-conversation"({ target, sessionId }) {
    const targetSessionId = target.dataset.session || sessionId;
    if (!targetSessionId) return;
    state.contextMenu = null;
    renderContextMenu();
    confirmModal({
      title: "Clear conversation?",
      message: "Every message in this thread will be removed from the transcript. The goal, session settings, and workspace state survive.",
      confirmLabel: "Clear",
      destructive: true,
      onConfirm: () => {
        mutate(
          () => clearSession(targetSessionId),
          async (result) => {
            showToast(result?.message || "Conversation cleared.", "good");
            // Reload the session so the transcript reflects the truncation;
            // refresh the list so message counts update everywhere.
            if (state.selectedSessionId === targetSessionId) {
              await loadSession(targetSessionId);
            }
            await refreshSessions();
          },
        );
      },
    });
  },
  "show-archive"() {
    // Reset the archive search filter on open: it's modal-local state, and
    // leaving it stale would (a) re-open the list pre-filtered on the next
    // visit and (b) make a restored thread vanish from a filtered list (read
    // as "restore failed").
    state.archiveFilter = "";
    // Reached from Settings → Advanced (the Power surfaces group) and from the
    // thread menu. Over the open Settings dialog the surface is a drill-down:
    // remember how to re-render Settings (Advanced tab intact) and label the
    // return control with its destination; from the thread menu there is no
    // dialog to return to and the surface opens at the top level.
    const back = pushSettingsReturnLayer();
    // Open the modal immediately with a loading stub so the click feels
    // responsive — the previous version awaited the fetch first, so on a slow
    // gateway the click looked dead until the list landed. Mirrors the
    // session-settings loading-stub pattern.
    showModal(modalHead({ title: "Archived Threads", subtitle: "Loading…", back }));
    const load = beginModalLoad();
    (async () => {
      try {
        await loadArchivedSessions();
        if (!modalLoadAlive(load)) return; // closed mid-load — don't reopen
        archiveModalOpen = true;
        archiveModal({ back });
      } catch (error) {
        if (!modalLoadAlive(load)) return; // closed mid-load — stale news
        // Keep the modal open with an in-place Retry — a flaky gateway must
        // leave a retryable state, not a vanished modal + transient toast.
        showModal(modalHead({ title: "Archived Threads", back }) + modalLoadError(
          `Couldn't load archived threads: ${esc(String(error?.message ?? error))}`,
          "show-archive"
        ));
      }
    })();
  },
  "unarchive-session"({ target }) {
    const targetSessionId = encodeURIComponent(target.dataset.session);
    mutate(() => gateway(`/api/v1/sessions/${targetSessionId}/unarchive`, { method: "POST", body: {} }), async () => {
      await loadArchivedSessions();
      archiveModal();
      await refreshThreadListAndRender({ viewedChanged: false });
    });
  },
  "select-archived-session"({ target }) {
    const targetSessionId = target.dataset.session;
    if (leavingActiveRun()) {
      showToast("Run still active in the previous thread — it keeps running in the background.", "info");
    }
    mutate(() => gateway(`/api/v1/sessions/${encodeURIComponent(targetSessionId)}/unarchive`, { method: "POST", body: {} }), async () => {
      state.selectedSessionId = targetSessionId;
      localStorage.setItem("oxagent.selectedSession", targetSessionId);
      state.attachments = [];
      clearSessionRenderState();
      closeModal();
      await refreshThreadListAndRender();
    });
  },
  "workspace"() {
    const session = selectedSession();
    if (!session) return;
    simpleModal("Thread Workspace", "Set a dedicated project root or leave it blank for the default workspace.", `<form class="form-stack" data-form="workspace"><input name="project_root" autofocus value="${esc(session.project_root || "")}" aria-label="Project root" placeholder="${esc(state.info?.workspace || "Project root")}"><button class="primary" type="submit">Set Workspace</button></form>`);
  },
  "attach-files"() {
    attachFiles();
  },
  // The composer gauge icon: toggles the Context floating window (render/
  // context-window.js) — the same surface the header context meter opens, so
  // both triggers deliver one live breakdown wherever the operator is looking.
  "toggle-context-popup"({ sessionId }) {
    if (!sessionId) return;
    void toggleContextWindow(sessionId);
  },
  // The window body's in-place Retry (the loading-stub-then-replace contract,
  // translated from the old modal to the window).
  "context-refresh"() {
    if (state.selectedSessionId) void refreshContextWindow(state.selectedSessionId);
  },
  "remove-attachment"({ target }) {
    state.attachments.splice(Number(target.dataset.index), 1);
    renderChat();
  },
  "cancel-oxloop"({ sessionId }) {
    // The raw cancel path latches the stop too: a live stream of this session
    // must finalize quietly ("stopped"), never as a dropped transport error.
    const stream = streamFor(sessionId);
    if (stream) stream.stopRequested = true;
    mutate(() => gateway(`/api/v1/sessions/${sessionId}/oxloop/cancel`, { method: "POST", body: {} }));
  },
  // Multi-select question toggles:
  // flip the button's pressed state and reflect the current picks (joined
  // with ", ") into the card's answer input — "Send answer" reads that input
  // through the normal resolve-oxloop path, so a multi-pick answer rides
  // resolved_by exactly like typed text. No new wire shape.
  "toggle-question-option"({ target }) {
    const pressed = target.getAttribute("aria-pressed") === "true";
    target.setAttribute("aria-pressed", pressed ? "false" : "true");
    const card = target.closest(".approval-floater");
    const input = card?.querySelector("[data-question-answer]");
    if (!input) return;
    const picks = [...(card.querySelectorAll('.approval-question-option[aria-pressed="true"]') || [])]
      .map((button) => button.dataset.optionLabel);
    input.value = picks.join(", ");
  },
  // The approval stack's fold. The stack overlays the transcript by design, and
  // a question card can fill most of the viewport — folding leaves a pill that
  // says what is still waiting, so the operator can read what the question is
  // about without answering it first. The fold lives in render/chat.js beside
  // the memo it has to invalidate; this re-renders the chat pane the stack sits
  // in, which is the narrowest scope that covers it.
  "toggle-approval-fold"() {
    toggleApprovalStackFold();
    renderChat();
  },
  "save-approval-prefix"({ target, sessionId }) {
    const approval = target.dataset.approval;
    const prefix = target.dataset.prefix;
    confirmModal({
      title: "Save command prefix for this profile?",
      message: `Approve this command and skip routine approval for future commands starting with “${prefix}”, including ones with extra arguments. This applies to new runs in every workspace on this profile. You can remove it in Settings → Advanced → Command approvals.`,
      confirmLabel: "Approve & save prefix",
      onConfirm: async () => {
        try {
          const result = await gateway(`/api/v1/sessions/${encodeURIComponent(sessionId)}/oxloop/approvals/${encodeURIComponent(approval)}`, {
            method: "POST", body: { approved: true, resolved_by: "operator", save_prefix: true },
          });
          retireRecoveredApproval(sessionId, approval);
          if (result?.prefix_save_error) {
            showToast(`Approved once, but the prefix could not be saved: ${result.prefix_save_error}`, "warn");
          } else {
            showToast("Approved and saved for new runs.", "good");
          }
          state.securitySettings = await gateway("/api/v1/security-settings");
        } catch (error) {
          showToast(error?.message || "Couldn't save the command prefix.", "warn");
        }
      },
    });
  },
  "resolve-oxloop"({ target, sessionId }) {
    const approved = target.dataset.approved === "true";
    const approvalId = target.dataset.approval;
    // "Always allow" promotes the approval to a session-wide command-prefix
    // grant; the gateway derives the arity prefix server-side.
    const always = target.dataset.always === "true";
    // "Approve & unattended" (ask-card escalation): approves AND widens the
    // session's approval policy in the same resolve — the gateway writes the
    // session override, so the parked run resumes under it and the composer
    // pill re-derives from server truth.
    const escalate = target.dataset.escalate;
    // Question approvals carry the operator's ANSWER in `resolved_by` — the
    // only free-text slot on the approval row, which is what the question tool
    // reads back as the answer. The wire must carry what the operator actually
    // said (a chosen option, typed text, or an explicit empty), never a client
    // label — sending a hard-coded identity fabricated "Operator answered:
    // tauri" in the transcript. Option buttons send their option; the primary
    // button sends the input's text. Every other resolve records a truthful
    // actor instead of the old hard-coded "tauri".
    const card = target.closest?.(".approval-floater");
    const answerInput = card?.querySelector("[data-question-answer]");
    const answer = target.dataset.answer ?? (answerInput ? answerInput.value.trim() : undefined);
    const resolvedBy = answer !== undefined ? answer : "operator";
    const isQuestionApproval = answer !== undefined;
    // Capture whether this was a plan-mode approval before clearing it: on
    // approve the backend clears the `oxagent.plan_mode` override, so the
    // composer toggle must reflect "off". On deny the override stays set.
    // Matched by id — a batch's cards resolve independently, so the plan
    // check must target THIS approval, not whatever card is most recent.
    // Scoped to the resolving session's stream: with parallel streams the
    // viewed thread's stream may belong to a different run entirely.
    const liveStream = streamFor(sessionId);
    const isPlanApproval =
      liveStream?.pendingApprovals?.some((a) => a.approvalId === approvalId && a.toolName === "plan")
      || liveStream?.pendingApproval?.toolName === "plan";
    // Optimistic: clear just this card instantly (the rest of a batch stays
    // up) and mark a transient "resuming" state so the operator sees the
    // click registered — the card disappears immediately rather than waiting
    // for the gateway round-trip + the later approval_resolved SSE event. The
    // next activity clears resolvingApproval. A recovered card (the page was
    // reloaded mid-approval, so no live stream emits approval_resolved)
    // retires from the recovery store.
    retireRecoveredApproval(sessionId, approvalId);
    if (liveStream) {
      liveStream.pendingApprovals = (liveStream.pendingApprovals || [])
        .filter((a) => a.approvalId !== approvalId);
      liveStream.pendingApproval = liveStream.pendingApprovals.length
        ? liveStream.pendingApprovals[liveStream.pendingApprovals.length - 1]
        : null;
      liveStream.resolvingApproval = { approvalId, approved };
    }
    if (isPlanApproval && approved) {
      setPlanModeMirror(false, sessionId);
    }
    renderChat();
    showToast(
      escalate ? "Approved — session escalated to unattended." : always ? "Approved for this session — resuming." : approved ? (isQuestionApproval ? "Answer sent — resuming." : "Approved — resuming.") : isQuestionApproval ? "Declined." : "Denied.",
      approved ? "good" : "info"
    );
    mutate(() => {
      const done = gateway(`/api/v1/sessions/${sessionId}/oxloop/approvals/${encodeURIComponent(approvalId)}`, { method: "POST", body: { approved, resolved_by: resolvedBy, ...(always ? { always: true } : {}), ...(escalate ? { escalate } : {}) } });
      if (escalate) {
        // The escalation changed the session's approval-policy override —
        // re-derive the permission pill and Full Access mirror from server
        // truth so the composer reflects the widened policy immediately.
        hydrateAccessMirrors(sessionId);
      }
      return done;
    });
  },
  // Operator-triggered context compaction — the Context window's button and the
  // thread menu's item.
  //
  // Both make the SAME `POST /sessions/:id/compact` the Command Center's row
  // makes, so no entry point can compact differently: one runtime core windows
  // the history, summarizes it, pins the checkpoint, and records the receipt
  // row the thread shows afterwards. The typed `/compact` still travels the
  // composer's send path, which queues behind an active turn — a send is not a
  // pin.
  //
  // Mid-run is allowed. The pin applies to the thread's NEXT turn and the live
  // turn keeps its already-built context, so freeing room never waits out a run.
  // In-flight state lives in the one session-scoped store
  // (state/context-usage.js), so this button, the board's row, and the
  // run-activity strip cannot disagree.
  async "compact-session"({ sessionId }) {
    if (!sessionId) return;
    if (compactionState(sessionId).in_flight) {
      showToast("A compaction is already in flight for this thread.", "info");
      return;
    }
    noteCompactionStarted(sessionId);
    try {
      const result = await compactSession(sessionId);
      // The gateway's own receipt text — the exact wording of the row it
      // persisted, so the toast and the transcript record agree.
      showToast(result?.receipt ?? "Compacted.", "info");
      // The window stays OPEN (the operator clicked a button inside it), and
      // the authoritative read lands the drop: GET /context reflects the
      // pinned compaction the moment the command completes, so the header
      // meter, the composer ring, and this window all move together.
      await reconcileContextFrame(sessionId).catch(() => {});
      // The receipt row is durable on the gateway — re-read the open
      // transcript so it appears without a reload.
      if (state.selectedSessionId === sessionId) await loadSession(sessionId).catch(() => {});
    } catch (error) {
      showToast(error.message, "bad");
    } finally {
      noteCompactionSettled(sessionId);
    }
  },
  // The header context meter: toggles the Context floating window — the same
  // surface the composer gauge icon opens. The meter itself is driven by the
  // live context_pressure activity, but the category breakdown is a
  // point-in-time estimate refetched on every open (and every 5s while open).
  "show-context"({ sessionId }) {
    if (!sessionId) return;
    // The context breakdown is the Context floating window (draggable,
    // pinnable, live 5s refresh); both the header meter and the composer
    // gauge toggle it.
    void toggleContextWindow(sessionId);
  },
  // Operator checkpoint surface (the desktop sibling of `oxagent sessions
  // checkpoints`): list the workspace's shadow-git snapshots and rewind to one.
  // The runner auto-checkpoints before every mutation, so this is
  // the operator's undo history. Restore is destructive — it confirms first.
  async "checkpoints"({ sessionId }) {
    if (!sessionId) return;
    showModal(modalHead({ title: "Workspace Checkpoints", subtitle: "Loading…" }));
    const load = beginModalLoad();
    try {
      const result = await getCheckpoints(sessionId);
      if (!modalLoadAlive(load)) return; // closed mid-load — don't reopen
      const entries = result?.checkpoints || [];
      checkpointsModal(entries);
    } catch (err) {
      if (!modalLoadAlive(load)) return; // closed mid-load — stale news
      closeModal();
      showToast(`Couldn't load checkpoints: ${esc(String(err?.message ?? err))}`, "error");
    }
  },
  // Global prompt drafts (composer recall): the Drafts modal. The editor's
  // body prefills from the current composer draft — the primary "save what
  // I'm typing as a reusable prompt" flow. Drafts are global; every thread
  // recalls them via `#` or this modal.
  async "prompt-drafts"() {
    showModal(modalHead({ title: "Prompt Drafts", subtitle: "Loading…" }));
    const load = beginModalLoad();
    try {
      const result = await loadPromptDrafts();
      if (!modalLoadAlive(load)) return; // closed mid-load — don't reopen
      state.promptDrafts = result?.drafts || [];
      promptDraftsModal({ drafts: state.promptDrafts, editor: freshDraftEditor() });
    } catch (err) {
      if (!modalLoadAlive(load)) return; // closed mid-load — stale news
      closeModal();
      showToast(`Couldn't load prompt drafts: ${esc(String(err?.message ?? err))}`, "error");
    }
  },
  // Swap the modal's editor back to a blank draft (prefilled from the
  // composer) — the "New draft" button while editing a row.
  "prompt-draft-new"() {
    setPromptDraftEditor(freshDraftEditor());
  },
  // Flat ⇄ grouped-by-tag list rendering — the foundation of the planned
  // group-by-project menu. Patches only the list portion in place.
  "toggle-prompt-draft-grouping"() {
    togglePromptDraftGrouping();
  },
  // Load a row into the editor for editing.
  "edit-prompt-draft"({ target }) {
    const draft = findPromptDraft(target?.dataset?.id);
    if (!draft) return;
    setPromptDraftEditor({
      id: draft.id,
      title: draft.title,
      tags: (draft.tags || []).join(", "),
      body: draft.body,
    });
  },
  // Insert the row's body into the composer (append after any current draft
  // text) and close. closeModal restores focus to the composer textarea;
  // insertPromptDraftBody re-focuses and re-syncs draft state via input.
  "use-prompt-draft"({ target }) {
    const draft = findPromptDraft(target?.dataset?.id);
    if (!draft) return;
    closeModal();
    insertPromptDraftBody(draft.body);
  },
  // Delete confirms first (destructive — the row is gone from every thread).
  "delete-prompt-draft"({ target }) {
    const id = target?.dataset?.id;
    const draft = findPromptDraft(id);
    if (!draft) return;
    confirmModal({
      title: "Delete this prompt draft?",
      message: `"${draft.title}" will be removed from every thread. This cannot be undone.`,
      confirmLabel: "Delete",
      destructive: true,
      onConfirm: () => {
        mutate(
          () => deletePromptDraft(id),
          async () => {
            invalidatePromptDraftCache();
            await refreshPromptDraftsModal();
            showToast("Prompt draft deleted.", "good");
          },
        );
      },
    });
  },
  // Operator consult surface (the desktop sibling of `oxagent sessions
  // consults` and the `/consult` slash read): every Big-Brain reach-up this
  // session has had — answer, profile, cost, status. Pure read of the shared
  // projection; the modal shows the answer in full (scroll-capped).
  async "consults"({ target, sessionId }) {
    const targetSessionId = target?.dataset?.session || sessionId;
    if (!targetSessionId) return;
    showModal(modalHead({ title: "Consults", subtitle: "Loading…" }));
    const load = beginModalLoad();
    try {
      const result = await getSessionConsults(targetSessionId);
      if (!modalLoadAlive(load)) return; // closed mid-load — don't reopen
      consultsModal(result?.consults || [], { turnBudget: result?.turn_budget || null });
    } catch (err) {
      if (!modalLoadAlive(load)) return; // closed mid-load — stale news
      closeModal();
      showToast(`Couldn't load consults: ${esc(String(err?.message ?? err))}`, "error");
    }
  },
  // Scheduled-tasks operator surface (the desktop sibling of the gateway's
  // /schedules routes, which had no bundled-client path): list + create +
  // enable/disable + delete, all delegating to the existing routes.
  async "scheduled-tasks"({ target, sessionId }) {
    const targetSessionId = target?.dataset?.session || sessionId;
    if (!targetSessionId) return;
    showModal(modalHead({ title: "Scheduled Tasks", subtitle: "Loading…" }));
    const load = beginModalLoad();
    try {
      const result = await getSessionSchedules(targetSessionId);
      if (!modalLoadAlive(load)) return; // closed mid-load — don't reopen
      schedulesModal(result?.schedules || [], { sessionId: targetSessionId });
    } catch (err) {
      if (!modalLoadAlive(load)) return; // closed mid-load — stale news
      closeModal();
      showToast(`Couldn't load scheduled tasks: ${esc(String(err?.message ?? err))}`, "error");
    }
  },
  // Enable/disable a schedule. One click, no confirm: it is a reversible,
  // cheap state flip (the precise-gate pattern — only Delete confirms).
  "schedule-toggle"({ target }) {
    const sessionId = target.dataset.session;
    const scheduleId = target.dataset.schedule;
    const enabled = target.dataset.enabled !== "true";
    if (!sessionId || !scheduleId) return;
    mutate(async () => {
      const result = await updateSessionSchedule(sessionId, scheduleId, { enabled });
      schedulesModal(result?.schedules || [], { sessionId });
    });
  },
  "schedule-delete"({ target }) {
    const sessionId = target.dataset.session;
    const scheduleId = target.dataset.schedule;
    if (!sessionId || !scheduleId) return;
    confirmModal({
      title: "Delete schedule?",
      message: "This scheduled task will stop running and be removed from the session.",
      confirmLabel: "Delete",
      destructive: true,
      onConfirm: () => {
        mutate(async () => {
          const result = await deleteSessionSchedule(sessionId, scheduleId);
          schedulesModal(result?.schedules || [], { sessionId });
        });
      },
    });
  },
  // Session-inbox operator surface (the desktop sibling of the work-state
  // inbox read + the DELETE /inbox/:item_id dismiss): where "inbox"-delivery
  // Schedules land — invisible before.
  async "inbox"({ target, sessionId }) {
    const targetSessionId = target?.dataset?.session || sessionId;
    if (!targetSessionId) return;
    showModal(modalHead({ title: "Inbox", subtitle: "Loading…" }));
    const load = beginModalLoad();
    try {
      const result = await getSessionWork(targetSessionId);
      if (!modalLoadAlive(load)) return; // closed mid-load — don't reopen
      inboxModal(result?.work?.inbox || [], { sessionId: targetSessionId });
    } catch (err) {
      if (!modalLoadAlive(load)) return; // closed mid-load — stale news
      closeModal();
      showToast(`Couldn't load the inbox: ${esc(String(err?.message ?? err))}`, "error");
    }
  },
  // Dismiss one pending inbox item. Confirmed — removal is permanent and the
  // runtime's auto-consumption means the only way back is the event itself.
  "inbox-dismiss"({ target }) {
    const sessionId = target.dataset.session;
    const itemId = target.dataset.item;
    if (!sessionId || !itemId) return;
    confirmModal({
      title: "Remove inbox item?",
      message: "This inbox message will be permanently removed from the session.",
      confirmLabel: "Remove",
      destructive: true,
      onConfirm: () => {
        mutate(async () => {
          const result = await deleteInboxItem(sessionId, itemId);
          refreshInboxBadge();
          inboxModal(result?.inbox || [], { sessionId });
        });
      },
    });
  },
  // Re-arm one parked inbox item. The queue's `failed` state is terminal until
  // the operator says otherwise, and this is the say-so: the spent retry budget
  // is cleared, the message goes back in line, and the session's waiter is
  // woken so it runs as soon as the thread is idle. No confirm — nothing is
  // lost, and the row's own state is the receipt.
  async "inbox-retry"({ target }) {
    const sessionId = target.dataset.session;
    const itemId = target.dataset.item;
    if (!sessionId || !itemId) return;
    mutate(async () => {
      const result = await retryInboxItem(sessionId, itemId);
      refreshInboxBadge();
      inboxModal(result?.inbox || [], { sessionId });
      showToast("Queued message re-armed — it runs as soon as the thread is idle.", "info");
    });
  },
  // The per-row review side of restore (the CLI `/diff` parity): fetch what a
  // restore to this checkpoint would change and render it inline in the row.
  // The diff stays open across re-renders (accumulated in the modal's state).
  async "view-checkpoint-diff"({ target, sessionId }) {
    const hash = target.dataset.hash;
    if (!hash || !sessionId) return;
    try {
      const result = await getCheckpointDiff(sessionId, hash);
      const { entries, head, diffs } = lastCheckpointsState();
      checkpointsModal(entries, {
        head,
        diffs: { ...diffs, [hash]: String(result?.diff ?? "") },
      });
    } catch (err) {
      showToast(`Couldn't load the diff: ${esc(String(err?.message ?? err))}`, "error");
    }
  },
  "restore-checkpoint"({ target, sessionId }) {    const hash = target.dataset.hash;
    if (!hash || !sessionId) return;
    confirmModal({
      title: "Restore this checkpoint?",
      message: "Every non-ignored file in the workspace will be rewound to this snapshot — modified files revert, deleted files return, and files created after the snapshot are removed. This cannot be undone from the UI (use git in the workspace to recover).",
      confirmLabel: "Restore",
      destructive: true,
      onConfirm: () => {
        mutate(
          () => restoreCheckpoint(sessionId, hash),
          async (result) => {
            const reverted = result?.reverted || [];
            showToast(`Restored checkpoint — ${reverted.length} path${reverted.length === 1 ? "" : "s"} reverted.`, "good");
            // Refresh the open checkpoint list so the current-position marker
            // and any new state reflect the rewind, then reload the project
            // tree + session so the file view matches the restored workspace.
            try {
              const refreshed = await getCheckpoints(sessionId);
              checkpointsModal(refreshed?.checkpoints || []);
            } catch {
              // The list refresh is best-effort; the toast already confirmed
              // success. Leave the stale list rather than closing the modal.
            }
            await loadProjectTree("");
          },
        );
      },
    });
  },
  // Undo Last Edit quick action (the `/undo` slash's desktop sibling): the
  // newest checkpoint is restored with the same confirm + mutate flow the
  // checkpoints modal's per-row Restore uses — one click instead of opening
  // the modal. Nothing to undo surfaces honestly.
  async "undo-last-edit"({ target, sessionId }) {
    const targetSessionId = target?.dataset?.session || sessionId || state.selectedSessionId;
    if (!targetSessionId) return;
    try {
      const result = await getCheckpoints(targetSessionId);
      const entries = result?.checkpoints || [];
      const newest = entries[0];
      if (!newest?.hash) {
        showToast("Nothing to undo — no checkpoints yet.", "good");
        return;
      }
      confirmModal({
        title: "Undo the last edit?",
        message: "Every non-ignored file in the workspace will be rewound to the most recent checkpoint — modified files revert, deleted files return, and files created after the snapshot are removed. This cannot be undone from the UI (use git in the workspace to recover).",
        confirmLabel: "Undo",
        destructive: true,
        onConfirm: () => {
          mutate(
            () => restoreCheckpoint(targetSessionId, newest.hash),
            async (restoreResult) => {
              const reverted = restoreResult?.reverted || [];
              showToast(`Undid the last edit — ${reverted.length} path${reverted.length === 1 ? "" : "s"} reverted.`, "good");
              await loadProjectTree("");
            },
          );
        },
      });
    } catch (error) {
      showToast(`Couldn't load checkpoints: ${esc(String(error?.message ?? error))}`, "error");
    }
  },
  // Diff Last Edit quick action (the `/diff` slash's desktop sibling of the
  // undo quick): the newest checkpoint's diff renders in a simple modal —
  // what the last edit changed, one click away.
  async "diff-last-edit"({ target, sessionId }) {
    const targetSessionId = target?.dataset?.session || sessionId || state.selectedSessionId;
    if (!targetSessionId) return;
    try {
      const result = await getCheckpoints(targetSessionId);
      const newest = (result?.checkpoints || [])[0];
      if (!newest?.hash) {
        showToast("Nothing to diff — no checkpoints yet.", "good");
        return;
      }
      showModal(modalHead({ title: "Last Edit Diff", subtitle: "Loading…" }));
      const diffResult = await getCheckpointDiff(targetSessionId, newest.hash);
      const diff = String(diffResult?.diff ?? "");
      const body = diff.trim()
        ? `<pre class="checkpoint-diff">${esc(diff)}</pre>`
        : `<p class="empty">No changes since the last checkpoint.</p>`;
      showModal(`
        ${modalHead({ title: "Last Edit Diff", subtitle: `Checkpoint ${esc(newest.hash.slice(0, 12))}` })}
        ${body}
      `);
    } catch (error) {
      showToast(`Couldn't load the diff: ${esc(String(error?.message ?? error))}`, "error");
    }
  },
  /// The thread-menu Guidance… item: fetch the session's guidance entries
  /// and open the modal (card 84 — the brief's guidance section, operator-
  /// visible).
  async "open-guidance-modal"({ target, sessionId }) {
    const targetSessionId = target?.dataset?.session || sessionId || state.selectedSessionId;
    if (!targetSessionId) return;
    try {
      const { guidance } = await getSessionGuidance(targetSessionId);
      guidanceModal(guidance || [], { sessionId: targetSessionId });
    } catch (error) {
      showToast(`Couldn't load guidance: ${esc(String(error?.message ?? error))}`, "error");
    }
  },
  /// The thread-menu Always-Allowed Commands… item: fetch the session's
  /// grant list and open the modal (card 55 — grants were invisible before).
  async "open-approved-prefixes"({ target, sessionId }) {
    const targetSessionId = target?.dataset?.session || sessionId || state.selectedSessionId;
    if (!targetSessionId) return;
    try {
      const { prefixes } = await getApprovedPrefixes(targetSessionId);
      approvedPrefixesModal(prefixes || [], { sessionId: targetSessionId });
    } catch (error) {
      showToast(`Couldn't load grants: ${esc(String(error?.message ?? error))}`, "error");
    }
  },

  /// Clear every always-allow grant for the session, then re-render the
  /// modal so the emptied list is visible in place.
  async "clear-approved-prefixes"({ target }) {
    const targetSessionId = target.dataset.sessionId || state.selectedSessionId;
    if (!targetSessionId) return;
    try {
      const result = await clearApprovedPrefixes(targetSessionId);
      approvedPrefixesModal([], { sessionId: targetSessionId });
      showToast(`Cleared ${result?.cleared ?? 0} always-allow grant${result?.cleared === 1 ? "" : "s"}.`, "good");
    } catch (error) {
      showToast(`Couldn't clear grants: ${esc(String(error?.message ?? error))}`, "error");
    }
  },
  /// Reveal the session's workspace in the platform file manager (the Tauri
  /// `reveal_in_finder` command; macOS open -R / Linux xdg-open / Windows
  /// explorer /select).
  async "reveal-workspace"({ target }) {
    const path = target.dataset.path;
    if (!path) return;
    try {
      await invoke("reveal_in_finder", { path });
      showToast("Workspace revealed.", "good");
    } catch (error) {
      showToast(`Couldn't reveal workspace: ${esc(String(error?.message ?? error))}`, "error");
    }
  },
  /// Copy the session id to the clipboard — the bridge to the CLI surface
  /// (`oxagent sessions show <id>` and friends) when sharing a thread.
  async "copy-session-id"({ target, sessionId }) {
    const targetSessionId = target?.dataset?.session || sessionId || state.selectedSessionId;
    if (!targetSessionId) return;
    const copied = await writeClipboardText(targetSessionId);
    showToast(
      copied ? "Session ID copied." : "Couldn't copy session ID.",
      copied ? "good" : "error",
    );
  },
  // Project-memory operator surface (the desktop sibling of `oxagent sessions
  // memory` / `memory-clear`): a viewer/editor for the model-curated
  // `.oxagent/project-memory.md`. The textarea is the editor; Save submits the
  // `memory` form (handler below); Clear confirms then deletes.
  // Goal overlay pill: expand/collapse the hanging card (render/goal-overlay.js).
  // Pure client state, persisted in localStorage by state/goal.js.
  // The goal pill, the composer's Goal pill, and the header's N/M chip all
  // open the SAME surface — the Progress HUD — so the goal panel and the
  // checklist cannot drift apart and there is one open state to persist. The
  // redirect renders for free: openFloatWindow requests a render.
  "goal-overlay-toggle"() {
    toggleFloatWindow("progress");
  },
  // The goal card's operator verbs. Every one reduces through runtime::goal
  // server-side (the same service the slash commands and the CLI drive), and
  // every one states its effect: the card never offers a verb that cannot
  // work, and a toast never claims something that did not happen.
  async "goal-pause"({ sessionId, target }) {
    const id = target?.dataset?.session || sessionId || state.selectedSessionId;
    if (!id) return;
    const goal = state.goal;
    if (!goal || goal.sessionId !== id) return;
    setGoalPendingAction("goal-pause");
    requestRender();
    try {
      const updated = await patchGoal(id, { status: "paused" });
      if (updated && state.goal?.sessionId === id) {
        state.goal = { ...state.goal, ...updated };
      }
      showToast("Goal paused — the session stops working toward it.", "good");
    } catch (error) {
      showToast(`Couldn't pause the goal: ${esc(String(error?.message ?? error))}`, "error");
    } finally {
      setGoalPendingAction(null);
      requestRender();
    }
  },
  async "goal-resume"({ sessionId, target }) {
    const id = target?.dataset?.session || sessionId || state.selectedSessionId;
    if (!id) return;
    const goal = state.goal;
    if (!goal || goal.sessionId !== id) return;
    setGoalPendingAction("goal-resume");
    // The reducer turns a re-park that arrives while this marker is set into
    // an inline card note instead of a toast per frame.
    goal.resumeRequested = true;
    requestRender();
    try {
      const updated = await patchGoal(id, { status: "active" });
      if (state.goal?.sessionId === id && updated) {
        state.goal = { ...state.goal, ...updated, resumeRequested: false };
        // The stream retires on terminal states only now, but a goal that was
        // parked when the session loaded was never armed — arm it here so the
        // effect of this click is visible.
        subscribeGoalEvents(id);
      }
      if (updated && updated.changed === false) {
        showToast("Goal is already active.", "warn");
      } else {
        const granted = updated?.granted_iterations;
        showToast(
          granted
            ? `Goal resumed — granting ${granted} more windows; starting now.`
            : "Goal resumed — starting now.",
          "good",
        );
      }
    } catch (error) {
      if (state.goal?.sessionId === id) state.goal.resumeRequested = false;
      showToast(`Can't resume: ${esc(String(error?.message ?? error))}`, "warn");
    } finally {
      setGoalPendingAction(null);
      requestRender();
    }
  },
  // Mark complete: the operator's acceptance. A confirm modal carries the
  // optional note (default `operator accepted`); the server records it as its
  // own verdict row, never as a machine verification.
  "goal-complete"({ sessionId, target }) {
    const id = target?.dataset?.session || sessionId || state.selectedSessionId;
    const goal = state.goal;
    showModal(`
      ${modalHead({ title: "Mark Goal Complete", subtitle: "Your acceptance is recorded as an operator verdict — not as a machine verification." })}
      <form class="form-stack" data-form="goal-complete" data-session="${esc(id || "")}">
        <label class="form-field">
          <span>Note (optional)</span>
          <input type="text" name="note" placeholder="${esc(OPERATOR_ACCEPTANCE_NOTE)}">
        </label>
        <div class="memory-foot">
          <button type="button" class="ghost" data-action="close-modal">Cancel</button>
          <button class="primary" type="submit">Mark complete</button>
        </div>
      </form>`);
  },
  // Retry verification: the recovery verb for a verifier outage. The server
  // clears the outage streak, wakes the drain, and re-verifies the last run
  // before spending a turn.
  async "goal-verify"({ sessionId, target }) {
    const id = target?.dataset?.session || sessionId || state.selectedSessionId;
    if (!id) return;
    const goal = state.goal;
    if (!goal || goal.sessionId !== id) return;
    setGoalPendingAction("goal-verify");
    goal.resumeRequested = true;
    requestRender();
    try {
      const updated = await verifyGoal(id);
      if (state.goal?.sessionId === id && updated) {
        state.goal = { ...state.goal, ...updated, resumeRequested: false };
        subscribeGoalEvents(id);
      }
      showToast("Re-verifying the last run — no new turn is spent on it.", "good");
    } catch (error) {
      if (state.goal?.sessionId === id) state.goal.resumeRequested = false;
      showToast(`Couldn't retry verification: ${esc(String(error?.message ?? error))}`, "warn");
    } finally {
      setGoalPendingAction(null);
      requestRender();
    }
  },
  // Raise budget: the sibling of the API's budget patch, offered as a card
  // action instead of a toast telling the operator to use the API.
  "goal-budget"({ sessionId, target }) {
    const id = target?.dataset?.session || sessionId || state.selectedSessionId;
    const goal = state.goal;
    const spent = Number(goal?.tokens_used || 0);
    showModal(`
      ${modalHead({ title: "Raise Goal Budget", subtitle: "A raise that puts the budget back in reach revives a budget-limited goal." })}
      <form class="form-stack" data-form="goal-budget" data-session="${esc(id || "")}">
        <label class="form-field">
          <span>Token budget</span>
          <input type="number" name="budget" min="1" step="1000" required
            value="${esc(String(Math.max(spent * 2, 100_000)))}">
        </label>
        <div class="memory-foot">
          <button type="button" class="ghost" data-action="close-modal">Cancel</button>
          <button class="primary" type="submit">Raise budget</button>
        </div>
      </form>`);
  },
  "goal-replace"({ sessionId, target }) {
    const id = target?.dataset?.session || sessionId || state.selectedSessionId;
    const goal = state.goal;
    showModal(`
      ${modalHead({ title: "Replace Session Goal", subtitle: "A new objective resets the goal's usage and iteration counters." })}
      <form class="form-stack" data-form="goal-replace" data-session="${esc(id || "")}">
        <textarea name="objective" rows="6" autofocus required
          placeholder="Describe the goal — the agent works toward it while it is active">${esc(String(goal?.objective || ""))}</textarea>
        <div class="memory-foot">
          <button type="button" class="ghost" data-action="close-modal">Cancel</button>
          <button class="primary" type="submit">Replace goal</button>
        </div>
      </form>`);
  },
  "goal-clear"({ sessionId, target }) {
    const id = target?.dataset?.session || sessionId || state.selectedSessionId;
    confirmModal({
      title: "Clear session goal",
      message: "Clear the goal and unpin the objective? The session stops working toward it.",
      confirmLabel: "Clear goal",
      destructive: true,
      onConfirm: async () => {
        try {
          await clearGoal(id);
          if (state.goal?.sessionId === id) state.goal = null;
          state.objective = null;
          showToast("Goal cleared.", "good");
          requestRender();
        } catch (error) {
          showToast(`Couldn't clear the goal: ${esc(String(error?.message ?? error))}`, "error");
        }
      },
    });
  },
  async "project-memory"({ sessionId }) {
    if (!sessionId) return;
    // Reset the draft so a fresh open fetches + adopts the live content rather
    // than showing a stale draft from a prior session's editor.
    resetMemoryDraft();
    showModal(modalHead({ title: "Project Memory", subtitle: "Loading…" }));
    try {
      const result = await getProjectMemory(sessionId);
      // The caps travel with the content so the editor renders server truth:
      // a client that hardcodes them drifts the moment a cap moves.
      projectMemoryModal(result?.content ?? "", {
        saveCap: result?.save_cap,
        injectionCap: result?.injection_cap,
      });
    } catch (err) {
      closeModal();
      showToast(`Couldn't load project memory: ${esc(String(err?.message ?? err))}`, "error");
    }
  },
  "clear-project-memory"({ sessionId }) {
    if (!sessionId) return;
    confirmModal({
      title: "Clear project memory?",
      message: "The project-memory file will be removed. The model will no longer read it on future turns. This cannot be undone.",
      confirmLabel: "Clear",
      destructive: true,
      onConfirm: () => {
        mutate(
          () => clearProjectMemory(sessionId),
          async () => {
            showToast("Project memory cleared.", "info");
            // Re-render the editor with empty content so the textarea + the
            // disabled Clear button reflect the cleared state immediately.
            resetMemoryDraft();
            projectMemoryModal("");
          },
        );
      },
    });
  },
  "stop-stream"() {
    streamStop();
  },
  "cancel-active-run"() {
    cancelActiveRun();
  },
  "retry-stream"({ target }) {
    // The regenerate icon carries the answer's message index: re-run THAT
    // turn's prompt in place (edit_message_index truncates the stale answer).
    // The failed-run Retry/Resume controls carry no index and keep the
    // last-message retry.
    const messageIndex = Number.parseInt(target?.dataset?.messageIndex, 10);
    if (Number.isInteger(messageIndex)) {
      regenerateAnswer(messageIndex);
      return;
    }
    retryLastStream();
  },
  "continue-stream"() {
    continueLastStream();
  },
  // Retire a run-status banner without starting a run (the operator has read
  // it and moved on). The run id is remembered so the same banner doesn't come
  // back on the next cold load of this thread; a newer run's non-nominal end
  // carries a new id and still surfaces.
  "dismiss-run-banner"({ target }) {
    dismissRun(target.dataset.runId);
    state.lastRun = null;
    render();
  },
  async "copy-message"({ target }) {
    const messageIndex = Number.parseInt(target.dataset.messageIndex, 10);
    const message = messageAtIndex(messageIndex);
    const text = String(message?.content || "").trim();
    if (!text) return;
    // Same clipboard path as the code-block Copy buttons (markdown.js).
    const copied = await writeClipboardText(text);
    // A bubble's own copy glyph acknowledges itself (check mark, ~1.2s); the
    // thread menu's Copy message item has no button and keeps the toast. A
    // refused write always surfaces.
    if (copied && flashCopiedGlyph(target)) return;
    showToast(
      copied ? "Message copied." : "Couldn't copy message.",
      copied ? "good" : "error",
    );
  },
  //: rate one assistant message. Clicking the
  // active rating clears it (DELETE); clicking the other rating switches;
  // an unrated click stores the rating (PUT). The local map updates from the
  // server response so the transcript and future re-renders agree.
  async "rate-message"({ target }) {
    const messageId = Number.parseInt(target.dataset.messageId, 10);
    const rating = target.dataset.rating;
    if (!Number.isInteger(messageId) || !["positive", "negative"].includes(rating)) return;
    const sessionId = state.selectedSessionId;
    const map = state.messageFeedback?.[sessionId];
    const current = map?.get(messageId)?.rating || null;
    try {
      if (current === rating) {
        await deleteMessageFeedback(sessionId, messageId);
        map?.delete(messageId);
        showToast("Feedback removed.", "good");
      } else {
        // A rating switch carries any stored note through: the gateway treats
        // an omitted note as "clear", and a 👍→👎 correction never intends to
        // touch the note. Null normalizes to undefined (omitted) — a no-op
        // clear for a row that has no note anyway.
        const note = map?.get(messageId)?.note ?? undefined;
        const { feedback } = await putMessageFeedback(sessionId, messageId, rating, note);
        if (!state.messageFeedback[sessionId]) state.messageFeedback[sessionId] = new Map();
        state.messageFeedback[sessionId].set(messageId, feedback);
      }
    } catch {
      showToast("Couldn't save feedback.", "error");
      return;
    }
    render();
  },
  // The optional note saves on Enter (which keeps focus in the field) and on
  // blur/change. An unchanged value is a no-op by construction — Enter saves
  // without blurring, so the follow-up blur/change and a second Enter on an
  // already-saved note must not re-PUT and re-toast ("" ↔ null normalize to
  // the same "no note" the gateway stores). The rating is preserved from the
  // local map — the note field only renders once a rating exists, so there is
  // always one to re-PUT.
  async "feedback-note"({ event, target }) {
    const messageId = Number.parseInt(target.dataset.messageId, 10);
    if (!Number.isInteger(messageId)) return;
    const sessionId = state.selectedSessionId;
    const stored = state.messageFeedback?.[sessionId]?.get(messageId);
    const rating = stored?.rating || "positive";
    const value = target.value ?? "";
    if ((stored?.note ?? "") === value) return;
    try {
      const { feedback } = await putMessageFeedback(sessionId, messageId, rating, value);
      if (!state.messageFeedback[sessionId]) state.messageFeedback[sessionId] = new Map();
      state.messageFeedback[sessionId].set(messageId, feedback);
      // Calm success affordance: a brief inline saved marker on
      // the input instead of a per-save toast. Toasts stay for errors and
      // "Feedback removed."
      const noteKey = `${sessionId}:${messageId}`;
      state.feedbackNoteSaved[noteKey] = true;
      render();
      setTimeout(() => {
        if (!state.feedbackNoteSaved[noteKey]) return;
        delete state.feedbackNoteSaved[noteKey];
        // Drop the class in place when the input is still live — a save
        // during streaming re-renders the transcript constantly, and a full
        // re-render just to clear one marker class is pure churn.
        const input = document.querySelector(`input[data-action="feedback-note"][data-message-id="${messageId}"]`);
        input?.classList.remove("feedback-note-saved");
      }, 2000);
    } catch {
      showToast("Couldn't save feedback note.", "error");
    }
  },
  "edit-message"({ target }) {
    // Guard against both client-stream and gateway-driven active runs: sending
    // an edit during a gateway run 409s against the active run. The button is
    // hidden in both cases (chat.js), but this is defense-in-depth for a stale
    // DOM or programmatic call.
    if (isStreaming() || state.oxloop) return;
    const messageIndex = Number.parseInt(target.dataset.messageIndex, 10);
    const message = messageAtIndex(messageIndex);
    if (!message || String(message.role).toLowerCase() !== "user") return;
    state.editingMessageIndex = messageIndex;
    state.drafts[state.selectedSessionId] = message.content || "";
    state.attachments = (message.attachments || []).map((attachment) => attachment.path).filter(Boolean);
    localStorage.setItem("oxagent.drafts", JSON.stringify(state.drafts));
    render();
    requestAnimationFrame(() => document.querySelector('textarea[data-input="draft"]')?.focus());
  },
  "cancel-edit-message"() {
    state.editingMessageIndex = null;
    state.drafts[state.selectedSessionId] = "";
    state.attachments = [];
    localStorage.setItem("oxagent.drafts", JSON.stringify(state.drafts));
    render();
  },
  // Take the queued draft back out of the queue. The words are already in the
  // composer — the queued message lives there under the highlight — so this
  // only drops the armed state; clearing the box does the same thing.
  "unqueue-draft"() {
    const sessionId = state.selectedSessionId;
    const entry = queuedMessages(sessionId)[0];
    if (!entry) return;
    removeQueuedMessage(entry.id, sessionId);
    render();
  },
  // ⌘Enter on a live run: queue the draft for the next turn. The words stay in
  // the composer under the queue highlight — the box IS the message, so
  // editing it edits the queue, queuing again replaces it, and clearing the
  // box takes the queue back.
  "steer-message"() {
    if (!isStreaming() || !state.selectedSessionId) return;
    const input = document.querySelector('[data-form="send-message"] textarea[data-input="draft"]');
    const composing = getComposingSlashCommand(state.selectedSessionId);
    const message = (input?.value || "").trim();
    if (!queueMessage(message, state.attachments, "steer")) return;
    if (composing) setComposingSlashCommand(null);
    render();
  },
  async "copy-code"({ target }) {
    // Surface a clipboard-permission failure instead of swallowing it — the
    // button otherwise stays at "Copy" with no feedback, leaving the user to
    // wonder if the click registered or the copy silently failed.
    const ok = await copyCodeFromButton(target);
    if (!ok) showToast("Couldn't copy to clipboard.", "bad");
  },
  // New Project modal — switch to "existing folder" mode.
  "project-mode-existing"() {
    if (projectModalState) { projectModalState.mode = "existing"; paintProjectModal(); }
  },
  // New Project modal — switch to "create new folder" mode.
  "project-mode-new"() {
    if (projectModalState) { projectModalState.mode = "new"; paintProjectModal(); }
  },
  // New Project modal — open the native folder picker and stash the result.
  async "project-pick-folder"() {
    if (!projectModalState) return;
    const chosen = await pickProjectFolder("Choose an existing project folder");
    if (chosen) {
      projectModalState.mode = "existing";
      projectModalState.existingPath = chosen;
      paintProjectModal();
    }
  },
  // New Project modal — choose where a newly named folder will be created.
  async "pick-projects-root"() {
    const chosen = await pickProjectFolder("Choose where new projects are created");
    if (!chosen) return;
    const input = document.querySelector('#modal [name="projects_root"]');
    if (input) input.value = chosen;
  },
  async "project-pick-parent"() {
    if (!projectModalState) return;
    const chosen = await pickProjectFolder("Choose where to create the new project");
    if (chosen) {
      projectModalState.mode = "new";
      projectModalState.newParentPath = chosen;
      paintProjectModal();
    }
  },
};

export const submits = {
  "send-message"({ data }) {
    // While a compose mode owns the draft, the submitted text is the
    // command's argument — the draft rides out as `/<command> <text>` (the
    // same wire message a typed-out command produces) and the mode disarms.
    const composing = getComposingSlashCommand(state.selectedSessionId);
    const message = data.message.trim();
    if (composing) setComposingSlashCommand(null);
    const launchArmed = getSwarmLaunchArmed(state.selectedSessionId);
    const autoArmed = getPickerAuto(state.selectedSessionId);
    // A live stream owns the composer regardless of mode: the streaming
    // composer renders a "Queue" button, so a submit here must ALWAYS queue —
    // never launch a swarm/router underneath the running turn. (The mode
    // segmented control stays live mid-stream; routing this submit by mode
    // first meant clicking the labeled "Queue" button could start a second
    // run instead of queueing the draft.)
    // A live stream on THIS thread owns the composer: the Queue button routed
    // the submit here, so the draft waits in the session's queue for the
    // run's terminal drain. A stream on ANOTHER thread is none of this
    // send's business — threads run in parallel, so the send just runs
    // beside it.
    if (isStreaming(state.selectedSessionId)) {
      // Mid-run, a Send is an interrupt: busy-send stops the run and queues
      // the draft, and the run's terminal drain delivers it as the fresh
      // turn — partial output stays on the transcript. The composer still
      // holds the words at submit time; the queue takes them over from there.
      void clicks["busy-send"]({
        sessionId: state.selectedSessionId,
        message,
      });
      return;
    }
    // A live gateway run without a desktop stream (an adopted or
    // runtime-launched run) is the same interrupt: the textarea is live, so
    // the submit routes into busy-send rather than racing the run with a
    // plain send (it would 409).
    if (state.oxloop && state.selectedSessionId) {
      void clicks["busy-send"]({
        sessionId: state.selectedSessionId,
        message,
      });
      return;
    }
    // A composed command bypasses the swarm/router launchers: its message is
    // a slash command ("/goal …"), which the gateway's slash dispatch owns —
    // launching a swarm with it would be a surprise. Attachments ride along
    // as they would on a typed-out command.
    if (composing) {
      if (!message.trim()) return;
      state.editingMessageIndex = null;
      streamSend(message, state.attachments, { editMessageIndex: null });
      return;
    }
    // A deliberate swarm launch — the Grug popover's "Run as Swarm…" quick
    // action — routes THIS one Send into launchSwarm and disarms. The Grug
    // toggle never lands here: Off and On both take the ordinary streaming
    // path below, and a stale launch arm is cleared with the launch.
    if (launchArmed) {
      if (message.trim()) {
        setSwarmLaunchArmed(false, state.selectedSessionId);
        launchSwarm(message);
      } else {
        state.error = "Enter a swarm goal before launching.";
        render();
      }
      return;
    }
    // The picker's one-shot Auto arm routes the composer's Send into
    // launchRouter — the engine classifies the message and runs the chosen
    // brain's turn, pinning the winner. Attachments are not yet wired into
    // the router request. The arm disarms here: the pinned winner takes the
    // picker over after the run.
    if (autoArmed) {
      if (message.trim()) {
        setPickerAuto(false, state.selectedSessionId);
        launchRouter(message);
      } else {
        state.error = "Enter a message before sending.";
        render();
      }
      return;
    }
    if (!(message.trim() || state.attachments.length)) return;
    const editMessageIndex = state.editingMessageIndex;
    streamSend(message, state.attachments, { editMessageIndex });
  },
  "rename-session"({ data }) {
    const targetSessionId = encodeURIComponent(data.session_id || state.selectedSessionId || "");
    mutate(() => gateway(`/api/v1/sessions/${targetSessionId}`, { method: "PATCH", body: { title: data.title } }), async () => {
      closeModal();
      // The list is the only surface a rename touches (the header title reads
      // selectedSession() from it) — the narrow refresh, not the full one.
      await refreshSessions();
      render();
      markRendered();
    });
  },
  // Create a scheduled task from the schedules modal's inline form. Delegates
  // to POST /schedules (the server validates the cron + prompt) and re-renders
  // the modal with the response's full schedule list.
  "schedule-create"({ data, id }) {
    const sessionId = data.session_id || id;
    if (!sessionId) return;
    // Trim like the other free-text modal fields — native `required` passes
    // whitespace-only input, and a whitespace cron/title must not be saved.
    const title = String(data.title || "").trim();
    const prompt = String(data.prompt || "").trim();
    const schedule = String(data.schedule || "").trim();
    if (!title || !prompt || !schedule) {
      showToast("Title, prompt, and schedule are required.", "warn");
      return;
    }
    mutate(async () => {
      const result = await createSessionSchedule(sessionId, {
        title,
        prompt,
        schedule,
        delivery: data.delivery || "task",
      });
      schedulesModal(result?.schedules || [], { sessionId });
    });
  },
  workspace({ data, id }) {
    // Trim like create-project does: a whitespace-only value must read as
    // "clear" (null), not as a project root the gateway's absolute-path
    // validation rejects with a confusing 400.
    const projectRoot = String(data.project_root || "").trim();
    mutate(() => gateway(`/api/v1/sessions/${id}/project`, { method: "PATCH", body: { project_root: projectRoot || null } }), async () => {
      closeModal();
      // The rebind changes session_root: drop the old project's tree/file/diff
      // state (the caches are keyed by relative path, which isn't unique across
      // projects) so the explorer can't show the old tree or serve old-project
      // content under the new project's paths.
      resetExplorerState();
      await refreshSessions();
      render();
      markRendered();
      // The explorer tree is not part of refreshSessions — reload it explicitly
      // Reload the tree right away when the panel's Explorer tab is open so
      // the new project appears immediately instead of the empty placeholder
      // the reset left behind.
      reloadProjectTreeIfOpen();
    });
  },
  // Create a session bound to an explicit project folder. The modal stashes
  // the resolved absolute path + whether to create it in hidden fields; the
  // backend's create_session honors both (validating absolute, optionally
  // mkdir-ing). Selects + loads the new session on success.
  "create-project"({ data }) {
    const projectRoot = String(data.project_root || "").trim();
    const createIt = data.create_project_root === "true";
    if (!projectRoot) {
      state.error = "Choose a folder or name a new one to create a project.";
      render();
      return;
    }
    const title = (data.title || "").trim() || projectGroupLabel(projectRoot);
    if (leavingActiveRun()) {
      showToast("Run still active in the previous thread — it keeps running in the background.", "info");
    }
    mutate(
      async () => {
        const result = await gateway("/api/v1/sessions", {
          method: "POST",
          body: { title, project_root: projectRoot, create_project_root: createIt },
        });
        await stampNewThreadAccess(result.session_id);
        state.selectedSessionId = result.session_id;
        localStorage.setItem("oxagent.selectedSession", state.selectedSessionId);
        state.attachments = [];
        clearSessionRenderState();
        // Same single-render contract as create-session (see above).
        setCenterTab("chat", { render: false });
      },
      // Same list-refresh contract as create-session (see above): the new
      // project-bound thread must appear in the sidebar immediately.
      async () => { closeModal(); await Promise.all([refreshSessions(), loadSession()]); render(); markRendered(); }
    );
  },
  // Save the project-memory editor (PUT /memory). Reads the textarea's live
  // value from the form data — not the module-local draft — so an in-progress
  // edit (typed but not yet re-rendered) is what gets saved. Closes the modal on
  // success; the agent picks up the new content on its next context build.
  // The Guidance modal's Add form (data-form="guidance-add"): POST the
  // entry, then re-fetch + re-render so the new entry is visible in place.
  async "guidance-add"({ data, sessionId }) {
    const targetSessionId = data?.session_id || sessionId || state.selectedSessionId;
    if (!targetSessionId) return;
    const name = String(data?.name || "").trim();
    const guidance = String(data?.guidance || "").trim();
    // Native `required` passes whitespace-only input — say why nothing was
    // added instead of silently returning.
    if (!name || !guidance) {
      showToast("Name and guidance are required.", "warn");
      return;
    }
    const tags = String(data?.tags || "").split(",").map((tag) => tag.trim()).filter(Boolean);
    try {
      await addSessionGuidance(targetSessionId, { name, guidance, tags });
      const { guidance: entries } = await getSessionGuidance(targetSessionId);
      guidanceModal(entries || [], { sessionId: targetSessionId });
      showToast("Guidance added — the brief renders it on future turns.", "good");
    } catch (error) {
      showToast(`Couldn't add guidance: ${esc(String(error?.message ?? error))}`, "error");
    }
  },
  // The Replace-goal modal's submit (data-form="goal-replace"): PATCH the
  // objective through the goal route — a replace resets usage/iteration
  // server-side and re-arms the status to active.
  async "goal-replace"({ data, sessionId }) {
    const id = sessionId || state.selectedSessionId;
    const objective = String(data.objective || "").trim();
    if (!id || !objective) return;
    try {
      const updated = await patchGoal(id, { objective });
      if (state.goal?.sessionId === id && updated) {
        state.goal = { ...state.goal, ...updated, latest_verification: null };
      } else if (!state.goal) {
        state.objective = objective;
      }
      closeModal();
      showToast("Goal replaced — usage and iteration reset.", "good");
      requestRender();
    } catch (error) {
      showToast(`Couldn't replace the goal: ${esc(String(error?.message ?? error))}`, "error");
    }
  },
  // Mark complete's submit: the PATCH carries the note (defaulted server-side
  // to `operator accepted`), and the card renders the basis it chose.
  async "goal-complete"({ data, sessionId }) {
    const id = sessionId || state.selectedSessionId;
    if (!id) return;
    const note = String(data.note || "").trim();
    setGoalPendingAction("goal-complete");
    try {
      const updated = await patchGoal(id, {
        status: "complete",
        ...(note ? { note } : {}),
      });
      if (state.goal?.sessionId === id && updated) {
        state.goal = { ...state.goal, ...updated };
      }
      closeModal();
      showToast(
        note
          ? `Goal complete — accepted by the operator (${note}).`
          : "Goal complete — accepted by the operator.",
        "good",
      );
    } catch (error) {
      showToast(`Couldn't complete the goal: ${esc(String(error?.message ?? error))}`, "error");
    } finally {
      setGoalPendingAction(null);
      requestRender();
    }
  },
  // Raise budget's submit: the PATCH revives a budget-limited goal when the
  // new cap puts it back in reach, and the server says so.
  async "goal-budget"({ data, sessionId }) {
    const id = sessionId || state.selectedSessionId;
    const budget = Number(data.budget);
    if (!id || !Number.isFinite(budget) || budget <= 0) {
      showToast("The token budget must be a positive number.", "warn");
      return;
    }
    setGoalPendingAction("goal-budget");
    try {
      const updated = await patchGoal(id, { token_budget: Math.round(budget) });
      if (state.goal?.sessionId === id && updated) {
        state.goal = { ...state.goal, ...updated };
        if (isLiveGoalStatus(updated.status)) subscribeGoalEvents(id);
      }
      closeModal();
      showToast(`Goal budget raised to ${Math.round(budget).toLocaleString()} tokens.`, "good");
    } catch (error) {
      showToast(`Couldn't raise the budget: ${esc(String(error?.message ?? error))}`, "error");
    } finally {
      setGoalPendingAction(null);
      requestRender();
    }
  },
  "memory"({ data, id }) {
    if (!id) return;
    const content = String(data.content ?? "");
    mutate(
      () => setProjectMemory(id, content),
      async () => {
        closeModal();
        showToast(`Project memory saved (${content.length.toLocaleString()} chars).`, "good");
      },
    );
  },
  // The Drafts modal's Save (form data-form="prompt-draft"): create when the
  // hidden id is absent, replace when editing. Tags arrive as one
  // comma-separated string; the gateway trims, drops empties, and dedups.
  "prompt-draft"({ data }) {
    const id = String(data.id || "").trim() || null;
    // Trim like the guidance form: native `required` passes whitespace-only
    // input, and a whitespace-only title would otherwise save verbatim.
    const payload = {
      title: String(data.title ?? "").trim(),
      body: String(data.body ?? "").trim(),
      tags: String(data.tags ?? "")
        .split(",")
        .map((tag) => tag.trim())
        .filter(Boolean),
    };
    if (!payload.title || !payload.body) {
      showToast("Title and prompt body are required.", "warn");
      return;
    }
    mutate(
      () => (id ? updatePromptDraft(id, payload) : createPromptDraft(payload)),
      async () => {
        invalidatePromptDraftCache();
        await refreshPromptDraftsModal({ resetEditor: true });
        showToast(
          id ? "Prompt draft updated." : "Prompt draft saved — recall it with # in the composer.",
          "good",
        );
      },
    );
  },
  // The System Prompt modal's Save (form data-form="system-prompt"). Empty
  // text clears the override (null), matching the modal's subtitle.
  "system-prompt"({ data, id }) {
    if (!id) return;
    const prompt = String(data.system_prompt ?? "").trim();
    mutate(
      () => setSessionSystemPrompt(id, prompt || null),
      async () => {
        closeModal();
        showToast(
          prompt ? "System prompt override saved — applies on the next turn." : "System prompt override cleared.",
          "good",
        );
      },
    );
  },
};

/* ─── New Project modal ─── */

// Module-level working state for the project modal. The modal is interactive
// (folder picker + radio choices + live path preview) and the render layer is
// stateless, so we hold the working state here and re-paint the modal body on
// each interaction. Cleared when the modal closes.
let projectModalState = null;

// The label fallback for a path's last segment. Imported lazily to avoid a
// circular import at module load (state.js → format.js).
function projectGroupLabel(path) {
  const raw = String(path || "").trim();
  if (!raw) return "Unsorted";
  const segments = raw.replace(/\\/g, "/").split("/").filter(Boolean);
  return segments[segments.length - 1] || raw;
}

/// Open the New Project modal. `defaultWorkspace` is the gateway's configured
/// default (from /api/v1/info) — the base under which "create new folder"
/// paths are resolved.
export function projectModal({ defaultWorkspace } = {}) {
  projectModalState = {
    mode: "new", // "existing" | "new"
    existingPath: "",
    newParentPath: defaultWorkspace || "",
    newFolderName: "",
    title: "",
  };
  paintProjectModal();
}

function resolvedProjectPath() {
  if (!projectModalState) return "";
  if (projectModalState.mode === "existing") return projectModalState.existingPath;
  const name = (projectModalState.newFolderName || "").trim();
  if (!validNewFolderName(name) || !projectModalState.newParentPath) return "";
  const parent = projectModalState.newParentPath.replace(/\/+$/, "");
  return `${parent}/${name}`;
}

function validNewFolderName(name) {
  return Boolean(name && ![".", ".."].includes(name) && !/[\\/]/.test(name));
}

function paintProjectModal() {
  if (!projectModalState) return;
  const s = projectModalState;
  const path = resolvedProjectPath();
  const existingChecked = s.mode === "existing" ? "checked" : "";
  const newChecked = s.mode === "new" ? "checked" : "";
  const newName = (s.newFolderName || "").trim();
  const invalidName = s.mode === "new" && newName && !validNewFolderName(newName);
  const subtitle = "Bind this thread to a project folder — pick an existing repo or create a new one.";
  simpleModal("New Project", subtitle, `<form class="form-stack" data-form="create-project">
    <input name="title" data-input="project-title" placeholder="Project name (optional — defaults to the folder name)" aria-label="Project name" value="${esc(s.title)}">
    <div class="project-mode-row">
      <label class="project-mode-option"><input type="radio" name="mode-radio" value="existing" ${existingChecked} data-action="project-mode-existing"> Use existing folder</label>
      <button type="button" class="project-pick-btn" data-action="project-pick-folder">Choose…</button>
    </div>
    <div class="project-mode-row">
      <label class="project-mode-option"><input type="radio" name="mode-radio" value="new" ${newChecked} data-action="project-mode-new"> Create new folder</label>
      <input name="new-folder-name" placeholder="folder-name" aria-label="New folder name" value="${esc(s.newFolderName)}" data-input="project-new-name" ${s.mode === "new" ? "" : "disabled"}>
    </div>
    <div class="project-parent-row ${s.mode === "new" ? "" : "is-disabled"}">
      <span><small>Create inside</small><strong title="${esc(s.newParentPath)}">${esc(s.newParentPath || "Choose a parent folder")}</strong></span>
      <button type="button" class="project-pick-btn" data-action="project-pick-parent" ${s.mode === "new" ? "" : "disabled"}>Choose parent…</button>
    </div>
    ${invalidName ? `<p class="project-path-error">Folder name cannot be . or .. and cannot contain / or \\.</p>` : ""}
    <p class="project-resolved-path ${path ? "" : "empty"}" title="${esc(path)}">${path ? `${s.mode === "new" ? "Will create" : "Will use"} ${esc(path)}` : s.mode === "new" ? "Choose a parent folder and enter a folder name" : "No folder selected"}</p>
    <input type="hidden" name="project_root" value="${esc(path)}">
    <input type="hidden" name="create_project_root" value="${s.mode === "new" ? "true" : "false"}">
    <button class="primary" type="submit" ${path ? "" : "disabled"}>Create Project</button>
  </form>`);
}

/// Live-update a project-modal field from the global input listener (typing
/// the new-folder name updates the resolved-path preview). Re-paints the modal
/// body so the preview + submit-disabled state stay in sync.
export function setProjectModalField(field, value) {
  if (!projectModalState) return;
  if (field === "title") {
    projectModalState.title = value;
    return;
  }
  if (field === "newFolderName") {
    projectModalState.newFolderName = value;
    paintProjectModal();
    // Restore focus + caret to the name field after the re-paint.
    const input = document.querySelector('[data-input="project-new-name"]');
    if (input) {
      input.focus();
      input.setSelectionRange(input.value.length, input.value.length);
    }
  }
}

/// Drop the project-modal working state. Called when any modal closes so a
/// stale `projectModalState` can't bleed into a later reopen or into paint
/// calls triggered by stray clicks on orphaned modal chrome.
export function resetProjectModalState() {
  projectModalState = null;
}
