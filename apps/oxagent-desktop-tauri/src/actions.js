// Central action dispatcher + the event wiring that must stay cohesive.
//
// Domain click/submit handlers live in actions/{shell,sessions,benchmark-runs,
// benchmark-authoring,providers,skills,swarm}.js, each exporting a `clicks` and
// `submits` object keyed by the data-action / data-form name. This file
// spreads them into two lookup tables and dispatches via map lookup — the
// former 600-line `if (action === …)` chain is now `clicks[action]?.(ctx)`.
//
// What stays here: the event listeners whose selector-finding preamble or
// shared state is tightly coupled (the dirty-flag, the debounced sidebar/
// draft persisters, the Escape layer-peel, the outside-click overlay dismiss,
// the context-menu builder that spans every card kind). Splitting those would
// add interface surface for no isolation gain.

import {
  state,
  slug,
  formData,
  debounce,
  markRendered,
  modal,
  requestRender,
  rememberAgentSelection,
  getComposingSlashCommand,
  getComposingSlashLabel,
  setComposingSlashCommand,
  activeCanvasTab,
  activeSidePanelTab,
  // Pointerdown inside a float window raises it above its siblings — the
  // listener below is at module scope, so the binding must be imported here
  // (unimported, it threw a ReferenceError on every pointerdown in a float,
  // leaving the stacking contract dead: F-VIS-14).
  raiseFloatWindow,
  alternateMidRunSendBehavior,
} from "./state.js";
import { mutate, gateway, loadCore, searchMessages } from "./api.js";
import { noteContextModelChanged } from "./state/context-usage.js";
import { messageAtIndex } from "./state/history-window.js";
import { markLiveTraceOpen } from "./state/live-trace-open.js";
import { syncMemoryEditorLive } from "./render/project-memory.js";
import { syncComposerHighlight } from "./render/composer-highlight.js";
import {
  renderSidebar,
  renderChat,
  syncComposerSendState,
  renderContextMenu,
  popPendingConfirm,
  closeModal,
  scheduleModelDiscovery,
  applyProviderPreset,
  prefillContextWindow,
  engineDescription,
  COMPOSER_MAX_HEIGHT,
  archiveModal,
  openSlashAutocomplete,
  closeSlashAutocomplete,
  slashAutocompleteOpen,
  moveSlashActive,
  acceptSlashCompletion,
  slashDraftIsComplete,
  slashAutocompleteClick,
  slashArmForRow,
  slashCommandIsWholeDraft,
  activeSlashRow,
  openFileMentionAutocomplete,
  closeFileMentionAutocomplete,
  fileMentionAutocompleteOpen,
  mentionQueryForDraft,
  moveFileMentionActive,
  acceptFileMention,
  fileMentionClick,
  draftQueryForDraft,
  openDraftAutocomplete,
  closeDraftAutocomplete,
  draftAutocompleteOpen,
  moveDraftActive,
  acceptDraftCompletion,
  draftAutocompleteClick,
  setPromptDraftFilter,
  releaseTranscriptPin,
  threadMenuItems,
  projectGroupMenuItems,
  benchmarkRunMenuItems,
  benchmarkDefinitionMenuItems,
  skillMenuItems,
  gradingTruth,
  verificationNote,
  capabilitiesSummary,
} from "./render.js";
import { RULE_VALUE_LABELS } from "./render/benchmarks/scoring-rules.js";
import { invalidateStoragePreview } from "./render/benchmarks/storage.js";
import { refreshWizardMoreSummary } from "./render/wizard.js";

// Shared helpers + the update flow (kept out of the per-domain modules so they
// can import them without cycling back through this file).
import {
  resetBenchmarkEditorDirty,
  markBenchmarkEditorDirty,
  closeModalGuarded,
  persistDraftDebounced,
  overflowMenuTriggerSelector,
  restoreOverflowMenuFocus,
} from "./actions/_internal.js";

// The expected_output ↔ verification-command coupling warning: shown only
// when the rule grades a command's stdout and no command exists yet.
function updateVerifierWarn(task) {
  if (!task) return;
  const warn = task.querySelector("[data-verifier-warn]");
  if (!warn) return;
  const rule = task.querySelector('[name="task-scoring"]')?.value || "";
  const commands = [...task.querySelectorAll(".verify-command-rule")].some(
    (row) => (row.querySelector('[name="task-verify-program"]')?.value || "").trim(),
  );
  warn.style.display = rule === "expected_output" && !commands ? "block" : "none";
}

// The materialize button follows the task's fixture kind and the picked
// scaffold: it names what it will write, so the operator knows what lands in
// the workspace before they click.
function syncFixtureMaterialize(task) {
  const button = task?.querySelector('[data-action="materialize-fixture"]');
  if (!button) return;
  const scaffold = task.querySelector('[name="task-fixture-scaffold"]')?.value || "";
  const kind = task.querySelector('[name="task-fixture-kind"]')?.value || "";
  // Only a workspace fixture has a directory to write; the button stays
  // enabled without a pick so the click can say what is missing.
  button.disabled = kind !== "workspace";
  button.title = scaffold
    ? `Write ${scaffold} into the workspace and point this task at it`
    : "Pick a fixture scaffold first — Materialize writes it into the workspace and hands back the path";
}

// Domain handler maps. Re-exported symbols below keep the test contract
// (`await import("../actions.js")` → `resetBenchmarkEditorDirty`) intact.
import { clicks as shellClicks, submits as shellSubmits } from "./actions/shell.js";
import { clicks as sessionsClicks, submits as sessionsSubmits, setProjectModalField } from "./actions/sessions.js";
import { clicks as benchRunsClicks, submits as benchRunsSubmits } from "./actions/benchmark-runs.js";
import { clicks as authoringClicks, submits as authoringSubmits } from "./actions/benchmark-authoring.js";
import { clicks as pierTargetClicks, submits as pierTargetSubmits } from "./actions/pier-targets.js";
import { clicks as providersClicks, submits as providersSubmits } from "./actions/providers.js";
import { clicks as skillsClicks, submits as skillsSubmits } from "./actions/skills.js";
import { clicks as mcpClicks } from "./actions/mcp.js";
import { clicks as swarmClicks, submits as swarmSubmits, swarmChildSandboxChange, swarmApplyPolicyChange, swarmWorkerThinkingChange, crewPickerChange } from "./actions/swarm.js";
import { clicks as routerClicks, submits as routerSubmits } from "./actions/router.js";
import { clicks as projectClicks, submits as projectSubmits } from "./actions/project.js";
import { clicks as canvasClicks, submits as canvasSubmits } from "./actions/canvas.js";
import { clicks as linksClicks, installLinkMenu } from "./actions/links.js";
import { clicks as compareStageClicks } from "./actions/compare.js";
import { clicks as composerClicks } from "./actions/composer.js";
import { clicks as commandCenterClicks, submits as commandCenterSubmits, openSessionThread } from "./actions/command-center.js";
import { clicks as floatWindowsClicks, submits as floatWindowsSubmits, closeFloatWindowSurface } from "./actions/float-windows.js";
import {
  topmostUnpinnedFloatWindow,
  unpinnedFloatWindows,
  anyFloatWindowOpen,
} from "./state.js";
import { initFloatGesture } from "./float-gesture.js";
import { setSwarmApprovalPolicy, isSwarmActive, cancelSwarm } from "./state/swarm.js";
import { isRouterActive, cancelRouter } from "./state/router.js";
import { isStreaming, streamFor, streamStop, cancelActiveRun, setBannerThreadOpener } from "./state/streaming.js";
import { fitTerminal } from "./terminal.js";
import { toggleDictation, voiceShortcutAvailable } from "./voice.js";
import { wirePressHold } from "./lib/press-hold.js";

export { resetBenchmarkEditorDirty };

const clicks = { ...shellClicks, ...sessionsClicks, ...benchRunsClicks, ...authoringClicks, ...pierTargetClicks, ...providersClicks, ...skillsClicks, ...mcpClicks, ...swarmClicks, ...routerClicks, ...projectClicks, ...commandCenterClicks, ...floatWindowsClicks, ...canvasClicks, ...composerClicks, ...linksClicks, ...compareStageClicks };
const submits = { ...canvasSubmits, ...shellSubmits, ...sessionsSubmits, ...benchRunsSubmits, ...authoringSubmits, ...pierTargetSubmits, ...providersSubmits, ...skillsSubmits, ...swarmSubmits, ...routerSubmits, ...projectSubmits, ...commandCenterSubmits, ...floatWindowsSubmits };

// The run-ended banner's "Open thread" click-through lands here: state/streaming.js
// owns when a banner is raised, the action layer owns what switching threads
// means, and this is the one seam between them (registered at boot, so a banner
// click never waits on a lazy load).
setBannerThreadOpener(openSessionThread);

// Debounced re-render of the sidebar on search typing. `state.search` stays
// live so the next render reads the latest value; only the DOM write is
// collapsed, so fast typing doesn't rebuild the whole sidebar per keystroke.
const renderSidebarDebounced = debounce(() => {
  renderSidebar();
  markRendered();
}, 120);

// Debounced message-content search. The sidebar filter matches title/metadata
// only; a query that finds no thread by name still deserves hits when the
// words were *said* . Results land in
// `state.messageHits` and render as an extra "Message matches" group under the
// thread list (routing-decision hits from the same response land in
// `state.messageSearchDecisions` and render as a "Decision matches" group —
// the #766 labeled `[Auto → <brain>]` shape). A stale in-flight response is
// dropped by comparing `state.messageSearchQuery` after the await, so fast
// typing can't overwrite newer results with older ones.
const messageSearchDebounced = debounce(async () => {
  const query = state.search.trim();
  if (!query) {
    state.messageHits = [];
    state.messageSearchDecisions = [];
    state.messageSearchQuery = "";
    state.messageSearching = false;
    renderSidebar();
    return;
  }
  state.messageSearching = true;
  renderSidebar();
  try {
    const { hits, decisions } = await searchMessages(query, 20);
    if (state.search.trim() !== query) return; // user typed on — drop stale
    state.messageHits = hits || [];
    state.messageSearchDecisions = decisions || [];
    state.messageSearchQuery = query;
  } catch {
    if (state.search.trim() !== query) return;
    state.messageHits = [];
    state.messageSearchDecisions = [];
    state.messageSearchQuery = query;
  } finally {
    if (state.search.trim() === query) {
      state.messageSearching = false;
      renderSidebar();
    }
  }
}, 250);

function scheduleMessageSearch() {
  if (!state.search.trim()) {
    // Clearing the box empties the results immediately (no 250ms ghost).
    state.messageHits = [];
    state.messageSearchDecisions = [];
    state.messageSearchQuery = "";
    state.messageSearching = false;
    messageSearchDebounced.cancel?.();
  }
  messageSearchDebounced();
}

// Modal backdrop dismiss. Close only on a click that starts AND ends on the
// backdrop (the <dialog> element itself). A bare `click` listener also fires
// for the synthetic event a native control emits when a dropdown/datalist
// dismisses over the dialog — its target resolves to the <dialog>, not the
// control — which dismissed rename/provider modals mid-edit. Tracking the
// mousedown origin means only a genuine backdrop press closes the modal.
let modalPointerDownOnBackdrop = false;

// The model picker's collapsible provider sections the operator had folded
// when a filter keystroke forced them open (the composer-filter input
// handler); restored — and this reset — when the filter clears.
let pickerFilterCollapsed = null;

modal.addEventListener("mousedown", (event) => {
  modalPointerDownOnBackdrop = event.target === modal;
});
modal.addEventListener("click", (event) => {
  if (event.target === modal && modalPointerDownOnBackdrop) closeModalGuarded();
  modalPointerDownOnBackdrop = false;
});
// Native <dialog> Escape fires a `cancel` event (intercept it, guard the dirty
// benchmark editor, then close — matching backdrop/× behavior).
modal.addEventListener("cancel", (event) => {
  event.preventDefault();
  closeModalGuarded();
});

// Right-click context menu, surfaced on any card that opts in via a
// data-context attribute. Thread cards, benchmark run cards, and benchmark
// definition cards each declare their own item set so right-click works
// consistently across every pane rather than only the thread rail. The menu
// itself is a single <div> appended to <body>, so it overlays above whichever
// pane was right-clicked.
document.addEventListener("contextmenu", (event) => {
  const card = event.target.closest("[data-context]");
  if (!card) return;
  // Don't open a custom menu over a form control or link — let the native menu
  // through so users can still copy/paste, open in new tab, etc.
  if (event.target.closest("input, textarea, select, a")) return;
  event.preventDefault();
  // R34: an inner wrapper whose item list is empty must not SHADOW an ancestor
  // that has items. The assistant message's feedback strip carries
  // data-context="message-feedback" (no items today) and overlays the
  // article — a right-click there silently opened nothing when the message
  // menu was one ancestor away. Innermost wins when it HAS items; otherwise
  // walk up to the nearest context-bearing ancestor that does.
  let host = card;
  let items = contextMenuItems(host.dataset.context, host.dataset);
  while (!items.length) {
    host = host.parentElement?.closest("[data-context]");
    if (!host) break;
    items = contextMenuItems(host.dataset.context, host.dataset);
  }
  if (!items.length) return;
  // Capture the triggering card so renderContextMenu can return focus to it on
  // close — a right-click doesn't move focus by itself, so without this the
  // menu closes and leaves keyboard users stranded. Read once at open; the
  // render function doesn't re-derive it. The card itself is a non-focusable
  // wrapper (e.g. the .thread-card div), so capture its first focusable
  // descendant (the row's button) for the restore — otherwise the close
  // focus() no-ops on the wrapper and the keyboard user lands on <body>.
  const trigger = host.querySelector("button, a[href], [tabindex]:not([tabindex='-1'])") || host;
  // Keyboard invocations (Shift+F10 / ContextMenu key) report pointerless
  // coordinates (0,0) — anchor those beside the focused element's rect so the
  // menu opens beside what it targets instead of the viewport corner. `detail`
  // cannot discriminate the two: a contextmenu event never carries a primary-
  // button click count, so a REAL right-click reports detail 0 as well, and
  // keying on it anchored every right-click to the stale focused element
  // instead of the cursor.
  let x = event.clientX;
  let y = event.clientY;
  if (event.clientX === 0 && event.clientY === 0) {
    const rect = (document.activeElement || trigger).getBoundingClientRect();
    x = rect.left;
    y = rect.bottom + 4;
  }
  state.contextMenu = { kind: host.dataset.context, x, y, items, trigger };
  renderContextMenu();
});

// Builds the menu items for a given card kind. Each item is either the literal
// "hr" (rendered as a separator) or an { action, label, dataset, danger }
// object. `dataset` becomes data-* attributes on the button so the click
// handlers (which read target.dataset.run/benchmark/session) work unchanged.
// Kept central because it spans every card kind — thread (sessions), run/
// definition (benchmarks), and skill (skills) — so it's inherently cross-domain.
function contextMenuItems(kind, ds) {
  if (kind === "thread") {
    const session = ds.session;
    if (!session) return [];
    // The one shared thread item list (see threadMenuItems in _internal.js) —
    // the right-click menu and the rail card kebab render the same union so
    // they can't drift (audit D9).
    return threadMenuItems(session);
  }
  if (kind === "archived-thread") {
    const session = ds.session;
    if (!session) return [];
    // Archive-modal rows: Restore/Open are the primary actions; permanent
    // delete lives here because the rail never shows archived threads (the
    // audit's D12 — an archived thread could never be permanently deleted
    // from the UI).
    return [
      { action: "unarchive-session", label: "Restore Thread", dataset: { session } },
      { action: "select-archived-session", label: "Open", dataset: { session } },
      "hr",
      { action: "delete-session", label: "Delete Permanently", dataset: { session }, danger: true },
    ];
  }
  if (kind === "message") {
    const idx = Number(ds.messageIndex);
    if (!Number.isInteger(idx)) return [];
    const message = messageAtIndex(idx);
    if (!message) return [];
    const role = String(message.role || "").toLowerCase();
    // Copy is the universal message action (audit D13 — messages had no
    // secondary actions beyond the inline Edit & resend); Edit & resend is a
    // user-message action and is gated like the inline button (hidden while a
    // run is active — an edit mid-gateway-run 409s).
    const items = [{ action: "copy-message", label: "Copy message", dataset: { messageIndex: idx } }];
    if (role === "user" && !isStreaming() && !state.oxloop) {
      items.push({ action: "edit-message", label: "Edit & resend", dataset: { messageIndex: idx } });
    }
    return items;
  }
  if (kind === "transcript") {
    // The transcript's own right-click menu: the detail sweep (expand/collapse
    // every keyed disclosure). A transcript-wide reading action belongs to the
    // transcript surface itself; the handlers no-op on an empty transcript, so
    // the menu is safe before the first message lands.
    return [
      { action: "transcript-expand-all", label: "Expand all details" },
      { action: "transcript-collapse-all", label: "Collapse all details" },
    ];
  }
  if (kind === "project-group") {
    const projectRoot = ds.projectRoot;
    if (!projectRoot) return [];
    // The one shared project item list (projectGroupMenuItems in
    // _internal.js) — every project-group menu surface renders this same
    // union so they can't drift (the D9 pattern, project domain).
    return projectGroupMenuItems(projectRoot);
  }
  if (kind === "benchmark-run") {
    const run = ds.run;
    if (!run) return [];
    // The one shared run item list (see benchmarkRunMenuItems in
    // _internal.js) — the right-click menu and the card kebab render the
    // same union so they can't drift (the D9 pattern, benchmark domain).
    return benchmarkRunMenuItems(run);
  }
  if (kind === "benchmark-definition") {
    const benchmark = ds.benchmark;
    if (!benchmark) return [];
    // The one shared definition item list — same contract as the run list.
    return benchmarkDefinitionMenuItems(benchmark);
  }
  if (kind === "skill") {
    const skill = ds.skill;
    if (!skill) return [];
    // The one shared skill item list (see skillMenuItems in _internal.js) —
    // scope-aware: only workspace-scope skills offer Edit/Delete, matching
    // the card's kebab (the D9 pattern, skill domain).
    return skillMenuItems(skill, ds.scope);
  }
  return [];
}

// Flush any pending draft write on unload so a quick app-close doesn't lose the
// last few keystrokes that haven't hit the 250ms window yet.
window.addEventListener("beforeunload", () => {
  persistDraftDebounced.flush();
});

// Terminal panel resize handle — drag to set --terminal-h. Bound once on
// pointerdown (delegated, since the handle is re-rendered by morphdom). The
// drag captures the pointer so movement outside the handle still tracks; on
// release we persist the height and refit xterm to the new cols/rows.
document.addEventListener("pointerdown", (event) => {
  const handle = event.target.closest("[data-action='terminal-resize']");
  if (!handle) return;
  event.preventDefault();
  // Drag mode: kill the shell's grid-row transition for the drag (same
  // contract as the sidebar/inspector handles — see panel-resize.js).
  document.documentElement.classList.add("panel-resizing", "panel-resizing-ns");
  handle.setPointerCapture(event.pointerId);
  const onMove = (e) => {
    // Panel height = distance from the drag point to the window bottom (the
    // panel sits above the footer). Clamp so it can't crush the chat pane or
    // itself. The reserved space must cover the footer, the chat header, AND
    // the composer at its max grown height — the old bare `200` magic number
    // didn't account for the footer or a grown composer, so dragging the
    // terminal to max on a short window with a multi-line draft clipped the
    // Send button off-screen and crushed the transcript to 0px.
    const footer = document.querySelector("#appFooter")?.offsetHeight || 0;
    const composer = document.querySelector(".composer")?.offsetHeight || COMPOSER_MAX_HEIGHT;
    const chatHeader = document.querySelector(".chat-header")?.offsetHeight || 50;
    const reserved = footer + composer + chatHeader + 16; // 16px margin floor
    const clamped = Math.max(80, Math.min(newH, window.innerHeight - reserved));
    document.documentElement.style.setProperty("--terminal-h", `${clamped}px`);
  };
  const onUp = () => {
    handle.removeEventListener("pointermove", onMove);
    handle.removeEventListener("pointerup", onUp);
    handle.removeEventListener("pointercancel", onUp);
    document.documentElement.classList.remove("panel-resizing", "panel-resizing-ns");
    // Persist + refit xterm to the new dimensions.
    const h = getComputedStyle(document.documentElement).getPropertyValue("--terminal-h").trim();
    if (h) localStorage.setItem("oxagent.terminalH", h);
    fitTerminal();
  };
  handle.addEventListener("pointermove", onMove);
  handle.addEventListener("pointerup", onUp);
  handle.addEventListener("pointercancel", onUp);
});

// Restore the persisted terminal height on load so a reopened panel keeps the
// user's chosen size across sessions.
(function restoreTerminalHeight() {
  const h = localStorage.getItem("oxagent.terminalH");
  if (h) document.documentElement.style.setProperty("--terminal-h", h);
})();

// Floating windows (Command Center, Context): drag (title bar) + resize
// (corner and, on surfaces that opt in, the right/bottom edges), shared by
// every floating surface. Delegated on pointerdown
// (the chrome is re-rendered by morphdom); the gesture applies compositor-only
// transform moves, coalesces writes to one per frame, defers renders until
// release, and persists settled geometry via setFloatWindowGeometry against
// the window's configured minimum size. Full contract in float-gesture.js.
initFloatGesture();

// Stacking: a pointerdown inside a floating window raises it above its
// siblings (the most recently touched window wins). The raise lives in state
// so it survives the morphdom re-render, unlike a bare inline-style bump.
// Gesture starts (drag/resize handles) are excluded here — a raise schedules a
// render whose state-derived geometry would clobber the live drag styles for a
// frame; the drag/resize commit raises instead (see float-gesture.js).
document.addEventListener("pointerdown", (event) => {
  if (event.target.closest?.("[data-float-drag], [data-float-resize]")) return;
  const win = event.target.closest?.(".float-window");
  if (win?.dataset?.floatWindow) raiseFloatWindow(win.dataset.floatWindow);
});

// The composer paints the draft twice — the textarea and the glyph mirror
// behind it — and a long draft scrolls inside the textarea. Scrolling the draft
// is the third way the mirror can fall behind, so it follows: capture-phase
// because `scroll` does not bubble, and delegated because morphdom can replace
// the textarea node between renders.
document.addEventListener("scroll", (event) => {
  const target = event.target;
  if (target instanceof HTMLTextAreaElement && target.dataset.input === "draft") {
    syncComposerHighlight(target);
  }
}, { capture: true });

// Whether the draft still carries the armed command at its head — the only
// condition under which the mode means anything. The command is what arming
// wrote, so the test is a prefix match on the same text.
function draftCarriesArmedCommand(mode, label, value) {
  const head = label ? `/${mode} ${label}` : `/${mode}`;
  return String(value ?? "").trimStart().toLowerCase().startsWith(head.toLowerCase());
}

// Manual composer resize (P2): the textarea carries `resize: vertical`, but
// the next input event or full render would overwrite the user's dragged
// height with the grow formula — the app "fighting" the user read as
// uncontrolled resizing. A pointerdown within the grip zone (bottom-right
// corner) latches the session as user-sized until the draft changes; both
// grow sites (input auto-grow here, restoreComposerGrow in render/chat.js)
// then leave the height alone.
const COMPOSER_GRIP_PX = 20;
document.addEventListener("pointerdown", (event) => {
  const target = event.target;
  if (!(target instanceof HTMLTextAreaElement) || target.dataset.input !== "draft") return;
  if (!state.selectedSessionId) return;
  const rect = target.getBoundingClientRect();
  if (!rect.width || !rect.height) return;
  const inGrip = event.clientX >= rect.right - COMPOSER_GRIP_PX
    && event.clientY >= rect.bottom - COMPOSER_GRIP_PX;
  if (inGrip) state.composerSizing = state.selectedSessionId;
}, true);
document.addEventListener("pointerup", () => {
  if (state.composerSizing !== state.selectedSessionId) {
    state.composerSizing = null;
    return;
  }
  // The drag ended: remember the dragged height for this session so renders
  // re-apply it instead of the grow formula.
  const ta = document.querySelector('textarea[data-input="draft"]');
  if (ta?.style.height) state.composerUserHeights.set(state.selectedSessionId, ta.style.height);
  state.composerSizing = null;
}, true);

// Click acknowledgment on the composer draft: while the field already holds
// focus its focus ring is steady, so clicking it again changed nothing on
// screen and read as an ignored click. Pulse the ring for a beat on each such
// click — a class on a timer, not animationend, so reduced motion and the
// animations-off stamp still flash the ring as a static state change.
const COMPOSER_CLICK_PULSE_MS = 260;
let composerClickPulseTimer = null;
document.addEventListener("pointerdown", (event) => {
  const target = event.target;
  if (!(target instanceof HTMLTextAreaElement) || target.dataset.input !== "draft") return;
  if (document.activeElement !== target || target.disabled) return;
  const field = target.closest(".composer-field");
  if (!field) return;
  clearTimeout(composerClickPulseTimer);
  composerClickPulseTimer = null;
  field.classList.remove("is-click-pulse");
  // A reflow restarts the animation when a click lands mid-pulse.
  void field.offsetWidth;
  field.classList.add("is-click-pulse");
  composerClickPulseTimer = setTimeout(() => {
    composerClickPulseTimer = null;
    field.classList.remove("is-click-pulse");
  }, COMPOSER_CLICK_PULSE_MS);
}, true);

document.addEventListener("input", (event) => {
  // Any edit inside the benchmark authoring form marks it dirty so the
  // discard guard (backdrop/×/Cancel/Escape) knows there's work to lose.
  if (event.target.closest('[data-form="benchmark"]')) markBenchmarkEditorDirty();
  // The Storage modal's destructive preview is a snapshot of the scope and
  // cutoff it was computed from, and the Purge button acts on that snapshot.
  // An edit invalidates the preview — the armed button must never outlive
  // the form it described (the operator's new cutoff would be silently
  // dropped and the purge would take the old one).
  if (event.target.closest?.('[data-form="storage-purge"]')) invalidateStoragePreview();
  // The task's OTHER rules (the ones the dropdown cannot show) live in the
  // Advanced JSON seam — so editing them changes what the verifier block
  // says about the task's grading. The note must follow WHILE the author
  // types, or the form lies about the task being graded right now. (A text
  // field commits on blur, which is too late for a live note.)
  if (event.target.name === "task-extra-rules") {
    const task = event.target.closest(".benchmark-task");
    const note = task?.querySelector("[data-grading-note]");
    if (!note) return;
    let keys = [];
    try {
      keys = Object.keys(JSON.parse(event.target.value || "{}"));
    } catch {
      // Half-typed JSON cannot name the rules — say what the selected rule
      // grades and nothing more.
      keys = [];
    }
    note.dataset.otherRules = keys.join(",");
    const rule = task.querySelector('[name="task-scoring"]')?.value || "";
    note.textContent = gradingTruth(rule, keys);
    const option = task.querySelector('[name="task-scoring"] option[value=""]');
    if (option) option.textContent = keys.length ? "Graded by other rules" : "None (manual review)";
  }
  // The project-memory editor's char counter + Clear state track the live
  // textarea (the over-cap warning must appear WHILE typing — the save
  // truncates server-side, so a stale counter hides silent data loss).
  if (event.target.classList?.contains("memory-editor")) {
    syncMemoryEditorLive(event.target);
  }
  if (event.target.dataset.input === "search") {
    state.search = event.target.value;
    renderSidebarDebounced();
    scheduleMessageSearch();
  }
  if (event.target.dataset.input === "archive-search") {
    state.archiveFilter = event.target.value;
    // Re-focus the input + restore the caret where the operator left it — the
    // modal re-render must not snap a mid-sentence edit to the end.
    const { selectionStart, selectionEnd } = event.target;
    archiveModal();
    const input = document.querySelector('[data-input="archive-search"]');
    if (input) {
      input.focus();
      input.setSelectionRange(selectionStart, selectionEnd);
    }
  }
  if (event.target.dataset.input === "composer-filter") {
    // Model-popover type-to-filter: hide non-matching items in place (no
    // re-render — a render would replace the focused input and drop the
    // caret). Matching is case-insensitive on the item's visible name. The
    // provider groups are collapsible <details> sections, so an active
    // filter forces every section open — a match inside a collapsed section
    // would be invisible — after remembering which ones the operator had
    // collapsed, and restores their fold when the filter clears. A section
    // with no visible member hides whole (its header lives inside it).
    const needle = event.target.value.trim().toLowerCase();
    const popover = event.target.closest(".composer-menu-popover");
    if (!popover) return;
    if (needle && !pickerFilterCollapsed) {
      pickerFilterCollapsed = new Set(
        [...popover.querySelectorAll("details.composer-menu-group:not([open])")]
          .map((section) => section.dataset.detailsKey)
          .filter(Boolean),
      );
    }
    for (const group of popover.querySelectorAll(".composer-menu-group")) {
      if (needle && group.matches("details")) group.open = true;
      let visible = 0;
      // Whole-row hiding: a model row is the pick button PLUS its favorite
      // pin — hiding only the item would orphan the pin beside it.
      for (const row of group.querySelectorAll(".composer-menu-row")) {
        const hit = !needle || row.textContent.toLowerCase().includes(needle);
        row.hidden = !hit;
        if (hit) visible += 1;
      }
      group.hidden = visible === 0;
    }
    if (!needle) {
      for (const section of popover.querySelectorAll("details.composer-menu-group")) {
        section.open = !pickerFilterCollapsed?.has(section.dataset.detailsKey);
      }
      pickerFilterCollapsed = null;
    }
  }
  if (event.target.dataset.input === "skills-search") {
    state.skillsSearch = event.target.value;
    requestRender();
    // Re-focus the input + move caret to end so typing isn't interrupted.
    const input = document.querySelector('[data-input="skills-search"]');
    if (input) {
      input.focus();
      input.setSelectionRange(input.value.length, input.value.length);
    }
  }
  if (event.target.dataset.input === "lab-search") {
    state.labSearch = event.target.value;
    requestRender();
    // Re-focus the input + move caret to end so typing isn't interrupted.
    const input = document.querySelector('[data-input="lab-search"]');
    if (input) {
      input.focus();
      input.setSelectionRange(input.value.length, input.value.length);
    }
  }
  if (event.target.dataset.input === "provider-base-url") scheduleModelDiscovery();
  // Custom accent color well (Settings → Appearance): `input` streams while the
  // native picker is dragged, so the re-theme is live. The click dispatcher also
  // resolves this action (the well wears data-action) — harmless, it re-applies
  // the same value and renders.
  if (event.target.dataset.action === "set-accent-custom") {
    clicks["set-accent-custom"]?.({ event, target: event.target });
  }
  // A pasted key (re)fires detection after the debounce — the key-required
  // presets refuse to probe keyless, so this is the auto-run trigger.
  if (event.target.dataset.input === "provider-api-key") {
    scheduleModelDiscovery(event.target.closest("form")?.dataset?.form === "connection" ? "connection" : "provider");
  }
  // Picking a discovered model prefills the (empty) context-window field from
  // the provider-reported value — never overwriting an operator-entered number.
  if (event.target.dataset.input === "provider-model") {
    const form = document.querySelector('[data-form="provider"]');
    if (form) prefillContextWindow(form);
  }
  if (event.target.dataset.input === "benchmark-name") {
    const id = document.querySelector('[data-input="benchmark-id"]');
    if (id && !id.dataset.edited) id.value = slug(event.target.value);
  }
  if (event.target.dataset.input === "benchmark-id") event.target.dataset.edited = "true";
  if (event.target.dataset.input === "draft" && state.selectedSessionId) {
    state.drafts[state.selectedSessionId] = event.target.value;
    persistDraftDebounced();
    // Typing ends a manual-resize memory: the composer returns to auto-grow.
    state.composerUserHeights?.delete(state.selectedSessionId);
    // Flip the Send/Queue/Steer buttons in place: the draft changed but the
    // render-relevant state didn't, and re-rendering per keystroke would
    // reflow the transcript + replace the focused textarea (caret loss).
    syncComposerSendState();
    // Auto-grow: reset height then cap at ~8 lines so long drafts scroll
    // inside the textarea instead of pushing the composer endlessly down.
    const ta = event.target;
    ta.style.height = "auto";
    ta.style.height = Math.min(ta.scrollHeight, COMPOSER_MAX_HEIGHT) + "px";
    // The composer paints the draft twice (real textarea + the glyph mirror
    // behind it), so the mirror repaints with the keystroke that changed it.
    syncComposerHighlight(ta);
    // Slash-command autocomplete: open or re-filter when the caret sits in a
    // live `/token` (anywhere in the draft, word-boundary anchored — the same
    // trigger the `@` and `#` listboxes use); close otherwise. Runs on every
    // keystroke but only repaints its own dropdown (not the transcript), so the
    // caret is safe. While a compose mode owns the draft, the text is a command
    // argument — an argument that starts with "/" (a goal like "/normalize
    // imports") must not reopen the command palette, so every draft-triggered
    // dropdown stays closed.
    // A compose mode is only meaningful while the draft still carries its
    // command at the head — that is what it holds the palette closed for. A
    // stale mode is poison here: the palette below opens only when NOT
    // composing, so a mode left armed by a draft that does not carry its
    // command would shut the slash palette for every later keystroke — a skill
    // could not be invoked again in that session without Esc.
    let composing = getComposingSlashCommand(state.selectedSessionId);
    if (composing && !draftCarriesArmedCommand(composing, getComposingSlashLabel(state.selectedSessionId), ta.value)) {
      setComposingSlashCommand(null);
      composing = null;
    }
    if (!composing) {
      openSlashAutocomplete(ta);
    } else {
      closeSlashAutocomplete();
    }
    // @-file-mention autocomplete: open when the caret sits in a live `@token`
    // (anywhere in the draft, word-boundary anchored). Mutually exclusive with
    // the slash dropdown — a draft can only be in one trigger state at a time.
    const mentionToken = !composing && mentionQueryForDraft(ta.value, ta.selectionStart);
    if (mentionToken) {
      closeSlashAutocomplete();
      closeDraftAutocomplete();
      openFileMentionAutocomplete(ta);
    } else if (!slashAutocompleteOpen()) {
      closeFileMentionAutocomplete();
    }
    // Prompt-draft autocomplete: same contract with a `#token` trigger —
    // accepting a draft replaces the token with the saved body. Mutually
    // exclusive with the other two dropdowns.
    const draftToken = !composing && draftQueryForDraft(ta.value, ta.selectionStart);
    if (draftToken && !mentionToken) {
      closeSlashAutocomplete();
      closeFileMentionAutocomplete();
      openDraftAutocomplete(ta);
    } else {
      closeDraftAutocomplete();
    }
  }
  // Drafts modal: the filter input re-renders only the list portion (an
  // in-place innerHTML swap — the input keeps focus). No-op when the modal
  // isn't open (renderPromptDraftList guards on #promptDraftList).
  if (event.target.dataset.input === "prompt-draft-filter") {
    setPromptDraftFilter(event.target.value);
  }
  // New Project modal: typing a new-folder name live-updates the resolved path
  // preview. The modal's working state lives in actions/sessions.js; we poke
  // it directly via the exported setter so the input keeps focus across the
  // re-paint (the modal re-renders to show the new resolved path).
  if (event.target.dataset.input === "project-new-name") {
    setProjectModalField("newFolderName", event.target.value);
  }
  if (event.target.dataset.input === "project-title") {
    setProjectModalField("title", event.target.value);
  }
  // Wizard launch settings: live state only, no re-render (the input keeps
  // focus). Clamped to valid ranges on change below; here we just mirror.
  if (event.target.dataset.input === "wizard-temperature") {
    state.runWizardTemperature = Number(event.target.value) || 0;
  }
  if (event.target.dataset.input === "wizard-reasoning") {
    state.runWizardReasoning = event.target.value || null;
  }
  // The run's own name: the word every surface that shows a run reads first.
  if (event.target.dataset.input === "wizard-run-name") {
    state.runWizardRunName = event.target.value || "";
  }
  if (event.target.dataset.input === "wizard-max-turns") {
    const n = Number(event.target.value);
    state.runWizardMaxTurns = Number.isFinite(n) && n >= 1 ? Math.floor(n) : null;
  }
  if (event.target.dataset.input === "wizard-samples") {
    const n = Number(event.target.value);
    state.runWizardSamples = Number.isFinite(n) && n >= 1 ? Math.floor(n) : 1;
  }
  if (event.target.dataset.input === "wizard-cell-concurrency") {
    const n = Number(event.target.value);
    // 1–4: the ceiling the gateway enforces. A blank or out-of-range value
    // falls back to null, which launches with the definition/gateway default.
    state.runWizardCellConcurrency = Number.isFinite(n) && n >= 1 ? Math.min(4, Math.floor(n)) : null;
  }
  // The folded dials' summary states the ACTIVE values — kept truthful in
  // place (a text node, no re-render, focus survives).
  if (event.target.dataset.input?.startsWith("wizard-") && event.target.dataset.input !== "wizard-run-name") {
    refreshWizardMoreSummary();
  }
  // Temperature pill: while dragging, update the readout in place (no
  // re-render — the slider keeps focus and the PATCH fires on release).
  if (event.target.dataset.action === "set-temperature-pill") {
    const readout = event.target.closest(".temp-pill-popover")?.querySelector(".temp-pill-value");
    if (readout) readout.textContent = String(Number(event.target.value));
  }
  // Feedback note: typing after a save clears the inline saved marker in
  // place — one class removal, no re-render (the transcript may be mid-stream
  // and a full pass per keystroke is pure churn).
  if (event.target.matches?.('input[data-action="feedback-note"]')) {
    const messageId = event.target.dataset.messageId;
    const key = `${state.selectedSessionId}:${messageId}`;
    if (messageId && state.feedbackNoteSaved?.[key]) {
      delete state.feedbackNoteSaved[key];
      event.target.classList.remove("feedback-note-saved");
    }
  }
});

document.addEventListener("change", (event) => {
  // Change-committed controls (markup: data-commit="change") route through the
  // clicks map HERE, and the click dispatcher deliberately skips them. A native
  // <select> only reports the operator's pick as `change`; dispatching on the
  // click that opens the menu would fire the handler with the previous value and
  // leave the new one unhandled — the dial reads the pick while the surface it
  // drives never moves.
  if (event.target.dataset.commit === "change") {
    clicks[event.target.dataset.action]?.({ event, target: event.target });
  }
  // Checkboxes/selects inside the benchmark form also mark it dirty.
  if (event.target.closest('[data-form="benchmark"]')) markBenchmarkEditorDirty();
  // The Storage modal's scope select is an edit too: switching it changes
  // what the purge would take, so the preview (and its armed button) goes.
  if (event.target.closest?.('[data-form="storage-purge"]')) invalidateStoragePreview();
  if (event.target.dataset.action === "select-agent" && state.selectedSessionId) {
    const id = encodeURIComponent(state.selectedSessionId);
    // Auto remains available as an explicit choice, but a real provider is
    // remembered so the next project starts on the last provider instead of
    // silently routing through an unavailable local endpoint.
    rememberAgentSelection(event.target.value);
    // The session's agent_id is persisted in metadata; reload the session list
    // so the header dropdown reflects the new selection without a full refresh.
    mutate(
      () => gateway(`/api/v1/sessions/${id}/agent`, { method: "PATCH", body: { agent_id: event.target.value || null } }),
      async () => {
        await loadCore();
        // The meter's denominator is the picked model's window — re-resolve it
        // so the badge never quotes the previous model's capacity.
        await noteContextModelChanged(state.selectedSessionId);
        requestRender();
        markRendered();
      },
    );
  }
  if (event.target.dataset.action === "provider-preset") applyProviderPreset(event.target.value, event.target.dataset.formType === "connection" ? "connection" : "provider");
  if (event.target.dataset.action === "fill-system-prompt-preset") {
    clicks["fill-system-prompt-preset"]?.({ target: event.target });
  }
  if (event.target.dataset.action === "swarm-approval-policy") setSwarmApprovalPolicy(event.target.value, state.selectedSessionId);
  if (event.target.dataset.action === "swarm-child-sandbox") swarmChildSandboxChange(event.target);
  if (event.target.dataset.action === "swarm-apply-policy") swarmApplyPolicyChange(event.target);
  if (event.target.dataset.action === "swarm-worker-thinking") swarmWorkerThinkingChange(event.target);
  if (event.target.dataset.action === "crew-picker") crewPickerChange(event.target);
  // Session-settings number inputs + selects fire on change (blur/enter/choose),
  // not click — route them through the same clicks handler the buttons use.
  // Without the select branch, choosing a new option in an approval-policy/
  // sandbox/recovery select saved nothing (the old value round-tripped).
  if (
    event.target.dataset.action === "set-session-setting"
    && (event.target.dataset.input === "number" || event.target.dataset.input === "select")
  ) {
    clicks["set-session-setting"]?.({ target: event.target });
  }
  // The global persona pin (Settings → Basic) commits on pick (change),
  // like the settings selects — without this branch the choice round-trips.
  if (event.target.dataset.action === "set-persona") {
    clicks["set-persona"]?.({ target: event.target });
  }
  // Message-feedback notes save on blur/Enter (change), like the session
  // settings selects — the input lives in the transcript, not a form, so
  // there is no submit to ride.
  if (event.target.dataset.action === "feedback-note") {
    clicks["feedback-note"]?.({ event, target: event.target, sessionId: "" });
  }
  // Temperature pill slider commits on release (change), not per tick.
  if (event.target.dataset.action === "set-temperature-pill") {
    clicks["set-temperature-pill"]?.({ target: event.target });
  }
  // Failover-roster adder commits on pick (change), like the settings selects.
  if (event.target.dataset.action === "add-roster-entry") {
    clicks["add-roster-entry"]?.({ target: event.target });
  }
  // External-target editor: copying a working target's args into the form is a
  // pick (change), not a click — it seeds the fields the operator then edits.
  if (event.target.dataset.action === "pier-copy-from") {
    clicks["pier-copy-from"]?.({ target: event.target });
  }
  // Auto settings: live-update the engine description text under the select
  // without a re-render (the modal is a static form; we just swap the
  // description node's textContent so the select keeps focus).
  if (event.target.dataset.action === "auto-engine-change") {
    const desc = document.querySelector("[data-auto-engine-desc]");
    if (desc) desc.textContent = engineDescription(event.target.value);
  }
  if (event.target.name === "task-scoring") {
    const task = event.target.closest(".benchmark-task");
    const rule = event.target.value;
    // Visibility is data-driven: each scoring-detail names the value shapes
    // it serves, and the selected option carries the rule's shape — so a rule
    // the catalog added gets its own control without the handler knowing
    // anything about that rule.
    const shape = event.target.selectedOptions?.[0]?.dataset.valueType || "";
    task.querySelectorAll(".scoring-detail").forEach((el) => {
      const types = (el.dataset.valueTypes || "").split(",").filter(Boolean);
      el.style.display = types.includes(shape) ? "block" : "none";
    });
    // The value control asks for what the SELECTED rule grades, so the label
    // follows the rule ("Tools that must be called" for a tool gate, "Text
    // the response must contain" for a text rule).
    const valueLabel = RULE_VALUE_LABELS[rule] || "Expected value";
    task.querySelectorAll("[data-value-label]").forEach((el) => {
      el.textContent = valueLabel;
    });
    const note = task.querySelector("[data-grading-note]");
    if (note) {
      // The note describes the task's WHOLE contract: the selected rule and
      // the rules the dropdown cannot show (carried on the note's data
      // attribute, so a rule switch never hides them).
      const otherRules = (note.dataset.otherRules || "").split(",").filter(Boolean);
      note.textContent = gradingTruth(rule, otherRules);
    }
    const verifyNote = task.querySelector("[data-verify-note]");
    if (verifyNote) verifyNote.textContent = verificationNote(rule);
    updateVerifierWarn(task);
  }
  // The expected_output ↔ verification-command coupling warns live: the rule
  // grades a command's stdout, so a command-less task can never pass.
  if (event.target.name === "task-verify-args" || event.target.name === "task-verify-program") {
    updateVerifierWarn(event.target.closest(".benchmark-task"));
  }
  // Toggling the fixture kind enables/disables the fixture_ref input — only a
  // workspace fixture needs a directory path; inline tasks run prompt-only.
  if (event.target.name === "task-fixture-kind") {
    const task = event.target.closest(".benchmark-task");
    const ref = task.querySelector('[name="task-fixture-ref"]');
    const workspace = event.target.value === "workspace";
    if (ref) ref.disabled = !workspace;
    // The scaffold picker and its materialize button belong to a workspace
    // fixture: an inline task has no directory to point at.
    const scaffold = task.querySelector('[name="task-fixture-scaffold"]');
    if (scaffold) scaffold.disabled = !workspace;
    syncFixtureMaterialize(task);
  }
  // Picking a scaffold names what Materialize will write.
  if (event.target.name === "task-fixture-scaffold") {
    syncFixtureMaterialize(event.target.closest(".benchmark-task"));
  }
  // The capabilities block is collapsed, so its summary line is how the author
  // reads the selection: it counts the checked chips as they change.
  if (event.target.name === "task-tools" || event.target.name === "task-skills") {
    const task = event.target.closest(".benchmark-task");
    const count = task?.querySelector("[data-capabilities-count]");
    if (count) {
      const tools = task.querySelectorAll('[name="task-tools"]:checked').length;
      const skills = task.querySelectorAll('[name="task-skills"]:checked').length;
      count.textContent = capabilitiesSummary(tools, skills);
    }
  }
  // On blur/commit, clamp the wizard launch settings back into valid ranges
  // and mirror them into state. The input's min/max attributes don't enforce
  // on typed entry, so a value like "5" or "-1" is normalized here rather
  // than rejected mid-edit.
  if (event.target.dataset.input === "wizard-temperature") {
    const clamped = Math.min(2, Math.max(0, Number(event.target.value) || 0));
    event.target.value = String(clamped);
    state.runWizardTemperature = clamped;
  }
  if (event.target.dataset.input === "wizard-max-turns") {
    const raw = Number(event.target.value);
    if (!Number.isFinite(raw) || raw < 1) {
      // Empty or invalid → clear back to "use task default".
      event.target.value = "";
      state.runWizardMaxTurns = null;
    } else {
      const clamped = Math.floor(raw);
      event.target.value = String(clamped);
      state.runWizardMaxTurns = clamped;
    }
  }
  if (event.target.dataset.input === "wizard-samples") {
    const clamped = Math.max(1, Math.floor(Number(event.target.value) || 1));
    event.target.value = String(clamped);
    state.runWizardSamples = clamped;
  }
  if (event.target.dataset.input === "wizard-cell-concurrency") {
    // 1–4, or blank. Blank is a real answer — "take the definition's default,
    // else the gateway setting" — so it clears to null rather than clamping to
    // 1, which would pin this run to sequential execution.
    const raw = Number(event.target.value);
    const clamped = Number.isFinite(raw) && raw >= 1 ? Math.min(4, Math.floor(raw)) : null;
    event.target.value = clamped == null ? "" : String(clamped);
    state.runWizardCellConcurrency = clamped;
  }
  // The clamp may differ from what the operator typed — the summary line
  // states the settled value, not the keystroke.
  if (event.target.dataset.input?.startsWith("wizard-") && event.target.dataset.input !== "wizard-run-name") {
    refreshWizardMoreSummary();
  }
});

// Arm the composer's compose mode for a slash command argument.
//
// The command is written INTO the draft (`/goal `, or `/skill <name> ` when a
// skill row armed it), not parked in a chip beside the input: the composer
// mirror then draws the command exactly as it draws one the operator typed —
// glyph, ink and all, in line with the rest of the text — so every command
// reads the same whether it was typed, tab-completed or picked from the popup.
// What the mode still owns is the behaviour around that text: it keeps the
// slash palette closed (so an argument starting with "/" — a goal like
// "/normalize imports" — can't reopen it) and it names the command in the
// placeholder.
//
// Arming only ever happens when the command IS the whole draft (see
// `slashCommandIsWholeDraft`) precisely because this rewrites the draft; a
// mid-draft pick completes inline instead, leaving the operator's prose alone.
function armComposingCommand(mode, label = null) {
  if (!mode || !state.selectedSessionId) return false;
  setComposingSlashCommand(mode, undefined, label);
  const command = label ? `/${mode} ${label} ` : `/${mode} `;
  state.editingMessageIndex = null;
  state.drafts[state.selectedSessionId] = command;
  localStorage.setItem("oxagent.drafts", JSON.stringify(state.drafts));
  const ta = document.querySelector('textarea[data-input="draft"]');
  if (ta) {
    ta.value = command;
    ta.setSelectionRange(command.length, command.length);
  }
  closeSlashAutocomplete();
  closeFileMentionAutocomplete();
  closeDraftAutocomplete();
  renderChat();
  requestAnimationFrame(() => document.querySelector('textarea[data-input="draft"]')?.focus());
  return true;
}

// The zoom key faces. A US layout reaches "=" and "-" unshifted and "+"/"_"
// shifted; the numpad reports Add/Subtract. Every face spells one of the two
// gestures, so the binding survives the modifier the operator happens to hold.
const ZOOM_KEYS = {
  "=": "up", "+": "up", Add: "up",
  "-": "down", "_": "down", Subtract: "down",
  "0": "reset",
};

document.addEventListener("keydown", (event) => {

  // ⌥V toggles voice dictation — the keyboard path to the composer mic (the
  // a11y case is keyboard-first). ⌥V types a character into text fields when
  // unhandled, so the binding claims the key only where the mic exists: a
  // desktop build, or the browser build's speech engine, with the chat
  // composer mounted.
  if (event.altKey && !event.metaKey && !event.ctrlKey && !event.shiftKey && event.code === "KeyV") {
    if (voiceShortcutAvailable() && document.querySelector('textarea[data-input="draft"]')) {
      event.preventDefault();
      void toggleDictation();
      return;
    }
  }
  if ((event.metaKey || event.ctrlKey) && event.key === "Enter" && event.target.closest('[data-form="send-message"]')) {
    event.preventDefault();
    // Mid-run, ⌘Enter is the keyboard path to Steer — the form's submit
    // interrupts the run and queues the draft, so Enter could never say
    // something WITHOUT killing the run. The routing
    // mirrors the on-screen Steer button: a desktop-owned stream re-queues
    // the draft as priority steer; an attached gateway run injects it at the
    // next boundary. Idle, ⌘Enter stays a plain send. The steer actions
    // no-op on an empty draft, so "and a draft exists" rides their guards.
    if (isStreaming()) {
      clicks["steer-message"]();
    } else if (state.oxloop) {
      clicks["steer-active-run"]({ sessionId: state.selectedSessionId });
    } else {
      event.target.closest("form").requestSubmit();
    }
  }
  // Enter in the Crew name field saves the Crew. The field sits inside the
  // swarm-settings form, so the implicit submit would run that form's save
  // path — which ends in closeModal() — and close the modal without saving
  // the Crew.
  if (event.key === "Enter" && event.target?.name === "crew_name") {
    event.preventDefault();
    const saveButton = event.target.closest('[data-form="swarm-settings"]')?.querySelector('[data-action="crew-save"]');
    if (saveButton) clicks["crew-save"]({ target: saveButton });
    return;
  }
  // Esc in the thread search clears the query and its live results, leaves
  // the field, and hands focus back to the composer draft — the transcript is
  // where the operator came from. The reverse of ⌘K (which focuses the field):
  // one Esc un-does the whole detour, whether or not a query was typed.
  if (event.key === "Escape" && !modal.open && !event.defaultPrevented
      && event.target?.dataset?.input === "search") {
    event.preventDefault();
    const hadQuery = !!state.search.trim();
    state.search = "";
    state.messageHits = [];
    state.messageSearchDecisions = [];
    state.messageSearchQuery = "";
    state.messageSearching = false;
    renderSidebar();
    event.target.blur();
    if (hadQuery) document.querySelector('textarea[data-input="draft"]')?.focus();
    return;
  }
  // Overflow + context-menu keyboard navigation (WAI-ARIA menu pattern): with
  // a menu open, ArrowDown/ArrowUp move focus between items (wrapping at the
  // ends) and Home/End jump to the first/last. Scoped to the trigger or an
  // item — arrows keep their normal meaning anywhere else (composer textarea,
  // modal fields, page scroll). The right-click context menu joins the
  // overflow menus: its items are button[role="menuitem"], the overflow
  // menus' are [data-menu-item]. Fold-out group summaries carry
  // role="menuitem" so they join the walk (Enter toggles the fold natively);
  // leaves inside a CLOSED group are display:none — skipped so focus never
  // lands on an invisible item and silently sticks.
  if (state.menuOpen || state.cardMenu || state.contextMenu) {
    if (event.key === "ArrowDown" || event.key === "ArrowUp" || event.key === "Home" || event.key === "End") {
      const menu = document.querySelector(".overflow-menu[data-menu], #threadContextMenu");
      const active = document.activeElement;
      if (menu && (menu.contains(active) || menu.closest(".menu-wrap")?.contains(active))) {
        const walkable = (el) => {
          const fold = el.closest("details.menu-group");
          return !fold || fold.open;
        };
        const items = [...menu.querySelectorAll('[data-menu-item], [role="menuitem"]')].filter(walkable);
        if (items.length) {
          const idx = items.indexOf(active);
          let next;
          if (event.key === "Home") next = items[0];
          else if (event.key === "End") next = items[items.length - 1];
          else {
            const step = event.key === "ArrowDown" ? 1 : -1;
            next = items[(idx + step + items.length) % items.length];
          }
          event.preventDefault();
          next.focus();
          return;
        }
      }
    }
  }
  // Enter to send, Shift+Enter for newline — the expected desktop chat
  // convention. Only fires inside the message composer textarea, so other
  // Enter-driven forms (modals, search) keep their own behavior. Cmd/Ctrl+Enter
  // above remains as a secondary binding.
  // The isComposing guard is critical for IME users (CJK input): the Enter that
  // confirms an IME candidate must commit the character, not submit the message.
  // Without this, every pinyin/kanji confirmation sends a partial message.
  // When the slash-command autocomplete is open, Enter completes the highlighted
  // command instead of sending — same for Tab — so selecting `/status` doesn't
  // fire a bare `/status ` message prematurely. EXCEPTION: when the draft
  // already equals the highlighted command (the operator typed it out fully),
  // Enter SENDS the bare command instead of "completing" it with a trailing
  // space — that keystroke otherwise looks swallowed and the command never
  // runs unless the operator discovers Esc first (e2e audit F3).
  if (slashAutocompleteOpen()
      && event.target.matches?.('textarea[data-input="draft"]')
      && (event.key === "Enter" || event.key === "Tab")
      && !event.shiftKey && !event.metaKey && !event.ctrlKey && !event.altKey && !event.isComposing) {
    // Enter on an argument command's row arms the compose mode — the command is
    // written into the draft, so an armed command draws exactly like a typed
    // one. Arming REWRITES the draft, so it only happens when the command IS
    // the whole draft; mid-draft (a sentence with a `/token` in it) the row
    // completes inline instead and the prose survives. Tab always completes
    // inline. Without a session there is nothing to key the mode onto, so the
    // arm falls back to the plain completion.
    const row = event.key === "Enter" ? activeSlashRow() : null;
    const arm = row && slashCommandIsWholeDraft(event.target) ? slashArmForRow(row) : null;
    if (arm && armComposingCommand(arm.mode, arm.label)) {
      event.preventDefault();
      return;
    }
    if (event.key === "Enter" && slashDraftIsComplete(event.target)) {
      // Close the dropdown and fall through to the send binding below — the
      // Enter there submits the form with the draft as typed.
      closeSlashAutocomplete();
    } else {
      event.preventDefault();
      acceptSlashCompletion();
      return;
    }
  }
  // Slash-autocomplete keyboard navigation: ArrowUp/Down move the highlight
  // (wrapping), Esc dismisses. Scoped to the composer textarea while the
  // dropdown is open; Esc here closes the dropdown only (the broader Escape
  // layer-peel below still handles menus/runs).
  if (slashAutocompleteOpen() && event.target.matches?.('textarea[data-input="draft"]')) {
    if (event.key === "ArrowDown") { event.preventDefault(); moveSlashActive(1); return; }
    if (event.key === "ArrowUp") { event.preventDefault(); moveSlashActive(-1); return; }
    if (event.key === "Escape") { event.preventDefault(); closeSlashAutocomplete(); return; }
  }
  // Esc while a compose mode owns the draft disarms it (the chip's × is the
  // pointer equivalent). The typed text stays as a plain draft — never
  // destroyed, it just stops being a command argument. preventDefault keeps
  // main.js's global Escape-to-stop (defaultPrevented-guarded) from also
  // firing beneath this.
  if (event.key === "Escape" && !event.defaultPrevented
      && getComposingSlashCommand(state.selectedSessionId)
      && event.target.matches?.('textarea[data-input="draft"]')) {
    event.preventDefault();
    setComposingSlashCommand(null);
    renderChat();
    return;
  }
  // @-mention listbox: same keyboard contract as the slash dropdown —
  // Enter/Tab accept the highlighted file (not send), arrows navigate, Esc
  // dismisses. The isComposing guard mirrors the send path for IME users.
  if (fileMentionAutocompleteOpen()
      && event.target.matches?.('textarea[data-input="draft"]')
      && (event.key === "Enter" || event.key === "Tab")
      && !event.shiftKey && !event.metaKey && !event.ctrlKey && !event.altKey && !event.isComposing) {
    event.preventDefault();
    acceptFileMention();
    return;
  }
  if (fileMentionAutocompleteOpen() && event.target.matches?.('textarea[data-input="draft"]')) {
    if (event.key === "ArrowDown") { event.preventDefault(); moveFileMentionActive(1); return; }
    if (event.key === "ArrowUp") { event.preventDefault(); moveFileMentionActive(-1); return; }
    if (event.key === "Escape") { event.preventDefault(); closeFileMentionAutocomplete(); return; }
  }
  // Prompt-draft listbox: the same keyboard contract — Enter/Tab accept the
  // highlighted draft (not send), arrows navigate, Esc dismisses.
  if (draftAutocompleteOpen()
      && event.target.matches?.('textarea[data-input="draft"]')
      && (event.key === "Enter" || event.key === "Tab")
      && !event.shiftKey && !event.metaKey && !event.ctrlKey && !event.altKey && !event.isComposing) {
    event.preventDefault();
    acceptDraftCompletion();
    return;
  }
  if (draftAutocompleteOpen() && event.target.matches?.('textarea[data-input="draft"]')) {
    if (event.key === "ArrowDown") { event.preventDefault(); moveDraftActive(1); return; }
    if (event.key === "ArrowUp") { event.preventDefault(); moveDraftActive(-1); return; }
    if (event.key === "Escape") { event.preventDefault(); closeDraftAutocomplete(); return; }
  }
  if (event.key === "Enter" && !event.shiftKey && !event.metaKey && !event.ctrlKey && !event.altKey && !event.isComposing
      && event.target.matches?.('textarea[data-input="draft"]')) {
    event.preventDefault();
    event.target.closest("form")?.requestSubmit();
  }
  // Enter in a message-feedback note saves it via the same handler the change
  // (blur) path uses — WITHOUT blurring. Deliberately dropping focus invited
  // the "did that save?" second Enter and its duplicate save; keeping the
  // caret in the field means consecutive edits need no re-click, and the
  // handler's unchanged-value guard makes any follow-up blur/change a no-op.
  if (event.key === "Enter" && !event.shiftKey && !event.metaKey && !event.ctrlKey && !event.altKey && !event.isComposing
      && event.target.matches?.('input[data-action="feedback-note"]')) {
    event.preventDefault();
    clicks["feedback-note"]?.({ event, target: event.target, sessionId: "" });
  }
  // Escape collapses open overlays smallest-surface-first: the card menu, the
  // header menu, then the context menu. The left nav rail is docked (not an
  // overlay), so it is NOT dismissed by Escape — collapse it via the sidebar
  // header's collapse button (or the rail's expand toggle). One press closes one layer so a user who layered
  // overlays can peel them back incrementally. A native <dialog> modal is
  // always the topmost layer: when one is open, the dialog's own `cancel`
  // listener handles Escape and the overlays beneath are untouched.
  //
  // When a run is active (streaming, swarm, or router) and no overlay is open,
  // Escape interrupts it — the terminal-coding-agent convention advertised in
  // the composer hint ("esc to interrupt"). It mirrors clicking the Stop button.
  if (event.key === "Escape") {
    if (modal.open) return;
    // Clear the focused filter before peeling overlays: if the operator is
    // focused in a filter input with an active query, Esc clears it (the
    // common convention) rather than interrupting a run or closing a menu they
    // aren't looking at. Every non-modal filter joins the rail search (cycle
    // 66); the archive filter lives in a modal, where Esc closes the modal.
    const focusedFilter = document.activeElement?.dataset?.input;
    if (focusedFilter === "search" && state.search) {
      state.search = "";
      state.messageHits = [];
      state.messageSearchDecisions = [];
      state.messageSearchQuery = "";
      state.messageSearching = false;
      requestRender();
      return;
    }
    if (focusedFilter === "skills-search" && state.skillsSearch) {
      state.skillsSearch = "";
      requestRender();
      return;
    }
    if (focusedFilter === "lab-search" && state.labSearch) {
      state.labSearch = "";
      requestRender();
      return;
    }
    if (state.cardMenu) {
      const closingTrigger = overflowMenuTriggerSelector();
      state.cardMenu = null;
      renderChat();
      renderSidebar();
      if (closingTrigger) restoreOverflowMenuFocus(closingTrigger);
      return;
    }
    if (state.menuOpen) {
      const closingTrigger = overflowMenuTriggerSelector();
      state.menuOpen = false;
      requestRender();
      if (closingTrigger) restoreOverflowMenuFocus(closingTrigger);
      return;
    }
    if (state.contextMenu) { state.contextMenu = null; renderContextMenu(); return; }
    // Floating windows peel before run-interrupt, topmost first — a single Esc
    // can't close a window AND interrupt a run in the same press. Pinned
    // windows stay put (they're deliberately overlayed); preventDefault keeps
    // main.js's global Escape-to-stop from also firing beneath this peel.
    const floatWindowId = topmostUnpinnedFloatWindow();
    if (floatWindowId) {
      event.preventDefault();
      closeFloatWindowSurface(floatWindowId);
      return;
    }
    // Don't hijack a run-interrupt from an editable field. The composer stays
    // editable mid-stream (so the user can draft a queued follow-up), and the
    // global stop in main.js already guards this exact case — without the same
    // guard here, a single Esc to cancel an IME candidate or clear a draft
    // silently stopped the whole run. Overlays above have already been peeled;
    // the search-clear branch (the one deliberate exception) returned earlier.
    const editTag = document.activeElement?.tagName;
    if (editTag === "INPUT" || editTag === "TEXTAREA" || editTag === "SELECT") return;
    const sid = state.selectedSessionId;
    if (sid) {
      if (isStreaming(sid)) { void streamStop(sid); return; }
      // A gateway-driven run (survived a reload / desktop restart) has no
      // client stream to stop — cancel it via the oxloop endpoint, mirroring
      // the Stop button. Without this the "esc to interrupt" hint promises a
      // shortcut that silently does nothing for background runs.
      if (state.oxloop) { void cancelActiveRun(); return; }
      if (isSwarmActive(sid)) { void cancelSwarm(); return; }
      if (isRouterActive(sid)) { void cancelRouter(); return; }
    }
  }

  // Activate keyboard-focusable controls (tabindex="0" with a data-action, e.g.
  // the analytics explorer rows) on Enter or Space. Mirrors the delegated click
  // handler below so keyboard and mouse users hit the same dispatch path.
  if ((event.key === "Enter" || event.key === " ") && !event.shiftKey && !event.metaKey && !event.ctrlKey && !event.altKey) {
    const target = event.target.closest("[data-action]");
    if (target && target.dataset.action && target.tabIndex === 0) {
      event.preventDefault();
      target.click();
    }
  }

  // ── Global shortcuts ────────────────────────────────────────────────────
  // Skip when the user is typing in a text field, unless a modifier is held —
  // the modifier bindings (search/new-thread/sidebar) are app-level and must
  // work even while a textarea is focused.
  const mod = event.metaKey || event.ctrlKey;
  const typing = /^(INPUT|TEXTAREA|SELECT)$/.test(event.target.tagName) || event.target.isContentEditable;

  // Cmd/Ctrl+K → focus the thread search (the same path the sidebar header's
  // magnifier uses). Routes to the Chat tab first when on another tab: the
  // search input is chat-only, so from Benchmarks/Analytics the shortcut would
  // otherwise be a silent dead key. Opens the sidebar if it was collapsed so
  // the field is visible, then focuses it. Suppressed under a modal (like
  // 1/2/3 and ?): the shortcuts sheet, skill editor, and settings forms must
  // not have the app shell re-arranged behind them.
  if (mod && event.key.toLowerCase() === "k" && !modal.open) {
    event.preventDefault();
    clicks["focus-thread-search"]?.();
    return;
  }
  // Cmd/Ctrl+N → new thread. Modal-guarded so a focused form can't silently
  // move the active thread (and re-render) while the dialog is open.
  if (mod && event.key.toLowerCase() === "n" && !modal.open) {
    event.preventDefault();
    clicks["create-session"]?.();
    return;
  }
  // Cmd/Ctrl+B → toggle the sidebar rail.
  if (mod && event.key.toLowerCase() === "b" && !modal.open) {
    event.preventDefault();
    clicks["toggle-sidebar"]?.();
    return;
  }
  // Cmd/Ctrl+R → the Canvas pane's refresh when it is the side panel's active
  // tab — the in-app browser's own reload, not a page reload. With no Canvas
  // on screen the key keeps its platform meaning (the web build reloads the
  // app), so this never eats the browser refresh.
  if (mod && event.key.toLowerCase() === "r" && !modal.open) {
    const panelTab = activeSidePanelTab();
    const canvasTab = panelTab?.type === "canvas" ? activeCanvasTab() : null;
    if (canvasTab) {
      event.preventDefault();
      clicks["refresh-canvas-tab"]?.({ target: { dataset: { tabId: canvasTab.id } } });
      return;
    }
  }
  // ⌘/Ctrl + = / − / 0 → interface zoom (Settings → Appearance → Text size).
  // A view scale rather than a surface, so it stays live with a modal open and
  // while the composer has focus: noticing the text is too small happens
  // mid-read, and the fix must be reachable right there. Bound only where the
  // native zoom exists — in the web build the host browser already owns these
  // keys, and eating them would break the page zoom it does provide.
  if (mod && !state.webMode && !event.altKey) {
    const scale = ZOOM_KEYS[event.key];
    if (scale) {
      event.preventDefault();
      clicks["set-ui-scale"]?.({ target: { dataset: { scale } } });
      return;
    }
  }
  // 1/2/3 → switch the center tab (Chat/Benchmarks/Analytics). Only when not
  // typing — bare digits must reach text fields normally. Routes through the
  // Digits switch tabs in RAIL ORDER: 1→Chat, 2→Command (toggles
  // the floating window), 3→Benchmarks, 4→Analytics — the map mirrors the
  // visible rail so the shortcut is discoverable from the icons themselves.
  // 2 uses the `command-window` handler (the window is not a center tab);
  // 1/3/4 use `center-tab`. Suppressed under a modal.
  if (!mod && !typing && !modal.open && ["1", "2", "3", "4"].includes(event.key)) {
    if (event.key === "2") {
      event.preventDefault();
      clicks["command-window"]?.();
      return;
    }
    const tab = { "1": "chat", "3": "benchmarks", "4": "analytics" }[event.key];
    if (state.centerTab !== tab) {
      event.preventDefault();
      clicks["center-tab"]?.({ target: { dataset: { tab } } });
    }
  }
  // ? or / → open the keyboard-shortcuts cheatsheet (the terminal/GitHub
  // convention). Both are bound because '?' requires Shift on US/QWERTY and is
  // on a different shift plane (or absent) on QWERTZ/AZERTY — '/' is reachable
  // on every layout. Suppressed while typing or when a modifier is held.
  if (!mod && !typing && (event.key === "?" || event.key === "/") && !modal.open) {
    event.preventDefault();
    clicks["show-shortcuts"]?.();
  }
});

// Outside-click dismiss for the overflow menus. The docked nav rail is part of
// the layout (not an overlay), so clicking the chat does NOT collapse it —
// only the sidebar header's collapse button (or the rail's expand toggle)
// collapses the rail. Item actions inside a menu
// close it themselves via the data-menu-item branch. A native <dialog> modal
// is the topmost layer: while one is open, every click is "inside the modal"
// from the user's perspective, so we never treat a click as an outside-click
// overlay dismiss.
document.addEventListener("click", (event) => {
  if (modal.open) return;
  if (!state.menuOpen && !state.cardMenu && !state.contextMenu) return;
  const onMenu = event.target.closest("[data-menu]") || event.target.closest('[data-action="toggle-menu"]') || event.target.closest('[data-action="toggle-card-menu"]') || event.target.closest('[data-action="toggle-panel-launcher"]')
    // The thread kebab toggles the floating context menu — the open click must
    // not count as the outside-click that closes it.
    || event.target.closest('[data-action="open-thread-menu"]');
  const onContext = event.target.closest(".context-menu");
  // Clearing menu state must NOT synchronously re-render inside the capture
  // phase — a capture-phase render replaces DOM before the click's real
  // target handler runs, so fast clicks could land on a mid-swap tree (the
  // transient "click did nothing" wedge, e2e soak F7) and every outside
  // click forced a transcript+sidebar pass even when the menu state barely
  // changed (F2 churn). Clear the state and let the scheduled render fold
  // the dismissal into the next frame instead.
  if (state.cardMenu && !onMenu) { state.cardMenu = null; requestRender(); }
  if (state.menuOpen && !onMenu) { state.menuOpen = false; requestRender(); }
  if (state.contextMenu && !onContext && !onMenu) { state.contextMenu = null; renderContextMenu(); }
}, true);

// Outside-click dismiss for the composer pill menus (model / thinking /
// permission): a native <details> never light-dismisses on its own, so a
// popover stayed open until its summary was re-clicked. Same family contract
// as the overflow listener above — capture phase, and while a native <dialog>
// modal is open every click is "inside" it. Clicks INSIDE a popover (menu
// items, the model filter input) never dismiss; menu items close through the
// dispatcher's composer-menu guard instead.
document.addEventListener("click", (event) => {
  if (modal.open) return;
  for (const menu of document.querySelectorAll("details.composer-menu[open]")) {
    if (!menu.contains(event.target)) menu.open = false;
  }
}, true);

// Press-and-hold disclosure (the Autonomous pill's summary): a short click
// stays a click; a hold, right-click, or arrow key opens the menu instead.
wirePressHold();

// The hold gesture's meaning, for the controls press-hold.js arms with
// `data-hold-action`. Holding the mid-run Send reaches the OTHER mid-run
// behavior than Settings → Advanced stored — interrupt ↔ queue — because the
// stored pick is a default, never a lock; the release click is swallowed by
// press-hold.js, so a hold is one send, not two. The keyboard path to a live
// run is unchanged: ⌘Enter steers, and the pill's Stop is the cancel.
document.addEventListener("hold-action", (event) => {
  const action = event.detail?.action;
  if (!action) return;
  if (action === "busy-send") {
    clicks["busy-send"]({
      sessionId: state.selectedSessionId,
      mode: alternateMidRunSendBehavior(),
    });
    return;
  }
  clicks[action]?.({ event, target: event.target });
});

// Rendered links (transcript markdown, About, docs): the webview IS the app
// shell, so a click opens the link menu — browser, Canvas for a loopback
// target, copy — instead of a `_blank` navigation nothing handles.
installLinkMenu();

// Slash-command autocomplete: a click on a dropdown item completes the command;
// a click anywhere else (outside the dropdown AND outside the composer textarea)
// dismisses it. Capture phase so the click is handled before any submit it
// might trigger.
document.addEventListener("click", (event) => {
  if (!slashAutocompleteOpen()) return;
  // A click on a slash item accepts it: an argument command's row — and a
  // skill row, which arms `/skill` with the picked name — arms its compose
  // mode (the same outcome as Enter on the row), everything else completes
  // inline.
  if (event.target.closest?.("[data-slash-command]")) {
    event.preventDefault();
    const arm = slashAutocompleteClick(event.target);
    if (arm) armComposingCommand(arm.mode, arm.label);
    return;
  }
  // Outside the dropdown AND outside the composer textarea → dismiss.
  const inDropdown = event.target.closest?.("#slashAutocomplete");
  const inComposer = event.target.closest?.('textarea[data-input="draft"]');
  if (!inDropdown && !inComposer) closeSlashAutocomplete();
}, true);

// @-mention listbox: the same click contract — a click on a file row accepts
// it; a click anywhere outside the dropdown and the composer dismisses.
document.addEventListener("click", (event) => {
  if (!fileMentionAutocompleteOpen()) return;
  if (event.target.closest?.("[data-mention-path]")) {
    event.preventDefault();
    fileMentionClick(event.target);
    return;
  }
  const inDropdown = event.target.closest?.("#fileMentionAutocomplete");
  const inComposer = event.target.closest?.('textarea[data-input="draft"]');
  if (!inDropdown && !inComposer) closeFileMentionAutocomplete();
}, true);

// Prompt-draft listbox: the same click contract — a click on a draft row
// accepts it; a click anywhere outside the dropdown and the composer
// dismisses.
document.addEventListener("click", (event) => {
  if (!draftAutocompleteOpen()) return;
  if (event.target.closest?.("[data-draft-id]")) {
    event.preventDefault();
    draftAutocompleteClick(event.target);
    return;
  }
  const inDropdown = event.target.closest?.("#promptDraftAutocomplete");
  const inComposer = event.target.closest?.('textarea[data-input="draft"]');
  if (!inDropdown && !inComposer) closeDraftAutocomplete();
}, true);

// Dismiss the draft dropdown when focus leaves both the composer and the
// dropdown (mirrors the mention focusout above).
document.addEventListener("focusout", (event) => {
  if (!draftAutocompleteOpen()) return;
  if (!event.target.matches?.('textarea[data-input="draft"]')) return;
  const next = event.target.relatedTarget;
  if (next && next.closest?.("#promptDraftAutocomplete")) return;
  closeDraftAutocomplete();
}, true);

// Dismiss the mention dropdown when focus leaves both the composer and the
// dropdown (mirrors the slash focusout above).
document.addEventListener("focusout", (event) => {
  if (!fileMentionAutocompleteOpen()) return;
  if (!event.target.matches?.('textarea[data-input="draft"]')) return;
  const next = event.relatedTarget;
  if (next && next.closest?.("#fileMentionAutocomplete")) return;
  closeFileMentionAutocomplete();
}, true);

// Dismiss the slash dropdown when focus leaves both the composer and the
// dropdown (e.g. the user Tabbed to another control or clicked a button). A
// focusout (capture) catches this; the relatedTarget check avoids closing when
// focus merely moved into the dropdown's own buttons.
// Which surface the press landed on. Safari/WebKit — the app's own engine —
// does not focus a `<button>` on click unless Full Keyboard Access is on, so a
// real mousedown on a dropdown row arrives here with `relatedTarget` null.
// Reading that as "focus left the composer" closed the palette a moment BEFORE
// the click that would have accepted the row, so the pick did nothing at all.
// Recording the press lets focusout tell "focus moved into the list" apart from
// "focus left", without depending on focus behaviour this engine changes.
let slashPressInsideDropdown = false;
document.addEventListener("pointerdown", (event) => {
  slashPressInsideDropdown = Boolean(event.target?.closest?.("#slashAutocomplete"));
}, true);

document.addEventListener("focusout", (event) => {
  if (!slashAutocompleteOpen()) return;
  if (!event.target.matches?.('textarea[data-input="draft"]')) return;
  if (slashPressInsideDropdown) return;
  const next = event.relatedTarget;
  if (next && next.closest?.("#slashAutocomplete")) return;
  closeSlashAutocomplete();
}, true);

// Outside-click dismissal for floating windows (Command Center, Context).
// Unpinned, a click that starts AND ends OUTSIDE every open window (and not on
// a window's toggles or pin button) dismisses the unpinned ones — the "click
// away to lose focus" model-window behavior. Pinned windows ignore outside
// clicks entirely (they stay overlayed until the operator closes them). A
// focused drag/resize interaction is a pointer from inside a window, so it's
// naturally outside this handler. Closing runs each surface's close hook
// (poll/refresh teardown) via closeFloatWindowSurface.
let floatPointerDownOutside = false;
document.addEventListener("mousedown", (event) => {
  if (!anyFloatWindowOpen()) return;
  // The canvas overlay host covers the float body's content rect when the
  // Canvas is detached — interacting with it is a window interaction.
  floatPointerDownOutside = !event.target.closest?.(".float-window, .panel-viewport-host");
});
document.addEventListener("click", (event) => {
  if (!anyFloatWindowOpen()) return;
  // Ignore clicks inside a window (it keeps focus while interacted with), and
  // clicks on a window's toggle affordances (rail "Command", header context
  // meter, composer gauge, header progress chip, pin buttons) — those are
  // deliberate window controls, not "click away".
  if (event.target.closest?.(".float-window, .panel-viewport-host")) return;
  const isWindowToggle = event.target.closest?.(
    '[data-action="command-window"], [data-action="float-window-pin"], [data-action="show-context"], [data-action="toggle-context-popup"], [data-action="toggle-progress-window"], [data-action="toggle-delegation-window"], [data-action="toggle-swarm-activity"]'
  );
  if (isWindowToggle) return;
  if (!floatPointerDownOutside) return;
  for (const id of unpinnedFloatWindows()) closeFloatWindowSurface(id);
});

// The fork lineage chip (render/nav.js) is an interactive span nested inside a
// thread-card's select <button> — it CANNOT be a <button> itself (invalid
// nested interactive content). That nesting has one trap: a click on the chip
// dispatches the chip's own select-session action through the delegated
// handler below, but the outer <button>'s UA activation would then fire a
// SECOND, synthesized click at the button — re-selecting the fork itself over
// the source the user just jumped to. Stopping propagation in the capture
// phase (before the event ever reaches the button) lets the chip own the
// click; keyboard activation reaches the same dispatch via the tabindex
// path below. Capture-scoped to the chip so no other click behavior changes.
document.addEventListener("click", (event) => {
  const chip = event.target.closest?.(".thread-card-fork[data-action]");
  if (!chip) return;
  event.stopPropagation();
  clicks["select-session"]?.({
    event,
    target: chip,
    sessionId: encodeURIComponent(state.selectedSessionId || ""),
  });
}, true);

// The reasoning trace EXPANDS from its whole surface, not just the summary
// word: a collapsed trace is one thin row, and the operator's click aimed
// anywhere at it should open it. COLLAPSING is summary-only — the expanded
// body is a reading surface, and a click landing in it (placing a caret,
// starting a selection, a stray click mid-read) must never fold the wall of
// thought text shut ("it minimizes itself while I'm reading"). Opening a
// trace is reading intent: releaseTranscriptPin() suspends bottom-following
// so neither the autoscroll nor the resize re-snap yanks the just-opened row
// off-screen — the ↓ jump-latest pill is the one-click way back down. The
// morphdom intent tracker (patch's restoreUserToggledDetails) preserves the
// flipped state across re-renders.
//
// CAPTURE phase: the "is this click expanding?" read must see the PRE-toggle
// open state. Browsers run the summary's native activation as the click's
// default action (after dispatch); happy-dom toggles during dispatch — a
// capture listener runs before the target's handling in both, so
// `open === false` reliably means "this click is about to expand".
document.addEventListener("click", (event) => {
  if (event.button !== 0 || event.defaultPrevented) return;
  const trace = event.target.closest?.("details.reasoning-trace");
  if (!trace) return;
  if (event.target.closest("summary")) {
    if (!trace.open) {
      noteLiveTraceExpanded(trace);
      releaseTranscriptPin("expand-think-row");
    }
    return; // the native summary activation owns the flip itself
  }
  if (event.target.closest("button, a, input, textarea, select")) return;
  const selection = typeof window.getSelection === "function" ? window.getSelection() : null;
  if (selection && !selection.isCollapsed) return;
  if (trace.open) return; // Reading clicks inside an open trace never fold it.
  trace.open = true;
  noteLiveTraceExpanded(trace);
  releaseTranscriptPin("expand-think-row");
}, true);

// Expanding a live think row mounts its lazily-omitted body (collapsed traces
// render no body DOM — see streamingRowHtml). Record the trace key so the
// row's generator includes the body, and flag the bubble for a full patch so
// a SETTLED row's body can mount too (the last-row fast path wouldn't touch
// it). The releaseTranscriptPin render that follows paints it immediately;
// the native summary activation flips `open` right after dispatch.
function noteLiveTraceExpanded(trace) {
  const key = trace?.dataset?.detailsKey;
  if (!key || !key.startsWith("reasoning:live:")) return;
  markLiveTraceOpen(key);
  // The expansion happened on a viewed surface (transcript, Activity tab) —
  // flag THAT session's stream, not "whatever streams exist".
  const stream = streamFor();
  if (stream) stream.rowsStructureDirty = true;
}

document.addEventListener("click", (event) => {
  const target = event.target.closest("[data-action]");
  if (!target) return;
  // Session-settings number inputs + selects dispatch on `change` (commit), not
  // click. A click here is the user focusing/opening the control — firing the
  // handler on click would PATCH the pre-interaction value and re-render the
  // modal mid-edit (dropping focus and yanking the caret). Skip them.
  const input = target.dataset.input;
  if (input === "number" || input === "select") return;
  // Same contract, stated by the markup: a control marked data-commit="change"
  // (the Analytics pivot explorer's group-by / metric / chart dials) commits on
  // `change` below. Dispatch on the opening click would hand the handler the
  // value the operator is about to replace — the dial then reads the new option
  // while the query, chart and table stay on the old one.
  if (target.dataset.commit === "change") return;
  const action = target.dataset.action;
  const sessionId = encodeURIComponent(state.selectedSessionId || "");

  // Two dismissal guards that aren't action-name keyed run before dispatch: a
  // click on any data-menu-item closes the overflow/card menus, and a click on
  // any context-menu item dismisses the context menu. Both must happen for the
  // subsequent action handler regardless of which action fired.
  if (target.dataset.menuItem !== undefined) {
    const closingTrigger = overflowMenuTriggerSelector();
    state.menuOpen = false;
    state.cardMenu = null;
    if (closingTrigger) restoreOverflowMenuFocus(closingTrigger);
    // Clearing the state is not enough on its own: handlers that don't render
    // themselves (the modal openers — Settings…, Providers…, Keyboard
    // Shortcuts…, the header leaves) left the menu painted until something
    // else happened to repaint the shell, so it sat visible behind the modal
    // it had just opened. `target`/`action` are captured above, so the
    // synchronous repaint can't disturb the dispatch below.
    requestRender();
  }
  if (state.contextMenu && target.closest(".context-menu") && !target.closest("summary[data-menu-group]")) {
    state.contextMenu = null;
    renderContextMenu();
  }

  // A click on a composer-menu pick/navigation ITEM (a model row, a thinking
  // or permission rung, the Prompt drafts leaf) dismisses its
  // popover — the same not-action-keyed contract the data-menu-item branch
  // runs. An inline control that lives INSIDE the popover (the temperature
  // slider, the Autonomous switch, a roster chip's ×, the roster adder) is NOT
  // an item: it keeps the popover open so the operator can keep adjusting.
  const composerMenu = target.closest("details.composer-menu");
  if (composerMenu && target.closest(".composer-menu-item")) {
    composerMenu.open = false;
  }

  clicks[action]?.({ event, target, sessionId });
});

document.addEventListener("submit", (event) => {
  const form = event.target.closest("[data-form]");
  if (!form) return;
  event.preventDefault();
  const data = formData(form);
  const id = encodeURIComponent(state.selectedSessionId || "");
  if (form.dataset.form === "confirm") {
    // Pop the stashed callback BEFORE closeModal — closeModal also clears the
    // slot (so a cancelled confirm can't fire later), so popping after would
    // return null and the confirm would never run.
    const confirm = popPendingConfirm();
    closeModal();
    if (typeof confirm === "function") confirm();
    return;
  }
  const handler = submits[form.dataset.form];
  if (!handler) return;
  // Double-submit guard for modal save forms (rename, workspace, create-
  // project, gateway/auto settings, skill create/import). A fast Enter-after-
  // click can fire this listener twice before the first gateway round-trip
  // settles, POST/PATCHing twice. Disable the primary button + label it
  // "Saving…" for the handler's duration. Scoped to forms inside an open
  // modal — the composer's send-message form deliberately owns its own
  // Stop/Send button state and streams for far longer than a save.
  if (modal.open && form.closest("dialog")) {
    if (form.dataset.submitting === "true") return;
    form.dataset.submitting = "true";
    const primary = form.querySelector('button[type="submit"]');
    const idleLabel = primary?.textContent;
    if (primary) { primary.disabled = true; if (idleLabel) primary.textContent = "Saving…"; }
    const finish = () => {
      form.dataset.submitting = "false";
      // The button may already be detached (the handler closed the modal) —
      // touching it is then a harmless no-op.
      if (primary) { primary.disabled = false; if (primary.isConnected && idleLabel) primary.textContent = idleLabel; }
    };
    Promise.resolve(handler({ event, form, data, id })).then(finish, finish);
  } else {
    handler({ event, form, data, id });
  }
});
