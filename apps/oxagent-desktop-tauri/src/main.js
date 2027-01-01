// Browser-mode bootstrap must run before every app module: it installs the
// fetch/SSE transport over the Tauri IPC surface (when the gateway itself
// serves the app at `/`) and captures the `#token=…` pairing fragment into
// localStorage before state/core.js seeds `state.token` from it. In the
// Tauri webview and the dev vite harness the internals already exist and
// the import is inert.
import "./web/bootstrap.js";
import { state, app, modal, agentUsable, selectedSession, documentTitle, requestRender, requestSidebarRender, setRenderCallback, setTranscriptRenderCallback, setBenchTranscriptRenderCallback, setChatRenderCallback, setSessionRenderCallback, setSidebarRenderCallback, activeSidePanelTab, sidePanelVisible, registerCanvasContentLifecycle, DEFAULT_BASE_URL } from "./state.js";
import { activeCanvasTab } from "./state.js";
import { syncPanelViewport, hidePanelViewport, reloadCanvasTab, disposeCanvasContent, staleCanvasContentIds } from "./canvas.js";
import { syncRunBannerOffset, runBannerVisible } from "./run-banner-offset.js";
import { refreshAll, loadAnalyticsTab, refreshOnVisible } from "./api.js";
import { renderSidebar, renderActivityRail, renderChat, renderTranscript, renderCellTranscriptPane, renderFooter, renderSidePanel, renderPanelEdgeRail, renderTerminal, providerModal, focusComposerIfIdle, commandCenterWindow, contextFloatWindow, swarmActivityWindow, sidePanelFloatWindow, progressFloatWindow, autoscrollSwarmBoard, patch } from "./render.js";
import { isStreaming, streamStop, cancelActiveRun, isSwarmActive, isRouterActive, swarmStop, cancelRouter } from "./state.js";
import { applyDroppedFiles } from "./render/messaging.js";
import { watchViewportBreakpoint, watchViewportSettledResize } from "./state/viewport.js";
import { handleComposerPaste } from "./clipboard-attachments.js";
import { startInboxBadgePolling } from "./state/inbox-badge.js";
import { initVoice } from "./voice.js";
import { startGatewayHealthPoll } from "./state/gateway-health.js";
import { startRunWatch } from "./state/run-watch.js";
import { ensureRunActivityTicker } from "./render/run-activity.js";
import { initWebviewRecycle } from "./state/webview-recycle.js";
import { initClippedScrollGuard } from "./clipped-scroll-guard.js";
import { safePaint } from "./state/render-scheduling.js";
import { setWorkerCardRenderCallback } from "./state/chat-subagents.js";
import { renderWorkerCards } from "./render/swarm.js";
import { invoke } from "@tauri-apps/api/core";
import { initPanelResize } from "./panel-resize.js";
import { initSubagentReorder } from "./subagent-reorder.js";
import { initPerfHud, noteFdPressure, perfHudVisible } from "./lib/perf-hud.js";
import { reconcileSlashAnchor } from "./render/slash-commands.js";
import { reconcileFileMentionAnchor } from "./render/file-mentions.js";
import { reconcileDraftAnchor } from "./render/prompt-drafts.js";
import { showToast } from "./render/_internal.js";
import { startBusWatch } from "./state/bus-watch.js";
import "./actions.js";

// The canvas lifecycle bridge: state/canvas.js late-binds dispose/stale/reload
// so its module graph stays cycle-free (the imperative viewport module cannot
// be imported there at eval time). main.js is the wiring point — without it
// tab-close disposal and probe-driven iframe rebuilds are silent noops.
registerCanvasContentLifecycle({
  dispose: disposeCanvasContent,
  staleIds: staleCanvasContentIds,
  reload: reloadCanvasTab,
});

// Paste-to-attach: files pasted into the composer spool into the session's
// upload dir and join the draft attachments through the same dedup path as
// the picker and drag & drop. Plain-text pastes pass through untouched (the
// handler no-ops before touching the event when clipboardData.files is empty).
document.addEventListener("paste", (event) => {
  if (event.target?.matches?.('textarea[data-input="draft"]')) {
    handleComposerPaste(event);
  }
});

// Restore persisted sidebar/inspector widths and bind their resize handles
// before the first render so the initial paint already uses the saved sizes.
initPanelResize();

// Subagent-model drag-to-sort (the Agents pill): the picked order is the
// rotation order the server hands delegated work out in, so the grip writes
// the roster rather than rearranging pixels.
initSubagentReorder();

// UI perf diagnostics (Alt+Shift+D): long tasks, per-pane paint costs, the
// streaming bubble fast path, transcript node count, SSE event/fold rates.
initPerfHud();

// Shell fd pressure for the HUD's fds meter: sampled only while the HUD is
// open, through the same `fd_pressure` command the shell's 60s
// fd-telemetry.log sampler reads. Desktop-only command — in browser mode the
// invoke throws and the meter renders its em-dash placeholder.
setInterval(async () => {
  if (!perfHudVisible()) return;
  try {
    noteFdPressure(await invoke("fd_pressure"));
  } catch {
    noteFdPressure(null);
  }
}, 5000);

// Floating windows (Command Center, Context) are position:fixed overlays that
// MUST live at <body> level (sibling of #app) so they float above every pane
// and are never clipped. Render every open window into one dedicated host,
// lazily created + removed so nothing lingers when all windows are closed.
// Each window carries a stable id (floatWindow-<id>) so morphdom reuses its
// DOM node across renders — scroll positions and focused controls survive.
function renderFloatWindows() {
  const html = [commandCenterWindow(), contextFloatWindow(), swarmActivityWindow(), sidePanelFloatWindow(), progressFloatWindow()]
    .filter(Boolean)
    .join("\n");
  let host = document.getElementById("floatWindowHost");
  if (!html) {
    if (host) host.remove();
    return;
  }
  if (!host) {
    host = document.createElement("div");
    host.id = "floatWindowHost";
    host.className = "float-window-host";
    document.body.appendChild(host);
  }
  patch(host, html);
  autoscrollSwarmBoard();
}

// File drag & drop: files dropped anywhere on
// the window join the draft's attachment list through the same dedup path as
// the native picker. The webview-window API exists only inside a Tauri
// runtime — in the browser dev server and in tests it is absent, so the
// wiring resolves lazily and skips silently there.
// DOM drag events (browser dev + the webview's own drag surface): highlight
// while a file drag hovers the window, clear on leave/drop. preventDefault on
// dragover is what lets the drop actually land in the webview. Registered
// unconditionally — the Tauri internals guard below only gates the native
// drop-path listener.
window.addEventListener("dragover", (event) => {
  if (event.dataTransfer?.types?.includes("Files")) {
    event.preventDefault();
    document.body.classList.add("drag-over");
  }
});
window.addEventListener("dragleave", () => {
  document.body.classList.remove("drag-over");
});
window.addEventListener("drop", (event) => {
  document.body.classList.remove("drag-over");
});

function wireDragDrop() {
  if (!window.__TAURI_INTERNALS__) return;
  import("@tauri-apps/api/webviewWindow")
    .then(({ getCurrentWebviewWindow }) => {
      getCurrentWebviewWindow().onDragDropEvent((event) => {
        if (event.payload?.type === "drop" && Array.isArray(event.payload.paths)) {
          applyDroppedFiles(event.payload.paths);
          document.body.classList.remove("drag-over");
        } else if (event.payload?.type === "over") {
          document.body.classList.add("drag-over");
        } else if (event.payload?.type === "leave") {
          document.body.classList.remove("drag-over");
        }
      });
    })
    .catch(() => {
      // Not running inside Tauri — no drop surface to wire.
    });
}
// Relative recency labels ("now"/"5m"/"3h") must age with the wall clock:
// without a tick, a thread untouched for an hour still reads "5m" until the
// next interaction. A 60s re-render costs nothing when nothing changed
// (patch's identical-HTML fast path) and morphs only the changed <time> nodes
// when it did. Skipped while the window is hidden.
function startRecencyRefresh() {
  setInterval(() => {
    if (document.hidden) return;
    // The rail rung, not the whole shell: the aging labels are the thread
    // cards' `<time>` stamps (sidebar + rail). A full re-render here was the
    // churn census's second term — 5 of 15 full renders in a measured window.
    requestSidebarRender();
  }, 60_000);
}
startRecencyRefresh();
// Shell-layout breakpoint watch: crossing ≤880px flips which surface owns the
// nav (docked sidebar vs. rail + drawer) — CSS handles the layout, but the
// rail's render memo and the sidebar's docked/drawer contract are JS state,
// so the crossing needs exactly one re-render.
watchViewportBreakpoint(() => requestRender());
// Settled-resize watch: floating windows clamp their position at render time
// only, so a window dragged smaller left its floats clipped past the edge —
// launcher hidden, header unreachable — until an unrelated repaint. One
// render after the burst re-runs the clamp (display-only; the stored
// arrangement is untouched). See state/viewport.js.
watchViewportSettledResize(() => requestRender());
startInboxBadgePolling();
// Gateway liveness watch: flips the UI into the explicit "Gateway down"
// banner (with restart) when the backend stops answering, instead of letting
// every surface sit silently on a dead gateway.
startGatewayHealthPoll();
// Stalled-run watch: an active run with no observable activity renders as
// stalled (with Stop) instead of busy, and a gateway run that finishes while
// we watch refreshes the session without operator prodding.
startRunWatch();
// 1 Hz elapsed counters on the run-activity strip — text-only writes off the
// render pipeline, so a long silent command still visibly ticks.
ensureRunActivityTicker();
// Hidden windows stop paying for polling — the background refresh, benchmark
// poll, health watch, inbox badge, and run watch all stand down while the
// document is hidden. Returning to visible fires ONE immediate refresh so
// the UI catches up at once instead of waiting out the (up to 60s idle)
// interval. A run that completed while hidden is not lost: its SSE terminal
// event already drove finalizeStream's refresh.
document.addEventListener("visibilitychange", () => {
  if (!document.hidden) refreshOnVisible();
});
// Webview memory guardian: after long streaming episodes the WebKit
// IOSurface pool holds gigabytes and never drains on its own — a pending
// recycle (state/webview-recycle.js) fires here while the window is hidden,
// where the process-swap reload is invisible.
initWebviewRecycle();
// iOS's focus/keyboard scroll walk leaves stray scrollLeft on the clipped
// shells (the workspace paints shifted with controls clipped mid-glyph);
// the guard zeros them on sight so a phone never sticks in that state.
initClippedScrollGuard();

// Every pane paints through safePaint: one pane's renderer throwing must not
// skip the panes after it (that read as a frozen app — dead menus, stale
// composer) nor die silently. A failure paints the rest of the shell, toasts
// once per burst, and logs the stack.
const paint = (name, fn) => safePaint(name, fn, { notify: (message) => showToast(message, "error") });

function render() {
  paintSessionSurfaces();
  paint("footer", renderFooter);
  paint("inspector", renderSidePanel);
  // The closed dock's edge handle (body-level, the float-host pattern).
  paint("panel edge rail", renderPanelEdgeRail);
  // Terminal chrome (header + resize handle). The xterm viewport is managed
  // outside the render cycle by src/terminal.js; this only paints the frame.
  paint("terminal", renderTerminal);
  // Floating windows overlay the whole shell.
  paint("floating windows", renderFloatWindows);
  // Panel live content: the fixed #panelViewportHost overlay positions
  // itself over the active panel tab's placeholder (docked panel or float
  // window) and shows the tab's mounted node — after every patch, so
  // geometry is always current. Today the only live-content panel type is
  // the Canvas; while no canvas placeholder is showing, the host hides
  // (mounted content — and any live iframe — survives for the reopen).
  paint("canvas viewport", () => {
    if (sidePanelVisible() && activeSidePanelTab()?.type === "canvas") {
      syncPanelViewport(activeCanvasTab(), state.selectedSessionId);
    } else {
      hidePanelViewport();
    }
  });
  // The floating run-status card is absolutely positioned against the chat
  // workspace, so its top offset follows the freshly painted header height
  // (otherwise it covers the header's own row — F-VIS-13).
  paint("run banner offset", () => {
    if (runBannerVisible(state)) syncRunBannerOffset();
  });
}

// The panes a selected-session change moves: both nav panes (the clicked row,
// its recency, the queue/inbox marker, the active center tab) and the chat pane
// (transcript, header, composer), plus the full render's imperative preamble —
// the anchors, the window title, and the shell's open-state classes, all of
// which a thread switch changes. The session render scope paints exactly this
// set (state/render-scheduling.js); the full render is this plus the
// frame-level panes, which a thread open does not touch.
function paintSessionSurfaces() {
  // Autocomplete dropdowns anchor to the composer textarea by reference; a
  // render that replaces the composer (session switch, transcript rebuild)
  // leaves the anchor detached — close such orphans before painting so a
  // dropdown never floats over the transcript pointing at nothing (F7).
  reconcileSlashAnchor();
  reconcileFileMentionAnchor();
  reconcileDraftAnchor();
  // The OS window title tracks the active thread: without this, cmd-tab and
  // window lists show a bare "OxAgent" no matter how many distinct threads
  // The operator juggles.
  document.title = documentTitle(selectedSession());
  app.classList.toggle("sidebar-open", state.sidebarOpen);
  app.classList.toggle("inspector-open", sidePanelVisible());
  app.classList.toggle("terminal-open", state.terminalOpen);
  paint("activity rail", renderActivityRail);
  paint("sidebar", renderSidebar);
  paint("chat pane", renderChat);
}

// Register the top-level render so api.js / actions/*.js can trigger it via
// requestRender() instead of reaching for a window global. The transcript-
// scoped render is the second paint path: streaming text deltas repaint ONLY
// the #transcript section (see state/streaming.js's scope split) so the
// composer, sidebar, header, footer, and inspector are never re-diffed by
// token arrivals. The rail-scoped render is the third: background ticks that
// moved only other threads' rail rows repaint the two nav panes — the chat
// pane, footer, inspector, terminal, floats, and canvas skip the patch
// entirely (maybeRender owns the scope decision). Every scoped path gets the
// same per-pane isolation as the full render — a frame that throws must not
// kill the event dispatcher it bubbled out of.
setRenderCallback(render);
setWorkerCardRenderCallback((dirty) => paint("worker cards", () => renderWorkerCards(dirty)));
setTranscriptRenderCallback(() => paint("transcript", renderTranscript));
// The bench pane's watched cell: streaming deltas for `state.streams[<cell>]`
// land here (state/streaming.js routes them by the watched session id), so a
// watched benchmark cell paints only its transcript section — the same
// deltas-never-leave-their-region contract the chat pane's deltas ride. A
// frame that arrives after the pane closed no-ops; renderChat owns view
// routing for anything wider.
setBenchTranscriptRenderCallback(() => {
  if (state.viewMode === "benchmark-cell") paint("bench transcript", renderCellTranscriptPane);
});
setChatRenderCallback(() => paint("chat pane", renderChat));
// The fourth path: a selected-session change (a thread-open click, the inbox
// badge) repaints the two nav panes and the chat pane — the surfaces that
// actually moved — and leaves the footer, inspector, terminal chrome, floats,
// canvas viewport, and run-banner offset to the settling full render, which is
// the one full paint a thread open spends (see state/render-scheduling.js).
setSessionRenderCallback(() => paintSessionSurfaces());
setSidebarRenderCallback(() => {
  paint("activity rail", renderActivityRail);
  paint("sidebar", renderSidebar);
});

// Global Escape-to-stop: backs the "esc to interrupt" hint shown in the
// composer while busy. Fires whichever stop matches the active run kind —
// client-side stream, gateway-reported active run, swarm, or router — so a
// runaway long run can be interrupted from the keyboard even while the
// transcript is auto-scrolling. Ignored when nothing is busy, and when focus is
// in an editable element (let Escape close that instead).
function isBusy() {
  return isStreaming()
    // state.oxloop IS the active run object (loadSession stores the oxloop
    // endpoint's active_run field directly), so truthiness on state.oxloop —
    // not state.oxloop?.active_run (which would be active_run.active_run, an
    // inner field that's always undefined and makes this check a silent no-op).
    || !!state.oxloop
    || isSwarmActive(state.selectedSessionId)
    || isRouterActive(state.selectedSessionId);
}
window.addEventListener("keydown", (event) => {
  if (event.key !== "Escape" || event.defaultPrevented) return;
  // Escape under an open modal means "close the modal" — let the dialog's own
  // cancel handling do that. Intercepting here (with preventDefault below)
  // would both suppress the dialog close AND interrupt a background run.
  if (modal.open) return;
  if (!isBusy()) return;
  // Don't hijack Escape from an input/textarea/dialog (close that instead).
  const tag = document.activeElement?.tagName;
  if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") return;
  event.preventDefault();
  if (isSwarmActive(state.selectedSessionId)) swarmStop();
  else if (isRouterActive(state.selectedSessionId)) cancelRouter(state.selectedSessionId);
  else if (isStreaming()) streamStop();
  // state.oxloop IS the active run object (see isBusy), so truthiness is the
  // check — active_run would be a nested field that is always undefined.
  else if (state.oxloop) cancelActiveRun();
});

// Resolve the gateway auth token before the first API call. localStorage is
// the drill / browser-dev override; inside Tauri the shell returns the
// effective token (explicit config token or the per-boot generated one).
// There is no hardcoded fallback — an empty token surfaces as a visible auth
// error naming the gateway, never a known secret baked into the bundle.
async function bootstrapGatewayToken() {
  if (state.token) return; // localStorage override already set
  try {
    state.token = await invoke("gateway_auth_token");
  } catch {
    // Browser dev / test context without the shell command.
    state.token = "";
  }
}

// Adopt the shell's posture before the first API call. In client mode the
// shell bridges every hop to the paired gateway — point baseUrl/token there;
// in local mode clear any stale non-loopback mirror (a disconnected pair)
// while leaving the dev-harness loopback overrides alone. The shell's
// config-dir files are the source of truth; localStorage only covers
// module-load reads before this runs.
async function adoptClientMode() {
  let status = null;
  try {
    status = await invoke("client_status");
  } catch {
    return; // Browser dev / test context without the shell command.
  }
  if (status?.mode === "remote" && status.base_url) {
    state.clientMode = true;
    state.baseUrl = status.base_url;
    localStorage.setItem("oxagent.gatewayUrl", status.base_url);
    // The PTY would be this Mac's — the wrong machine; and there is no local
    // gateway child to rebuild or restart.
    state.terminalOpen = false;
    state.canRebuild = false;
  } else {
    state.clientMode = false;
    const mirrored = localStorage.getItem("oxagent.gatewayUrl");
    if (mirrored && !mirrored.includes("//127.0.0.1") && !mirrored.includes("//localhost")) {
      localStorage.removeItem("oxagent.gatewayUrl");
      state.baseUrl = DEFAULT_BASE_URL;
    }
  }
}

async function start() {
  await adoptClientMode();
  await bootstrapGatewayToken();
  await refreshAll();
  // Channel-level bus watch: drops swarm-child approval banners the moment a
  // phone (or any other client) resolves them — see state/bus-watch.js.
  startBusWatch();
  // Voice dictation event wiring — without it the plugin's result events have
  // no listener and a finished transcription can never reach the draft.
  // Best-effort: a plugin-less build boots with dictation merely unavailable.
  void initVoice();
  // Detect dev builds (bundled binary is the dev fallback at
  // <repo>/target/release/oxagent) so the "Rebuild Gateway" menu item shows.
  // No-op + hidden in packaged builds where there's no source tree. Client
  // mode keeps it hidden regardless: rebuilding would spawn a gateway on
  // THIS Mac, and this app is a client of the paired one.
  try {
    state.canRebuild = !state.clientMode && (await invoke("is_dev_build"));
  } catch {
    state.canRebuild = false; // Tauri APIs unavailable (web test context)
  }
  if (state.canRebuild) {
    // Dev-only extras. Staleness hint: does the built release gateway predate
    // the newest gateway source file? (The agent edits oxagent's own source,
    // so the running process can silently predate the code it just wrote.)
    try {
      const freshness = await invoke("dev_gateway_freshness");
      state.gatewayStale = freshness?.stale ?? false;
    } catch { /* web test context */ }
  }
  const providers = state.providerConfig?.providers || [];
  const defaultProvider = providers.find((provider) => provider.is_default);
  // A provider counts as "ready" if it's reachable, local, or has a key
  // configured (composed from metadata only — never resolves the keychain).
  // For an untouched local default that isn't actually up, none of these hold,
  // so onboarding still prompts for setup.
  const hasReadyProvider = state.fleet?.agents?.some(agentUsable);
  const hasUntouchedDefault = defaultProvider?.base_url === "http://localhost:1234/v1"
    && defaultProvider?.model === "auto";
  if (!state.error && (!providers.length || (hasUntouchedDefault && !hasReadyProvider))) {
    providerModal("", "setup");
  }
  // The Analytics tab's data is lazy-loaded on the `center-tab` action (see
  // actions/shell.js), so a startup that reopens directly onto Analytics (a
  // restored `oxagent.centerTab` localStorage value) would paint the panel with
  // no fetch in flight and sit on "Loading analytics…" forever. If the restored
  // tab is Analytics, fire the same lazy load the click handler does — scoped
  // to whichever of the two Analytics tabs is active, and refreshing so a
  // restored window never paints a stale rollup.
  if (state.centerTab === "analytics") {
    loadAnalyticsTab({ refresh: true }).then(render).catch(render);
  }
  // Floating windows always start closed (their `open` flags are never
  // persisted — only pin + geometry survive), so there's nothing to restore
  // here. The Command Center's poll starts when its window is opened and stops
  // when it's closed; the Context window's 5s refresh likewise.
  requestAnimationFrame(focusComposerIfIdle);
}

start();
