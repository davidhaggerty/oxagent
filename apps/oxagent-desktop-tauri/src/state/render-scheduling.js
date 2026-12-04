// Render scheduling: the debounce utility, the cheap structural signature of
// `state` used to skip no-op re-renders, and the markRendered/maybeRender
// pair the background refresh + benchmark poll paths drive. These read
// `state` to detect change but never mutate it.

import { state } from "./core.js";
import { notePaint } from "../lib/perf-hud.js";

// Trailing-edge debounce. The wrapper exposes `.flush()` (fire pending now —
// used to persist drafts on exit) and `.cancel()` (drop it). Leading edge
// isn't delayed: the first call runs, later calls within the window replace
// the pending trailing call.
export function debounce(fn, waitMs = 250) {
  let timer = null;
  let lastArgs = null;
  let lastThis = null;
  function fire() {
    timer = null;
    const args = lastArgs;
    const ctx = lastThis;
    lastArgs = null;
    lastThis = null;
    fn.apply(ctx, args);
  }
  function wrapped(...args) {
    lastArgs = args;
    lastThis = this;
    if (timer) clearTimeout(timer);
    timer = setTimeout(fire, waitMs);
  }
  wrapped.flush = () => {
    if (timer) {
      clearTimeout(timer);
      fire();
    }
  };
  wrapped.cancel = () => {
    if (timer) {
      clearTimeout(timer);
      timer = null;
      lastArgs = null;
      lastThis = null;
    }
  };
  return wrapped;
}

/* ─── Render signature (change detection) ─── */

let lastRenderSignature = "";
let lastRenderSlices = null;

// The signature's slices in fixed order: [fleet, sessions, history, oxloop,
// benchmarks, skills, footer, swarm, view]. `renderSignature` joins them for
// the plain change check; the per-slice array is what lets the render-scope
// decision name WHICH slice moved (rail-scope eligibility) instead of only
// "something did".
function signatureSlices(s) {
  const fleet = s.fleet
    ? `${s.fleet.agents?.length ?? 0}:${s.fleet.selected_agent_id ?? ""}:${(s.fleet.agents || []).map((a) => `${a.agent_id}=${a.model ?? ""}`).join(",")}`
    : "";
  // `active` rides the signature because it IS the rail's live-run badge: the
  // polled flag flips true→false and false→true while `updated_at`/`title` can
  // sit unchanged, and without it a background tick that learned a run started
  // (or finished) was skipped as a no-op — the badge then sat stale in BOTH
  // directions, not just late.
  const sessions = (s.sessions || []).map((x) => `${x.session_id}:${x.updated_at ?? ""}:${x.title ?? ""}:${x.active ? "1" : "0"}`).join("|");
  const history = `${s.historyOffset ?? 0}:${s.history?.length ?? 0}:${lastTs(s.history)}`;
  const oxloop = s.oxloop ? `${s.oxloop.run_id ?? s.oxloop.id ?? ""}:${s.oxloop.status ?? ""}` : "";
  const br = s.benchmarkResults
    ? `${s.benchmarkResults.benchmarks?.length ?? 0}:${s.benchmarkResults.runs?.length ?? 0}:${s.benchmarkResults.runs?.[0]?.updated_at ?? ""}`
    : "";
  // skillsError included so a background refresh that flips the catalog from
  // healthy→failed repaints the Skills tab's error state (the skills array
  // itself is unchanged on failure, so length+hash alone wouldn't differ).
  const skills = `${s.skills?.length ?? 0}:${s.skills?.[0]?.package_hash ?? ""}:${s.skillsError ? "1" : "0"}`;
  // Footer signals: `error` (connection chip flips to Disconnected) and the
  // info version/workspace/version stamp the footer shows. Without these in
  // the signature, a background refresh that loses/regains gateway
  // connectivity wouldn't refresh the footer chip.
  const footerSig = `${s.error ? "1" : "0"}:${s.info?.version ?? ""}:${s.info?.workspace ?? ""}`;
  // The active swarm run: status + the per-event `seq` counter + wave count.
  // Without the monotonic `seq`, repeated renders with identical-looking wave
  // state would be skipped — the whole point of live progress is that two
  // consecutive frames with the same wave count can still differ (a child's
  // phase flipped started→completed).
  const swarm = s.swarm
    ? `${s.swarm.sessionId ?? ""}:${s.swarm.status ?? ""}:${s.swarm.seq ?? 0}:${s.swarm.waves ? Object.keys(s.swarm.waves).length : 0}`
    : "";
  // `selectedSessionId` drives the transcript, composer state, and header meta,
  // so it must be part of the signature even though it's "just" an id — without
  // it, switching threads wouldn't be detected as a change.
  const queue = s.messageQueue?.[s.selectedSessionId] || [];
  // historyLoading drives the transcript skeleton; without it, a background
  // refresh that ends on an empty history would leave the skeleton on screen
  // (the resolved history is identical, so the rest of the signature is
  // unchanged and maybeRender would skip the repaint that clears it).
  // The stream slice covers the VIEWED thread's stream only. The full-render
  // surfaces (composer busy/Stop state, run banner, error cards) all read the
  // selected session's entry; other threads' live badges read the gateway's
  // `active` flag, which lives in the sessions slice and paints through the
  // rail scope. Folding every thread's stream bookkeeping in here stripped a
  // background terminal's delta of its rail eligibility — each completion in a
  // parallel-run churn re-patched all nine panes for one sidebar row.
  const streams = Object.values(s.streams || {});
  const viewedStream = streams.find((st) => st.sessionId === s.selectedSessionId);
  const streamSig = `${(s.sendingSessions ?? []).includes(s.selectedSessionId) ? "1" : "0"}:${viewedStream ? `${viewedStream.status}:${viewedStream.error ? "1" : "0"}` : ""}`;
  const view = `${s.viewMode ?? ""}:${s.selectedBenchmarkRunId ?? ""}:${s.selectedSessionId ?? ""}:${s.comparisonRunIds?.length ?? 0}:${s.comparisonDiffOnly ? 1 : 0}:${s.centerTab ?? ""}:${s.menuOpen ? 1 : 0}:${s.cardMenu ?? ""}:${s.expandedTaskRuns?.size ?? 0}:${s.loadingReceipts?.size ?? 0}:${s.sidebarOpen ? 1 : 0}:${s.terminalOpen ? 1 : 0}:${streamSig}:${s.historyLoading ? 1 : 0}:${s.theme ?? ""}:${s.hiddenBenchmarkRunIds?.size ?? 0}:${s.showHiddenBenchmarkRuns ? 1 : 0}:${s.contextMenu ? 1 : 0}:${[...(s.collapsedProviderGroups ?? [])].sort().join(",")}:${[...(s.swarmChildrenOpen ?? [])].sort().join(",")}:${s.swarmEnabled ? Object.keys(s.swarmEnabled).filter((k) => s.swarmEnabled[k]).join(",") : ""}:${s.editingMessageIndex ?? ""}:${queue.map((item) => `${item.id}:${item.kind}`).join(",")}`;
  return [fleet, sessions, history, oxloop, br, skills, footerSig, swarm, view];
}

// Index of the sessions slice in `signatureSlices()` — the only slice whose
// delta can legally scope a render down to the rail.
const SESSIONS_SLICE = 1;

export function renderSignature(s) {
  return signatureSlices(s).join(";");
}

function lastTs(history) {
  if (!history?.length) return "";
  // History is oldest→newest, so the tail is the freshest entry.
  const last = history[history.length - 1];
  return last?.timestamp ?? "";
}

export function hasRenderableChanges() {
  return renderSignature(state) !== lastRenderSignature;
}

export function markRendered() {
  lastRenderSlices = signatureSlices(state);
  lastRenderSignature = lastRenderSlices.join(";");
}

// True when the pending delta is rail-scope eligible: the sessions slice moved
// (a background tick's updated_at/active/title churn) and NOTHING else did —
// including the viewed thread's own row. Header meta, the OS window title, the
// transcript, and the composer all read the selected session, so any delta on
// it still takes the full render; only other threads' rail rows moved here.
// The Command Center float lists other threads' rows too, and its own poll
// rides maybeRender, so while it is open the full render stays.
export function railScopedChangesPending() {
  if (!lastRenderSlices) return false;
  if (state.floatWindows?.command?.open) return false;
  const next = signatureSlices(state);
  if (next[SESSIONS_SLICE] === lastRenderSlices[SESSIONS_SLICE]) return false;
  for (let i = 0; i < next.length; i++) {
    if (i !== SESSIONS_SLICE && next[i] !== lastRenderSlices[i]) return false;
  }
  const selected = state.selectedSessionId;
  if (selected) {
    const token = (sig) => sig.split("|").find((t) => t.startsWith(`${selected}:`)) ?? "";
    if (token(next[SESSIONS_SLICE]) !== token(lastRenderSlices[SESSIONS_SLICE])) return false;
  }
  return true;
}

// Renders only when hasRenderableChanges() is true, then updates the cache.
// Returns true if a render happened. For the background refresh + poll paths;
// user-initiated actions call render() directly. The scope decision lives
// here: a delta confined to other threads' rail rows paints the two nav panes
// (rail scope) instead of the full nine-pane patch; without a rail callback
// registered the caller's render (the full path) runs, so raw-state callers
// and tests keep the full-render contract.
export function maybeRender(render) {
  if (floatGestureActive()) {
    floatGestureRenderPending = true;
    return false;
  }
  if (!hasRenderableChanges()) return false;
  if (railScopedChangesPending() && sidebarRenderCallback) {
    sidebarRenderCallback();
    markRendered();
    return true;
  }
  render();
  markRendered();
  return true;
}

// ─── Float-gesture render deferral ───
//
// A floating-window drag/resize writes its geometry imperatively (transform for
// moves, width/height for resizes; wiring in float-gesture.js) and commits to
// state only on release. A render mid-gesture would re-patch the window's
// style attribute from the still-old state geometry and snap it back under the
// pointer. While a gesture is live, requestRender/maybeRender only mark a
// pending flag; the single flush render fires when the last gesture ends.

let floatGestureDepth = 0;
let floatGestureRenderPending = false;

function floatGestureActive() {
  return floatGestureDepth > 0;
}

export function beginFloatGesture() {
  floatGestureDepth += 1;
}

export function endFloatGesture() {
  floatGestureDepth = Math.max(0, floatGestureDepth - 1);
  if (floatGestureDepth === 0 && floatGestureRenderPending) {
    floatGestureRenderPending = false;
    requestRender();
  }
}

// ─── Render callback registration ───
//
// main.js owns the render composition (sidebar + chat + footer) but api.js and
// actions/*.js need to trigger renders. Previously this was wired through a
// `window.__render` global assigned in main.js and called defensively
// (`if (typeof window.__render === "function")`) at ~22 sites. A module-level
// callback makes that dependency explicit through the import graph instead of
// a global, while staying side-effect-free until main.js registers on startup.

let renderCallback = null;

/** Register the top-level render function. Called once from main.js on startup. */
export function setRenderCallback(fn) {
  renderCallback = typeof fn === "function" ? fn : null;
}

/**
 * Invoke the registered render callback if one has been set. Returns true if a
 * render ran. Safe to call before registration (no-op) — mirrors the old
 * `typeof window.__render === "function"` guard without the global.
 */
export function requestRender() {
  if (floatGestureActive()) {
    floatGestureRenderPending = true;
    return false;
  }
  if (renderCallback) {
    renderCallback();
    return true;
  }
  return false;
}

// ─── Per-pane paint isolation ───
//
// One pane renderer throwing (a poisoned payload shape, a morphdom edge) used
// to take the whole frame down with it: render() has no try/catch, so the
// panes after the thrower never painted and the exception killed whatever
// action's click triggered the render — the UI read as frozen (kebab
// "won't open", composer stuck busy) with nothing on screen explaining why.
// safePaint scopes the blast radius to the throwing pane, surfaces the
// failure ONCE per burst as a visible toast (a silent broken pane reads as
// an app hang), and always logs the stack to the console.

const paneFailures = new Map();
const PANE_FAILURE_COOLDOWN_MS = 30_000;

export function resetPaneFailuresForTest() {
  paneFailures.clear();
}

/// Paint one pane, isolating its failures. Returns true when the pane painted.
/// Every pane on every scope rung funnels through here, so this is where the
/// perf HUD's per-surface paint meters live — the timing wrap itself must
/// never change behavior (finally, no throws of its own).
export function safePaint(name, fn, { notify = () => {} } = {}) {
  const started = performance.now();
  try {
    fn();
    // Recovered: a pane that painted cleanly again re-arms its failure toast.
    paneFailures.delete(name);
    return true;
  } catch (error) {
    console.error(`[render] ${name} pane failed:`, error);
    const now = Date.now();
    const last = paneFailures.get(name) ?? 0;
    if (now - last >= PANE_FAILURE_COOLDOWN_MS) {
      paneFailures.set(name, now);
      notify(`The ${name} failed to render — the rest of the app still works. See the console for details.`);
    }
    return false;
  } finally {
    notePaint(name, performance.now() - started);
  }
}

// ─── Chat-pane-scoped render ───
//
// Streaming's DISCRETE high-frequency activities (status labels, context
// pressure, usage) land outside the transcript but inside the chat pane —
// the full render re-diffed the sidebar, footer, and inspector for them
// several times per second during a tool-heavy run (the flash-frame
// amplifier behind all three streaming UX symptoms). This middle scope
// paints the chat pane (header meter/plan strip/status, transcript,
// composer) and nothing else; anything outside the pane that genuinely
// depends on streaming state updates on the next full render.

let chatRenderCallback = null;

/** Register the chat-pane-scoped render function. Called once from main.js. */
export function setChatRenderCallback(fn) {
  chatRenderCallback = typeof fn === "function" ? fn : null;
}

/**
 * Re-render only the chat pane. Degrades outward like the transcript scope:
 * no chat callback → full render, so callers can treat it as "paint the
 * streaming state, wherever that lands".
 */
export function requestChatRender() {
  if (chatRenderCallback) {
    chatRenderCallback();
    return true;
  }
  return requestRender();
}

// ─── Session-scoped render ───
//
// A selected-session change moves exactly three panes: the clicked rail row,
// the two nav panes' chrome, and the chat pane. The footer, inspector,
// terminal chrome, floating windows, canvas viewport, and run-banner offset
// read none of it — so this rung paints the three plus the full render's
// imperative preamble (the window title, the shell's open-state classes, and
// the composer-anchor reconciliation a thread switch invalidates) and leaves
// the frame-level panes to the settling full paint. Measured on the loop's
// fixture, one thread open reaches the full-only panes 21–93 times, which is
// why the destination switch, the loading skeleton, and a moved inbox-badge
// count must each take this rung instead of the full render.
//
// This rung paints exactly the surfaces a selected-session change moves (both
// nav panes + the chat pane) plus the full render's imperative preamble — the
// window title, the shell's open-state classes, and the anchor reconciliation
// the composer rebuild depends on. It sits above `chat` (a session switch
// moves the rail too) and below `full` (it leaves the frame-level panes to the
// settling render). Upgrade-only, like every other rung: a caller that needs a
// pane outside this set still takes the full render.

let sessionRenderCallback = null;

/** Register the session-scoped render function. Called once from main.js. */
export function setSessionRenderCallback(fn) {
  sessionRenderCallback = typeof fn === "function" ? fn : null;
}

/**
 * Re-render the surfaces a selected-session change moves. Degrades outward
 * like every other rung: no session callback → full render, so callers can
 * treat it as "paint the session, wherever that lands".
 */
export function requestSessionRender() {
  if (sessionRenderCallback) {
    sessionRenderCallback();
    return true;
  }
  return requestRender();
}

// ─── Rail-scoped render ───
//
// Background session-metadata ticks (the 10s sessions watch, the 3s active-run
// background pass) flip ONLY the sessions slice when a run lives on a thread
// the operator is not viewing. The rail is then the only surface whose pixels
// change, yet the tick paid the full nine-pane patch — selector walks, style
// recalc, and a compositing rebuild across the whole shell, queued ahead of
// whatever the operator just clicked. maybeRender picks this scope through
// railScopedChangesPending(); the two nav panes paint and everything else
// catches up on the next full render. Direct callers should prefer
// maybeRender, which owns the scope decision.

let sidebarRenderCallback = null;

/** Register the rail-scoped render function. Called once from main.js. */
export function setSidebarRenderCallback(fn) {
  sidebarRenderCallback = typeof fn === "function" ? fn : null;
}

/**
 * Re-render only the nav panes (activity rail + sidebar). Degrades outward
 * like the transcript scope: no rail callback → full render. maybeRender
 * calls the callback directly rather than through here so the no-callback
 * case falls back to ITS caller's render instead of double-painting the
 * registered full render.
 */
export function requestSidebarRender() {
  if (sidebarRenderCallback) {
    sidebarRenderCallback();
    return true;
  }
  return requestRender();
}

// ─── Transcript-scoped render ───
//
// Streaming text deltas (content/reasoning) must not funnel into
// requestRender() — a full-app re-patch at ~10Hz that diffs the sidebar,
// header, composer, footer, and inspector just to move text into the live
// bubble. That per-delta churn is why morphdom kept stripping the composer
// textarea's inline height (the strip/restore dance read as the composer
// "twerking" mid-stream) and why clicks on stable surfaces could lose the
// race against an in-place diff. Deltas paint through this scoped
// callback — ONLY the transcript region re-renders; the composer and every
// other component are untouched by streaming text. Discrete events (tool
// cells, approvals, pressure, todos, terminal frames) still take the full
// render, so anything outside the transcript updates exactly when it has a
// reason to.

let transcriptRenderCallback = null;

/** Register the transcript-scoped render function. Called once from main.js. */
export function setTranscriptRenderCallback(fn) {
  transcriptRenderCallback = typeof fn === "function" ? fn : null;
}

/**
 * Re-render only the transcript region. Degrades to the full render when no
 * scoped callback is registered (raw state/streaming tests, early startup) so
 * callers can treat it as "paint the streaming state, wherever that lands".
 */
export function requestTranscriptRender() {
  if (transcriptRenderCallback) {
    transcriptRenderCallback();
    return true;
  }
  return requestRender();
}

// ─── Bench-transcript-scoped render ───
//
// A watched benchmark cell streams into `state.streams[<cell session>]`, never
// into `state.streaming` — so the transcript-scoped callback above would fall
// through to the full render for it (its #transcript section is the bench
// pane's, not the chat view's). Streaming deltas for a watched cell paint
// through this scoped callback instead: only the cell pane's transcript section
// re-renders, on the same "deltas never leave their region" contract the chat
// pane's deltas ride.

let benchTranscriptRenderCallback = null;

/** Register the bench-transcript-scoped render function. Called once from main.js. */
export function setBenchTranscriptRenderCallback(fn) {
  benchTranscriptRenderCallback = typeof fn === "function" ? fn : null;
}

/**
 * Re-render only the watched cell's transcript section. Degrades outward like
 * every other rung: no callback → full render (which routes to the bench pane
 * by view mode anyway), so callers treat it as "paint the watched cell".
 */
export function requestBenchTranscriptRender() {
  if (benchTranscriptRenderCallback) {
    benchTranscriptRenderCallback();
    return true;
  }
  return requestRender();
}
