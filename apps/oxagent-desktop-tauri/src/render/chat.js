// The center pane. `renderChat` is the entry point wired into main.js; it
// routes to the benchmarks/skills modules for those views (one-directional:
// chat → {benchmarks, skills}, never back, so no circular import). The primary
// Chat / Benchmarks / Analytics switcher lives in the left nav rail.

import {
  state,
  esc,
  chatTimeText, backLabel,
  selectedSession,
  currentDraft,
  providers,
  valueOf,
  isStreaming,
  benchTranscriptStream,
  queuedMessages,
  syncQueuedDraft,
  streamError,
  hasStreamedText,
  getSwarmLaunchArmed,
  getPickerAuto,
  isSwarmActive,
  isRouterActive,
  routerForSession,
  swarmForSession,
  getComposingSlashCommand,
  getComposingSlashLabel,
  midRunSendBehavior,
  approvalsForSession,
  chat,
  humanDuration,
  truncateText,
  formatTokens,
  formatDecodeRate,
  decodeCoverageClause,
     fullInstantText,
  threadJustSettled,
  } from "../state.js";
import { requestOlderHistory, requestNewerHistory, loadHistoryHead, loadHistoryTail, NEAR_TOP_PX } from "../api.js";
import { patch, invalidatePatch, detailsOpenAttr, renderErrorBanner, gatewayDownBanner, themeMark, approvalArgumentsDetails, markCarriedDetailsKey } from "./_internal.js";
import { liveToolRow, toolVerbAndTarget, truncateToolOutput, todoCounts, targetChip, toolIdentityMark, toolVerbHtml, diffStatChip, failAffordanceHtml } from "./tool-row.js";
import { groupToolBlocks, toolGroupIdentity, toolGroupSummary, toolGroupDiffStat, toolGroupFailureCount } from "./tool-group.js";
import { toolDiffBlock } from "./project.js";
import { parseTruncationMarker, stripTruncationMarker } from "../lib/truncation-notice.js";
import { diffStat } from "../lib/diff-stat.js";
import { runActivityStrip, refreshRunActivityStrip, activeStreamStatus, liveTurnPhase } from "./run-activity.js";
import { requestRender, requestChatRender } from "../state/render-scheduling.js";
import { notePaint } from "../lib/perf-hud.js";
import { isLiveTraceOpen, takeReasoningCarry } from "../state/live-trace-open.js";
import { isStreamStateValid } from "../lib/markdown-blocks.js";
import { createScrollPin, DEFAULT_NEAR_BOTTOM_PX, isScrollIntentKey } from "../state/scroll-pin.js";
import { createReadingAnchor, ANCHOR_DRIFT_EPSILON_PX } from "../state/reading-anchor.js";
import { absoluteHistoryLength, absoluteIndexOf, messageAtIndex } from "../state/history-window.js";
import { isRunStalled } from "../state/run-watch.js";
import { guardTranscriptRepaint, noteTranscriptPaint } from "../transcript-repaint.js";
import { isRunDismissed } from "../state/run-dismissals.js";
import { isAutoDerivedWorkspace } from "./nav.js";
import { icon, loadingSpinner } from "../lib/icons.js";
import { goalOverlay, parkedGoalHint } from "./goal-overlay.js";
import {
  attachButton,
  autonomousPill,
  composerOverflowPill,
  composePlaceholder,
  modelPicker,
  permissionPill,
  thinkingPicker,
  voiceButton,
} from "./composer.js";
import { syncComposerHighlight } from "./composer-highlight.js";
import { slashChipsHtml, slashInkKey } from "./slash-ink.js";
import { renderMarkdown } from "../lib/markdown.js";
import { renderAnsiToHtml } from "../lib/ansi.js";
import { swarmHint, swarmReadiness, swarmBanner, swarmEmptyNudge, planModeToggle, agentsPill, chatSubagentsStrip, wavesBlock } from "./swarm.js";
import { runViewActive, delegationMirrorLive } from "../state/run-view.js";
import { sidePanelVisible } from "../state/side-panel.js";
import { goalModeToggle } from "./goal-mode.js";
import { routerBanner } from "./router.js";
import { skillsTab } from "./skills.js";
import { contextWindowIcon } from "./context-window.js";
import { windowUsageView, contextPressureClass, contextRingHtml, compactsClauseText } from "./context.js";
import { compactionState, contextFrame } from "../state/context-usage.js";
import { renderBenchmarkDetail, renderBenchmarkDefinition, renderComparisonView, renderArtifactGallery, benchmarkPanel } from "./benchmarks/index.js";
import { analyticsTab } from "./analytics.js";
import { notifyThreadView, watchingViewers, watchingChipHtml, setWatchersChangedListener } from "./watching.js";

// The watching chip's data lives in render/watching.js (the heartbeat loop);
// a beat whose viewer list differs from the rendered one re-renders the chat
// through here. Same-id notifications are no-ops, so this cannot loop.
setWatchersChangedListener(() => renderChat());

export function renderChat() {
  notifyThreadView(state.centerTab === "chat" ? state.selectedSessionId : null);
  if (state.viewMode === "benchmark-detail") {
    renderBenchmarkDetail();
    return;
  }
  if (state.viewMode === "benchmark-definition") {
    renderBenchmarkDefinition();
    return;
  }
  if (state.viewMode === "comparison") {
    renderComparisonView();
    return;
  }
  if (state.viewMode === "artifact-gallery") {
    renderArtifactGallery();
    return;
  }
  if (state.viewMode === "benchmark-cell") {
    renderCellTranscriptPane();
    return;
  }
  if (state.viewMode === "skills") {
    patch(chat, `
      ${gatewayDownBanner()}
      ${renderErrorBanner()}
      <div class="centered back-row"><button type="button" data-action="back-to-chat">← Back to ${backLabel()}</button></div>
      ${skillsTab()}`);
    return;
  }
  // Diff the new HTML against the live DOM instead of rewriting chat.innerHTML.
  // morphdom reuses matching nodes, so composer focus/caret and the transcript
  // / benchmarks-panel scroll position all survive a background refresh or a
  // kebab-menu toggle (which re-renders the whole panel) without any manual
  // snapshot/restore.
  // Delegation mode (state/run-view.js): while this thread's run has live
  // delegated children, the workspace gains a tab strip and the run view can
  // own the body. The grid rows below the header shift by one for the tab
  // strip's row — a class toggle on the workspace element, not a template
  // branch, so morphdom never fights the reflow.
  const delegating = state.centerTab === "chat" && !!delegationMirrorLive(state.selectedSessionId);
  chat.classList.toggle("chat-workspace--delegating", delegating);
  // Capture what holds focus BEFORE the swap: once the patch removes the
  // floater stack from under it, closest() on the detached node can no
  // longer tell us it was inside (same reasoning as showModal's capture).
  const focusWasInFloater = Boolean(
    document.activeElement
    && typeof document.activeElement.closest === "function"
    && document.activeElement.closest(".approval-floater-stack")
  );
  // The floater stack's insertion shifts the composer form's row order. The
  // composer's own input row is keyed (data-node-key below) so the operator's
  // textarea and caret survive that shift, but any other editable the patch
  // rebuilds is already unfocused by the time the seat runs — it needs the
  // pre-patch answer.
  const focusWasInEditable = Boolean(
    document.activeElement
    && typeof document.activeElement.matches === "function"
    && document.activeElement.matches("input, textarea, select, [contenteditable]")
  );
  patch(chat, `
    ${gatewayDownBanner()}
    ${renderErrorBanner()}
    ${state.centerTab === "chat" ? (swarmBanner() || routerBanner()) : ""}
    ${state.centerTab === "chat" && !delegating ? chatSubagentsStrip() : ""}
    ${state.centerTab === "chat" ? chatTab() : state.centerTab === "analytics" ? analyticsTab() : benchmarksTab()}`,
    {
      // The analytics pivot chart host is a Chart.js-owned subtree: morphdom
      // emitting an empty host would remove the injected <canvas> on the next
      // unrelated re-render, leaving the chart blank (its instance repaints a
      // detached canvas). Preserve the host's children, mirroring the terminal
      // viewport pattern in render/terminal.js. Same contract for the chat
      // transcript's section — but keyed off the NEW markup's marker (toEl),
      // so the benchmarks/analytics panels that also render into an
      // #transcript section keep their children diffed normally. The section's
      // children are owned by renderTranscript(), called right below.
      onBeforeElChildrenUpdated: (fromEl, toEl) =>
        fromEl.id !== "pivotChartHost"
        && toEl?.getAttribute?.("data-managed-children") !== "transcript",

      // Transcript blocks key by data-tkey (message id / tool-call id /
      // live-bubble marker) — see transcript().
      nodeKey: transcriptNodeKey,
    });
  // The seat runs on this same task as the patch so the card can take focus
  // before paint; every other render passes through here too, and the
  // key-change guard inside keeps it a no-op mid-stream.
  seatApprovalFloaterFocus({ focusWasInFloater, focusWasInEditable });
  // Paint the transcript section's children through their own root. Keeping
  // them out of the chat patch means an unchanged transcript is skipped by
  // patch()'s identical-HTML fast path — a full render on a fat thread no
  // longer rebuilds and re-walks every settled message block.
  if (isPlainChatView()) renderTranscript({ full: true });
  // Only a transcript section owns the navigator, and the shell is patched one
  // pane at a time — so a rail left at the workspace or shell level (an older
  // bundle in a window that stayed open, an HMR swap) outlives every later
  // render and floats in the window's bottom-right corner with a frozen arrow,
  // overlapping the footer. Nothing else prunes it, so drop every stray here.
  for (const stray of document.querySelectorAll("[data-jump-latest]")) {
    if (!stray.closest("#transcript")) stray.remove();
  }
  // Re-apply the composer's auto-grow height in the SAME task as the patch —
  // not in the rAF below. morphdom strips the textarea's inline height (the
  // template carries no style attr), and a restore that waits for the next
  // frame's rAF lets the collapsed frame paint first: a full re-render
  // mid-stream (discrete events, background refresh) would visibly bounce the
  // composer between its intrinsic height and the grown height. Re-measuring
  // here, synchronously before the paint, means no frame ever shows the
  // stripped height. No-op off the chat tab (no draft textarea). Streaming
  // TEXT deltas never even reach this path — they paint through the
  // transcript-scoped renderTranscript() (see state/streaming.js), so the
  // composer is not diffed at all while tokens arrive.
  restoreComposerGrow();
  // The transcript paint above schedules its own autoscroll rAF; the other
  // center tabs have no transcript to snap (autoscrollTranscript no-ops off
  // the chat tab), so no second rAF is needed here.
}

/// The plain-chat view test renderTranscript() keys on: the center tab is chat
/// AND no special view mode (benchmark detail/definition, comparison, skills)
/// has replaced the transcript.
function isPlainChatView() {
  return state.centerTab === "chat" && state.viewMode === "chat";
}

/// Resolve where the transcript stands after a paint. Shared by the full
/// render and the transcript-scoped streaming render so the two paint paths
/// can never disagree about scroll behavior.
///
/// Pinned: stick to the newest content — but write the scroll offset only
/// when the bottom actually moved (see snapPinnedToBottom); a pinned view at
/// rest re-writes nothing. Released (the operator is reading up the history):
/// hold the anchored block where it was, so a change above the viewport — an
/// alert banner mounting, the header re-wrapping, a content-visibility size
/// estimate resolving — ends the frame where it started instead of shoving
/// the visible content sideways.
///
/// A ResizeObserver on the list (its viewport box) and the transcript's tail
/// block (content growth: images loading, rewrap, the finalize swap)
/// re-resolves either way — height changes AFTER the post-patch rAF would
/// otherwise leave a pinned view short of the bottom, and move a released
/// view's anchor after it.
function autoscrollTranscript() {
  if (state.centerTab !== "chat") return;
  const listEl = document.querySelector(".message-list");
  if (!listEl) return;
  // A session/tab/view switch starts pinned again: a fresh view shows the
  // newest content, never the previous view's scroll offset.
  if (transcriptPin.viewChanged(transcriptViewKey())) {
    readingAnchor.clear();
    forgetPinnedFloor(listEl);
  }
  attachTranscriptResizeObserver(listEl);
  if (transcriptPin.enabled) snapPinnedToBottom(listEl);
  else holdReadingPosition(listEl);
  syncJumpPill(listEl);
}

// The scroll floor (scrollHeight − clientHeight) each list element was last
// snapped to. The pinned snap writes only when the floor rose past this —
// content or viewport grew — so a pinned view at rest never touches
// scrollTop again. Keyed by element: morphdom keeps one list node per view
// alive across renders, and separate views (benchmark transcripts reuse the
// class) must not share a memo.
let pinnedFloors = new WeakMap();

function forgetPinnedFloor(listEl) {
  pinnedFloors.delete(listEl);
}

/// Test seam: drop the memoized floors so a fresh test's first snap writes
/// regardless of what an earlier test snapped the same list element to.
export function resetPinnedFloorsForTest() {
  pinnedFloors = new WeakMap();
}

/// The pinned view's bottom-snap, written only when the floor moved.
/// Re-assigning scrollTop on every paint is not the no-op it looks like:
/// fractional line boxes make the real scroll floor fractional while
/// scrollHeight/clientHeight report integers, so each redundant write
/// re-clamps to a slightly different painted offset — at rest (chat done,
/// nothing streaming) the transcript reads as jerking up a pixel, frame
/// after frame, with no content moving. The memo therefore tracks the
/// CONTENT in BOTH directions: a shrink (a trace folding, the streaming
/// tail settling into its parsed form, an image swapping in) moves the floor
/// up, and a memo left at the old high-water mark would hold the pin from
/// following later growth until the height re-exceeded it — the observed hop
/// down to catch up. The explicit forget sites (view change, re-pin, an
/// intent arrival back at the bottom) still keep every path that must
/// converge on the bottom doing so in one write.
///
/// Small growth eases instead of teleporting: a streaming paint raises the
/// floor a line or two at a time, and an instant write per delta reads as
/// stepped marching — the "smooth scrolling" complaint. A short smooth scroll
/// per growth keeps the tail gliding; larger deltas (a bulk paste, the
/// finalize swap, catch-up after a release) and every shrink stay instant,
/// because the view must never visibly lag a burst and a shrink is a
/// re-clamp, not motion. First placement (no memo yet) is instant for the
/// same reason a view change is.
export const SMOOTH_SNAP_MAX_PX = 160;

/// Test seam: which snap write a floor change earns. Pure so tests can drive
/// it without layout (happy-dom has none). A live gesture (`gestureLive`)
/// pins the write instant too: the operator's wheel owns the viewport, and a
/// smooth animation running underneath it duels the gesture for its whole
/// duration — the rubber-band feel of scrolling up during a stream. One
/// frame's write is done before the next wheel delta lands on it.
export function pinnedSnapMode({ delta, smoothAllowed, gestureLive = false }) {
  if (!smoothAllowed || gestureLive) return "instant";
  if (!(delta > 0) || delta > SMOOTH_SNAP_MAX_PX) return "instant";
  return "smooth";
}

/// Both ambient motion gates together: the operator's Reduce Motion setting
/// and the app's own `[data-animations]` stamp (Settings → Appearance). The
/// scroll follow is motion, so either gate pins it instant.
function smoothSnapsAllowed() {
  if (document.documentElement.dataset.animations === "off") return false;
  return !window.matchMedia?.("(prefers-reduced-motion: reduce)")?.matches;
}

function snapPinnedToBottom(listEl) {
  const floor = listEl.scrollHeight - listEl.clientHeight;
  const memo = pinnedFloors.get(listEl);
  if (memo === floor) return;
  const mode = pinnedSnapMode({ delta: floor - (memo ?? floor), smoothAllowed: smoothSnapsAllowed(), gestureLive: transcriptPin.intentActive() });
  if (mode === "smooth" && typeof listEl.scrollTo === "function") {
    listEl.scrollTo({ top: floor, behavior: "smooth" });
  } else {
    listEl.scrollTop = listEl.scrollHeight;
  }
  pinnedFloors.set(listEl, floor);
}

// rAF-coalesced re-snap: an observer callback between paints must not snap
// per-observation — one frame covers any burst of size changes.
let snapScheduled = false;
function scheduleTranscriptSnap() {
  if (snapScheduled) return;
  snapScheduled = true;
  requestAnimationFrame(() => {
    snapScheduled = false;
    autoscrollTranscript();
  });
}

let transcriptResizeObserver = null;
let observedList = null;
let observedTail = null;
// Last height reported per observed target. An observation whose height
// didn't move (width-only churn, sub-pixel wobble) must not run the snap
// pipeline at all — the observer's job is real content growth, and no-op
// snaps are pure instrumentation cost.
const observedHeights = new WeakMap();

/// The last keyed CONTENT block in the list — the element whose height
/// changing means new content (the live bubble growing, the finalize swap, an
/// image loading after the post-patch rAF). The jump pill is the literal
/// last child, but its box tracks pin visibility, not content: observing it
/// double-books every pin flip and misses the growth the observer exists to
/// catch.
function transcriptTail(listEl) {
  for (let child = listEl.lastElementChild; child; child = child.previousElementSibling) {
    if (child.hasAttribute("data-tkey")) return child;
  }
  return listEl.lastElementChild;
}

function attachTranscriptResizeObserver(listEl) {
  if (typeof ResizeObserver === "undefined") return; // pre-RO webviews
  if (!transcriptResizeObserver) {
    transcriptResizeObserver = new ResizeObserver((entries) => {
      let grew = false;
      for (const entry of entries) {
        const height = entry.borderBoxSize?.[0]?.blockSize ?? entry.contentRect.height;
        if (Math.abs(height - (observedHeights.get(entry.target) ?? height)) >= 0.5) grew = true;
        observedHeights.set(entry.target, height);
      }
      // Whatever the size change was, exactly one of the two cases owns the
      // next frame: a pinned transcript follows the tail, a released one
      // holds its reading position. Both resolve through autoscrollTranscript.
      if (grew) scheduleTranscriptSnap();
    });
  }
  const tail = transcriptTail(listEl);
  if (observedList === listEl && observedTail === tail) return;
  transcriptResizeObserver.disconnect();
  transcriptResizeObserver.observe(listEl);
  if (tail) {
    transcriptResizeObserver.observe(tail);
    // Baseline the tail's current height so the observer's own initial
    // report (fired for every freshly observed target) reads as no growth;
    // only a change from this baseline snaps.
    observedHeights.set(tail, tail.getBoundingClientRect().height);
  }
  observedList = listEl;
  observedTail = tail;
}

/// Test seam: drop the observer singleton and its targets so a test can
/// install its own ResizeObserver class before the first attach and have it
/// construct the real one (the module otherwise keeps whatever class built
/// the singleton — happy-dom ships a ResizeObserver of its own).
export function resetTranscriptObserverForTest() {
  transcriptResizeObserver?.disconnect();
  transcriptResizeObserver = null;
  observedList = null;
  observedTail = null;
}

/* ─── Transcript bottom-pinning ─── */

// The pin state machine lives in state/scroll-pin.js (unit-testable without
// this module's DOM); here it is wired to the transcript's scroll + the
// user-intent input events. The transcript is pinned to the newest content by
// default. The operator scrolling up (genuine intent: wheel / touch /
// scrollbar drag / scroll keys — past NEAR_BOTTOM_PX from the end) releases
// the pin so a reading position survives incoming tokens; scrolling back to
// the bottom re-arms it (intent required both ways — a layout shift must not
// re-arm on its own), as do switching sessions/views and the jump-to-latest
// pill. The page HIDING re-pins too: a hidden window is not being read, and
// the enabled pin snaps on its first paint back — but a mere focus blur
// (canvas pane, devtools, Spotlight) leaves the reading position alone.
export const transcriptPin = createScrollPin();

/// The reading-position carry for a released pin (state/reading-anchor.js):
/// the block the operator is on, held by identity through every paint that
/// would otherwise move it. The pin owns the pinned case; this owns the
/// released one, and the two never both act on the same frame.
export const readingAnchor = createReadingAnchor();

/// Name the block the operator is reading. Released pin only — a pinned view
/// has no reading position to keep, and capturing one there would record a
/// stale block that a later release would hold the view to. No list (the
/// transcript unmounted mid-interaction) is nothing to name.
function captureReadingPosition(listEl) {
  if (transcriptPin.enabled || !listEl) return;
  readingAnchor.capture(listEl);
}

/// Put the anchored block back where it was. Skipped during a live gesture:
/// the operator's own scroll owns the view there, and the intent scroll that
/// follows recaptures the anchor anyway. A programmatic shift (a clamp on
/// content shrink) is likewise not a reading position — recording it would
/// make the jump the new baseline.
function holdReadingPosition(listEl) {
  if (transcriptPin.intentActive()) return;
  readingAnchor.hold(listEl);
}

/// Scroll-up hydration seam (F-DP-11): a prepended history page grows the
/// list ABOVE the viewport, and nothing else corrects that shift — the list
/// disables the engine's scroll anchoring (styles.css overflow-anchor: none)
/// so the app owns the one compensation, and the reading anchor holds off
/// while an intent gesture is live, which is exactly when the page lands
/// (the gesture is what requested it). Before the patch, name the seam: the
/// oldest keyed block the viewport already had. After it, that block has
/// moved DOWN by everything inserted above it, and one scroll write puts it
/// back — the gesture then continues over restored content. Skipped while
/// the pin is enabled: a bottom-pinned view is owned by snapPinnedToBottom,
/// and prepends above it move nothing the pin can see.
export function capturePrependSeam(listEl) {
  if (!listEl) return null;
  for (const child of listEl.children) {
    const key = child.getAttribute?.("data-tkey");
    if (!key) continue;
    // The not-loaded marker sits above the blocks and never moves on a
    // prepend (new rows insert after it), so it cannot be the seam.
    if (key === "history-gap") continue;
    return { el: child, top: child.getBoundingClientRect().top };
  }
  return null;
}

/// Put the seam block back where the capture saw it — one scroll write, only
/// when the drift is real (sub-pixel is the same engine re-rounding the
/// reading anchor's epsilon already ignores). The keyed diff retains the
/// block's node through the insertion, so the captured element is the same
/// one measured here; a node the patch dropped (session switch mid-flight)
/// is no seam at all.
export function compensatePrependShift(seam) {
  if (!seam || !seam.el.isConnected) return false;
  const drift = seam.el.getBoundingClientRect().top - seam.top;
  if (Math.abs(drift) < ANCHOR_DRIFT_EPSILON_PX) return false;
  const listEl = seam.el.closest(".message-list");
  if (!listEl) return false;
  listEl.scrollTop += drift;
  return true;
}

// Distance from the bottom (px) that still counts as "at the bottom".
const NEAR_BOTTOM_PX = DEFAULT_NEAR_BOTTOM_PX;

function transcriptViewKey() {
  return `${state.centerTab}|${state.viewMode}|${state.selectedSessionId ?? ""}`;
}

/// Re-evaluate the pin from a scroll of the message list. Delegates to the
/// state machine, which releases only on genuine user intent — a bare scroll
/// event (layout clamp, programmatic snap) with no armed latch holds the pin.
/// The pill syncs here too: a pin release lands mid-scroll with no paint
/// scheduled behind it, and the ↓ affordance should surface immediately.
export function handleTranscriptScroll(listEl) {
  const result = transcriptPin.handleScroll(listEl);
  // The reader settled somewhere new: recapture, so the hold measures from the
  // block now at the top of the viewport rather than the one they left.
  if (!transcriptPin.enabled && transcriptPin.intentActive()) {
    captureReadingPosition(listEl);
  }
  // An intent arrival back at the bottom re-arms the pin mid-list, where the
  // view may sit short of the floor inside the near-bottom zone: the next
  // paint must converge on the bottom, which the floor memo would skip (no
  // growth happened) — spend the memo.
  if (result === "armed") forgetPinnedFloor(listEl);
  syncJumpPill(listEl);
  return result;
}

/// Re-arm the pin and snap to the bottom (the jump-to-latest pill — the
/// operator's explicit way down). From a head window (jump-to-top) the
/// bottom is not loaded: ONE bounded fetch swaps in the tail window first,
/// so the jump costs a single round-trip and a single paint no matter how
/// much history sits between — never a page per scroll event through the gap.
export async function pinTranscriptToBottom() {
  const sessionId = state.selectedSessionId;
  if (sessionId && state.historyWindowSide === "head" && (state.historyOffset || 0) > 0) {
    try {
      const page = await loadHistoryTail(sessionId);
      if (state.selectedSessionId !== sessionId || !page) return;
      state.history = Array.isArray(page.history) ? page.history : [];
      state.historyOffset = Number.isInteger(page.history_offset) ? page.history_offset : 0;
      state.historyTotal = Number.isInteger(page.history_total) ? page.history_total : state.history.length + state.historyOffset;
      state.historyWindowSide = "tail";
    } finally {
      if (state.selectedSessionId === sessionId) requestChatRender();
    }
  }
  transcriptPin.rePin(transcriptViewKey());
  const listEl = document.querySelector(".message-list");
  if (listEl) forgetPinnedFloor(listEl);
  autoscrollTranscript();
}

/// The jump-to-top pill — the operator's explicit way UP. Releases the pin
/// (the bottom-follow would snap every backfill paint straight back to the
export async function jumpToTop() {
  const sessionId = state.selectedSessionId;
  if (!sessionId) return;
  transcriptPin.lastCause = "jump-to-top";
  transcriptPin.enabled = false;
  readingAnchor.clear();
  try {
    const page = await loadHistoryHead(sessionId);
    if (state.selectedSessionId !== sessionId || !page) return;
    state.history = Array.isArray(page.history) ? page.history : [];
    state.historyOffset = Number.isInteger(page.history_offset) ? page.history_offset : 0;
    state.historyTotal = Number.isInteger(page.history_total) ? page.history_total : state.history.length + state.historyOffset;
    state.historyWindowSide = "head";
  } finally {
    if (state.selectedSessionId === sessionId) requestChatRender();
  }
  const listEl = document.querySelector(".message-list");
  if (!listEl) return;
  readingAnchor.clear();
  listEl.scrollTop = 0;
  syncJumpPill(listEl);
}

/// The unloaded-gap marker's own control: one bounded batch on the side the gap
/// sits on — the page the scroll hook would have fetched, but a bigger one
/// (GAP_PAGE_MESSAGES) because a click is a deliberate ask, not a scroll tick. A
/// tail window prepends earlier rows above (the seam compensation holds the
/// reading position); a head window appends later rows below. The count on the
/// marker drops per click, and the gap disappears when the window reaches the
/// other end.
export async function loadHistoryGap() {
  if (state.historyWindowSide === "head") await requestNewerHistory({ limit: GAP_PAGE_MESSAGES });
  else await requestOlderHistory({ limit: GAP_PAGE_MESSAGES });
}


/// Release the pin from an operator INTERACTION (expanding a reasoning trace
/// to read it) and repaint the transcript so the jump-latest pill surfaces.
/// Reading intent: incoming deltas must hold the view where it is — never
/// yank it to the bottom out from under the row they just opened — and the ↓
/// pill is the one-click way back down.
export function releaseTranscriptPin(cause = "operator-read") {

  transcriptPin.enabled = false;
  // Capture BEFORE the repaint: the expansion below grows the block the
  // operator just opened, and the anchor must describe the position they were
  // looking at before it moved.
  captureReadingPosition(document.querySelector(".message-list"));
  renderTranscript();
}

// Scroll events don't bubble, but they do propagate in the capture phase, so
// one document-level capture listener observes every message-list scroll
// without per-render wiring (and survives morphdom rebuilding the list node).
document.addEventListener("scroll", (event) => {
  const target = event.target;
  if (target instanceof Element && target.classList.contains("message-list")) {
    handleTranscriptScroll(target);
  }
}, true);

/* User-intent sources for the scroll latch (state/scroll-pin.js): these arm
   the latch so the NEXT scroll event reads as user motion. Layout-shift and
   clamp scrolls fire with no input event in the window — and hold the pin. */

function eventTargetsTranscript(event) {
  const target = event.target;
  return target instanceof Element && !!target.closest?.(".message-list");
}

document.addEventListener("wheel", (event) => {
  if (eventTargetsTranscript(event)) transcriptPin.armIntent();
}, { capture: true, passive: true });

document.addEventListener("touchstart", (event) => {
  if (eventTargetsTranscript(event)) transcriptPin.armIntent();
}, { capture: true, passive: true });

// A touch pan outlives touchstart's short latch — arm on the moves too so a
// slow drag (up to read, or back down to re-arm) never goes intent-less
// mid-gesture.
document.addEventListener("touchmove", (event) => {
  if (eventTargetsTranscript(event)) transcriptPin.armIntent();
}, { capture: true, passive: true });

// Scrollbar drag: the gutter is outside the list's content box, so the drag
// emits no wheel/touch events — intent holds from any pointerdown on the
// list itself (padding or gutter alike; a geometric gutter probe misses
// styled scrollbars and would leave the whole drag intent-less) until
// pointerup or pointercancel.
document.addEventListener("pointerdown", (event) => {
  if (!(event.target instanceof Element) || !event.target.classList.contains("message-list")) return;
  transcriptPin.beginScrollbarDrag();
}, true);
const endScrollbarDragIntent = () => transcriptPin.endScrollbarDrag();
document.addEventListener("pointerup", endScrollbarDragIntent, true);
document.addEventListener("pointercancel", endScrollbarDragIntent, true);

// Keyboard scrolling (space/PageUp/Home/…) arms the latch unless the key
// press is happening inside a text entry surface.
document.addEventListener("keydown", (event) => {
  if (!isScrollIntentKey(event.key)) return;
  const target = event.target;
  const typing = target instanceof Element
    && (target.tagName === "TEXTAREA"
      || target.tagName === "INPUT"
      || target.tagName === "SELECT"
      || target.isContentEditable);
  if (!typing) transcriptPin.armIntent();
}, true);

// The window losing focus is not the operator walking away: the canvas
// browser pane is an in-document iframe, so clicking it blurs the page, as
// do devtools, Spotlight, and other apps — mid-read, all of them. Re-pin
// only when the page itself is hidden (reading position survives focus
// churn), and state-only: nothing is painted while hidden, and the enabled
// pin snaps on the first paint after the page returns.
window.addEventListener("blur", () => {
  if (document.visibilityState !== "hidden") return;
  transcriptPin.rePin(transcriptViewKey());
  // The re-pin's contract is that the first paint after the page returns
  // lands on the newest content; without spending the floor memo that paint
  // would skip the snap whenever nothing grew while hidden.
  const listEl = document.querySelector(".message-list");
  if (listEl) forgetPinnedFloor(listEl);
});

/// Re-render the transcript region. `full` selects the paint's scope: a
/// DELTA paint (the streaming scheduler's transcript-scoped callback — the
/// default) may take the bubble-only fast path below, because text deltas
/// change nothing outside the live bubble; a FULL render (renderChat, after
/// the chat pane's patch) must paint the whole section — the error card,
/// history changes, and the finalize handoff all live outside the bubble.
/// Degrades to the full render when no scoped callback is registered (raw
/// state/streaming tests, early startup) so callers can treat it as "paint
/// the streaming state, wherever that lands".
export function renderTranscript({ full = false } = {}) {
  if (!isPlainChatView()) {
    // The scoped path fired outside the view it can paint (tab switched
    // mid-stream, a benchmark/skills view up) — fall back to the full render,
    // which owns the view routing.
    requestRender();
    return;
  }
  const section = document.querySelector("#transcript");
  if (!section) {
    requestRender();
    return;
  }
  // A streaming text delta moves ONLY the live bubble — everything before it
  // is settled history whose blocks are byte-identical to the last paint.
  // Patch just the bubble subtree and skip the settled-history walk entirely
  // (morphdom keyed-diff short-circuits still visit every block; at hundreds
  // of messages that visit-per-delta was measurable churn on top of the parse
  // work). Falls back to the full section patch when the bubble isn't in the
  // DOM yet (it gets created), or whenever anything OUTSIDE the bubble could
  // have changed since the last section paint (history/approval/error changes
  // always arrive via wider renders). The pin state must NOT gate this path:
  // the jump-latest pill is constant markup synced paint-side (below), and a
  // pin-gated fast path would degrade to a full-section diff per delta
  // exactly while the operator was scrolled up reading — the window where
  // the diff cost hurts most.
  if (!full && state.streaming?.sessionId === state.selectedSessionId) {
    const bubble = section.querySelector('[data-tkey="live-bubble"]');
    if (bubble) {
      // The fast path returns before the section-level guard below, so feed the
      // paint-pressure clock here: a run's deltas are exactly the repaint load
      // whose stale surfaces the lull rebuild exists to discard.
      noteTranscriptPaint(section);
      patchStreamingBubble(bubble);
      invalidatePatch(section);
      // A mid-stream phase flip (thinking → responding → running <tool>)
      // must reach the composer's run activity strip without widening this
      // paint to the chat scope — the targeted refresh is the whole point.
      refreshRunActivityStrip(state.selectedSessionId, effectiveTodos(state.selectedSessionId));
      syncJumpPill(section);
      requestAnimationFrame(autoscrollTranscript);
      return;
    }
  }
  // The chat pane's own morph skips this section's children
  // (data-managed-children), so no outside pass can rewrite them behind this
  // root's bookkeeping — the identical-HTML fast path is valid, and a
  // re-render whose transcript didn't change (the common case for any-action
  // full renders on a fat thread) skips the walk entirely. That's why there's
  // no `force` here anymore.
  // A pending history prepend is compensated around THIS patch: measure the
  // seam block before morphdom inserts the older rows, write the offset back
  // after (the bracket is synchronous — no scroll event can interleave), and
  // spend the flag either way. A released pin is required: a bottom-pinned
  // view is positioned by snapPinnedToBottom, not by the seam.
  const listEl = section.querySelector(".message-list");
  const prependSeam = state.pendingHistoryPrepend && !transcriptPin.enabled
    ? capturePrependSeam(listEl)
    : null;
  state.pendingHistoryPrepend = false;
  frozenPaints = new WeakMap();
  patch(section, transcript(), { nodeKey: transcriptNodeKey });
  if (prependSeam) compensatePrependShift(prependSeam);
  hookTranscriptScroll(section);
  // Pane-width changes (window drag, docked-panel transition) leave a paint
  // raster taken at an intermediate width; this rebuilds it once the width
  // settles. Idempotent per section, so every paint may call it.
  guardTranscriptRepaint(section);
  if (state.streaming?.sessionId === state.selectedSessionId) {
    // The section patch re-rendered the live bubble wholesale (it lives
    // inside transcript()); the bubble fast path's tail memo is stale until
    // its next full patch, so make the next bubble paint take one.
    state.streaming.rowsStructureDirty = true;
  }
  syncJumpPill(section);
  requestAnimationFrame(autoscrollTranscript);
}

// Scroll-up hydration (F-DP-11): the transcript mounts a scroll listener on
// its list node — reaching the near-top band loads the next older history
// page under the reading anchor. Keyed by node identity: morphdom keeps one
// list node per view across repaints, and a WeakSet survives the patches
// without marking the DOM.
const scrollHooked = new WeakSet();

function hookTranscriptScroll(section) {
  const listEl = section.querySelector(".message-list");
  if (!listEl || scrollHooked.has(listEl)) return;
  scrollHooked.add(listEl);
  listEl.addEventListener("scroll", () => {
    if (listEl.scrollTop <= NEAR_TOP_PX) void requestOlderHistory();
    if (state.historyWindowSide === "head" && state.historyOffset > 0
      && listEl.scrollTop + listEl.clientHeight >= listEl.scrollHeight - NEAR_TOP_PX) {
      void requestNewerHistory();
    }
  });
}

/// ONE navigator in ONE slot: the transcript's only scroll affordance sits in
/// the column's bottom-right corner — the seat just above the composer and its
/// send button — and an arrow shows whichever way still has content to reach.
///   ↓  while the pin is released (the operator scrolled up to read) — back to
///      the live edge, the action a reader who left the bottom actually wants;
///   ↑  while the view rides the bottom but something is still above — unloaded
///      earlier pages, or the first row of a scrolled thread;
///   hidden when neither direction has anything to offer.
/// The two buttons share one grid cell (styles.css) and at most one is
/// un-hidden, so the slot can never render both.
/// The markup is constant so state changes never invalidate the transcript's
/// section paint — which means morphdom re-imposes the template's `hidden`
/// after every section paint, and this sync is what un-hides the slot. Runs
/// after each transcript paint, from autoscrollTranscript (post-full-render +
/// resize snaps), and on every message-list scroll (the pin releases mid-scroll,
/// with no paint scheduled behind it).
function syncJumpPill(section) {
  // Callers hand over either the transcript section (the paint paths) or the
  // scroller alone (the post-paint snap, the scroll handler, and the
  // jump-to-top swap only ever hold the list element) — and the rail is the
  // scroller's SIBLING, never its child. A list-rooted query therefore found
  // nothing and returned early, freezing the cap at whatever arrow the last
  // section paint left: ↓ stayed up after the operator scrolled back to the
  // live edge, and ↑ never surfaced on a scroll-driven release. Resolve
  // through the scroller's parent so both root shapes land on the same rail.
  const root = section ?? document;
  const rail = root.matches?.("[data-jump-latest]")
    ? root
    : (root.querySelector?.("[data-jump-latest]")
      ?? root.parentElement?.querySelector?.("[data-jump-latest]")
      ?? null);
  if (!rail) return;
  const offsetOpen = (state.historyOffset || 0) > 0;
  // The rail is the transcript section's sibling of the scroller, not a child
  // of it — the scroll geometry it reads lives on the list next door.
  const listEl = (rail.parentElement ?? document).querySelector(".message-list");
  // A head window already sits on the first row, so ↑ has nothing to reach
  // there; every other window has something above once the view has moved off
  // the top, loaded or not.
  const headWindow = state.historyWindowSide === "head" && offsetOpen;
  const somethingAbove = !headWindow && (offsetOpen || (listEl?.scrollTop ?? 0) > 0);
  const up = rail.querySelector('[data-action="jump-to-top"]');
  const down = rail.querySelector('[data-action="jump-to-latest"]');
  const released = !transcriptPin.enabled;
  if (down) down.hidden = !released;
  if (up) up.hidden = released || !somethingAbove;
  rail.hidden = !released && !somethingAbove;
}

/// The keyed-diff identity for transcript blocks: data-tkey on each top-level
/// block (message id / tool-call id / live-bubble / error-card), plus the
/// composer rows that carry data-node-key. Exported for the render tests.
export function transcriptNodeKey(el) {
  return el.getAttribute?.("data-tkey") || el.getAttribute?.("data-node-key") || null;
}

/// Stamp a top-level block with its data-tkey (see transcriptNodeKey).
function keyed(key, html) {
  return html.replace(/^(\s*<[a-z]+)/, `$1 data-tkey="${key}"`);
}

// Max composer textarea height before it scrolls internally (~8 lines). Shared
// between restoreComposerGrow (re-render path) and the input handler in
// actions.js so the two grow sites can never drift out of sync.
export const COMPOSER_MAX_HEIGHT = 200;

function restoreComposerGrow() {
  const ta = document.querySelector('[data-input="draft"]');
  if (!ta) return;
  // Respect a manual resize (P2): while the session carries an operator-
  // dragged height, re-apply it instead of the grow formula — morphdom
  // strips inline styles on re-render, so remembering (not skipping) is what
  // makes the dragged height survive streaming re-renders. Typing in the
  // draft clears the memory and auto-grow resumes.
  const userHeight = state.selectedSessionId
    ? state.composerUserHeights?.get(state.selectedSessionId)
    : null;
  if (userHeight) {
    ta.style.height = userHeight;
  } else {
    ta.style.height = "auto";
    ta.style.height = Math.min(ta.scrollHeight, COMPOSER_MAX_HEIGHT) + "px";
  }
  // Re-render is one of the three moments the draft changes (morphdom can also
  // carry a different value in), so the mirror repaints here — a re-render that
  // left the text mirror stale would show plain glyph-less text until the next
  // keystroke.
  syncComposerHighlight(ta);
}

// Non-modal OxLoop command-approval prompt. Renders only when there is a
// pending approval on the active session's run — it replaces the old
// Operations-panel approval card. No backdrop, no focus steal: it sits at the
// top of the workspace and the Approve/Deny buttons resolve the approval via
// the same `resolve-oxloop` action the ops panel used. The `cancel-oxloop`
// link tears down the whole run.
// Floating command-approval card, pinned just above the composer so it stays
// visible without scrolling and overlays the transcript instead of pushing
// layout. Approvals come from `approvalsForSession` — the live stream's cards
// plus the cards recovered from the gateway after a reload — so a pending
// decision survives the page it was raised on.
export function approvalFloater() {
  // approvalsForSession scopes to the viewed session, mirroring contextMeter()
  // and effectiveTodos(): a background run's tool-approval prompt (carrying
  // that other session's approvalId) must not render above this thread's
  // composer. Approving/Denying here would then act on a session the user
  // isn't viewing.
  const approvals = approvalsForSession(state.selectedSessionId);
  if (!approvals.length) return "";
  const folded = currentApprovalFold(approvals);
  // Memoized per approval set (e2e audit F3): the floater re-renders on every
  // streaming token (it lives inside the per-token-patched chatTab subtree),
  // and each rebuild re-parses the plan body's markdown. The approval payload
  // is immutable while pending, so an unchanged key returns the identical
  // string — which also lets `patch()`'s identical-HTML fast path skip the
  // composer diff entirely while an approval waits. The fold rides the key:
  // folding changes no payload, so without it the memo would hand the unfolded
  // stack straight back to the operator who just folded it.
  const memoKey = `${folded ? "folded" : "open"}|${JSON.stringify(approvals)}`;
  if (approvalFloaterMemo.key === memoKey) return approvalFloaterMemo.html;
  // role="alert" announces once when the floater appears. aria-live would
  // re-announce on every streaming-token re-render of the composer subtree
  // (the floater lives inside chatTab, which morphdom re-patches per token),
  // interrupting screen-reader users repeatedly during a pending approval.
  const cards = approvals.map((a) => approvalCard(a)).join("");
  const bar = stackNeedsFoldBar(approvals) ? approvalStackBar(approvals, folded) : "";
  const html = `<div class="approval-floater-stack${folded ? " approval-floater-stack--folded" : ""}">${bar}${cards}</div>`;
  approvalFloaterMemo = { key: memoKey, html };
  return html;
}

// Last (key, html) pair approvalFloater() served — module-local like the
// autocomplete dropdown's controller state.
let approvalFloaterMemo = { key: "", html: "" };

// The stack's fold: the batch the operator folded, and whether it is folded.
// The identity is the batch's approval-ID SET, not its payload — a card whose
// payload gains detail a beat later (a file write's raw arguments arriving after
// the row) keeps its identity, so it cannot spring the stack back open under the
// operator's cursor.
let approvalStackFold = { key: "", folded: false };

/// The batch's fold identity — which approvals the stack holds, by id.
function approvalStackKey(approvals) {
  return approvals.map((a) => String(a.approvalId)).join("|");
}

/// The fold the stack is showing right now, and the one place the slot is
/// allowed to go stale. The slot describes ONLY the batch on screen: a batch
/// that is not the one folded starts unfolded. That is what re-opens the stack
/// when a decision arrives — an unseen ask must never wait on an answer behind
/// a fold — and it is why a batch cannot resurrect the fold of an earlier one
/// that happened to hold the same ids, which would otherwise make the operator's
/// first click a visible no-op.
function currentApprovalFold(approvals) {
  const key = approvalStackKey(approvals);
  if (approvalStackFold.key !== key) approvalStackFold = { key, folded: false };
  return approvalStackFold.folded;
}

/// Fold or unfold the stack — the `toggle-approval-fold` action. The slot is
/// current by the time a click can arrive (the render that drew the bar synced
/// it), so this flips what the operator is looking at.
export function toggleApprovalStackFold() {
  const approvals = approvalsForSession(state.selectedSessionId);
  const key = approvalStackKey(approvals);
  approvalStackFold = {
    key,
    folded: !(approvalStackFold.key === key && approvalStackFold.folded),
  };
}

/// Whether the stack carries a card that can cover the transcript, and so needs
/// the fold at all. A plain command approval is one line — the tool, the
/// command, the verbs — and covers nothing worth reading behind it; a question,
/// a plan, or a file write's diff can fill most of the viewport, and any batch
/// stacks. The predicate is the card body's own compact branch (see
/// approvalCard), so "compact" here cannot drift from what the card renders.
function stackNeedsFoldBar(approvals) {
  if (approvals.length > 1) return true;
  const a = approvals[0];
  return a.toolName === "question" || a.toolName === "plan" || Boolean(approvalArgumentsDetails(a));
}

/// The stack's fold bar: the one control that uncovers the transcript behind a
/// pending question. The whole bar is the button, so the target spans the
/// stack, and it carries the count — folded, it is all that is left on screen,
/// and the operator who folded to read is still the operator a run is held on.
function approvalStackBar(approvals, folded) {
  const count = approvals.length;
  const noun = count === 1 ? "decision" : "decisions";
  const verb = folded ? "Expand" : "Minimize";
  return `<button type="button" class="approval-floater-stack-bar" data-action="toggle-approval-fold" aria-expanded="${!folded}" title="${verb} — ${folded ? `show the ${count} pending ${noun}` : "read the transcript behind"}" aria-label="${verb} the pending ${noun}">
      ${icon(folded ? "caret-up" : "caret-down")}
      <span class="approval-floater-stack-label">${count} ${noun} waiting</span>
    </button>`;
}

// The approval floater's keyboard arrival (F-DEL-36): a run halted on the
// operator's decision gets the focus convention the modals already have
// (modal-first-focus) — when the approval set first paints, seat the first
// focusable control of the first card so Tab/Enter reaches the decision
// without hunting through the transcript; never yank a caret mid-draft (the
// house re-seat rule); when the stack resolves under that focus, hand it
// back to the draft. The chime, rail chip, and OS banner announce the
// moment — this is what makes it reachable. Seated once per approval set:
// the composer subtree re-patches on every streaming token while pending.
let floaterSeatedKey = "";

function seatApprovalFloaterFocus({ focusWasInFloater, focusWasInEditable }) {
  const stack = document.querySelector(".approval-floater-stack");
  const active = document.activeElement;
  const lost = !active || active === document.body || active.isConnected === false;
  const restoreDraft = () => {
    try {
      document.querySelector('textarea[data-input="draft"]')?.focus();
    } catch {
      // A disabled draft (some run states) has nowhere to seat — focus
      // stays wherever the patch left it.
    }
  };
  if (!stack) {
    floaterSeatedKey = "";
    // The patch just removed the stack from under the focus it held (or
    // churned the form out from under a caret): hand focus back to the
    // draft so the next keystroke starts in the composer, not at the top
    // of the document. Focus the operator kept elsewhere is never touched.
    if ((focusWasInFloater || focusWasInEditable) && lost) restoreDraft();
    return;
  }
  const key = approvalFloaterMemo.key;
  if (focusWasInEditable) {
    // Mid-draft at the moment the set first painted: the caret rule —
    // record the set so no later patch of it ever seats, and hand back any
    // focus the insertion churn destroyed.
    floaterSeatedKey = key;
    if (lost) restoreDraft();
    return;
  }
  if (!key || key === floaterSeatedKey) return;
  floaterSeatedKey = key;
  const folded = stack.classList.contains("approval-floater-stack--folded");
  const heldByStack = Boolean(active && typeof active.closest === "function" && active.closest(".approval-floater-stack"));
  const heldByCard = Boolean(active && typeof active.closest === "function" && active.closest(".approval-floater"));
  // Focus already inside the stack (a batch's next card): leave it alone. The
  // one exception is a caret the fold itself stranded — the cards leave the
  // plane while folded, so a card control holding focus is now invisible, and
  // leaving it there is how a keyboard operator loses the caret entirely.
  if (heldByStack && !(heldByCard && folded)) return;
  const first = approvalSeatTarget(stack);
  if (first) {
    try {
      first.focus();
    } catch {
      // A control that refuses focus leaves focus where it is.
    }
  }
}

/// The control the keyboard seat lands on. The first focusable CARD control in
/// DOM order — showModal's fallback selector, so a command card seats on Approve
/// and a question card on its first option — or the stack's own bar when the
/// cards are folded away.
/// Every alternative carries the `.approval-floater` prefix on purpose: the fold
/// bar is the stack's chrome, it comes FIRST in document order, and a bare
/// alternative would match it — seating the caret on "Minimize" the instant a
/// run halted on a question.
function approvalSeatTarget(stack) {
  if (!stack.classList.contains("approval-floater-stack--folded")) {
    const inCard = stack.querySelector(
      ".approval-floater button, .approval-floater [href], .approval-floater input, .approval-floater select, .approval-floater textarea, .approval-floater [tabindex]:not([tabindex='-1'])"
    );
    if (inCard) return inCard;
  }
  return stack.querySelector("button, [href], input, select, textarea, [tabindex]:not([tabindex='-1'])");
}

/// One approval decision card inside the floater stack. Plan-mode entry/exit,
/// command, file-write, and `question` approvals all render through the same
/// surface — the payloads differ (see the branches below).
function approvalCard(a) {
  const isPlan = a.toolName === "plan";
  // The question tool models its ask as an approval (tool_name="question"):
  // it needs an ANSWER, not an approve/deny. Its card renders the full
  // question, optional option buttons, and a free-text input; resolving with
  // an answer rides the typed/chosen text in `resolved_by` so the model sees
  // what the operator actually said.
  const isQuestion = a.toolName === "question";
  // Both plan-mode ENTRY (the agent called enter_plan_mode) and EXIT (the agent
  // presented its plan) surface as tool_name="plan" — one consistent surface.
  // They're distinguished by the reason payload: entry carries a short why-I-
  // want-to-plan rationale; exit carries the full plan body (markdown, multi-
  // line, usually has headings/lists). A short/absent reason = entry; a
  // substantial reason = exit.
  const reason = (a.reason || "").trim();
  const isPlanEntry = isPlan && reason.length > 0 && reason.length < 160 && !reason.includes("\n");
  const isPlanExit = isPlan && !isPlanEntry;
  // Plan approvals render the full proposed plan (markdown) from `reason`; the
  // `preview` is just the one-line summary title. Command approvals render the
  // command verbatim in <code>. Question approvals render the question body.
  const body = isQuestion
    ? questionBody(a)
    : isPlanExit
      ? `<div class="approval-floater-plan">
          <div class="approval-floater-plan-label">Proposed plan${a.preview ? ` — ${esc(a.preview)}` : ""}</div>
          <div class="markdown-body approval-floater-plan-body">${renderMarkdown(reason)}</div>
        </div>`
      : isPlanEntry
        ? `<div class="approval-floater-plan">
            <div class="approval-floater-plan-label">Plan mode request</div>
            <div class="approval-floater-plan-body">Allow the agent to enter plan mode?${reason ? ` <em>${esc(reason)}</em>` : ""}</div>
          </div>`
        : (() => {
            const tool = a.toolName || "process_exec";
            const preview = a.preview || "";
            // A `network: true` escalation rides the approval's raw arguments
            // (attached server-side only when the agent asked for
            // connectivity). Approving this card opens the network, so the
            // card must say so above the command line — the one fact the
            // operator is actually deciding.
            let networkNote = "";
            try {
              const args = a.argumentsJson ? JSON.parse(a.argumentsJson) : null;
              if (args && args.network === true) {
                networkNote = `<div class="approval-floater-network">Network access requested — approving lets this command reach the internet.</div>`;
              }
            } catch {
              // Malformed arguments json: the badge is cosmetic; omit it.
            }
            return `<strong>${esc(tool)}</strong> wants to run${preview ? ":" : "."}
              ${networkNote}
              ${preview ? `<code>${esc(preview)}</code>` : ""}
              ${approvalArgumentsDetails(a)}`;
          })();
  // The verb matches the action: entry = "Allow plan mode", exit = "Approve
  // plan", question = "Send answer", command = "Approve".
  const approveLabel = isQuestion
    ? "Send answer"
    : isPlanExit
      ? "Approve plan"
      : isPlanEntry
        ? "Allow plan mode"
        : "Approve";
  // Questions decline instead of deny: the tool reports a declined question as
  // "the operator declined to answer".
  const denyLabel = isQuestion ? "Decline" : "Deny";
  // A delegation child's approval (recovered from the parent's listing): say
  // so, and which session is parked — the operator is approving work they
  // never see in this transcript otherwise.
  const childNote = a.child
    ? `<div class="approval-floater-child">Subagent${a.childSessionId ? ` <code>${esc(a.childSessionId.slice(0, 8))}</code>` : ""} is waiting on this approval.</div>`
    : "";
  // "Always allow": promotes a shell approval to
  // a session-wide command-prefix grant. The server derives
  // "<cmd> <arg0> <arg1> *" from the approved command, so approving `npm test`
  // once lets the agent run any `npm test …` variant for the rest of the
  // session. Shell tools only — file-write and plan/question approvals carry
  // no command-prefix semantics.
  const shellTool = a.toolName === "process_exec" || a.toolName === "exec_command";
  const preview = a.preview || "";
  const canSavePrefix = a.toolName === "process_exec" && a.reason === "process_exec requested command execution"
    && /^[a-zA-Z0-9 _./:=+-]+$/.test(preview) && preview.trim().split(/\s+/).length > 1;
  // Keyed by approval: a batch's cards are decided one at a time, so the diff
  // must move the untouched cards by identity instead of pairing them with
  // whichever card left the stack — otherwise answering the middle question
  // rewrites every card below it and takes their half-typed answers with it.
  return `<div class="approval-floater ${isPlan ? "approval-floater--plan" : ""}${isQuestion ? " approval-floater--question" : ""}" data-tkey="${approvalCardKey(a.approvalId)}" role="alert">
    <div class="approval-floater-body">
      ${childNote}
      ${body}
    </div>
    <div class="approval-floater-actions">
      <button type="button" class="primary" data-action="resolve-oxloop" data-approval="${esc(a.approvalId)}" data-approved="true">${approveLabel}</button>
      ${shellTool ? `<button type="button" data-action="resolve-oxloop" data-approval="${esc(a.approvalId)}" data-approved="true" data-always="true">Allow in this thread</button>` : ""}
      ${canSavePrefix ? `<button type="button" data-action="save-approval-prefix" data-approval="${esc(a.approvalId)}" data-prefix="${esc(preview)}">Approve &amp; save prefix…</button>` : ""}
      ${shellTool ? `<button type="button" class="ghost" data-action="resolve-oxloop" data-approval="${esc(a.approvalId)}" data-approved="true" data-escalate="unattended">Approve & unattended</button>` : ""}
      <button type="button" class="ghost" data-action="resolve-oxloop" data-approval="${esc(a.approvalId)}" data-approved="false">${denyLabel}</button>
    </div>
  </div>`;
}

/// Parse the question tool's structured `arguments_json` payload
/// (`{question, options: [{label, description}], multi_select}`) into render
/// shapes. Null when absent/unparseable/malformed — such cards fall back to
/// parsing the numbered text preview exactly as before.
function questionPayload(a) {
  if (!a?.argumentsJson) return null;
  let raw;
  try {
    raw = JSON.parse(a.argumentsJson);
  } catch {
    return null;
  }
  if (!raw || typeof raw !== "object") return null;
  const options = (Array.isArray(raw.options) ? raw.options : [])
    .map((o) => {
      if (typeof o === "string") return { label: o, description: "" };
      if (o && typeof o === "object" && typeof o.label === "string" && o.label.trim()) {
        return { label: o.label, description: String(o.description || "") };
      }
      return null;
    })
    .filter(Boolean);
  return {
    question: typeof raw.question === "string" ? raw.question.trim() : "",
    options,
    multiSelect: !!raw.multi_select,
  };
}

function optionButton(opt, { multiSelect, approvalId }) {
  const description = opt.description
    ? `<span class="approval-question-option-desc">${esc(opt.description)}</span>`
    : "";
  const label = `<span class="approval-question-option-label">${esc(opt.label)}</span>`;
  // Multi-select toggles never resolve on click — they flip their pressed
  // state and reflect the picks into the card's answer input; only
  // "Send answer" resolves. Single-select keeps the one-click answer.
  const action = multiSelect ? "toggle-question-option" : "resolve-oxloop";
  const resolveAttrs = multiSelect
    ? `data-option-label="${esc(opt.label)}" data-live-state-key="${liveStateKey("pick", approvalId, opt.label)}"`
    : `data-approval="${esc(approvalId)}" data-approved="true" data-answer="${esc(opt.label)}"`;
  return `<button type="button" class="ghost approval-question-option" data-action="${action}" ${resolveAttrs}${multiSelect ? ' aria-pressed="false"' : ""}>${label}${description}</button>`;
}

// Stable identity of an operator-owned control inside an approval card: the
  // approval it answers plus what the control is (the free-text answer, one
  // named option). patch() leaves a keyed control alone while the incoming
  // template carries the same key, so a pick or a half-typed answer survives the
  // renders that land while the run waits for the answer — and a different
  // approval reusing the slot still starts empty.
function liveStateKey(...parts) {
  return parts.map((part) => esc(String(part))).join(":");
}

// The card's diff identity: one approval, one key. See approvalCard().
function approvalCardKey(approvalId) {
  return `approval:${esc(String(approvalId))}`;
}

/// The question tool's card body: the full question text, option cards, and a
/// free-text input for anything else. Options come from the structured
/// `arguments_json` payload when present (labels + descriptions, plus
/// multi-select toggles); otherwise the numbered tail of the text preview is
/// parsed as before.
function questionBody(a) {
  const payload = questionPayload(a);
  const reason = (a.reason || "").trim();
  const lines = reason ? reason.split("\n") : [];
  const textQuestion =
    (lines[0] || "").trim() ||
    String(a.preview || "").trim() ||
    "The agent asked a question.";
  const question = payload?.question || textQuestion;
  // The answer field is the operator's own text while the question is up.
  const answerInput = (placeholder) =>
    `<input type="text" class="approval-question-input" data-question-answer data-live-state-key="${liveStateKey("answer", a.approvalId)}" placeholder="${placeholder}" aria-label="Your answer to the agent's question">`;

  if (payload?.options?.length) {
    const buttons = payload.options
      .map((opt) => optionButton(opt, { multiSelect: payload.multiSelect, approvalId: a.approvalId }))
      .join("");
    const labelSuffix = payload.multiSelect ? " — pick any that apply" : "";
    const placeholder = payload.multiSelect
      ? "Picked options land here — edit or type your own…"
      : "Type your answer…";
    return `<div class="approval-floater-question">
      <div class="approval-floater-question-label">Question${esc(labelSuffix)}</div>
      <div class="approval-floater-question-text">${esc(question)}</div>
      <div class="approval-question-options${payload.multiSelect ? " approval-question-options--multi" : ""}">${buttons}</div>
      ${answerInput(placeholder)}
    </div>`;
  }

  const options = lines
    .slice(1)
    .map((line) => line.match(/^\s*\d+\.\s+(.+)$/)?.[1]?.trim())
    .filter(Boolean);
  const optionButtons = options
    .map(
      (opt) =>
        `<button type="button" class="ghost approval-question-option" data-action="resolve-oxloop" data-approval="${esc(a.approvalId)}" data-approved="true" data-answer="${esc(opt)}">${esc(opt)}</button>`,
    )
    .join("");
  return `<div class="approval-floater-question">
    <div class="approval-floater-question-label">Question</div>
    <div class="approval-floater-question-text">${esc(question)}</div>
    ${options.length ? `<div class="approval-question-options">${optionButtons}</div>` : ""}
    ${answerInput("Type your answer…")}
  </div>`;
}

// The header stays chrome-free: per-thread actions live in the sidebar row
// menus (right-click / kebab — threadMenuItems), the detail sweep lives on
// the transcript's right-click menu, and the panel toggle is the one
// always-relevant control. The one exception is the waiting chip below — a
// decision on ANOTHER thread is not this thread's action, it is this
// thread's blind spot.
/// Cross-thread pending-decision chip (the header's agent-row). The rail
/// carries per-thread "needs you" chips, but on a phone the rail is a thin
/// strip and the sidebar a closed drawer — the report that founded this chip
/// was an operator who never found the question at all. The chip names the
/// count and the first waiting thread; the whole chip is the jump (the same
/// select-session action the rail cards use). The viewed thread's own
/// approvals render as the floater/sheet, so the chip stands down while the
/// decision is already on screen. Freshness rides the recovery pipeline:
/// recoverPendingApprovals/retireRecoveredApproval render on change (the
/// rail covers itself with approvalSig; the header has no signature gate).
export function pendingDecisionChip() {
  const waiting = (state.sessions || [])
    .filter((s) => s.session_id && s.session_id !== state.selectedSessionId)
    .map((s) => ({ session: s, count: approvalsForSession(s.session_id).length }))
    .filter((entry) => entry.count > 0);
  if (!waiting.length) return "";
  const total = waiting.reduce((sum, entry) => sum + entry.count, 0);
  const first = waiting[0];
  const label = first.session.title || "a thread";
  const more = waiting.length > 1 ? ` · +${waiting.length - 1} more` : "";
  return `<button type="button" class="pending-decision-chip" data-action="select-session" data-session="${esc(first.session.session_id)}" title="Jump to ${esc(label)} — a run is holding on ${total} pending decision${total === 1 ? "" : "s"}"><strong>${total}</strong> waiting — ${esc(label)}${more}</button>`;
}

export function chatHeader(session) {
  const parentBack = session?.parent_session_id
    ? `<button type="button" class="swarm-parent-back" data-action="select-session" data-session="${esc(session.parent_session_id)}">← Back to parent swarm</button>`
    : "";
  return `<header class="chat-header centered">
      <div class="chat-heading">
        ${parentBack}
        <div class="chat-title-row">
          <h2 class="chat-title" title="${esc(chatTitleTooltip(session))}">${esc(session?.title || "New chat")}</h2>
          ${sessionIdChip(session)}
        </div>
        <div class="agent-row">
          ${!configuredProvidersLength() ? `<button type="button" class="link" data-action="providers" title="Configure a model endpoint and API key to start chatting">Connect a model provider…</button>` : ""}
          ${pendingDecisionChip()}
          ${workspaceChip(session)}
          ${progressChip(session)}
          ${contextMeter(session)}
          ${watchingChipHtml(watchingViewers(state.selectedSessionId))}
        </div>
      </div>
      <div class="chat-controls">
        ${panelToggle()}
      </div>
    </header>`;
}

/// The session's id as a click-to-copy chip beside the title: the obvious
/// copy-session-id affordance — visible on every open thread, one click,
/// no menu dive. The chip shows the id's head (a UUID ellipsized); the click
/// copies the FULL id via the shared copy-session-id handler (which also
/// carries the confirmation toast), so the display never truncates what the
/// clipboard receives. (Exported for the copy affordance's render tests.)
export function sessionIdChip(session) {
  const id = session?.session_id || "";
  if (!id) return "";
  const head = id.length > 12 ? `${id.slice(0, 8)}…` : id;
  return `<button type="button" class="session-id-chip" data-action="copy-session-id" data-session="${esc(id)}" title="Session ID: ${esc(id)} — click to copy" aria-label="Copy session ID ${esc(id)}">${icon("copy")}<span aria-hidden="true">${esc(head)}</span></button>`;
}

/// The persistent panel handle — rendered regardless of the panel's or
/// Canvas's state (the panel's own chrome exists only while it is open, so
/// this is the always-available entry point). Opens the dock on its launcher
/// grid — Canvas, Review, Explorer are tabs reached from there, there is no
/// dedicated Canvas header button — closes the dock when open, and recalls a
/// floated panel to the dock.
///
/// One direction rule for the glyph: it points where the panel goes when
/// clicked. Closed or floating, the panel is pulled IN (`«`); open, it is
/// pushed OUT (`»`). A fixed layout rectangle said the same thing open and
/// closed, which is what made the button read as decoration.
function panelToggle() {
  const visible = sidePanelVisible();
  const label = state.sidePanel.floating
    ? "Bring the panel back to the dock"
    : visible
      ? "Close the panel"
      : "Open the panel — Canvas, Review, Explorer";
  const glyph = visible && !state.sidePanel.floating ? "chevrons-right" : "chevrons-left";
  return `<button type="button" class="icon panel-toggle${visible ? " active" : ""}" data-action="toggle-side-panel" aria-pressed="${visible}" aria-label="${label}" title="${label}">${icon(glyph)}</button>`;
}

/// The title's hover tooltip: the thread title plus the metadata the old meta
/// row carried — message count and last-updated. Folding it here (instead of a
/// dedicated grid row) is what takes the header from five rows to two; the
/// data stays reachable on hover of the title that owns it.
export function chatTitleTooltip(session) {
  const title = String(session?.title || "New chat");
  if (!session) return title;
  const bits = [title];
  const count = valueOf(session, "message_count", "messages_count") || absoluteHistoryLength();
  bits.push(`${count} message${count === 1 ? "" : "s"}`);
  if (session.updated_at) {
    // The full localized instant — the same hover contract the old meta's
    // Updated span carried (the #479 recency family).
    bits.push(`Updated ${fullInstantText(session.updated_at)}`);
  }
  return bits.join(" · ");
}

/// The workspace chip, rendered in the agent row (next to the model select) —
/// moved out of the old meta line so the header reads in two rows. The chip
/// keeps its live hover affordance: the full path, and the auto-created
/// workspace explanation + fix path.
export function workspaceChip(session) {
  const root = String(session?.project_root || "").trim();
  if (!root) return "";
  const auto = isAutoDerivedWorkspace(root);
  const name = root.split("/").filter(Boolean).at(-1) || root;
  const title = auto
    ? `${root} — auto-created for this thread (starts empty). Bind a project folder via the chat overflow → Workspace…`
    : root;
  return `<span class="workspace-signal${auto ? " workspace-signal--auto" : ""}" title="${esc(title)}">${icon("folder")} ${esc(name)}${auto ? " · auto" : ""}</span>`;
}

/// The persistent Progress entry — the plan strip's surviving summary row. A
/// compact checklist chip (icon + done/total) rendered whenever the viewed
/// session has a goal or any checklist items — plan sessions and goal sessions
/// alike. Clicking toggles the Progress HUD (the pinnable full-checklist
/// window); without this chip the HUD's only opener was the todos_updated
/// auto-open, so once dismissed — any outside click while unpinned — it stayed
/// gone for the rest of the run with no way back.
export function progressChip(session) {
  if (!session) return "";
  const sessionId = state.selectedSessionId;
  const todos = effectiveTodos(sessionId);
  const goal = goalForSession(sessionId);
  if (!goal && !todos.length) return "";
  const open = state.floatWindows.progress?.open === true;
  const counts = todoCounts(todos);
  return `<button type="button" class="progress-chip${open ? " progress-chip--open" : ""}" data-action="toggle-progress-window" aria-pressed="${open}" title="Session progress — ${counts.done} of ${todos.length} done · click to ${open ? "hide" : "show"} the checklist window">${icon("checklist")}${todos.length ? `<span class="progress-chip__count">${counts.done}/${todos.length}</span>` : ""}</button>`;
}

/// A compact context-usage ring in the chat header. Reads the live pressure
/// from `state.streaming.contextPressure` (updated by the `context_pressure`
/// activity the OxLoop emits each iteration). The meter is a small circular
/// gauge that fills by percent — a shape parsed in peripheral vision — with
/// an 11px muted percent label beside it. The fill tracks the share of the
/// model's FULL window (the compaction budget is an internal trigger, not
/// the limit); the `used / window · compacts at …` numbers live in the
/// title/aria-label. The fill still turns amber at ≥0.8 and red at ≥1.0 of
/// the compaction BUDGET pressure, so the warning point is unchanged.
/// Clicking opens the full category breakdown (Context window), so the ring
/// doubles as a button. Hidden entirely when there's no pressure data yet
/// (fresh session). Rendered as a `<button>` so it's keyboard-focusable and
/// announces as a control; the action handler fetches GET /context on
/// demand. Exported for unit tests — the DOM path is not usable for them
/// because happy-dom (the test DOM) breaks nextSibling linking after a
/// <select>, which drops the meter node in the morphdom diff (a test-env-only
/// artifact; real WebKit is unaffected).
export function contextMeter(session) {
  if (!session) return "";
  // The session-scoped context store (state/context-usage.js) is the one
  // reader: the badge, the composer ring, and the Context window all quote
  // this frame, so they can never disagree. It is keyed by session, so a
  // background run's frames stay on its own thread — and unlike the old
  // per-stream copy it survives the run's teardown, so the number the badge
  // shows after a run is the one the gateway reports, not the last boundary
  // frame.
  const cp = contextFrame(session.session_id);
  if (!cp) return "";
  // The first context_pressure activity at run start can arrive with zeros
  // (pressure 0, estimated_tokens 0, budget_tokens 0) before the real budget
  // is known. Rendering that as "0%" is noise — hide the meter until there's
  // a real denominator to report against.
  if (!cp.budget && !cp.window) return "";
  // Window-first denominator (shared helper with the Context window): the
  // compaction budget made a 1M-window model read as 524k.
  const usageView = windowUsageView(cp.tokens ?? 0, { window: cp.window ?? 0, budget: cp.budget ?? 0 });
  const pct = usageView.denominator > 0 ? usageView.pct : 0;
  const state_class = contextPressureClass(cp.pressure);
  const usedLabel = formatTokens(cp.tokens ?? 0);
  const denomLabel = usageView.denominator > 0 ? formatTokens(usageView.denominator) : "?";
  // The hover title names the compaction point the percent doesn't quote.
  // The hover title names the compaction point the percent doesn't quote —
  // the shared wording, share included (C5).
  const compacts = compactsClauseText(usageView, cp.budget);
  const compactLine = compacts ? ` · ${compacts}` : "";
  // Two estimator bases, named when they disagree: the ring prices the
  // provider-anchored projection while the Context window's headline prices
  // the chars÷4 surface estimate — dense transcripts tokenize well below 4
  // chars/token, so a ring reading above the donut's is two bases, not drift.
  // The chars÷4 figure rides on refreshed frames only (see
  // refreshContextPressureFromServer); absent it, the title stays as-is.
  const DIVERGENCE_RATIO = 1.15;
  const divergent = typeof cp.estimated === "number" && (cp.tokens ?? 0) > 0
    && (cp.estimated > cp.tokens * DIVERGENCE_RATIO || cp.estimated < cp.tokens / DIVERGENCE_RATIO);
  // The divergence rides the FACE too, not just the tooltip (C2): a bare
  // percent next to a window quoting a different number is what read as a
  // bug. Short form here; the title carries the full sentence.
  const estLabel = divergent ? ` · est ${formatTokens(cp.estimated)}` : "";
  const rawEstimate = divergent
    ? ` · est ${formatTokens(cp.estimated)} by raw estimate`
    : "";
  return `<button type="button" class="context-meter ${state_class}" data-action="show-context" title="${usedLabel} / ${denomLabel} tokens (projected)${rawEstimate}${compactLine} · click for breakdown" aria-label="Context usage ${pct}% of ${usageView.windowKnown ? "window" : "budget"}, open breakdown">
    ${contextRingHtml(pct)}
    <span class="context-ring-label">${pct}%${estLabel}</span>
  </button>`;
}

/// The session's goal row, scoped to the session being rendered (a stale
/// goal from the previous session must not render on another thread).
/// Exported for the Progress HUD's goal line — the same scoped read, so the
/// overlay and the HUD can never disagree about whether a goal belongs here.
export function goalForSession(sessionId) {
  const goal = state.goal;
  return goal && goal.sessionId === sessionId ? goal : null;
}


/// During a run, the `todos_updated` activity shadows the cold-loaded list on
/// `state.streaming.todos`; during a swarm run the banner's own todos poll
/// (`state.swarm.todos`, refreshed every poll tick) plays the same role for
/// the Big Brain's plan before the live bubble seeds; otherwise fall back to
/// `state.todos`. Scoped to the session being rendered: a run on the PREVIOUS
/// session keeps emitting todos_updated into state.streaming after a switch
/// (the run keeps going in the background), and showing its live plan on
/// another thread is misleading. Exported for the Progress HUD and the goal
/// overlay — the same resolver feeds both, so they can never disagree.
export function effectiveTodos(sessionId) {
  const stream = state.streams[sessionId];
  const live = stream ? stream.todos : undefined;
  if (Array.isArray(live)) return live;
  const swarm = swarmForSession(sessionId);
  if (swarm && Array.isArray(swarm.todos) && swarm.todos.length) return swarm.todos;
  return state.todos || [];
}

/// Surfaces a non-nominal last run on cold load — the headline long-horizon
/// recovery affordance. When a run was interrupted (gateway restart), hit the
/// turn limit, or errored, the transcript otherwise just stops mid-task with
/// no explanation. This banner names the outcome in plain language and offers
/// a one-click Resume (re-send the last user message via `retry-stream`).
/// Hidden when the run completed/cancelled normally, while a run is live
/// (state.streaming carries its own status), or once the operator has dismissed
/// that run (state/run-dismissals.js — the banner keys off the session's newest
/// durable run, so without an acknowledgment an old interruption re-appeared on
/// every app open). Pure function over state.lastRun.
/// The stalled-run surface (state/run-watch.js): an active run with no
/// observable activity for STALL_THRESHOLD_MS renders as *stalled*, not
/// running — a dead backend must never look like a busy one. Offers the same
/// Stop the busy composer shows; the runner's own 10-minute provider stall
/// abort remains the backend backstop.
export function runStalledBanner() {
  if (!isRunStalled()) return "";
  const stopAction = isStreaming() ? "stop-stream" : "cancel-active-run";
  return `<div class="run-banner run-banner--stalled" role="status">
      <span class="run-banner__message">No activity for ~5 min — it may still be working; long tool calls and slow providers go quiet. The harness aborts a silent provider stream after 10 minutes, so stopping is your call, not the only one.</span>
      <button type="button" class="run-banner__resume" data-action="${stopAction}">${icon("stop")} Stop</button>
    </div>`;
}

/// Run statuses that mean "in progress", never "ended badly" — the wire forms
/// of `RunStatus::{Queued, Running, Paused}`. `is_active()` on the Rust side is
/// the same set; the banner must never read one of these as an outcome.
const IN_FLIGHT_RUN_STATUSES = new Set(["queued", "running", "paused"]);

export function runStatusBanner() {
  if (isStreaming()) return ""; // a live run renders its own status
  // A swarm or router run that is live OR ended non-nominally renders its own
  // banner/summary card. Don't stack the stale resume/retry surface on top of
  // it: while live, its Resume would replay the old message into the new run;
  // once failed/cancelled, the summary card's own Retry (retry-swarm /
  // retry-router) would sit beside a diverging retry-stream button. A
  // completed swarm/router summary carries no retry, so it doesn't conflict.
  const swarm = swarmForSession(state.selectedSessionId);
  const router = routerForSession(state.selectedSessionId);
  if ((swarm && swarm.status !== "completed") || (router && router.status !== "completed")) return "";
  const run = state.lastRun;
  if (!run) return "";
  const status = String(run.status || "");
  // Other nominal endings: nothing to surface.
  if (status === "completed" || status === "cancelled" || status === "succeeded") return "";
  // A run the gateway still reports as in flight has failed at nothing: this
  // banner reports OUTCOMES. A swarm child is the case that made it matter —
  // `RunKind::SwarmChild` sits deliberately outside the supervisor's per-
  // session top-level snapshot, so a LIVE child's cold load arrives with
  // `active_run: null` and its running row in `runs[0]`; no stream attaches,
  // `isStreaming()` is false, and the status fell through to the unknown-
  // category copy: "Something went wrong." with a Retry (which would re-send
  // into a working child) over a transcript that was merely in progress.
  if (IN_FLIGHT_RUN_STATUSES.has(status)) return "";
  const runId = String(run.run_id || run.runId || "");
  if (isRunDismissed(runId)) return "";
  // A client-side failure is owned by the error card: no gateway run record
  // exists behind it, so the card is the surface that survives a reload and
  // the only one that carries Dismiss + the provider fix path. This banner
  // mirrored it into a second Retry/Dismiss pair — and dismissing either one
  // left the other standing.
  if (run.clientError) return "";
  // The shell replaces any gateway it did not start, so relaunching, updating
  // or rebuilding the app stops whatever run that gateway was driving. The run
  // is gone and the operator did nothing to cause it: this surfaces as a
  // quiet note naming the cause, not as a warn-toned card demanding a Resume
  // decision. A zombie-reap interruption (the gateway stayed up, the driving
  // task died) still keeps its Resume — that work was really lost.
  const restartCaused = status === "interrupted" && interruptedByRestart(run);
  let message = errorMessageForCategory(status, run.error, run);
  // Budget-death honesty: a max-iterations stop with source edits
  // and never-run suites must name them — "the tree is unverified" is data,
  // not something the operator discovers by running the tests.
  if (
    status === "max_iterations"
    && Array.isArray(run.budgetUnverifiedSuites)
    && run.budgetUnverifiedSuites.length
  ) {
    message += ` Unverified suites (never ran): ${run.budgetUnverifiedSuites.join(", ")}.`;
  }
  // max_iterations stopped a HALF-DONE run: its state is persisted, so the
  // honest one-click fix is a continuation prompt — re-sending the original
  // request (retry-stream) would redo the work from scratch and hit the same
  // Budget.
  const action = restartCaused
    ? ""
    : (status === "max_iterations"
      ? `<button type="button" class="run-banner__resume" data-action="continue-stream">Continue</button>`
      : (status === "interrupted"
        ? `<button type="button" class="run-banner__resume" data-action="retry-stream">Resume</button>`
        : `<button type="button" class="run-banner__resume" data-action="retry-stream">Retry</button>`));
  // The inline error card is transient (cleared when the history reload lands),
  // so the durable banner is where a failed provider run leaves the operator —
  // it must offer the same one-click fix path as the card.
  const providersFix = providersFixableCategory(status)
    ? `<button type="button" class="run-banner__resume" data-action="providers">Providers…</button>`
    : "";
  // Dismiss retires a run the operator has read. It is keyed on the run id, so
  // the acknowledgment survives cold loads while a fresh run's outcome (a new
  // id) still surfaces. Client-side failures carry no run id — Dismiss then
  // just clears the in-memory banner, which is all there is to clear.
  const dismiss = runId
    ? `<button type="button" class="run-banner__dismiss" data-action="dismiss-run-banner" data-run-id="${esc(runId)}" title="Hide this until a newer run ends non-nominally">Dismiss</button>`
    : `<button type="button" class="run-banner__dismiss" data-action="dismiss-run-banner" title="Hide this">Dismiss</button>`;
  return `<div class="run-banner run-banner--${restartCaused ? "notice" : esc(status)}" role="status" data-run-id="${esc(runId)}">
      <span class="run-banner__message" title="${esc(bannerRunDetail(status, run))}">${esc(message)}</span>
      ${action}${providersFix}${dismiss}
    </div>`;
}

/// Whether an `interrupted` run was stopped by the gateway restarting rather
/// than by the zombie reaper (a driving task that died while the gateway stayed
/// up). The two write different diagnostics and only the first is a restart —
/// dating the other one to the reap would name an event that never happened.
function interruptedByRestart(run) {
  return String(run?.error || "").trim() === "Run interrupted by shutdown";
}

/// The banner's hover detail: the full instant of the run's end plus, for a
/// restart-interruption, the mechanism behind it — the desktop shell replaces
/// any gateway it did not start, so relaunching/updating the app (or a rebuild
/// in dev) stops whatever run that gateway was driving mid-flight. The visible
/// copy stays short; this is where the "why" lives.
function bannerRunDetail(status, run) {
  const ended = fullInstantText(run.finished_at || run.started_at);
  if (status === "interrupted" && interruptedByRestart(run)) {
    const mechanism = "OxAgent replaces a gateway it did not start, so relaunching or updating the app stops any run that gateway was driving.";
    return ended ? `Ended ${ended}. ${mechanism}` : mechanism;
  }
  return ended ? `Ended ${ended}.` : "";
}

/// Context compaction lives in the context window behind the composer's
/// gauge — the surface that shows the pressure that motivates it — never the
/// header; the run-active gate sits in the compact-session handler.

// Composer action-button enable gates — the single source of truth shared by
// the template (render time) and syncComposerSendState (typing time), so the
// two can't drift. `draftUsable` covers the draft + attachment combination;
// swarm mode additionally requires the swarm config ready (a goal is
// mandatory there — attachments don't substitute), which the template's
// swarm branch applied inline before this helper existed.
function composerGates() {
  // A compose mode owns the draft, and the draft is the command's argument —
  // an empty one still submits (the bare command reads the current value back
  // rather than writing), so the draft gate lifts while armed.
  if (getComposingSlashCommand(state.selectedSessionId)) {
    return { draftUsable: true, submitDisabled: false };
  }
  const draftEmpty = !currentDraft().trim();
  // Attachment-only sends are valid (send this screenshot/PDF with no caption)
  // — the submit handler and the queue both accept them, so the Send gate must
  // not dead-end that path.
  const haveAttachments = (state.attachments?.length || 0) > 0;
  const draftUsable = !draftEmpty || haveAttachments;
  const launchArmed = getSwarmLaunchArmed(state.selectedSessionId);
  const swarmReady = !launchArmed || swarmReadiness().ready;
  return { draftUsable, submitDisabled: launchArmed ? (!swarmReady || draftEmpty) : !draftUsable };
}

/// The mid-run pill's two faces. One pill at all times: words in the box, it
/// is Send — and a mid-run Send takes the behavior Settings → Advanced stores
/// (state.sendWhileRunning). Interrupt (the default): the run stops, the
/// draft rides the session queue, and the run's terminal drain fires it as
/// the fresh turn, partial output kept. Queue: the run is left alone and the
/// same drain delivers the draft at the run's natural end. Run live and the
/// box empty, it is Stop — the cancel, never a send. Holding Send takes the
/// other behavior (⌘Enter stays Steer). The per-kind data-action literals
/// stay inline — the delegated-actions census greps the source for each
/// handler's emission site.

/// The mid-run Send's hover/focus advice: what a plain press does, named,
/// plus the one gesture that reaches the other. Built from the same resolver
/// the dispatch reads, so the pill can never promise an interrupt that the
/// click delivers as a queue. Hover and keyboard focus both reveal it, and it
/// is the button's aria-describedby — a screen reader hears it before the
/// press, not after.
function midRunSendAdvice() {
  return midRunSendBehavior() === "queue"
    ? "Click: queue until this run finishes · Hold: interrupt and send now"
    : "Click: interrupt and send now · Hold: queue until this run finishes";
}


/// The draft gate the mid-run pill last rendered with (Stop when false, Send
/// when true) — the boundary-crossing tracker for the in-place gate below.
let pillBoundaryGate = null;

/// Live mirror of the composer's action-button gates when only the draft
/// changed (typing). A full renderChat per keystroke would reflow the
/// transcript and — worse — replace the focused textarea, yanking the caret;
/// the enable state can instead be recomputed in place from live state. The
/// template remains the source of truth (composerGates); this applies the
/// same conditions to the existing DOM without a re-render. Actions that
/// change sending/swarm/router/… states already re-render, so only the
/// draft-input path needs this.
export function syncComposerSendState() {
  const form = document.querySelector('[data-form="send-message"]');
  if (!form) return;
  const gates = composerGates();
  // A queued draft lives in this box, so typing edits it — keep the queue in
  // step before anything else reads it.
  syncQueuedDraft();
  for (const btn of form.querySelectorAll("button[type='submit']")) {
    btn.disabled = gates.submitDisabled;
  }
  // The gateway tier's Send is a type="button" — a real submit would race the
  // active run — so the loop above never reaches it and it kept whatever the
  // last full render said. Arm it on the same draft gate as the stream tier's
  // Send, in place, so typing arms both tiers identically.
  const busySend = form.querySelector("[data-action='busy-send']");
  if (busySend) busySend.disabled = !gates.draftUsable;
  // The one-pill swap (Stop ↔ Send) is structural, so crossing the
  // empty↔non-empty boundary mid-run costs exactly ONE render — typing
  // inside a state only moves the in-place gates above, never re-renders.
  // Idle there is no swap (the pill is submit-gated), so the tracker resets.
  const midRun = Boolean(state.oxloop) || isStreaming(state.selectedSessionId);
  if (!midRun) {
    pillBoundaryGate = null;
    return;
  }
  if (pillBoundaryGate !== null && pillBoundaryGate !== gates.draftUsable) {
    pillBoundaryGate = gates.draftUsable;
    requestRender();
    return;
  }
  pillBoundaryGate = gates.draftUsable;
}

// Boot focus for the composer. The primary input is never focused on cold
// start — activeElement stays on <body> and a keyboard user must Tab through
// the whole sidebar before they can type. The session-switch and
// router/swarm-launch paths all focus the draft (actions/sessions.js,
// actions/router.js, actions/swarm.js); boot should match. Deliberately
// conservative: never steal focus from the onboarding modal or from anything
// the user focused while the initial load raced.
export function focusComposerIfIdle() {
  if (document.querySelector("dialog[open]")) return false;
  // A failed boot makes the error banner the actionable surface (its Retry is
  // the only recovery action), and the banner sits BEFORE the composer in tab
  // order — focusing the composer here would put it behind the keyboard
  // user's back; forward Tab never wraps to it. Leave focus at the document
  // start so the walk hits the banner controls.
  if (state.error) return false;
  const active = document.activeElement;
  if (active && active !== document.body && active !== document.documentElement) return false;
  const draft = document.querySelector('textarea[data-input="draft"]:not(:disabled)');
  if (!draft) return false;
  draft.focus();
  return true;
}

/// The chat column: header, transcript pane, and the composer form.
///
/// The composer form has exactly three grid children — `.composer-notices`,
/// `.composer-input-row`, `.composer-footer` — and the notice rows all live
/// inside the first one. That shape is load-bearing: morphdom matches children
/// by position, so a notice row coming or going as a DIRECT sibling of the
/// input row shifted every later row, morphed the input row into the
/// neighbour's markup, and rebuilt the textarea. The draft text came back from
/// state (so it looked intact) but a fresh textarea's caret sits at 0 — typing
/// resumed at the start of the message, most visibly the moment a run finished
/// and the activity strip was released. `.composer-notices` keeps the input
/// row's position fixed; the two rows are keyed as well (data-node-key), so
/// their identity survives any future row that lands outside the wrapper.
function chatTab() {
  const session = selectedSession();
  const sending = isStreaming();
  const launchArmed = getSwarmLaunchArmed(state.selectedSessionId);
  const autoArmed = getPickerAuto(state.selectedSessionId);
  const swarmRunning = isSwarmActive(state.selectedSessionId);
  const routerRunning = isRouterActive(state.selectedSessionId);
  // A run reported by the gateway's authoritative active_run (state.oxloop) —
  // live even when the desktop has no in-flight stream (e.g. after a reload
  // while the gateway kept the run going). Surfaced so the Stop button appears
  // and the composer disables, mirroring the client-side streaming case.
  // state.oxloop itself IS the active run object (assigned from the
  // /oxloop endpoint's active_run field in api.js), so the truthiness check is
  // on state.oxloop directly — not state.oxloop.active_run (which would be
  // active_run.active_run, always undefined).
  const gatewayRunActive = !!state.oxloop;
  // A swarm or router run occupies the composer just like a stream does: the
  // textarea is disabled and the primary button becomes Stop. A gateway-run
  // (oxloop) is different: the textarea stays live and the primary button
  // becomes Steer — mid-run steering injects
  // the draft into the running turn's next iteration instead of waiting.
  const busy = sending || swarmRunning || routerRunning || gatewayRunActive;
  const inputDisabled = swarmRunning || routerRunning;
  const editing = Number.isInteger(state.editingMessageIndex);
  // The banner must say WHICH message resend will replace — a bare "Editing a
  // message" is ambiguous when drafts are long or messages similar (cycle
  // 102). The excerpt truncates; the full text rides in the title.
  const editingMessage = editing ? messageAtIndex(state.editingMessageIndex) : null;
  const editingExcerpt = editingMessage
    ? truncateText(String(editingMessage.content ?? ""), 64) || "(attachment-only message)"
    : "";
  const queued = queuedMessages(state.selectedSessionId);
  const gates = composerGates();
  const draftUsable = gates.draftUsable;
  // Accent the composer while a deliberate swarm launch is armed so the
  // operator sees, before sending, that this Send launches a swarm rather than
  // an ordinary turn. (Auto is a picker selection — its ✦ mark carries the
  // signal; the Grug toggle is a permission, not a dispatch mode, so it never
  // accents the composer.)
  const composerClass = launchArmed && !busy
    ? "composer centered composer--swarm"
    : "composer centered";
  const composing = getComposingSlashCommand(state.selectedSessionId);
  const composingLabel = getComposingSlashLabel(state.selectedSessionId);
  // The one action pill's run kind — the footer's whole send/stop surface
  // derives from it: words in the box → Send (mid-run: interrupt + deliver);
  // run live and the box empty → Stop (the kind's own stop action). Swarm and
  // router runs disable the textarea, so their pill is always Stop.
  const runKind = swarmRunning
    ? "swarm"
    : routerRunning
      ? "router"
      : sending
        ? "stream"
        : gatewayRunActive
          ? "gateway-run"
          : null;
  const placeholder = composing
    ? composePlaceholder(composing, composingLabel)
    : launchArmed
    ? "Swarm goal — the picked model plans, worker children execute"
    : autoArmed
      ? "Message OxAgent — Auto picks the best brain for this turn, then pins it"
      : session ? "Message OxAgent" : "Message OxAgent — a new thread starts on send";
  const sendLabel = runKind ? "Send" : launchArmed ? "Launch swarm" : editing ? "Resend" : "Send";
  // While the Progress HUD is open it owns the chat's top-right corner — the
  // float host (z 80+) paints above the goal overlay's grid cell (z 40), and
  // an expanded card bleeding out from under the window read as a rendering
  // bug. The HUD carries the goal line + the same checklist, so the overlay
  // stands down while the window is up and returns when it closes.
  const hudOwnsCorner = state.floatWindows.progress?.open === true;
  // One effective-todos read shared by the goal overlay and the run activity
  // strip's goal detail — the same resolver, so the two surfaces can never
  // disagree about the checklist numbers they show.
  const todos = effectiveTodos(state.selectedSessionId);
  // Delegation mode (state/run-view.js): while this run has live children,
  // the Run/Transcript tabs own row 3 and the run view can replace the
  // transcript as the body. The parent column keeps #transcript (the render
  // target renderTranscript paints into), so streaming deltas keep their
  // transcript-scoped scheduling in both modes.
  const liveMirror = delegationMirrorLive(state.selectedSessionId);
  const runView = Boolean(liveMirror) && runViewActive(state.selectedSessionId);
  // The pill tracker follows the template: what is about to be painted is
  // the truth the typing-time sync (syncComposerSendState) compares against.
  pillBoundaryGate = runKind ? gates.draftUsable : null;
  return `
    ${chatHeader(session)}
    ${runStatusBanner()}
    ${runStalledBanner()}
    ${liveMirror ? runViewTabs(runView) : ""}
    ${runView
      ? runViewPane(liveMirror)
      : `<section id="transcript" class="transcript transcript-chat" data-managed-children="transcript" data-context="transcript"></section>`}
    ${!runView && !hudOwnsCorner ? goalOverlay(state.selectedSessionId, goalForSession(state.selectedSessionId), todos) : ""}
    <form class="${composerClass}" data-form="send-message">
      <div class="composer-notices">
        ${approvalFloater()}
        ${runActivityStrip(state.selectedSessionId, todos)}
        ${editing ? `<div class="editing-message-banner" role="status"><span title="${esc(String(editingMessage?.content ?? ""))}">Editing: "${editingExcerpt}" — resend to replace it and later replies.</span><button type="button" class="ghost" data-action="cancel-edit-message">Cancel</button></div>` : ""}
        ${queuedChip(queued)}
        ${attachmentTiles()}
        ${!busy ? parkedGoalHint(state.selectedSessionId, goalForSession(state.selectedSessionId)) : ""}
        ${launchArmed && !busy ? swarmHint(state.selectedSessionId) : ""}
      </div>
      <div class="composer-input-row" data-node-key="composer-input-row">
        <span class="composer-prompt" aria-hidden="true">❯</span>
        <div class="composer-field${queued[0] ? " is-queued" : ""}">
          <div class="composer-highlight${queued[0] ? " is-queued" : ""}" aria-hidden="true"></div>
          <textarea name="message" data-input="draft" placeholder="${placeholder}" aria-label="Message" ${inputDisabled ? "disabled" : ""}>${esc(currentDraft())}</textarea>
        </div>
      </div>
      <div class="composer-footer" data-node-key="composer-footer">
        <div class="composer-pills">${attachButton({ inputDisabled })}
          ${voiceButton({ inputDisabled })}
          ${modelPicker(state.selectedSessionId, { inputDisabled })}
          ${thinkingPicker(state.selectedSessionId)}
          ${agentsPill(state.selectedSessionId)}
          ${planModeToggle(state.selectedSessionId)}
          ${goalModeToggle(state.selectedSessionId)}
          <span class="composer-footer-spacer"></span>
          ${permissionPill(state.selectedSessionId)}
          ${autonomousPill(state.selectedSessionId)}
          ${contextWindowIcon()}
          ${composerOverflowPill(state.selectedSessionId)}
        </div>
        ${runKind
          ? draftUsable
            ? `<span class="composer-send"><button class="primary" type="button" data-action="busy-send" data-hold-action="busy-send" data-session="${esc(state.selectedSessionId)}" aria-describedby="composer-send-advice">Send</button><span class="composer-send-advice" id="composer-send-advice" role="tooltip">${esc(midRunSendAdvice())}</span></span>`
            : swarmRunning
              ? `<button class="primary stop-btn" type="button" data-action="stop-swarm" title="Stop the swarm run (asks to confirm)">${icon("stop")} Stop</button>`
              : routerRunning
                ? `<button class="primary stop-btn" type="button" data-action="stop-router" title="Stop the Auto run (asks to confirm)">${icon("stop")} Stop</button>`
                : sending
                  ? `<button class="primary stop-btn" type="button" data-action="stop-stream" title="Stop the current run">${icon("stop")} Stop</button>`
                  : `<button class="primary stop-btn" type="button" data-action="cancel-active-run" title="Stop the current run">${icon("stop")} Stop</button>`
          : `<button class="primary" type="submit" ${gates.submitDisabled ? "disabled" : ""} title="${(launchArmed && currentDraft().trim() === "") ? "Enter a swarm goal above to launch" : ""}">${sendLabel}</button>`}
      </div>
    </form>`;
}

/// The Run/Transcript tab strip (state/run-view.js): the switcher between the
/// delegation run view and the ordinary chat, present exactly while this
/// thread's run has live delegated children. The active tab is the one on
/// screen; the run tab carries the swarm glyph so "Run" reads as delegation,
/// not a verb.
function runViewTabs(runView) {
  return `<div class="run-view-tabs" role="tablist" aria-label="Thread view">
    <button type="button" role="tab" aria-selected="${runView}" class="run-view-tab${runView ? " run-view-tab--active" : ""}" data-action="set-run-view-tab" data-tab="run">${icon("swarm")} Run</button>
    <button type="button" role="tab" aria-selected="${!runView}" class="run-view-tab${!runView ? " run-view-tab--active" : ""}" data-action="set-run-view-tab" data-tab="transcript">Transcript</button>
  </div>`;
}

/// The delegation run view body: the children as the primary surface (the
/// same waves renderer the float window uses, cards now carrying live
/// thinking lines), the parent's turn in a side column. That column KEEPS
/// `#transcript` — the element renderTranscript paints into — so streaming
/// deltas keep their transcript-scoped paint path instead of escalating every
/// token to a full-app render.
function runViewPane(mirror) {
  return `<section class="run-view" aria-label="Delegation run view">
    <div class="run-view-children">${wavesBlock(mirror)}</div>
    <aside class="run-view-parent" aria-label="Parent turn">
      <div class="run-view-parent-head">Parent · live turn</div>
      <section id="transcript" class="transcript transcript-chat" data-managed-children="transcript" data-context="transcript"></section>
    </aside>
  </section>`;
}

/// The queued draft's state line. The queued words stay IN the composer under
/// the field's highlight, so this chip only names the state and offers the way
/// out — clearing the box does the same thing. One draft per session: queuing
/// again replaces it, never appends.
function queuedChip(items) {
  const entry = items[0];
  if (!entry) return "";
  // An attachment-only queue entry must name its files — a bare "Queued"
  // would hide what is actually waiting to send.
  const files = entry.attachments.length
    ? ` · ${entry.attachments.length} file${entry.attachments.length > 1 ? "s" : ""}`
    : "";
  const label = entry.kind === "steer" ? "Steered" : "Queued";
  return `<div class="queued-chip" role="status" aria-live="polite" aria-label="Message queued for the next turn"><span class="queued-chip-dot" aria-hidden="true"></span><span class="queued-chip-label">${esc(label)}${esc(files)} — runs next turn</span><button type="button" class="icon" data-action="unqueue-draft" aria-label="Take the queued message back — unqueue it">×</button></div>`;
}

function benchmarksTab() {
  // The panel lives in #transcript — the workspace's flexible scroll row
  // (overflow:auto, min-height:0). A bare .centered div would land in an `auto`
  // grid row with no height cap, so the workspace's overflow:hidden clipped
  // it: runs stacked to the top with no scrollbar. The transcript here is the
  // ONLY child after the tabs (chat has header+transcript+composer filling
  // rows 3/4/5), so it would auto-place into the `auto` row 3 and lose its
  // height cap. The .transcript-benchmarks class spans it into the flexible
  // row 4 via the grid rule below. .centered inside owns width centering.
  return `<section id="transcript" class="transcript transcript-benchmarks"><div class="centered benchmark-panel">${benchmarkPanel()}</div></section>`;
}

// One benchmark cell's transcript, in the Bench pane.
//
// A cell runs as a real supervised session (`benchmark-task:<run>:<target>:
// <task>`), so its persisted rows ARE history — the same rows a chat thread
// holds — and they render through the same block pipeline the chat transcript
// uses (`historyBlocks` + `transcriptBlocksHtml`): bubbles, tool cells, harness
// dividers, think rows. That is the whole point: observing an agent at work must
// not be a lookalike view that drifts from the real one.
//
// What this pane does NOT carry is the chat pane's conversation chrome. There
// is no composer (not disabled, not suppressed — absent), no input, no model or
// permission pills, and no read-only banner: watching a scored cell is a
// reading surface, and a scored cell has nothing to send. A banner explaining
// that would be explaining a box that is not there.
// The rows of a cell's persisted history, memoized by identity: a live delta
// repaint then rebuilds only the tail, which is what keeps watching a 400-row
// cell cheap. The theme belongs in the key because the divider and tick marks
// are theme-derived.
let cellRowsMemo = { messages: null, sessionId: null, theme: null, html: "" };

function cellPersistedRowsHtml(messages, sessionId) {
  const memo = cellRowsMemo;
  if (memo.messages === messages && memo.sessionId === sessionId && memo.theme === state.theme) {
    return memo.html;
  }
  const { blocks } = cellTranscriptComposition(messages, null);
  const html = transcriptBlocksHtml(blocks, {
    theme: state.theme,
    session: sessionId,
  });
  cellRowsMemo = { messages, sessionId, theme: state.theme, html };
  return html;
}

// A tool result belongs to the assistant call preceding it, not the newest
// result with that provider ID (providers can reuse call_0 on the next turn).
export function cellTranscriptComposition(messages, stream) {
  const calls = new Map();
  const results = new Map();
  for (const message of messages) {
    const emitted = message.tool_calls?.length ? message.tool_calls : message.tool_call ? [message.tool_call] : [];
    for (const call of emitted) calls.set(call.id, call);
    if (message.role === "tool" && calls.has(message.tool_call_id)) {
      results.set(calls.get(message.tool_call_id), message);
    }
  }
  const blocks = historyBlocks(messages, { resultsById: new Map() });
  const covered = new Map();
  const assistantIds = new Map();
  for (const row of stream?.events || []) {
    if ((row.kind === "text" || row.kind === "reasoning") && row.messageId != null) {
      assistantIds.set(row.attempt, row.messageId);
    }
  }
  const liveCalls = new Map();
  for (const row of stream?.events || []) {
    if (row.kind !== "tool") continue;
    const id = row.assistantMessageId ?? assistantIds.get(row.attempt);
    if (id == null) continue;
    const ids = liveCalls.get(id) || new Set();
    ids.add(row.toolCallId);
    liveCalls.set(id, ids);
  }
  const ownedBlocks = blocks.filter((block) => {
    if (block.kind === "tool") {
      block.result = results.get(block.toolCall);
      if (block.result?.id != null) covered.set(block.result.id, new Set(["tool"]));
      // A saved tool request is not a saved result. Prefer the live row to
      // an unresolved placeholder, including when its completion is in flight.
      return block.result || !liveCalls.get(messages[block.messageIndex]?.id)?.has(block.toolCall.id);
    }
    if (block.message?.id == null) return true;
    const kinds = new Set();
    if (block.kind === "message" && block.message.role === "assistant") kinds.add("text");
    if ((block.kind === "message" || block.kind === "reasoning") && reasoningTextOf(block.message)) {
      kinds.add("reasoning");
    }
    covered.set(block.message.id, kinds);
    return true;
  });
  const tail = stream?.events?.filter((row) =>
    (row.kind === "tool" && !row.done) || !covered.get(row.messageId)?.has(row.kind));
  return { blocks: ownedBlocks, tail };
}

/// The live tail of a watched cell — the SAME bubble the chat pane draws for a
/// running turn, keyed the same way, so a cell being watched reads exactly like a
/// thread being watched. Derived from the cell's own stream, never from
/// `state.streaming`: the chat pane's live bubble belongs to the viewed thread.
function cellLiveTailHtml(stream, tail) {
  if (!stream) return "";
  if (stream.events?.length && tail?.length === 0) return "";
  if (tail && tail.length !== stream.events.length) stream = { ...stream, events: tail };
  const alive = activeStreamStatus(stream.status);
  if (!alive && !stream.content && !(stream.events || []).length) return "";
  return `<article class="message assistant streaming" data-tkey="live-bubble">${streamingBubbleContent(stream)}</article>`;
}

/// The section's body: persisted rows, then the live tail when the cell is still
/// running. A cell with no persisted rows yet is not empty — a run in flight is
/// exactly the case the watched tail exists for.
function cellTranscriptSection() {
  const transcript = state.benchTranscript;
  if (!transcript) return `<p class="empty">Pick a cell to read its transcript.</p>`;
  if (transcript.loading && !transcript.messages.length) {
    return `<div class="message-list" aria-busy="true"><div class="transcript-skeleton"><div class="skeleton-row"></div><div class="skeleton-row short"></div><div class="skeleton-row"></div><div class="skeleton-row short"></div></div></div>`;
  }
  if (transcript.pending) {
    // The cell's session does not exist until the runner reaches it — say that,
    // rather than showing a load failure for a cell that simply has not started.
    return `<p class="empty">${transcript.samples > 1 ? "This sample has no transcript yet." : "This cell has not started yet — its transcript opens here the moment it does."}</p>`;
  }
  if (transcript.error) {
    return `<p class="empty">Couldn't load this cell's transcript — ${esc(transcript.error)}</p>`;
  }
  const live = benchTranscriptStream();
  const composition = live ? cellTranscriptComposition(transcript.messages, live) : null;
  const tail = cellLiveTailHtml(live, composition?.tail);
  const rows = composition
    ? transcriptBlocksHtml(composition.blocks, { theme: state.theme, session: transcript.sessionId })
    : (transcript.messages.length ? cellPersistedRowsHtml(transcript.messages, transcript.sessionId) : "");
  // The run ended (the reducer finalized its stream) but the cell's own re-read
  // has not returned yet: say so rather than letting the last answer vanish for
  // the couple of seconds the read takes.
  const refreshing = transcript.runId && !live
    ? `<p class="empty cell-transcript-refresh">Run ended — loading its final rows…</p>`
    : "";
  if (!rows && !tail) return `<p class="empty">This cell has not written anything yet.</p>${refreshing}`;
  return `<div class="transcript-scrollbox"><div class="message-list" role="log" aria-live="off">${rows}${tail}</div></div>${refreshing}`;
}

/// The whole pane: chrome + transcript section. The section is marked as the
/// cell pane's own so a partial repaint can never grab the chat transcript's
/// section instead.
/// What this pane can promise right now: a live feed, a run it is still trying
/// to attach its feed to, or a finished cell. One resolver, so the header pill
/// and the repaint key can never disagree about it.
function cellTranscriptLiveness(transcript) {
  const stream = benchTranscriptStream();
  if (stream && activeStreamStatus(stream.status)) return "live";
  // A run the pane knows about (its own read, or the row that opened it) with no
  // attached feed: the pane keeps the run on screen and keeps retrying the
  // subscribe (the watch poll re-attaches once the failed-subscribe backoff
  // expires), so the pill says exactly that — an active state, never a dead end.
  if (transcript?.runId || transcript?.runLive) return "reconnecting";
  return "quiet";
}

function cellTranscriptTab() {
  const transcript = state.benchTranscript;
  const title = transcript?.title || "Cell transcript";
  const meta = transcript?.meta || "";
  // "Watching" is a claim about the live feed, so the pane wears it only while
  // one is attached. A run with no feed attached right now says which promise it
  // is keeping: the watch's own re-read lands rows every poll AND the attach is
  // retried, so the transcript ends up live rather than staying a still frame.
  const liveness = cellTranscriptLiveness(transcript);
  const watching = liveness === "live"
    ? `<span class="pill cell-transcript-watching">watching</span>`
    : liveness === "reconnecting"
      ? `<span class="pill cell-transcript-reconnecting">reconnecting live feed…</span>`
      : "";
  const selected = Number(transcript?.sessionId?.match(/:s(\d+)$/)?.[1]);
  const samples = transcript?.samples > 1
    ? `<div class="chat-controls" role="group" aria-label="Sample transcripts">${Array.from({ length: transcript.samples }, (_, index) =>
        `<button type="button" class="btn small${index === selected ? " primary" : ""}" aria-pressed="${index === selected}" data-action="switch-benchmark-sample" data-index="${index}">Sample ${index + 1}</button>`,
      ).join("")}</div>`
    : "";
  return `<header class="chat-header centered">
      <div class="chat-heading">
        <h2 class="chat-title">${esc(title)}</h2>
        ${meta ? `<p class="meta">${esc(meta)}</p>` : ""}
      </div>
      <div class="chat-controls">${watching}<button type="button" data-action="back-to-lab">← Back to ${backLabel()}</button></div>
    </header>
    ${samples}<section id="transcript" class="transcript transcript-benchmarks" data-bench-cell="true">${cellTranscriptSection()}</section>${liveness === "live" ? runActivityStrip(transcript?.sessionId || "") : ""}`;
}

// The (session, title, meta, liveness) of the pane currently painted in full. A
// repaint whose key still matches only has to diff the transcript section.
let cellPaneKey = null;

/// Paint the cell transcript pane. The chrome is fixed for a given cell, so a
/// live repaint patches the section alone — O(rows) per delta instead of a
/// whole-pane diff on every frame of a watched run. Liveness is part of the key
/// because the header pill speaks for it: a pill must never outlive the stream
/// it describes.
/// The cell transcript's paint guard, resolved from the live DOM: both paint
/// paths (whole-pane and section-scoped) hand over whatever section is mounted.
function guardCellTranscriptRepaint() {
  const section = chat.querySelector('#transcript[data-bench-cell="true"]');
  if (section) guardTranscriptRepaint(section);
}

export function renderCellTranscriptPane() {
  // The scoped delta path can fire a frame after the pane closed (the watch's
  // teardown races the last queued paint): without this guard the patch would
  // rebuild the pane over whatever view replaced it.
  if (state.viewMode !== "benchmark-cell") return;
  const transcript = state.benchTranscript;
  const key = `${transcript?.sessionId || ""}|${transcript?.title || ""}|${transcript?.meta || ""}|${cellTranscriptLiveness(transcript)}`;
  const section = chat.querySelector('#transcript[data-bench-cell="true"]');
  if (key !== cellPaneKey || !section) {
    cellPaneKey = key;
    patch(chat, `${gatewayDownBanner()}${renderErrorBanner()}${cellTranscriptTab()}`);
    guardCellTranscriptRepaint();
    requestAnimationFrame(autoscrollBenchTranscript);
    return;
  }
  patch(section, cellTranscriptSection(), { nodeKey: transcriptNodeKey });
  guardCellTranscriptRepaint();
  // The strip sits OUTSIDE the section (the composer's slot in the chat pane
  // has no cell equivalent), so a live cell's phase flips refresh it here —
  // the same targeted refresh the chat's delta fast path uses.
  if (cellTranscriptLiveness(transcript) === "live") refreshRunActivityStrip(transcript.sessionId);
  requestAnimationFrame(autoscrollBenchTranscript);
}

// The bench transcript's follow-the-tail pin — the lean cousin of the chat
// pane's transcriptPin. A watched cell opens pinned to the bottom and follows
// every paint while the operator stays at the tail; scrolling up releases the
// pin (their reading position wins over the stream), returning to the bottom
// re-arms it. No jump pill and no windowing: a cell reads at most 400 rows.
let benchPinKey = null;
let benchPinPinned = true;
const benchPinArmed = new WeakSet();

/// The pin decision, pure so tests can drive it without layout: pinned means
/// "at (or within BENCH_PIN_SLACK of) the bottom".
export const BENCH_PIN_SLACK = 48;
export function benchPinDecision(scrollTop, clientHeight, scrollHeight) {
  return scrollHeight - scrollTop - clientHeight <= BENCH_PIN_SLACK;
}

/// Follow the watched cell's tail. Called after every bench-pane paint (full
/// or section-scoped) — pinned views snap to the newest row, released views
/// hold their reading position.
export function autoscrollBenchTranscript() {
  if (state.viewMode !== "benchmark-cell") return;
  const listEl = chat.querySelector('#transcript[data-bench-cell="true"] .message-list');
  if (!listEl) return;
  const key = state.benchTranscript?.sessionId || "";
  if (benchPinKey !== key) {
    // A different cell opened: pin again, like a fresh view.
    benchPinKey = key;
    benchPinPinned = true;
  }
  if (!benchPinArmed.has(listEl)) {
    benchPinArmed.add(listEl);
    // The operator's own scroll owns the pin. Setting scrollTop (our snap)
    // also fires this: at the tail the decision reads pinned, so the snap is
    // self-affirming; only a scroll AWAY from the tail releases.
    listEl.addEventListener("scroll", () => {
      benchPinPinned = benchPinDecision(listEl.scrollTop, listEl.clientHeight, listEl.scrollHeight);
    }, { passive: true });
  }
  if (benchPinPinned) listEl.scrollTop = listEl.scrollHeight;
}

// True when at least one model profile is configured — gates the header's
// "Connect a model provider…" affordance.
function configuredProvidersLength() {
  return providers().length;
}

export function attachmentTiles() {
  if (!state.attachments.length) return "";
  return `<div class="attachment-list">${state.attachments.map((path, index) => {
    const name = path.split("/").filter(Boolean).at(-1) || path;
    // The tile truncates basename + path (#491 family) — the full path rides
    // in the title so a truncated path stays reachable before sending.
    return `<div class="attachment-tile" title="${esc(path)}"><span><strong>${esc(name)}</strong><small>${esc(path)}</small></span><button class="icon" type="button" data-action="remove-attachment" data-index="${index}" aria-label="Remove attachment ${esc(name)}">×</button></div>`;
  }).join("")}</div>`;
}

/// Rebuild the composer's attachment-tile region in place from
/// state.attachments. Imperative, like the @-mention listbox itself: the
/// mention-accept path stages an attachment without a full render (a render
/// would replace the focused textarea and yank the caret), so the chip must
/// appear via a targeted DOM update. Both this and the full template derive
/// from `attachmentTiles()`, so a later render is a no-op diff.
export function refreshAttachmentTiles() {
  const form = document.querySelector('[data-form="send-message"]');
  if (!form) return;
  const existing = form.querySelector(".attachment-list");
  const html = attachmentTiles();
  if (!html) {
    existing?.remove();
    return;
  }
  if (existing) {
    existing.outerHTML = html;
    return;
  }
  // The notice rows live inside one stable .composer-notices grid child (see
  // chatTab) — parking the tiles beside the input row instead would leave a
  // stray sibling that the next patch has to move.
  const notices = form.querySelector(".composer-notices");
  if (notices) {
    notices.insertAdjacentHTML("beforeend", html);
  } else {
    form.insertAdjacentHTML("afterbegin", html);
  }
  syncComposerSendState();
}

/// Whether the live streaming bubble should render in the transcript. True
/// while actively streaming (thinking/reasoning/executing/streaming) AND through
/// the terminal window (done/stopped/error) as long as `state.streaming` is
/// still held by finalizeStream's keep-alive. The terminal statuses persist the
/// bubble across the loadSession() round-trip so the assistant's final text
/// never vanishes between run_completed and the persisted message landing.
/// Once the persisted message lands (history grows past the finalHistoryLength
/// snapshot), the bubble yields to it so the text never doubles.
function showLiveBubble() {
  const s = state.streaming;
  if (!s) return false;
  if (s.sessionId !== state.selectedSessionId) return false;
  // Persisted message has landed — let the real bubble take over.
  if (s.finalizing && typeof s.finalHistoryLength === "number"
    && absoluteHistoryLength() > s.finalHistoryLength) return false;
  return isStreaming() || s.status === "done" || s.status === "stopped" || s.status === "error";
}

/// The optimistic echo of the message the operator just sent, or null.
///
/// The composer clears the draft on send and the persisted row only arrives
/// with the terminal history reload, so the transcript otherwise omits the
/// operator's own turn for the entire run — and a failed reload omitted it for
/// good. The echo yields to the persisted row the moment history grows past the
/// send snapshot, which is the same handoff the live assistant bubble rides.
function optimisticUserBlock() {
  const s = state.streaming;
  if (!s || s.sessionId !== state.selectedSessionId) return null;
  if (!s.optimisticUser) return null;
  // Edit & resend renders the edited turn in place instead (the history still
  // holds the old text until the post-run refresh).
  if (Number.isInteger(s.editMessageIndex)) return null;
  // The send never reached the gateway: the durable card is up and the
  // operator's words are back in the composer (restoreSwallowedDraft), so the
  // bubble would double them. A healthy send in flight has no remembered
  // error, so this cannot hide the echo during the first frames of a turn —
  // `lastSequence` is null then too. "Nothing arrived" reads the rows via
  // hasStreamedText — content deltas no longer feed s.content.
  if (streamError() && s.lastSequence == null && !hasStreamedText(s)) return null;
  if (typeof s.sendHistoryLength !== "number") return null;
  if (sentTurnPersisted(s)) return null;
  return { kind: "message", message: s.optimisticUser, messageIndex: null };
}

/// Has the transcript caught up with the turn this send was made from?
///
/// The gateway always persists a user row for an accepted send — the
/// operator's own text, or (for a command whose turn is the loop's own
/// directive, a force-loaded `/skill`) the command line they typed. So any
/// user row at or past the send snapshot IS that row. Transcript LENGTH cannot
/// stand in for it: a mid-run system row — a goal iteration note, a skill
/// directive, a hold's harness note — grows the same counter, so a length gate
/// retires the echo without the operator's turn ever being in the transcript.
function sentTurnPersisted(s) {
  const history = state.history || [];
  const offset = state.historyOffset || 0;
  // The window may have slid past the snapshot; clamp so the search covers
  // every row the transcript is holding rather than starting mid-array.
  const start = Math.max(0, s.sendHistoryLength - offset);
  return history
    .slice(start)
    .some((message) => String(message?.role || "system").toLowerCase() === "user");
}

/// Index a history's tool results by `tool_call_id`, so each tool call can be
/// paired with what it returned without a second pass per row.
export function indexToolResults(history) {
  const results = new Map();
  for (const message of history) {
    if (String(message.role).toLowerCase() === "tool" && message.tool_call_id) {
      results.set(message.tool_call_id, message);
    }
  }
  return results;
}

/// Flatten a persisted history into the renderable blocks the transcript
/// draws: a message turn (`{ kind: "message" }`), an inline tool-call cell
/// (`{ kind: "tool", toolCall, result }`), or a harness note (`divider` /
/// `tick`). Tool calls emitted on an assistant turn become their own
/// collapsible cells interleaved with the text, matching the
/// terminal-coding-agent transcript: text → tool call → result → text.
///
/// Extracted from the chat transcript so a SECOND host can draw the same rows.
/// A benchmark cell's transcript is ordinary persisted history and must read
/// exactly like a chat — same bubbles, same tool cells, same dividers — without
/// inheriting the chat pane's live-run state. Every live input is therefore a
/// parameter that defaults to "nothing is live"; the chat caller passes its own
/// and reproduces the previous inline behavior.
export function historyBlocks(history, {
  indexPath = (index) => index,
  resultsById = null,
  liveCallIds = new Set(),
  pendingCallIds = new Set(),
  liveEdit = null,
} = {}) {
  const results = resultsById ?? indexToolResults(history);
  const blocks = [];
  for (const [localIndex, message] of history.entries()) {
    const messageIndex = indexPath(localIndex);
    if (liveEdit && messageIndex >= liveEdit.editMessageIndex) break;
    const role = String(message.role || "system").toLowerCase();
    if (role === "tool") continue;
    // Persisted system notes are harness sends — never a chat bubble. Loop
    // holds and /skill directives keep the centered divider; the goal family
    // ticks quieter still: the Progress HUD owns the goal's detail, so the
    // transcript carries only a chronology mark.
    if (role === "system") {
      blocks.push({ kind: harnessTickLabel(message) ? "tick" : "divider", message, messageIndex });
      continue;
    }
    const calls = message.tool_calls?.length ? message.tool_calls : message.tool_call ? [message.tool_call] : [];
    // The live run's own assistant turns render only in the bubble.
    if (liveCallIds.size && calls.some((call) => liveCallIds.has(call.id))) continue;
    // The persisted cancel note ("Run cancelled … NOT completed") is the NEXT
    // run's context, not the agent's words — it ticks instead of bubbling.
    if (role === "assistant" && harnessTickLabel(message)) {
      blocks.push({ kind: "tick", message, messageIndex });
      continue;
    }
    // An assistant turn with text is always rendered; a tool-call-only turn has
    // no bubble of its own. Its THINKING is still content, though: the reasoning
    // (and its `thought for Ns` span) rides exactly these content-less rows, so
    // dropping the row with the empty bubble erased every thinking step of a
    // tool-heavy run from the transcript.
    const hasText = role === "assistant" ? String(message.content ?? "").trim() : true;
    if (role === "assistant" && !hasText && reasoningTextOf(message)) {
      blocks.push({ kind: "reasoning", message, messageIndex });
    }
    if (hasText) {
      blocks.push({ kind: "message", message, messageIndex });
    }
    for (const call of calls) {
      if (liveCallIds.has(call.id)) continue;
      blocks.push({
        kind: "tool",
        toolCall: call,
        result: results.get(call.id),
        pending: pendingCallIds.has(call.id),
        messageIndex,
      });
    }
  }
  return blocks;
}

/// Render blocks from `historyBlocks` to the transcript's keyed row markup.
///
/// `env` carries the inputs a row reads that are not the block itself (theme,
/// whether a run is live, the newest persisted index, the session the feedback
/// lookups belong to, whether the thread just settled). A read-only host — a
/// benchmark cell — passes `runActive: false` and `lastPersistedIndex: -1`, so a
/// settled row offers no live-only verb (Regenerate belongs to the thread whose
/// run is answering now).
///
/// Keyed children: morphdom matches top-level blocks by `data-tkey` instead of
/// position, so an insertion at the tail MOVES nodes instead of rewriting every
/// row after it, and per-row live state (hover, an open `<details>`) survives.
/// Tool-call ids are not unique across a session — some OpenAI-compatible
/// providers restart them every turn (`call_0` in each) — so the key folds in
/// the block's history position and any residual collision is suffixed: one
/// render must never emit a key twice.
export function transcriptBlocksHtml(blocks, env = {}) {
  const settings = {
    theme: state.theme,
    runActive: false,
    lastPersistedIndex: -1,
    session: null,
    settled: false,
    ...env,
  };
  const keyCounts = new Map();
  const keyFor = (base) => {
    const seen = keyCounts.get(base) ?? 0;
    keyCounts.set(base, seen + 1);
    return seen === 0 ? base : `${base}-#${seen + 1}`;
  };
  // Category groups (the "Explore · 2 files" rows) fold out of the flat block
  // list first, so their children render through the same per-call memo and
  // the keyed diff sees one stable group row instead of N siblings. The fold
  // is the operator's toggle (Settings → Basic): off restores the flat wall.
  const grouped = state.toolRowGroups ? groupToolBlocks(blocks) : blocks;
  return grouped
    .map((b, i) => {
      // Perf plan W4.2: a streaming-scoped paint rebuilds every persisted block
      // string even though only the live bubble (or its tail) changed — the
      // markdown parse is cached, but the template assembly + escaping re-ran
      // per block per paint. The per-block memo is keyed by the block's own
      // object identity plus a signature of every external input the builder
      // reads, so a hit is byte-identical to a rebuild.
      const html = b.kind === "tool-group"
        ? groupBlockHtml(b)
        : cachedBlockHtml(b, {
          theme: settings.theme,
          runActive: settings.runActive,
          lastPersistedIndex: settings.lastPersistedIndex,
          session: settings.session,
          settled: settings.settled
            && i === grouped.length - 1
            && b.kind === "message"
            && String(b.message?.role || "system").toLowerCase() === "assistant",
        });
      return b.kind === "tool-group"
        ? keyed(keyFor(`toolgrp-${b.messageIndex}-${b.calls[0]?.toolCall?.id ?? "unknown"}`), html)
        : b.kind === "tool"
          ? keyed(keyFor(`tool-${b.messageIndex}-${b.toolCall?.id ?? b.toolCall?.tool_call_id ?? "unknown"}`), html)
          : b.kind === "divider"
            ? keyed(keyFor(`divider-${b.message?.id ?? b.messageIndex}`), html)
            : b.kind === "tick"
              ? keyed(keyFor(`tick-${b.message?.id ?? b.messageIndex}`), html)
              : b.kind === "reasoning"
                ? keyed(keyFor(`think-${b.message?.id ?? b.messageIndex}`), html)
                : keyed(keyFor(`msg-${b.message?.id ?? b.messageIndex}`), html);
    })
    .join("");
}

/// One category group row — the "Explore · 2 files" disclosure. The summary
/// line is identity (category glyph in its family hue) + count + failure
/// count (a collapsed run must stay auditable at a glance); the children are
/// the SAME per-call cells the flat transcript drew, pulled through
/// cachedBlockHtml so each keeps its memo, indented on a left rail. The
/// wrapper itself is one summary line rebuilt per paint on purpose — a live
/// run's tail group gains siblings as history grows, and the expensive child
/// bodies ride the child memo either way.
function groupBlockHtml(group) {
  const identity = toolGroupIdentity(group.category);
  const count = toolGroupSummary(group.category, group.calls);
  const failed = toolGroupFailureCount(group.calls);
  const failedNote = failed > 0
    ? `<span class="tc-group-failed" title="${failed === 1 ? "1 call" : `${failed} calls`} in this group returned an error">${failed} failed</span>`
    : "";
  // The summed +N −R chip (build groups): the collapsed row must not cost the
  // operator the one number the flat rows carried.
  const statChip = diffStatChip(toolGroupDiffStat(group.category, group.calls));
  // The open-intent key derives from the first call's id: a live run's group
  // keeps its key as siblings land, so an operator-opened group stays open
  // across the paints that grow it.
  const key = `tool-group:${group.calls[0]?.toolCall?.id ?? count}`;
  const children = group.calls.map((call) => cachedBlockHtml(call, {
    theme: state.theme,
    runActive: false,
    lastPersistedIndex: -1,
    session: null,
    settled: false,
  })).join("");
  return `<details class="tool-call tool-call--group"${detailsOpenAttr(key, false)}><summary><span class="tc-id tc-id--${identity.modifier}" title="${esc(identity.label)}">${icon(identity.glyph)}</span><span class="tc-group-label">${esc(identity.label)}</span><span class="tc-group-sep" aria-hidden="true">·</span><span class="tc-group-count">${esc(count)}</span>${statChip}${failedNote}</summary><div class="tc-group-children">${children}</div></details>`;
}

/// The unloaded-gap marker's explicit-click batch. A scroll tick takes the
/// window's own page (40) because it fires on its own; a click is a deliberate
/// ask, so it takes a bigger bounded bite — one fetch, one paint, still bounded.
export const GAP_PAGE_MESSAGES = 100;

function transcript() {
  // Flatten history into a list of renderable blocks: each is either a message
  // turn (`{ kind: "message", message }`) or an inline tool-call cell
  // (`{ kind: "tool", toolCall, result }`). Tool calls emitted on an assistant
  // turn are rendered as their own collapsible cells interleaved with the text,
  // matching the terminal-coding-agent transcript: the
  // history reads top-to-bottom as text → tool call → result → text.
  // During edit-and-resend, the persisted history still contains the old user
  // turn until the post-run refresh completes. Replace that turn in-place in
  // the live transcript and hide its stale suffix so the resend never appears
  // as a second copy at the bottom of the chat. Error runs intentionally fall
  // back to the original history so a failed edit cannot erase visible context.
  const liveEdit = state.streaming
    && Number.isInteger(state.streaming.editMessageIndex)
    && state.streaming.status !== "error"
    ? state.streaming
    : null;
  // Index role:tool messages by tool_call_id so each call can be paired with
  // its result without a second pass.
  const resultsById = indexToolResults(state.history);
  // Tool calls whose approval is pending render as pending in the transcript:
  // the call's message is persisted BEFORE the approval gate fires, so without
  // this the cell would read as completed (check icon, "wrote hello.txt") while the run
  // is actually parked on the floater. Mirrors the floater's session gate (a
  // background run's pending approval must not mark this thread's cells); a
  // question batch marks every call waiting on a decision.
  const pendingApprovals = state.streaming && state.streaming.sessionId === state.selectedSessionId
    ? state.streaming.pendingApprovals?.length
      ? state.streaming.pendingApprovals
      : state.streaming.pendingApproval
        ? [state.streaming.pendingApproval]
        : []
    : [];
  const pendingCallIds = new Set(
    pendingApprovals.map((a) => a.toolCallId).filter(Boolean),
  );
  // One authority per run (streaming-order plan Phase 3): while a run is live
  // on this session, everything IT emits renders only in the live bubble. A
  // mid-run history reload (Command Center poll, session reselect) splices the
  // run's persisted rows — the call's assistant message persists before the
  // approval gate — above the bubble, doubling and reordering the run. The
  // live call-id set is the cut: those calls and the assistant turns that own
  // them stay hidden from the persisted transcript until finalize swaps them
  // in (both sides agree on content and order by then, so the swap is
  // invisible).
  const liveCallIds = new Set(
    state.streaming && state.streaming.sessionId === state.selectedSessionId
      ? [
          ...(state.streaming.events || [])
            .filter((row) => row.kind === "tool" && row.toolCallId)
            .map((row) => row.toolCallId),
          ...(state.streaming.toolTimeline || []).map((t) => t.toolCallId).filter(Boolean),
          state.streaming.activeTool?.toolCallId,
        ].filter(Boolean)
      : [],
  );
  // Wire-facing index: everything downstream of here (edit & resend, regenerate,
  // rate, copy) addresses the PERSISTED transcript, so the window's offset is
  // applied once, at the source.
  const blocks = historyBlocks(state.history, {
    indexPath: absoluteIndexOf,
    resultsById,
    liveCallIds,
    pendingCallIds,
    liveEdit,
  });
  if (liveEdit) {
    blocks.push({
      kind: "message",
      message: liveEdit.editedMessage,
      messageIndex: liveEdit.editMessageIndex,
    });
  }
  // Before the empty-state checks: a first send into a fresh thread has no
  // history yet, and the echo is what that thread shows while the run starts.
  const optimistic = optimisticUserBlock();
  if (optimistic) blocks.push(optimistic);
  if (!blocks.length && state.historyLoading && !showLiveBubble() && !streamError()) {
    // History is in flight (e.g. just switched threads on a slow gateway).
    // Show a skeleton rather than flashing the empty state before messages land.
    return `<div class="message-list" aria-busy="true"><div class="transcript-skeleton">
      <div class="skeleton-row"></div><div class="skeleton-row short"></div>
      <div class="skeleton-row"></div><div class="skeleton-row short"></div>
    </div></div>`;
  }
  if (!blocks.length && !showLiveBubble() && !streamError()) {
    // A fresh thread with a session selected shouldn't tell the user to pick a
    // thread — they already did. The select/create instruction only fits the
    // no-session case (cold desktop open, all threads archived) — and only
    // while there IS a thread to select: on a brand-new profile the rail is
    // empty, so pointing at it sends a first-run operator hunting for a
    // control that does not exist while the composer below is the only way in.
    const firstRun = !selectedSession() && !(state.sessions || []).length;
    const hint = selectedSession()
      ? "Send a message to start this conversation."
      : firstRun
        ? "Type below to start your first thread — it appears here once you send."
        : "Select a thread or create a new one to begin.";
    // A fresh install has no model to talk to — name the first step in place
    // (the header carries the same affordance).
    const connectCta = !providers().length
      ? `<button type="button" class="primary" data-action="providers">Connect a model provider…</button>`
      : "";
    return `<div class="message-list"><div class="empty-transcript">
      <span class="empty-mark">${themeMark()}</span>
      <h2>${selectedSession() ? "Start a conversation" : "Welcome"}</h2>
      <p>${hint}</p>
      ${connectCta}
      ${swarmEmptyNudge()}
    </div></div>`;
  }
  // When actively streaming, the live bubble appends after the history. The
  // persisted message hasn't landed yet, so this is the only place it shows.
  // We also keep the bubble visible through the terminal status (done/stopped/
  // error) until the history reload replaces it — without this, the assistant
  // text vanishes for the entire loadSession round-trip between run_completed
  // and the persisted message landing (the "glitch / cut off" symptom). The
  // finalizeStream() keep-alive holds state.streaming non-null across that
  // window; streamingBubble() renders the final frame for those statuses too.
  const liveBubble = showLiveBubble() ? streamingBubble() : "";
  const errorCard = streamError() ? inlineError() : "";
  // Keyed children (P1 keyed diffing): morphdom matches top-level blocks by
  // data-tkey instead of position, so an insertion/reorder at the tail (the
  // live bubble appearing, a tool cell landing between messages, the finalize
  // swap) MOVES nodes instead of rewriting every row after the insertion
  // point — the per-row live state (hover, open <details>, mid-flight
  // transitions) survives, and the churn reads as one quiet insertion.
  // Tool-call ids are not unique across a session: some OpenAI-compatible
  // providers restart their ids every turn ("call_0" in each), so one real
  // transcript carried 106 cells all keyed `tool-call_0`. The keyed diff
  // requires per-render unique keys — morphdom's cleanup pass removes only
  // ONE node per key (its lookup keeps the last match), so every duplicate
  // pair leaked the earlier cell out of the list, and switching tabs then
  // smeared those cells above the Benchmarks panel. Fold the block's history
  // position into the key (append-only history keeps it stable), and suffix
  // any residual collision so one render can never emit a key twice.
  // The settle's third surface: while the window is open the FINAL persisted
  // assistant row carries the same wash the live bubble had — the history
  // reload that lands inside the window replaces the bubble, and without
  // this the animation would disappear with it. Only the newest row can
  // qualify: an older answer must never re-wash because a later run settled.
  const settling = threadJustSettled(state.selectedSessionId);
  const blocksHtml = transcriptBlocksHtml(blocks, {
    theme: state.theme,
    runActive: isStreaming() || !!state.oxloop,
    lastPersistedIndex: absoluteHistoryLength() - 1,
    session: state.selectedSessionId,
    settled: settling,
  });
  // ONE navigator, one fixed slot: the transcript's scroll affordance always
  // sits in the column's bottom-right corner — the seat just above the composer
  // and its send button — and its arrow points whichever way still has content
  // — ↓ back to the live edge once the pin is released (the operator scrolled up
  // to read, or expanded a think row), ↑ to the first row whenever something
  // sits above (unloaded pages, or a scrolled-down view of a loaded thread). Both buttons are in the markup and share one grid cell in
  // styles.css; syncJumpPill un-hides at most one, so the slot never renders a
  // pair. The rail mounts on the transcript SECTION, outside the scroller, so
  // the slot holds its corner while history streams past.
  // The markup is CONSTANT (state-independent) and syncJumpPill flips `hidden`
  // paint-side: state changes must never reshape the section's HTML, or every
  // release-while-streaming would trade the bubble-only fast path for a
  // full-section diff per delta.
  // The not-loaded marker sits on the side the unloaded rows are on and
  // names them honestly: a tail window has EARLIER rows above it, a head
  // window (jump-to-top) has LATER rows below it. The marker IS the control —
  // a click loads the next bounded page on that side, the same page the
  // scroll hook fetches, so a gap is never a dead end that only a scroll
  // gesture can open. Keyed "history-gap" so a page load patches the pending
  // count in place and the clicked button keeps focus.
  const gapSide = state.historyWindowSide === "head" ? "later" : "earlier";
  const gapPending = state.historyOffset || 0;
  const gapBatch = Math.min(gapPending, GAP_PAGE_MESSAGES);
  // The label names the bite the click takes (the full remaining count when
  // that is smaller than one batch), and the trailing count is the progress
  // readout for the rows still behind it.
  const gapLabel = gapBatch < GAP_PAGE_MESSAGES
    ? `Load all ${gapBatch} ${gapSide} messages`
    : `Load ${gapBatch} ${gapSide} messages`;
  const gapRemaining = gapPending > gapBatch
    ? `<span class="transcript-history-gap-count">${gapPending} not loaded</span>`
    : "";
  const gapHtml = gapPending > 0
    ? keyed("history-gap", `<button type="button" class="transcript-history-gap" data-action="load-history-gap" aria-label="${gapLabel}${gapPending > gapBatch ? ` — ${gapPending} not loaded` : ""}">${icon(gapSide === "later" ? "arrow-down" : "arrow-up")}<span class="transcript-history-gap-label">${gapLabel}</span>${gapRemaining}</button>`)
    : "";
  const jumpRail = keyed("transcript-rail", `<div class="transcript-rail" data-jump-latest hidden><button type="button" class="jump-latest" data-action="jump-to-top" aria-label="Jump to top" title="Jump to top" hidden>${icon("arrow-up")}</button><button type="button" class="jump-latest" data-action="jump-to-latest" aria-label="Jump to latest" title="Jump to latest" hidden>${icon("arrow-down")}</button></div>`);
  // The in-flight compaction row takes the seat its durable receipt will land
  // in — the tail of the persisted history, ahead of the live bubble — so the
  // row never jumps when the receipt replaces it. Scoped to the thread on
  // screen: another thread's compaction is that thread's business.
  const compactingRow = state.selectedSessionId && compactionState(state.selectedSessionId).in_flight
    ? keyed("compaction-in-flight", compactionInFlightRow())
    : "";
  const gapAbove = state.historyWindowSide !== "head" ? gapHtml : "";
  const gapBelow = state.historyWindowSide === "head" ? gapHtml : "";
  // The rail frames the scroller inside one wrapper box, so the caps land on
  // the list's right edge — the scrollbar's own lane — and hold there while
  // the history scrolls between them.
  return `<div class="transcript-scrollbox"><div class="message-list" role="log" aria-live="polite" aria-atomic="false">${gapAbove}${blocksHtml}${gapBelow}${compactingRow}${liveBubble ? keyed("live-bubble", liveBubble) : ""}${errorCard ? keyed("error-card", errorCard) : ""}</div>${jumpRail}</div>`;
}

// Perf plan W4.2 — per-block HTML memo, keyed by the block's own object
// identity (the message / tool-call object from the loaded history; fresh
// objects land on every reload) plus a signature over everything else the
// builder reads: the live-run gate (Edit & resend / Regenerate hide while a
// run is active), last-row position (Regenerate shows only on the newest
// assistant message), theme marks, and the operator's feedback state for the
// message. A signature miss rebuilds — a hit is byte-identical to a rebuild.
const blockHtmlMemo = new WeakMap();

function cachedBlockHtml(b, env) {
  if (b.kind === "tool") {
    if (!b.toolCall) return "";
    // The spool load state is part of the cell's identity: without it in the
    // Key a loaded output would keep serving the truncated memo.
    const spool = state.spoolOutputs?.[String(b.toolCall.id || "")];
    const fullKey = spool ? `${spool.status}:${spool.text?.length || 0}` : "";
    const hit = blockHtmlMemo.get(b.toolCall);
    if (hit && hit.pending === b.pending && hit.result === b.result && hit.fullKey === fullKey) return hit.html;
    const html = toolCallCell(b.toolCall, b.result, b.pending);
    blockHtmlMemo.set(b.toolCall, { html, result: b.result, pending: b.pending, fullKey });
    return html;
  }
  if (b.kind === "divider") {
    if (!b.message) return "";
    const hit = blockHtmlMemo.get(b.message);
    if (hit && hit.theme === env.theme) return hit.html;
    const html = iterationDivider(b.message);
    blockHtmlMemo.set(b.message, { html, theme: env.theme });
    return html;
  }
  if (b.kind === "tick") {
    if (!b.message) return "";
    const hit = blockHtmlMemo.get(b.message);
    if (hit && hit.theme === env.theme) return hit.html;
    const html = harnessTick(b.message);
    blockHtmlMemo.set(b.message, { html, theme: env.theme });
    return html;
  }
  // A tool-only turn's thought: the row an assistant bubble would carry inside
  // itself, standing alone above the cells it produced. Memoized on the message
  // (its own object identity across paints) like the other chrome rows.
  if (b.kind === "reasoning") {
    if (!b.message) return "";
    const hit = blockHtmlMemo.get(b.message);
    if (hit && hit.theme === env.theme) return hit.html;
    const html = persistedReasoningRow(b.message, b.messageIndex);
    blockHtmlMemo.set(b.message, { html, theme: env.theme });
    return html;
  }
  const message = b.message;
  if (!message) return "";
  const item = env.session && message.id != null
    ? state.messageFeedback?.[env.session]?.get(message.id) || null
    : null;
  const noteSaved = env.session && message.id != null
    ? state.feedbackNoteSaved?.[`${env.session}:${message.id}`] ? 1 : 0
    : 0;
  // The run's durable cost line, when this row is a run's own answer row
  // (the row its `final_message_id` names). Identity goes into the memo check
  // below: the map is rebuilt with the thread, so a stale memo would otherwise
  // serve a row the run's line had since been removed from.
  const runUsage = env.session && message.id != null
    ? state.runUsageByMessageId?.get(message.id) || null
    : null;
  const sig = [
    b.messageIndex,
    env.runActive ? 1 : 0,
    b.messageIndex === env.lastPersistedIndex ? 1 : 0,
    env.theme,
    item ? `${item.rating ?? ""}:${(item.note ?? "").length}` : "",
    noteSaved,
    // The settle is transient state ON this exact row: without it in the key,
    // a memo hit would serve the pre-settle HTML on the frame that adds the
    // wash and the post-settle HTML on the frame that clears it.
    env.settled ? 1 : 0,
    // An operator row's slash chips resolve against the skills catalog, which
    // loads independently of the history: without it in the key, a row painted
    // before the catalog landed would keep serving plain text for `/code-review`.
    String(message.role || "").toLowerCase() === "user" ? slashInkKey() : "",
  ].join("|");
  const hit = blockHtmlMemo.get(message);
  if (hit && hit.sig === sig && hit.item === item && hit.runUsage === runUsage) return hit.html;
  const html = messageBubble(message, b.messageIndex, env.settled, runUsage);
  blockHtmlMemo.set(message, { html, sig, item, runUsage });
  return html;
}

/// One centered iteration divider — the harness line between
/// chat turns (render/goal-overlay.js's sibling graphic). Persisted system
/// notes render here: the first line of the note is the label ("Iteration 3
/// · working toward the goal", "Goal complete · verified"), the target glyph
/// marks it as harness-authored, and the hairline rules seat it between the
/// turns it belongs to. The full note rides the hover title. Exported for
/// direct unit testing.
export function iterationDivider(message) {
  const text = String(message.content || "").trim();
  if (!text) return "";
  const label = text.split("\n")[0].trim().slice(0, 200);
  return `<div class="iteration-divider" role="note" title="${esc(text)}">
      <span class="iteration-divider__rule" aria-hidden="true"></span>
      ${icon("target")}
      <span class="iteration-divider__label">${esc(label)}</span>
      <span class="iteration-divider__rule" aria-hidden="true"></span>
    </div>`;
}

/// The label the in-flight compaction row carries. The receipt's own wording
/// comes from the gateway (it repeats the durable row it wrote); this is the
/// client's word for the wait, and it names what is being compacted because a
/// bare "Compacting…" reads as a mystery between transcript turns.
const COMPACTION_IN_FLIGHT_LABEL = "Compacting context…";

/// The in-flight half of the compaction's transcript voice. The receipt is a
/// durable system divider that lands only once the command finishes, so
/// without this a compaction is invisible in the transcript for the seconds an
/// LLM summary takes — the strip and the board answer for the run surfaces,
/// and this is the chat's own. Same divider family as the receipt it precedes;
/// the spinner stands in for the target glyph, the way a running tool row
/// carries the spinner where a finished one carries its check. Reads the one
/// session-scoped store, so it cannot disagree with the strip, the board, or
/// the Context window. Exported for direct unit testing.
export function compactionInFlightRow() {
  return `<div class="iteration-divider" role="status">
      <span class="iteration-divider__rule" aria-hidden="true"></span>
      ${loadingSpinner()}
      <span class="iteration-divider__label">${esc(COMPACTION_IN_FLIGHT_LABEL)}</span>
      <span class="iteration-divider__rule" aria-hidden="true"></span>
    </div>`;
}

/// Which persisted rows are model context rather than operator-facing chat.
/// The goal family ("Iteration N · …", "Goal complete · …", "Goal replaced ·
/// …") and the cancel note (the runner's derived prose, opening "Cancelled
/// … NOT completed …") ride the transcript because the NEXT run compiles it
/// as its context tail — the
/// standing goal directive and the abandonment semantics live there. The
/// operator's channels for both are elsewhere (Progress HUD, run-activity
/// strip, the stopped terminal frame + toast), so the transcript renders them
/// as quiet ticks. Returns the tick label, or null when the row renders
/// normally. Exported for direct unit testing.
const GOAL_MARKER_RE = /^(?:Iteration \d+ · |Goal (?:complete|replaced) · )/;
// A `/goal <text>` receipt repeats the objective the operator's own command
// line above it already carries, so it is the command's effect rather than the
// agent's words: any row holding one ticks instead of bubbling. The gateway
// streams no reply for a set, so this is the voice for a stored row (an older
// transcript, or any client that recorded the receipt).
const GOAL_SET_RECEIPT_RE = /^Goal set\b/;
// The runner composes the persisted note from the cancel reason, shedding the
// "Run " diagnostic prefix and capitalizing the first word, so a cancel note
// opens "Cancelled …". Match that opening (the raw reason's "Run cancelled …"
// too), and require the unique abandonment sentence so a real assistant turn
// that merely opens "Cancelled …" stays a bubble.
const CANCEL_NOTE_RE = /^(?:Run )?cancelled\b[\s\S]*\bNOT completed\b[\s\S]*treat it as abandoned\b/i;

export function harnessTickLabel(message) {
  const role = String(message.role || "").toLowerCase();
  const text = String(message.content || "").trim();
  if (!text) return null;
  if (role === "system") {
    return GOAL_MARKER_RE.test(text) ? text.split("\n")[0].trim().slice(0, 200) : null;
  }
  if (role === "assistant" && CANCEL_NOTE_RE.test(text)) return "Run cancelled";
  if (role === "assistant" && GOAL_SET_RECEIPT_RE.test(text)) return "Goal set";
  return null;
}

/// One quiet harness tick — the chronology mark for a row that left the chat
/// flow. The divider's vocabulary at a fraction of its presence: the same
/// target glyph (harness-authored) and hover title, no rules, smaller, muted.
/// Exported for direct unit testing.
export function harnessTick(message) {
  const label = harnessTickLabel(message);
  if (!label) return "";
  const text = String(message.content || "").trim();
  return `<div class="harness-tick" role="note" title="${esc(text)}">${icon("target")}<span>${esc(label)}</span></div>`;
}

/// One inline tool-call cell — the collapsible block. Renders a
/// one-line summary (verb + target + duration) and, when expanded, the tool's
/// captured output. The verb is derived from the tool name so the summary reads
/// like prose ("ran command", "read file", "edited file") rather than a raw id.
/// `pending` marks a call whose command approval is still open: the call's
/// message is persisted before the approval gate, so without the marker the
/// cell would read as completed while the run waits on the floater.
function toolCallCell(toolCall, result, pending = false) {
  if (!toolCall) return "";
  const name = String(toolCall.name || "tool");
  const args = toolCall.arguments && typeof toolCall.arguments === "object" ? toolCall.arguments : {};
  // Pick the most informative target from the common arg shapes (command,
  // path, pattern, query) so the summary line carries the salient detail.
  const target = String(args.command || args.cmd || args.path || args.pattern || args.query || args.input || "");
  const { verb, target: refinedTarget } = toolVerbAndTarget(name, target, args);
  const success = result ? !result.tool_results?.some((r) => r.error) : null;
  // Lifecycle: `pending` is a call parked on its approval decision; `stopped`
  // is an ORPHAN — the run ended between the call and its result (crash,
  // gateway restart mid-dispatch). Both are summary-only: no consumable
  // result exists, so the row
  // offers no chevron at all, and the abnormal terminal is NAMED instead of
  // wearing the settled-success shape the orphan used to inherit.
  const stopped = !pending && !result;
  // Error text (when the paired result carries one) renders as a styled error
  // line at the top of the body — not folded into the output as prose.
  const errorText = result?.tool_results?.[0]?.error || "";
  // Result body: prefer the structured tool_results[].output the gateway stores
  // on the role:tool message; fall back to the message content. Trim long
  // output so an expanded cell stays scannable (full text is in the receipt).
  const resultData = result?.tool_results?.[0]?.data;
  // A silent command success ("(no output)" / "" with exit evidence) renders
  // the exit line instead of a bare placeholder — the click shows why the
  // cell is empty rather than an empty cell.
  const exitCode = resultData?.exit_code;
  const structuredOutput = String(result?.tool_results?.[0]?.output || "");
  const contentText = String(result?.content || "");
  const outputRaw = structuredOutput || contentText;
  const silentExit = exitCode != null
    && !String(outputRaw).trim().replace(/^\(no output\)$/, "");
  // A loaded spool overrides everything: the operator clicked Load full
  // output, so the body shows the spool's text (display-capped well past the
  // wire view — the spool is where the cap sent the full output).
  const spoolState = state.spoolOutputs?.[String(toolCall.id || "")];
  const markedSource = [outputRaw, contentText].find((t) => parseTruncationMarker(t)) ?? null;
  const truncation = markedSource ? parseTruncationMarker(markedSource) : null;
  let output;
  if (spoolState?.status === "loaded" && spoolState.text) {
    // No display cap here: the notice promised the FULL output, the route
    // already bounds the read at 512 KiB, and the body scrolls (max-height).
    output = spoolState.text;
  } else {
    const unmarked = truncation ? stripTruncationMarker(markedSource) : outputRaw;
    output = silentExit ? "" : truncation ? unmarked : truncateToolOutput(unmarked);
  }
  const exitLine = silentExit && exitCode != null
    ? `<div class="tc-output tc-empty">exited ${esc(String(exitCode))} — no output</div>`
    : "";
  // ANSI emulation for terminal-ish output: carriage-return overwrite +
  // SGR colors. Null when the output has
  // no control sequences — the plain-esc path stays byte-identical.
  const ansiOutput = renderAnsiToHtml(output);
  const statusGlyph = pending
    ? icon("pause")
    : stopped
      ? icon("stop")
      : success === false
        ? icon("close")
        : icon("play");
  const glyphClass = pending
    ? "tc-pending"
    : stopped
      ? "tc-stopped"
      : success === false
        ? "tc-fail"
        : "tc-ok";
  const verbSpan = `<span class="tc-verb">${toolIdentityMark(name, args)}<span class="tc-tool">${esc(name)}</span><span class="tc-verb-text">${toolVerbHtml(name, verb)}</span></span>`;
  const targetPart = refinedTarget ? ` ${targetChip(name, args, refinedTarget, toolCall.id)}` : "";
  const lifecycleNote = pending
    ? `<span class="tc-pending-note">waiting for approval</span>`
    : stopped
      ? `<span class="tc-stopped-note" title="The run ended before this call returned a result">stopped</span>`
      : "";
  if (pending || stopped) {
    // Summary-only lifecycle: static line, no details key (the intent book
    // and the expand-all sweep pass it by), no diff estimate (a pending/stopped patch's args estimate would
    // fossilize as fact).
    const modifier = pending ? "tool-call--pending" : "tool-call--stopped";
    return `<div class="tool-call tool-call--static ${modifier}"><div class="tc-static-summary"><span class="tc-glyph ${glyphClass}">${statusGlyph}</span>${verbSpan}${targetPart}${lifecycleNote}</div></div>`;
  }
  // The call's change stat (+N -N line counts): exact off the
  // result's file_diffs when it exists, else the args estimate — rendered
  // after the target chip. (fileDiffs is hoisted; the body reuses it below.)
  const fileDiffs = result?.tool_results?.[0]?.data?.file_diffs;
  const statChip = diffStatChip(diffStat(name, args, fileDiffs));
  // Persisted rows always carry the raw-name badge (live rows only badge when
  // the verb hides the name): the transcript must say WHICH tool ran without
  // expanding the cell, and the identity mark carries the glyph + family hue.
  const summary = `<summary><span class="tc-glyph ${glyphClass}">${statusGlyph}</span>${verbSpan}${targetPart}${statChip}${failAffordanceHtml(success === false ? errorText : "")}</summary>`;
  // Failed cells stay collapsed like every other row — their reason rides
  // The summary affordance; consult cells stay open as before.
  //
  // The call's own diff rides the result's `data.file_diffs` (the patch engine
  // writes one entry per changed file), and it is what the expanded cell is
  // for: a file write's evidence is the change, not the tool's one-line
  // summary of it. Absent for calls that predate the field, for binary writes,
  // and for anything that never touched a file.
  const diffBlock = Array.isArray(fileDiffs) ? toolDiffBlock(fileDiffs) : "";
  // The notice bar: counts + the
  // one-click spool load with loading/failed states. Counts-only when the
  // marker names no spool file (a re-truncated spool read — spooling a copy
  // of the copy would recurse).
  const spoolNotice = (() => {
    if (!truncation) return "";
    const fmt = (value) => value.toLocaleString("en-US");
    let control = "";
    if (truncation.spoolPath && toolCall.id != null) {
      const status = spoolState?.status;
      if (status === "loaded") {
        control = `<span class="tc-spool-loaded">full output loaded</span>`;
      } else if (status === "loading") {
        control = `<button type="button" class="tc-spool-load" disabled>Loading…</button>`;
      } else {
        const label = status === "failed" ? "Retry" : "Load full output";
        const title = status === "failed" && spoolState?.error ? ` title="${esc(spoolState.error)}"` : "";
        control = `<button type="button" class="tc-spool-load"${title} data-action="load-spool-output" data-call-id="${esc(String(toolCall.id))}" data-path="${esc(truncation.spoolPath)}">${label}</button>`;
      }
    }
    return `<div class="tc-spool-notice"><span class="tc-spool-counts">${fmt(truncation.shown)} of ${fmt(truncation.total)} chars shown · ${fmt(truncation.omitted)} omitted</span>${control}</div>`;
  })();
  const body = errorText || output || exitLine || diffBlock || spoolNotice
    ? `${errorText ? `<div class="tc-error-line">${esc(errorText)}</div>` : ""}${output ? `<div class="tc-output${ansiOutput ? " tc-ansi" : ""}">${ansiOutput ?? esc(output)}</div>` : ""}${exitLine}${diffBlock}${spoolNotice}`
    : `<div class="tc-output tc-empty">no output recorded</div>`;
  // Deliverables row: the patch engine returns
  // the touched files in tool_results[].data.changed_files ("path: before ->
  // after bytes" lines); surface just the paths so a finished turn reads
  // "Produced: src/a.rs · src/b.rs" — never parsed from prose. Each path opens
  // its diff, the same jump the summary line's chip makes — call id included,
  // so the Review tab answers from the call's own persisted diff.
  const changed = result?.tool_results?.[0]?.data?.changed_files;
  const deliverables =
    Array.isArray(changed) && changed.length
      ? `<div class="tc-deliverables">Produced: ${changed
          .map((line) => {
            const path = String(line).split(": ")[0];
            return `<button type="button" class="tc-target tc-path" data-action="open-workspace-path" data-mode="diff" data-path="${esc(path)}"${toolCall.id != null ? ` data-call-id="${esc(String(toolCall.id))}"` : ""} title="${esc(`Show the change to ${path}`)}">${esc(path)}</button>`;
          })
          .join(" · ")}</div>`
      : "";
  // Consult calls are significant — the Small Brain escalated to the Big
  // Brain. Give them a distinct modifier class so they stand out visually
  // from routine reads/edits, and default them open so the Big Brain's
  // answer is immediately visible (not buried in a collapsed cell).
  const isConsult = String(name).toLowerCase() === "consult";
  const cls = isConsult ? "tool-call tool-call--consult" : "tool-call";
  const detailsKey = toolCall.id != null
    ? detailsOpenAttr(`tool:call:${toolCall.id}`, isConsult && Boolean(output))
    : "";
  // Benchmark bridge: the agent's benchmark_control calls that produce work
  // (create/run) get a one-click jump to the lab — without it a chat-queued
  // run exists only as text in the transcript while the Benchmarks tab is the
  // place with the live queue and scorecards.
  const n = String(name).toLowerCase();
  const action = String(args.action || "").toLowerCase();
  const benchLink =
    (n === "benchmark_control" && (action === "run" || action === "create"))
      ? `<div class="tc-deliverables"><button type="button" class="tc-bench-link" data-action="open-benchmarks-tab">View in Benchmarks →</button></div>`
      : "";
  // Canvas bridge: a canvas tool call that opened a tab gets a one-click
  // jump to the panel — the tab must not require scrolling the tool output
  // to find its id (the benchmark-bridge pattern, canvas domain).
  const canvasEvent = resultData?.canvas_updated;
  const canvasLink = (n === "canvas" && canvasEvent?.tab_id)
    ? `<div class="tc-deliverables"><button type="button" class="tc-bench-link" data-action="show-in-canvas" data-tab-id="${esc(String(canvasEvent.tab_id))}">Show in canvas →</button></div>`
    : "";
  return `<details class="${cls}"${detailsKey}>${summary}${body}${deliverables}${benchLink}${canvasLink}</details>`;
}

/// The live assistant bubble during a stream. Shows a thinking shimmer before
/// the first token, then the accumulated content re-parsed as markdown. A
/// subtle caret/generation indicator pulses while tokens arrive.
function streamingBubble() {
  const s = state.streaming;
  if (!s) return "";
  return `<article class="message assistant streaming${threadJustSettled(state.streaming.sessionId) ? " is-settled" : ""}">${streamingBubbleContent(s)}</article>`;
}

/// The bubble article's inner content (avatar + body) — the unit both the full
/// assembly and the scoped bubble patch render. patch() is children-only, so
/// patchStreamingBubble diffs THIS against the live article's children;
/// feeding it the wrapped <article> would nest an article per paint and shed
/// node identity (the details-intent tracker, live focus state).
function streamingBubbleContent(s) {
  // A swarm run's planning turn renders in this same bubble — label it so the
  // operator can tell the Big Brain's live thinking from a chat turn.
  const bigBrainTag = isSwarmActive(s.sessionId)
    ? `<span class="role-token role-token--big-brain">Big Brain</span>`
    : "";
  if (
    s.status === "thinking"
    && !s.reasoning
    && !s.activeTool
    && !(s.toolTimeline || []).length
    && !(s.events || []).length
  ) {
    // Nothing has come back yet. The label is the activity strip's own phase
    // word (`liveTurnPhase`) rather than a hardcoded "Thinking": one word
    // standing for a provider's slow first byte, a thinking model, and a stream
    // that died without an error is a label the operator cannot act on, and a
    // second copy of it here would drift from the strip's phase.
    const waitingLabel = liveTurnPhase(s)?.label || "Thinking";
    // The waiting row is glyph + label only (: brain glyph + bold
    // label) — the run's motion lives on the activity strip below the
    // transcript, so no per-bubble spinner duplicates it.
    return `<div class="message-avatar"><span class="mark">${themeMark()}</span></div>
      <div class="message-body">
        <div class="message-head terminal-head"><span class="role-mark">${themeMark()}</span><span class="role-token assistant">assistant</span>${bigBrainTag}</div>
        <div class="message-head classic-head"><span class="message-author">OxAgent</span>${bigBrainTag}</div>
        <div class="message-content thinking-content"><span class="rt-glyph" aria-hidden="true">${icon("brain")}</span><span class="rt-live-label">${esc(waitingLabel)}</span></div>
      </div>`;
  }
  // The legacy fixed-slot surfaces parse the WHOLE-RUN content/reasoning.
  // They are built lazily, only when this bubble actually renders the legacy
  // shape (a producer that never folded chronological rows): on the
  // folded-rows path these full-content parses must never run — per paint
  // they scaled with the entire accumulated message, not the growing tail,
  // which is what wedged the main thread.
  const legacyContentHtml = () =>
    `<div class="message-content markdown-body">${renderMarkdown(s.content || "", { cache: false })}${s.status === "streaming" ? '<span class="stream-caret"></span>' : ""}</div>`;
  const legacyReasoningHtml = () => {
    const thoughtMs =
      s.reasoningStats?.startedAt != null && s.reasoningStats?.lastDeltaAt != null
        ? s.reasoningStats.lastDeltaAt - s.reasoningStats.startedAt
        : 0;
    const settledThought = thoughtDurationLabel(thoughtMs);
    const active = s.status === "reasoning";
    const reasoningSummary = active
      ? `thinking… · ${thoughtDurationLabel(Math.max(1, Date.now() - (s.reasoningStats?.startedAt ?? Date.now())))}`
      : settledThought
        ? `thought for ${settledThought}`
        : s.usage?.reasoning > 0
          ? `thought · ${formatTokens(s.usage.reasoning)} reasoning tokens`
          : "thinking…";
    return reasoningTraceDetails({
      key: `reasoning:live:${s.sessionId}`,
      label: reasoningSummary,
      bodyHtml: renderMarkdown(s.reasoning, { cache: false }),
      active,
      previewText: reasoningPreviewText(s.reasoning),
    });
  };
  // Chronological rows (streaming-order plan Phase 2): the bubble renders
  // `s.events` in arrival order — reasoning phases, text segments, and tool
  // rows stay where they landed. When the reducer hasn't folded rows (an
  // older producer that only fills the compat fields), synthesize the legacy
  // fixed-slot shape so nothing renders empty. Rows are stamped with their
  // index (data-rrow) so the delta fast path can patch one row in isolation.
  const hasRows = (s.events || []).length > 0;
  const rowsHtml = hasRows
    ? s.events
        .map((row, index) =>
          stampRowIndex(index, streamingRowHtml(row, index, s, index === s.events.length - 1)))
        .join("")
    : "";
  // Legacy fixed-slot fallback (no folded rows): the pre-Phase-2 shape, with
  // the trailing whole-run content block.
  const legacySlots = hasRows
    ? ""
    : `${(s.toolTimeline || []).map((t) => liveToolRow(
        {
          kind: "tool",
          toolCallId: t.toolCallId,
          name: t.name,
          summary: t.summary,
          success: t.success,
          durationMs: t.durationMs,
          done: true,
        },
        s.sessionId,
      )).join("")}${s.activeTool
        ? `<details class="tool-call tool-call--live"${detailsOpenAttr(`tool:live-active:${s.sessionId}`, false)}><summary><span class="tc-glyph tc-run">${loadingSpinner()}</span><span class="tc-verb">${esc(s.activeTool.summary || s.activeTool.name || "running")}</span></summary></details>`
        : ""}${s.reasoning ? legacyReasoningHtml() : ""}`;
  // The approval prompt now lives in the floating card above the composer
  // (approvalFloater), not inline in the bubble. While a resolution is
  // in flight (optimistically cleared, awaiting the run's next activity), show a
  // compact "resuming" line so the operator sees the click registered.
  const bodyRows = hasRows
    ? `${rowsHtml}${streamingTailHtml(s)}`
    : `${legacySlots}${streamingTailHtml(s)}${legacyContentHtml()}`;
  return `<div class="message-avatar"><span class="mark">${themeMark()}</span></div>
    <div class="message-body">
      <div class="message-head terminal-head"><span class="role-mark">${themeMark()}</span><span class="role-token assistant">assistant</span>${bigBrainTag}</div>
      <div class="message-head classic-head"><span class="message-author">OxAgent</span>${bigBrainTag}</div>
      ${bodyRows}
    </div>`;
}

/// One chronological row of the live bubble — extracted from streamingBubble
/// so the delta fast path (patchStreamingBubble) can regenerate ONLY the row
/// a delta touched instead of the whole turn. The row's markup must stay
/// identical to what the full assembly emits for the same (row, index, state)
/// — both paths share this generator, so they cannot drift. `innerOnly`
/// (fast path) emits the row's children without its own wrapper element: the
/// fast path's patch root IS the row element, and patch() diffs children-only,
/// so a wrapper here would be adopted as a child of the live row.
function streamingRowHtml(row, index, s, isLast, innerOnly = false) {
  if (row.kind === "advisory") {
    // C6: one muted, coalesced note per ladder. The fold keeps a single row and updates its text in place.
    return `<div class="turn-note turn-note--advisory"><span aria-hidden="true">↻</span> ${esc(row.text || "")}</div>`;
  }
  if (row.kind === "reasoning") {
    const active = s.status === "reasoning" && isLast;
    const ms =
      row.stats?.startedAt != null && row.stats?.lastDeltaAt != null
        ? row.stats.lastDeltaAt - row.stats.startedAt
        : 0;
    const label = active
      ? `thinking… · ${thoughtDurationLabel(Math.max(1, Date.now() - (row.stats?.startedAt ?? Date.now())))}`
      : thoughtDurationLabel(ms)
        ? `thought for ${thoughtDurationLabel(ms)}`
        : "thinking…";
    // A collapsed live trace mounts no body: the parsed markdown of a long
    // thought stream is the expensive part of the row (parse on every
    // throttle window + thousands of DOM nodes morphdom must walk per paint)
    // and it is invisible while collapsed. Expansion (actions.js's think-row
    // click handler) records the trace key; the paint after it mounts the
    // body — from `row.parsed`, or a one-off synchronous parse on first
    // expand — and streaming's reparse cadence keeps it current while open.
    const key = row.traceKey ?? `reasoning:live:${s.sessionId}:${index}`;
    const body = isLiveTraceOpen(key) ? liveRowBodyHtml(row, "parsed") : "";
    return reasoningTraceDetails({
      key,
      label,
      bodyHtml: body,
      active,
      previewText: reasoningPreviewText(row.text),
      innerOnly,
    });
  }
  if (row.kind === "tool") return liveToolRow(row, s.sessionId, innerOnly);
  const caret = isLast && s.status === "streaming" ? '<span class="stream-caret"></span>' : "";
  const inner = `${liveRowBodyHtml(row, "parsedText")}${caret}`;
  return innerOnly ? inner : `<div class="message-content markdown-body">${inner}</div>`;
}

/// A live text/reasoning row's body, composed FROM THE FROZEN BOUNDARY so a
/// dirty row and the parse landing on it render the SAME HTML — the
/// stability contract: a parse must not re-lay-out the bubble (a suffix
/// rendered as plain escaped text carries a trailing line that vanishes when
/// the parsed form replaces it, and that one-line flip per parse cycle, with
/// the view following the tail, reads as a jerk). Everything past the
/// boundary is one sync `renderMarkdown` of the source slice, and the slice
/// always begins a block (the boundary is a provable block start): an
/// unclosed fence grows as ONE block, a partial paragraph never splits
/// mid-word. Small documents never freeze; their whole text sync-parses per
/// paint, which is the authoritative parse anyway. A slice grown past the cap
/// (a stalled parse cycle) degrades to escaped text with its trailing
/// whitespace trimmed, so even the fallback cannot add a phantom line.
const STREAM_TAIL_SYNC_PARSE_MAX = 8192;

function liveRowBodyHtml(row, parsedField) {
  const text = row.text || "";
  if (!text) return row[parsedField] || "";
  if (isStreamStateValid(text, row.streamState)) {
    const { offset, frozenHtml } = row.streamState;
    const tailSource = text.slice(offset);
    if (tailSource.length <= STREAM_TAIL_SYNC_PARSE_MAX) {
      return frozenHtml + renderMarkdown(tailSource, { cache: false });
    }
    return `${frozenHtml}<span class="stream-tail">${esc(tailSource.trimEnd())}</span>`;
  }
  if (text.length <= STREAM_TAIL_SYNC_PARSE_MAX) {
    return renderMarkdown(text, { cache: false });
  }
  return row[parsedField] || renderMarkdown(text, { cache: false });
}

/// The bubble's non-row tail lines (resuming / usage / changed files /
/// commits / drift). Extracted both for the full assembly and as the fast
/// path's change signal: these strings are cheap to build and change only on
/// discrete events (an LLM call's usage, an approval resolve, the terminal
/// summary), so a delta paint can compare and skip.
function streamingTailHtml(s) {
  const resuming = s.resolvingApproval
    ? `<div class="streaming-resuming">${s.resolvingApproval.approved ? "Approved — resuming…" : "Denied — continuing…"}</div>`
    : "";
  // The run's live cost line: accumulated totals + the run's
  // cache hit rate
  // (Σ cached ÷ Σ prompt, only when the provider reported a breakdown) — the
  // desktop sibling of the CLI /stats per-run totals.
  const usage = s.usage ? streamingUsageLine(s.usage) : "";
  const filesLine = filesChangedLine(s.filesChanged);
  const commitsLine = committedLine(s.commits);
  const driftLine = driftWarning(state.lastUserMessageBySession?.[s.sessionId], s.filesChanged);
  return `${resuming}${usage}${filesLine}${commitsLine}${driftLine}`;
}

/// Stamp a top-level bubble row with its arrival index (same injection trick
/// as keyed()) so patchStreamingBubble can locate rows individually.
function stampRowIndex(index, html) {
  return html.replace(/^(\s*<[a-z]+)/, `$1 data-rrow="${index}"`);
}

// What the bubble's tail lines rendered at the last FULL bubble patch. A
// delta paint regenerates only the last row; a tail change (usage landed, an
// approval resolve) misses this memo and takes the full patch that carries
// it. Reset per full patch, after any section-level paint via the streaming
// state's rowsStructureDirty flag, and on a thread switch — with parallel
// streams, two live threads' bubbles can look structurally alike, so the
// memo must never carry a tail across sessions.
let bubbleTailMemo = "";
let bubbleTailMemoSession = null;

// Keep the row flat: wrappers would change margins, selection and the markup
// at promotion. Only advance over complete siblings that round-trip exactly
// to the parser's frozen HTML. Unbalanced raw HTML and normalized markup
// stay in the mutable suffix. Never use serialized DOM as rendering input.
let frozenPaints = new WeakMap();

function rememberFrozenBlocks(node, row, frozen, start, end) {
  let offset = start;
  while (offset < frozen.length) {
    const block = end ? end.nextSibling : node.firstChild;
    if (!block) break;
    const newline = block.nodeType === 3 && block.nodeValue === "\n";
    if (!newline && block.nodeType !== 1) break;
    const html = newline ? "\n" : block.outerHTML;
    if (!html || !frozen.startsWith(html, offset)) break;
    offset += html.length;
    end = block;
  }
  if (end && offset === frozen.length) frozenPaints.set(node, { row, end, html: frozen });
}

function patchLiveRow(node, row, inner) {
  const previous = frozenPaints.get(node);
  frozenPaints.delete(node);
  const frozen = row.kind === "text" && row.streamState?.frozenHtml;
  if (!frozen || !inner.startsWith(frozen)) {
    patch(node, inner, { force: true });
    return;
  }
  const reuse = previous?.row === row && previous.end.parentNode === node
    && frozen.startsWith(previous.html)
    && (previous.end.nodeType !== 3 || inner[previous.html.length] === "<");
  const start = reuse ? previous.html.length : 0;
  const afterChild = reuse ? previous.end : null;
  patch(node, inner.slice(start), { force: true, afterChild });
  rememberFrozenBlocks(node, row, frozen, start, afterChild);
}

/// Patch the live streaming bubble at the narrowest scope the state permits:
/// a pure delta (text/reasoning append, tail unchanged, row list structurally
/// intact) repaints ONLY the last row's children, so the per-paint cost is
/// O(last row) instead of O(whole turn) — no full-bubble HTML string, no
/// throwaway wrapper parse of every settled row, no whole-subtree morphdom
/// walk. Everything else (row added/mutated/removed, tail change, terminal
/// status, first paint) takes the full bubble patch.
function patchStreamingBubble(bubble) {
  const s = state.streaming;
  if (!s) return;
  if (bubbleTailMemoSession !== state.selectedSessionId) {
    bubbleTailMemoSession = state.selectedSessionId;
    bubbleTailMemo = "";
  }
  const rows = s.events || [];
  const tailHtml = streamingTailHtml(s);
  const rowNodes = bubble.querySelectorAll("[data-rrow]");
  const fastPath = activeStreamStatus(s.status)
    && !s.rowsStructureDirty
    && rows.length > 0
    && rowNodes.length === rows.length
    && tailHtml === bubbleTailMemo;
  // The bubble paint nests inside the transcript pane's own safePaint meter —
  // this scope isolates what the delta fast path costs vs the section walk,
  // which is the number that decides whether virtualization is ever needed.
  const started = performance.now();
  try {
    if (!fastPath) {
      frozenPaints = new WeakMap();
      patch(bubble, streamingBubbleContent(s), { force: true });
      bubbleTailMemo = tailHtml;
      s.rowsStructureDirty = false;
      return;
    }
    // Only the LAST row can have changed since the last paint: deltas append,
    // and any row mutation or insertion flags rowsStructureDirty above. The
    // patch root IS the row element and patch() diffs children-only, so the
    // payload must be the row's inner markup — its own wrapper element here
    // would be adopted as a child of the live row, leaving the outer
    // <details> summary-less (the browser paints its default "▶ Details"
    // caption over the live label/preview until the next structural paint).
    const index = rows.length - 1;
    const row = rows[index];
    const node = rowNodes[index];
    const inner = streamingRowHtml(row, index, s, true, /* innerOnly */ true);
    patchLiveRow(node, row, inner);
  } finally {
    notePaint(fastPath ? "bubble fast path" : "bubble full patch", performance.now() - started);
  }
}

/// The terminal "what did this run actually touch" line: the
/// gateway's summary event carries the workspace-relative files the run's
/// patch tools changed — [] when it changed NOTHING. That empty case is the
/// point: a confident wrong-task answer reads beside a visible "no files
/// changed" instead of only prose. Absent (null) renders nothing so older
/// gateways keep the exact bubble shape.
export function filesChangedLine(files) {
  if (!Array.isArray(files)) return "";
  if (files.length === 0) {
    return `<div class="streaming-usage streaming-files streaming-files--empty" title="No workspace files were edited by this run">no files changed</div>`;
  }
  const shown = files.slice(0, 3).join(", ");
  const more = files.length > 3 ? ` +${files.length - 3} more` : "";
  return `<div class="streaming-usage streaming-files" title="${esc(files.join("\n"))}">changed ${files.length} file${files.length === 1 ? "" : "s"}: ${esc(shown)}${more}</div>`;
}

/// The drift guard: when the request names files and the run's
/// changed-files list intersects none of them, say so in place — the ledger's
/// wrong-task streak was three confident runs that touched nothing the prompt
/// mentioned. Heuristic on purpose: file-shaped tokens only, rendered beside
/// the files line, never blocking. Silent when the request names no files,
/// the changed list is unknown (null), or they do overlap.
export function driftWarning(userMessage, files) {
  if (!userMessage || !Array.isArray(files)) return "";
  const tokens = new Set(
    (String(userMessage).match(/(?:[\w@.-]+\/)*[\w@.-]+\.[A-Za-z][A-Za-z0-9]{0,7}\b/g) || [])
      .filter((t) => !t.includes("..") && !/^\d/.test(t)),
  );
  if (tokens.size === 0) return "";
  const overlap = [...tokens].some((token) =>
    files.some((file) => file.includes(token) || token.includes(file)),
  );
  if (overlap) return "";
  const named = [...tokens].slice(0, 3).join(", ");
  const touched = files.length === 0
    ? "no files changed — the run never touched them"
    : `changed files: ${files.slice(0, 3).join(", ")}${files.length > 3 ? "…" : ""}`;
  return `<div class="streaming-usage streaming-files streaming-files--drift" title="The request mentioned files this run did not change. Verify the agent worked on the task you asked — long threads drift.">drift? asked about ${esc(named)} — ${esc(touched)}</div>`;
}

/// The landing line: "<sha> <subject>" per commit the run made
/// through `git commit`, so a landing is a visible transcript fact even when
/// the prose narrates around it. Absent (null) renders nothing so older
/// gateways keep the exact bubble shape.
export function committedLine(commits) {
  if (!Array.isArray(commits) || commits.length === 0) return "";
  const shown = commits.slice(0, 3).join(", ");
  const more = commits.length > 3 ? ` +${commits.length - 3} more` : "";
  return `<div class="streaming-usage streaming-commits" title="${esc(commits.join("\n"))}">committed: ${esc(shown)}${more}</div>`;
}

/// The compact per-run usage line: total tokens + throughput + avg provider
/// latency + cache hit rate + retry count (the count is surfaced, not buried
/// in logs). The full breakdown (prompt / completion / reasoning / phase
/// rates / the latency split) rides in the hover title.
export function streamingUsageLine(u) {
  const bits = [`${formatTokens(u.total)} tokens`];
  if (u.cached > 0 && u.prompt > 0) {
    bits.push(`cache ${Math.round((u.cached / u.prompt) * 100)}%`);
  }
  // Blended throughput: provider-reported completion tokens over the
  // measured decode window (first → last output chunk, the loop's phase
  // clocks). The numerator is the cohort's — the completion tokens of the
  // calls that carried that window — so a call that was never timed cannot
  // inflate the speed it was never measured against. Renders only when a
  // window was measured — absence, never a fabricated rate. The
  // reasoning/content split behind it lives on hover.
  //
  // The rate names its cohort when it covers only part of the run's calls:
  // a speed measured over three of forty calls is not the run's speed, and
  // a bare "50 tok/s" reads as though it were.
  const blendedTps = streamThroughput(u.decodeTokens, u.decodeMs);
  if (blendedTps != null) {
    bits.push(blendedTps + decodeCoverageClause(u.decodeCalls, u.calls, "calls"));
  }
  // Avg provider latency: the mean over the run's fully-measured calls of
  // request send → first output chunk (that call's connect + first-token
  // windows summed). Renders only when at least one call measured both
  // windows — the same never-fabricate rule as the rate above. The
  // connect / first-token split rides the hover title.
  const avgLatencyMs = averageMs(u.latencySumMs, u.latencyCalls);
  const avgLatency = avgLatencyMs == null ? "" : latencyLabel(avgLatencyMs);
  if (avgLatency) bits.push(`avg latency ${avgLatency}`);
  if (u.retries > 0) {
    bits.push(`retried ${u.retries}×`);
  }
  // No spend figure. The only number this surface could print is a list-price
  // estimate, and the harness cannot know what the provider actually bills
  // (peak tiers, cache-write premiums, plan quotas, free models) — so the line
  // keeps the measured facts, tokens and cache rate, and leaves money to the
  // provider's own dashboard.
  const breakdown = [
    `prompt ${formatTokens(u.prompt)}`,
    `completion ${formatTokens(u.completion)}`,
  ];
  if (u.reasoning > 0) breakdown.push(`reasoning ${formatTokens(u.reasoning)}`);
  // Hover detail: the split-phase view of the blended number — the run's
  // first-token latency plus each phase's own rate over its own window.
  // Reasoning counts are provider-reported; content is the remainder of
  // completion over the content window. Each phase's numerator is that
  // phase's own cohort — the tokens of the calls that carried that phase's
  // window. Each line only when measurable.
  if (u.firstTokenMs != null) breakdown.push(`first token ${u.firstTokenMs} ms`);
  // The latency cohort's own split: each averaged window over the calls
  // that measured it, so the headline avg latency can be read as its parts.
  if (avgLatency) {
    breakdown.push(`avg latency ${avgLatency}`);
    const avgConnect = latencyLabel(averageMs(u.connectSumMs, u.latencyCalls));
    if (avgConnect) breakdown.push(`avg connect ${avgConnect}`);
    const avgFirstToken = latencyLabel(averageMs(u.firstTokenSumMs, u.latencyCalls));
    if (avgFirstToken) breakdown.push(`avg first token ${avgFirstToken}`);
  }
  const reasoningTps = streamThroughput(u.phaseReasoningTokens, u.reasoningMs);
  if (reasoningTps != null) breakdown.push(`reasoning ${reasoningTps}`);
  const contentTps = streamThroughput(u.phaseContentTokens, u.contentMs);
  if (contentTps != null) breakdown.push(`content ${contentTps}`);
  return `<div class="streaming-usage" title="${esc(breakdown.join(" · "))}">${bits.join(" · ")}</div>`;
}

/// Mean of a summed ms window over its measured-call count, `null` when the
/// cohort is empty — also the guard for legacy usage objects that predate
/// the latency accumulators.
function averageMs(sumMs, calls) {
  if (!Number.isFinite(sumMs) || !Number.isFinite(calls) || calls <= 0) return null;
  return sumMs / calls;
}

/// Averaged latency in ms → "820 ms" under a second, "1.2s" up to ten, whole
/// seconds past that — a wait past a second reads as seconds, not as four
/// digits of milliseconds. Empty string for a value nothing measured.
function latencyLabel(ms) {
  if (!Number.isFinite(ms) || ms < 0) return "";
  if (ms < 1_000) return `${Math.round(ms)} ms`;
  if (ms < 10_000) return `${(ms / 1000).toFixed(1)}s`;
  return `${Math.round(ms / 1000)}s`;
}

/// Provider-reported tokens over a measured decode window (ms) → the shared
/// rate text. `null` when either side is missing or empty — a rate without
/// both a real token count and a real window is fabricated, not computed.
/// The rate's own precision belongs to `formatDecodeRate` (one definition
/// for every surface that shows a decode rate).
function streamThroughput(tokens, decodeMs) {
  if (!Number.isFinite(tokens) || tokens <= 0) return null;
  if (!Number.isFinite(decodeMs) || decodeMs <= 0) return null;
  return formatDecodeRate(tokens / (decodeMs / 1000));
}

/// Live reasoning throughput for the collapsed trace summary: chars/4 (the
/// repo's estimator convention) over wall time since the first delta. Clamped
/// to whole tok/s; degrades to a bare "thinking…" before the first delta.
export function reasoningThroughput(stats) {
  if (stats?.startedAt == null || stats?.lastDeltaAt == null) return "";
  const elapsedMs = stats.lastDeltaAt - stats.startedAt;
  if (elapsedMs <= 0) return "";
  const tokensPerSec = Math.round(stats.chars / 4 / (elapsedMs / 1000));
  return `${Math.max(tokensPerSec, 1)} tok/s`;
}

/// "thought for" time units: a reasoning-phase duration in ms →
/// "12s" / "1m 05s" (via humanDuration). A real span under half a second
/// still reads as "1s"; empty string when there is nothing to show.
export function thoughtDurationLabel(ms) {
  if (!Number.isFinite(ms) || ms <= 0) return "";
  return humanDuration(Math.max(ms, 500) / 1000);
}

/// One line of thinking preview for the collapsed live trace summary: the
/// tail of the latest thought, whitespace-collapsed. The newest words matter
/// (the row reads as "what is it thinking NOW"), so the head drops, not the
/// tail; the CSS gradient mask fades the older (left) edge. Capped at 140
/// chars — the summary is a single nowrap row, anything longer never paints.
export function reasoningPreviewText(text, max = 140) {
  // Collapse only the tail window: the preview reads the newest words, and
  // running the whitespace collapse over a whole multi-hundred-KB trace on
  // every delta paint is its own per-frame cost on fast streams.
  const raw = String(text || "");
  const window = raw.slice(-(max * 3));
  const flat = window.replace(/\s+/g, " ").trim();
  if (!flat) return "";
  return flat.length > max || raw.length > window.length ? `…${flat.slice(-max)}` : flat;
}

/// The newest non-empty line of a reasoning trace — the collapsed row's
/// at-a-glance signal. Lines
/// are trimmed, blank lines skipped; an all-whitespace trace yields "".
export function resolvePreviewLine(text, max = 200) {
  const lines = String(text || "").replace(/\r\n?/g, "\n").split("\n");
  for (let i = lines.length - 1; i >= 0; i--) {
    const line = (lines[i] ?? "").trim();
    if (line) return line.length > max ? `${line.slice(0, max)}…` : line;
  }
  return "";
}

/// The reasoning-trace disclosure — one shape shared by the live streaming
/// bubble (active and settled phases) and persisted messages, so the
/// handoff between them is seamless: brain glyph + phase label, plus —
/// while the phase is live — a one-line preview of the latest thought
/// (shimmer-swept, gradient-faded) and a trailing spinner. Collapsed to its
/// single summary row unless the operator opens it; the keyed details
/// tracker in patch() keeps their choice across streaming re-renders.
function reasoningTraceDetails({ key, label, bodyHtml, active = false, previewText = "", innerOnly = false, defaultOpen = false }) {
  // Every COLLAPSED row carries its preview as the at-a-glance signal (live
  // rows the rolling tail, persisted rows the newest settled line); an OPEN
  // row shows the body instead — the preview would be noise beside the real
  // text.
  const preview = !defaultOpen && previewText
    ? `<span class="reasoning-preview" aria-hidden="true">${esc(previewText)}</span>`
    : "";
  const inner = `<summary><span class="rt-glyph" aria-hidden="true">${icon("brain")}</span><span class="rt-label${active ? " sweep-text" : ""}">${esc(label)}</span>${preview}</summary><div class="markdown-body reasoning-body">${bodyHtml}</div>`;
  if (innerOnly) return inner;
  return `<details class="reasoning-trace${active ? " reasoning-trace--live" : ""}"${detailsOpenAttr(key, defaultOpen)}>${inner}</details>`;
}

/// The reasoning text one persisted row carries, trimmed — `""` when the turn
/// produced none (a provider that returns no reasoning, or a row older than the
/// column).
function reasoningTextOf(message) {
  return typeof message?.reasoning_content === "string" ? message.reasoning_content.trim() : "";
}

/// The persisted reasoning disclosure for one assistant row — the collapsed
/// "thought for Ns" line. Shared so a bubble (a turn that also wrote text) and a
/// tool-only turn (whose thought renders above the cells it produced) cannot
/// present the same thought two different ways. `messageIndex` is the row's wire
/// index: the live→persisted carry is armed against it, so a thought the
/// operator expanded mid-stream stays open on the row that replaces it.
function persistedReasoningRow(message, messageIndex) {
  const text = reasoningTextOf(message);
  if (!text) return "";
  const msgKey = message.id ?? `idx:${messageIndex}`;
  const key = `reasoning:msg:${msgKey}`;
  const label = message.reasoning_ms != null
    ? `thought for ${thoughtDurationLabel(message.reasoning_ms) || "1s"}`
    : `thought · ${text.length.toLocaleString()} chars`;
  const carried = Number.isInteger(messageIndex)
    && takeReasoningCarry(state.selectedSessionId, text, messageIndex);
  if (carried) markCarriedDetailsKey(key);
  return reasoningTraceDetails({
    key,
    label,
    bodyHtml: renderMarkdown(text, { key: `reasoning:${msgKey}` }),
    defaultOpen: carried,
    previewText: resolvePreviewLine(text),
  });
}

// The live run's motion is owned by the activity strip below the transcript
// (render/run-activity.js — activeStreamStatus feeds it). Think rows stay
// glyph + label + preview; no per-row spinner duplicates the strip.

/// Error categories where the fix lives in the Providers modal (wrong/expired
/// key, unreachable endpoint, bad model, provider-side failure). The error
/// card's message names the problem ("check your API key in Settings") — for
/// these the card ALSO offers the one-click path to the fix, so a cold-start
/// user blocked at first value isn't left hunting through the gear menu.
export function providersFixableCategory(category) {
  return category === "auth" || category === "network" || category === "model" || category === "llm_error";
}

/// Inline error card rendered in the conversation (not a toast): mapped message
/// by category + a Retry button that re-sends the last user message, plus a
/// Providers… button when the fix lives in provider config. Client-side errors
/// (dropped stream / invoke rejection) are durable — the card survives the
/// history reload because no gateway run record exists for the banner to
/// surface — so those carry a Dismiss affordance.
function inlineError() {
  const e = streamError();
  if (!e) return "";
  const message = errorMessageForCategory(e.category, e.message);
  return `<article class="message error-message">
    <div class="message-avatar error-avatar">${icon("warning")}</div>
    <div class="message-body">
      <div class="message-head terminal-head"><span class="role-token error">error</span></div>
      <div class="message-content error-content">
        <strong>${esc(message)}</strong>
        <button class="retry-btn" type="button" data-action="retry-stream">Retry</button>
        ${providersFixableCategory(e.category) ? `<button class="retry-btn" type="button" data-action="providers">Providers…</button>` : ""}
        ${e.durable ? `<button class="retry-btn" type="button" data-action="dismiss-stream-error">Dismiss</button>` : ""}
        ${getSwarmLaunchArmed(state.selectedSessionId) ? `<button class="retry-btn" type="button" data-action="disarm-swarm-launch">Cancel launch</button>` : ""}
        ${getPickerAuto(state.selectedSessionId) ? `<button class="retry-btn" type="button" data-action="clear-picker-auto">Stop Auto</button>` : ""}
      </div>
    </div>
  </article>`;
}

/// `run` is the durable AgentRunRecord behind the banner when there is one —
/// only the `interrupted` copy reads it, to date the event ("the gateway
/// restarted" with no time reads as if it just happened, on a run that may be
/// days old). Client-side error cards call this without a run.
function errorMessageForCategory(category, raw, run = null) {
  switch (category) {
    case "auth": return "Authentication failed — check your API key in Settings.";
    case "timeout": return "The model took too long to respond. Try again.";
    case "rate_limit": return "Rate limited — wait a moment and retry.";
    case "network": return "Couldn't reach the model. Is it running?";
    case "model": return isModelUnavailable404(raw) ? modelUnavailableMessage(raw) : (raw || "The model returned an error.");
    case "max_iterations": return "Reached the turn limit — the task may need more steps. Continue to finish, or refine the goal.";
    case "llm_error":
      if (String(raw || "").startsWith("Required tool action was not performed")) {
        return "The provider stopped without taking the required workspace action. No changes were made. Retry or choose a tool-capable provider.";
      }
      if (isModelUnavailable404(raw)) return modelUnavailableMessage(raw);
      return raw || "The model returned an error.";
    case "interrupted": {
      const at = chatTimeText(run?.finished_at || run?.started_at);
      if (!interruptedByRestart(run)) {
        // The zombie reaper's shape (or anything else that landed here): no
        // restart happened, so don't claim one.
        return at
          ? `The last run stopped mid-task and was finalized at ${at}. Resume to pick up where it left off.`
          : `The last run stopped mid-task and never finished. Resume to pick up where it left off.`;
      }
      // A stop the app caused itself. The run really did die, so the visible
      // copy still names the cause — but it stops ASKING: "Resume to pick up
      // where it left off" invites a decision about a stop the operator never
      // caused, and the button re-sends the message from scratch, which is not
      // a resume. Same short-shape as the other banners (bannerRunDetail keeps
      // the mechanism in the hover); the message row's Regenerate re-sends.
      return at
        ? `The last run stopped mid-task: the gateway restarted at ${at}. Send again to pick it back up.`
        : `The last run stopped mid-task: the gateway restarted. Send again to pick it back up.`;
    }
    case "unknown":
      // Client-side failures (dropped/aborted streams, invoke rejections)
      // surface the raw error, which is often transport jargon
      // ("BodyStreamBuffer was aborted") the operator can't act on. Map the
      // known internal patterns to actionable copy; keep anything that reads
      // like a real message.
      return isAbortJargon(raw) ? "The connection to the gateway dropped mid-run. Check the gateway and try again." : (raw || "Something went wrong.");
    default: return raw || "Something went wrong.";
  }
}

// Transport-internal abort/close messages that should never reach the operator
// verbatim. Matched case-insensitively against the raw unknown-category error.
function isAbortJargon(raw) {
  return /abort|stream read failed|channel closed|body stream|connection (closed|reset)/i.test(String(raw || ""));
}

// A terminal 404 from the model side — either the routing funnel found no
// endpoint for what the request carries (image input and friends) or the model
// is walled/retired on the profile. The run is OVER either way: the copy must
// say "halted — switch models", because a retry on the same model reproduces
// the failure (identically for the capability shape).
function isModelUnavailable404(raw) {
  return /HTTP error: 404|no endpoints found that support|failed_routing_step/i.test(String(raw || ""));
}

function modelUnavailableMessage(raw) {
  return /no endpoints found that support|failed_routing_step/i.test(String(raw || ""))
    ? "Run halted — the model can't serve this turn (no endpoint supports the request, e.g. image input). Pick a model that does, then resend; retrying as-is fails identically."
    : "Run halted — the model is unavailable on this profile (404). Pick another model, then resend; retrying can fail the same way.";
}

function messageBubble(message, messageIndex = null, settled = false, runUsage = null) {
  const role = String(message.role || "system").toLowerCase();
  // A client-declared continuation nudge (`origin: "continue"` — a Continue
  // button or a retry fallback) is the app's own voice, not the operator's
  // chat: render as a centered nudge chip, never as a You-bubble. No edit
  // affordance — the chip's words are not the operator's to edit.
  if (role === "user" && message.origin === "continue") {
    const ts = chatTimeText(message.timestamp);
    const fullTs = message.timestamp ? fullInstantText(message.timestamp) : "";
    const raw = typeof message.content === "string" ? message.content : JSON.stringify(message.content ?? "");
    return `<article class="message user message--nudge${settled ? " is-settled" : ""}" data-message-role="user">
      <div class="nudge-chip" role="note" aria-label="Continue nudge sent by the app">
        <span class="nudge-glyph" aria-hidden="true">${icon("refresh")}</span>
        <span class="nudge-label">Continue nudge</span>
        <span class="nudge-body">${esc(raw)}</span>
        <time class="nudge-time" title="${esc(fullTs)}">${esc(ts)}</time>
      </div>
    </article>`;
  }
  const isAssistant = role === "assistant";
  const author = isAssistant ? "OxAgent" : role === "user" ? "You" : role[0].toUpperCase() + role.slice(1);
  const attachments = (message.attachments || []).map((attachment) => attachment.name || attachment.path || attachment).filter(Boolean);
  // Stable per-message identity for the markdown cache key (message id, else
  // the position) — keyed entries survive eviction pressure far better than
  // full-text keys on long threads, and an edit to the message invalidates
  // exactly its own entry.
  const msgKey = message.id ?? `idx:${messageIndex}`;
  // Assistant content renders as markdown; user content stays plain text (it's
  // user input — their markdown is never interpreted) except for the slash
  // commands and skills it carries, which draw as the palette's own marks
  // (slash-ink.js) so the operator's command keeps the identity it had while
  // it was being typed.
  // Coerce non-string content (e.g. an openai-style multipart array) so a
  // single oddly-shaped row can't take down the whole transcript.
  const rawContent = String(message.content ?? "");
  const body = isAssistant ? renderMarkdown(rawContent, { key: `msg:${msgKey}` }) : slashChipsHtml(rawContent);
  // The head carries BOTH identity presentations; CSS gates which is visible by
  // density. Terminal: a small inline ox-mark glyph + a lowercase `role-token`
  // . Classic: the legacy "OxAgent"/"You" author label.
  const terminalHead = isAssistant
    ? `<span class="role-mark">${themeMark()}</span><span class="role-token assistant">assistant</span>`
    : `<span class="role-token user">user</span>`;
  const classicHead = `<span class="message-author">${esc(author)}</span>`;
  // Long model ids must truncate, not wrap the head — the full id rides in
  // the title (the #483 truncation family).
  const modelLine = isAssistant && message.model ? `<span class="message-model" title="${esc(message.model)}">${esc(message.model)}</span>` : "";
  // Chat-appropriate time: today → "7:33 PM", this year →
  // "Aug 1 · 7:33 PM", older → "Aug 1, 2025". The full locale string on
  // every bubble read like a log line.
  const ts = chatTimeText(message.timestamp);
  // The hover tooltip: the visible text is compact/relative, so the title
  // carries the full readable instant (year + seconds) — the raw ISO string
  // Parses like an internal id.
  const fullTs = message.timestamp
    ? fullInstantText(message.timestamp)
    : "";
  // Classic avatar: a 28px mark for the assistant, a "You" monogram for the
  // user. Hidden under terminal density.
  const avatar = isAssistant
    ? `<div class="message-avatar"><span class="mark">${themeMark()}</span></div>`
    : `<div class="message-avatar user-avatar">You</div>`;
  // Reasoning trace — the collapsible. Same class +
  // presentation as the live streaming trace (streamingBubble above) so the
  // handoff is seamless: brain glyph + settled label, collapsed to one row.
  // Only shown when the provider actually returned reasoning text; empty
  // reasoning or reasoning-token counts alone do not produce a disclosure.
  // Closed by default so historical threads stay scannable. The summary reads "thought for 12s" from the persisted
  // `reasoning_ms` (first→last reasoning delta, measured by the runner); rows
  // that predate the column fall back to the char count.
  const reasoning = isAssistant ? persistedReasoningRow(message, messageIndex) : "";
  // The Edit & resend button is hidden while any run is active on this session:
  // a client-side stream (isStreaming) OR a gateway-driven run the desktop isn't
  // streaming (state.oxloop — e.g. after a reload while the gateway kept the run
  // going). Sending an edit during a gateway run 409s against the active run.
  const runActive = isStreaming() || !!state.oxloop;
  // The user row's action strip. The copy glyph rides EVERY persisted user
  // turn — a copy reads history and never sends, so a live run cannot retire
  // it the way it retires Edit & resend (an edit resent mid-run 409s against
  // the active run, so that one stays hidden while a run owns the session).
  const messageActions = role === "user" && Number.isInteger(messageIndex)
    ? `<div class="message-actions">${messageCopyButton(messageIndex)}${runActive ? "" : `<button type="button" class="message-edit-btn" data-action="edit-message" data-message-index="${messageIndex}">Edit &amp; resend</button>`}</div>`
    : "";
  // Regenerate: re-runs the prompt that produced the newest assistant answer
  // in place (the edit path — `edit_message_index` truncates the stale turn),
  // so the transcript keeps ONE user bubble and swaps in ONE fresh answer
  // instead of appending a duplicate exchange. Shown only on the newest
  // persisted assistant message, hidden while any run is active (the resend
  // would 409 against it). Rendered as a refresh icon riding the feedback row
  // right after the thumbs — one aligned row of message controls, not a stray
  // text button floating bottom-right.
  const regenerate = isAssistant && Number.isInteger(message.id) && Number.isInteger(messageIndex)
    && messageIndex === absoluteHistoryLength() - 1 && !runActive
    ? `<button type="button" class="feedback-thumb message-regenerate-btn" data-action="retry-stream" data-message-index="${messageIndex}" title="Regenerate" aria-label="Regenerate this answer">${icon("refresh")}</button>`
    : "";
  // Operator feedback: every persisted
  // assistant message carries thumb up/down rating buttons (aria-pressed reflects the
  // stored rating) plus an optional note. Only persisted messages are
  // rateable — a live streaming bubble has no row id yet. The note field is
  // present only once a rating exists (or a stored note does), keeping the
  // transcript scannable until the operator engages. The copy glyph heads the
  // row and the regenerate button (above) rides it right after the thumbs —
  // one aligned strip of message controls on every persisted answer.
  const feedback = messageFeedbackRow(message, messageIndex, regenerate);
  // A failed run persists its terminal error as the assistant message body
  // ("LLM error: …" / "Agent error: …"). Rendered as an ordinary markdown
  // bubble it reads like model prose — the e2e audit (F7) flagged it as a
  // bare, easy-to-miss line. Stamp it as a failure card instead: the class
  // carries the error styling (styles.css `.message-content--failed`) and the
  // glyph marks it at a glance. The run banner below the transcript keeps
  // Retry / Providers… — this is the transcript-side half of the affordance.
  const failedRun = isAssistant && /^(LLM error|Agent error|Provider error):/.test(rawContent.trim());
  // C4: the row's explicit hold flag — a muted note keeps a held turn from
  // reading as an ordinary answer. Set by append_held_assistant_turn, absent
  // (false) on every pre-v75 row.
  const heldNote = isAssistant && message.held
    ? `<div class="message-held" role="note">held — the loop asked it to finish</div>`
    : "";
  // The durable run-cost line (tokens · cache · tok/s · latency · spend) for
  // a run's own answer row: the SAME builder the live bubble uses, fed from
  // the run's own usage frames rather than the in-memory accumulator, so the
  // line survives the run ending, a thread switch, and a reload — and both
  // surfaces measure the same calls. A row no run stamped renders nothing.
  const runUsageLine = isAssistant && runUsage ? streamingUsageLine(runUsage) : "";
  // Only a PERSISTED row advertises the message context: the menu's items come
  // from the persisted index (Copy, Edit & resend), and the contextmenu handler
  // preventDefaults as soon as it finds a `[data-context]` card — so a bubble
  // with no index yet, the optimistic echo of a send in flight, would swallow
  // the native menu and offer nothing in its place.
  const messageContext = Number.isInteger(messageIndex)
    ? ` data-context="message" data-message-index="${messageIndex}"`
    : "";
  return `<article class="message ${esc(role)}${failedRun ? " message--failed" : ""}${settled ? " is-settled" : ""}"${messageContext} data-message-role="${esc(role)}">
    ${avatar}
    <div class="message-body">
      <div class="message-head terminal-head">${terminalHead}${modelLine}<time class="message-time" title="${esc(fullTs)}">${esc(ts)}</time></div>
      <div class="message-head classic-head">${classicHead}${modelLine}<time class="message-time" title="${esc(fullTs)}">${esc(ts)}</time></div>
      ${reasoning}
      ${heldNote}
      <div class="message-content ${isAssistant ? "markdown-body" : ""}${failedRun ? " message-content--failed" : ""}">${failedRun ? `<span class="failed-glyph" aria-hidden="true">${icon("warning")}</span> ` : ""}${body}</div>
      ${runUsageLine}
      ${attachments.length ? `<div class="message-attachments">${attachments.map((name) => `<span title="${esc(String(name))}">${esc(String(name).split("/").at(-1))}</span>`).join("")}</div>` : ""}
      ${feedback}
      ${messageActions}
    </div>
  </article>`;
}

/// The thumb up/down feedback control for one persisted assistant message —
/// plus, on the newest row, the caller's Regenerate button (a refresh icon
/// passed in so both live on ONE aligned row; it requires a persisted
/// assistant message too, so it can never dangle without a row) and the copy
/// glyph that heads the row. Reads the session's hydrated feedback map
/// (`state.messageFeedback`) so re-renders never refetch; the buttons toggle on
/// click and the note saves on Enter (focus stays in the field) or blur.
function messageFeedbackRow(message, messageIndex, regenerate = "") {
  if (String(message.role || "system").toLowerCase() !== "assistant" || !Number.isInteger(message.id)) {
    return "";
  }
  const item = state.messageFeedback?.[state.selectedSessionId]?.get(message.id) || null;
  const rating = item?.rating || null;
  const note = item?.note || "";
  // One class attribute per button — the active state keeps the
  // `feedback-thumb` class so the CSS selector and the a11y tests see both
  // classes (a second class= attribute would be dropped by the parser).
  const thumbAttrs = (value) => (rating === value
    ? 'class="feedback-thumb active" aria-pressed="true"'
    : 'class="feedback-thumb" aria-pressed="false"');
  const buttons = `
    <button type="button" ${thumbAttrs("positive")} data-action="rate-message" data-rating="positive" data-message-id="${message.id}" data-message-index="${Number.isInteger(messageIndex) ? messageIndex : ""}" aria-label="Mark this answer as helpful">${icon("thumb-up")}</button>
    <button type="button" ${thumbAttrs("negative")} data-action="rate-message" data-rating="negative" data-message-id="${message.id}" data-message-index="${Number.isInteger(messageIndex) ? messageIndex : ""}" aria-label="Mark this answer as not helpful">${icon("thumb-down")}</button>`;
  const noteField = rating || note
    ? `<input class="feedback-note${state.feedbackNoteSaved?.[`${state.selectedSessionId}:${message.id}`] ? " feedback-note-saved" : ""}" type="text" data-action="feedback-note" data-message-id="${message.id}" data-message-index="${Number.isInteger(messageIndex) ? messageIndex : ""}" placeholder="Optional note (saves on Enter/blur)" value="${esc(note)}" aria-label="Feedback note for this answer" maxlength="8192">`
    : "";
  return `<div class="message-feedback" data-context="message-feedback">
    ${messageCopyButton(messageIndex)}
    ${buttons}
    ${regenerate}
    ${noteField}
  </div>`;
}

/// The per-bubble copy glyph — one click writes that bubble's own text to the
/// clipboard through the `copy-message` action the thread menu dispatches, so
/// quoting an answer never starts with a drag-select. Rendered for every
/// PERSISTED row (assistant at the head of the feedback strip, user at the head
/// of its action strip): the action resolves the message by persisted history
/// index, and a live streaming bubble has none. Both glyphs ship in the markup
/// and CSS picks one, so the acknowledged state is a single class the action
/// can set without touching content; the label rides title + aria-label like
/// the thumbs beside it.
function messageCopyButton(messageIndex) {
  if (!Number.isInteger(messageIndex)) return "";
  return `<button type="button" class="message-copy-btn" data-action="copy-message" data-message-index="${messageIndex}" title="Copy message" aria-label="Copy message"><span class="copy-glyph copy-glyph-copy">${icon("copy")}</span><span class="copy-glyph copy-glyph-check">${icon("check")}</span></button>`;
}
