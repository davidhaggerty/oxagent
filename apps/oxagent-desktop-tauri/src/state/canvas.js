// Canvas panel state: the per-session tab list shown inside the side panel's
// Canvas tab. Mutators and the fetch fold live here; the CONTENT viewport is
// mounted imperatively by src/canvas.js (terminal pattern — morphdom only
// ever diffs the chrome), and the chrome HTML is render/canvas.js.
//
// Tabs are durable server rows (schema v54) read from GET /sessions/:id/canvas,
// so a late-joining client (reload, reopen) rebuilds the panel from the
// snapshot — never from the transcript. Live updates ride the transient
// `canvas_updated` activity: for the session the operator is VIEWING we
// re-fetch the snapshot and auto-open on a show;
// a background session's canvas events never hijack the view.
//
// The Canvas is a side-panel TAB (state/side-panel.js), not a dock takeover:
// opening it opens/focuses the tab among the others, closing it reveals the
// next one. The old inspector back-stack is gone — tabs made it meaningless.
//
// The canvas opens on the operator's action AND on an agent show: an agent
// `show_*` for the viewed session opens/focuses the panel on the pushed tab;
// a background session's push only lands in its durable strip and never
// hijacks the view. Opening the panel on a session with no durable tabs
// installs a client-only preview tab at the operator's last URL (default
// http://localhost:4173) and probes it — the panel shows a waiting card until
// a server answers, then loads the page. The preview is never persisted: the
// URL bar's first navigate mints a real tab. The agent's job is to start that
// server (AGENTS.md preview convention) and call `canvas`.

import { state } from "./core.js";
import { requestRender } from "./render-scheduling.js";
import { openSidePanelTab, closeSidePanelTab, sidePanelTabByType, floatSidePanel, unsetSidePanelFloat } from "./side-panel.js";
import { getCanvas, pushCanvasTab } from "../api.js";
import { showToast } from "../render/_internal.js";

export function activeCanvasTab() {
  return state.canvas.tabs.find((tab) => tab.id === state.canvas.activeTabId) || null;
}

export function canvasHasTabs(sessionId = state.selectedSessionId) {
  return sessionId != null
    && state.canvas.sessionId === sessionId
    && state.canvas.tabs.length > 0;
}

/// Open the Canvas tab, optionally activating one canvas tab.
export function openCanvas(tabId = null) {
  // The persistent disable (Settings → Basic) hard-gates every open path —
  // agent pushes and launcher callers land here.
  if (!state.canvasEnabled) return;
  openSidePanelTab("canvas");
  if (tabId) state.canvas.activeTabId = tabId;
  // Load the snapshot unless it's already fresh for this session; an
  // explicit tab activation still refreshes in the background (the tab's
  // content may have changed since the last snapshot).
  loadCanvasTabs().then(() => {
    if (tabId && state.canvas.tabs.some((tab) => tab.id === tabId)) {
      state.canvas.activeTabId = tabId;
    }
    if (!tabId) ensurePreviewTab();
    requestRender();
  });
  requestRender();
}

/// Close the Canvas tab (the panel reveals the next tab, or closes when it
/// was the last). Tabs persist server-side; the launcher re-opens them.
export function closeCanvas() {
  closeSidePanelTab("canvas");
  requestRender();
}

/// Whether the panel's Canvas tab is open.
export function canvasTabOpen() {
  return sidePanelTabByType("canvas") != null;
}

export function selectCanvasTab(tabId) {
  if (!state.canvas.tabs.some((tab) => tab.id === tabId)) return;
  state.canvas.activeTabId = tabId;
  requestRender();
}

export function setCanvasViewportWidth(width) {
  state.canvas.viewportWidth = width === "390" ? "390" : "full";
  requestRender();
}

/// Detach the panel into its keep-on-top float window (side-panel float —
/// the float body carries the panel tab strip, so a floated panel can still
/// switch its own tab, canvas included).
export function floatCanvas() {
  floatSidePanel();
}

/// The float-window close hook (actions/float-windows.js): every close path
/// — the window's × button, outside-click dismissal, Escape — returns the
/// panel to the dock rather than closing it; canvas tabs are durable server
/// rows, nothing is destroyed.
export function unsetCanvasFloat() {
  unsetSidePanelFloat();
}

/* ─── Per-tab navigation history (the browser back/forward affordances) ─── */

// tabId → { stack: [url], index }. The iframe's own internal navigations are
// invisible cross-origin; the stack covers the navigations this panel can see
// — every URL observed on a tab in `loadCanvasTabs` (operator navigate, agent
// show_url push) folds in here, deduped against the current entry.
const canvasNavHistory = new Map();
const CANVAS_NAV_LIMIT = 50;

function recordCanvasNav(tabId, url) {
  if (!url) return;
  const entry = canvasNavHistory.get(tabId) || { stack: [], index: -1 };
  if (entry.stack[entry.index] === url) return;
  entry.stack = entry.stack.slice(0, entry.index + 1);
  entry.stack.push(url);
  if (entry.stack.length > CANVAS_NAV_LIMIT) entry.stack.shift();
  entry.index = entry.stack.length - 1;
  canvasNavHistory.set(tabId, entry);
}

/// Back/forward availability for the toolbar buttons' disabled states.
export function canvasNavState(tabId) {
  const entry = canvasNavHistory.get(tabId);
  if (!entry || entry.index < 0) return { canBack: false, canForward: false };
  return {
    canBack: entry.index > 0,
    canForward: entry.index < entry.stack.length - 1,
  };
}

async function canvasNavStep(tabId, step) {
  const entry = canvasNavHistory.get(tabId);
  if (!entry) return null;
  const next = entry.index + step;
  if (next < 0 || next >= entry.stack.length) return null;
  entry.index = next;
  return navigateCanvasTab(tabId, entry.stack[entry.index]);
}

export function canvasNavBack(tabId) {
  return canvasNavStep(tabId, -1);
}

export function canvasNavForward(tabId) {
  return canvasNavStep(tabId, 1);
}

/// The URL bar: navigate an existing browser tab in place. The POST rides
/// the same gateway policy as the agent's `show_url` (loopback default +
/// allowlist) — neither surface can launder the other. The navigated URL
/// becomes the open-flow default, and an unproven URL enters the waiting
/// probe instead of building a dead iframe. `reloadCanvasTab` is the
/// caller's job when the URL is already known-live (it lives in the
/// imperative content module; calling it here would add a state→content
/// import edge the lifecycle hookup avoids).
export async function navigateCanvasTab(tabId, rawUrl) {
  const sessionId = state.selectedSessionId;
  const tab = state.canvas.tabs.find((t) => t.id === tabId);
  let url = String(rawUrl || "").trim();
  if (!sessionId || !tab || tab.kind !== "browser" || !url) return null;
  // Bare-host entries ("localhost:3000", "127.0.0.1:8080") read as http.
  if (!/^https?:\/\//i.test(url)) url = `http://${url}`;
  const preview = isPreviewTab(tab);
  try {
    // The preview tab has no server row: the push mints the durable tab and
    // the strip swaps the placeholder for it. A durable tab navigates in place.
    const result = await pushCanvasTab(sessionId, {
      action: "show_url",
      url,
      ...(preview ? {} : { tab_id: tabId, title: tab.title }),
    });
    rememberCanvasUrl(url);
    const fresh = result?.tab;
    if (preview && fresh?.id && state.selectedSessionId === sessionId) {
      state.canvas.tabs = state.canvas.tabs.map((candidate) =>
        candidate.id === tabId ? fresh : candidate,
      );
      state.canvas.activeTabId = fresh.id;
      if (!state.canvas.liveUrls.has(url)) startCanvasWait(fresh.id, url);
    } else if (!state.canvas.liveUrls.has(url)) {
      startCanvasWait(tabId, url);
    }
    return result;
  } catch (error) {
    showToast(`Canvas couldn't navigate: ${String(error?.message ?? error)}`, "error");
    return null;
  }
}

/* ─── Operator-opened preview + waiting-for-server probe ─── */

const DEFAULT_CANVAS_URL = "http://localhost:4173";
const CANVAS_URL_KEY = "oxagent.canvasUrl";
const CANVAS_WAIT_INTERVAL_MS = 1200;

/// The URL a freshly opened Canvas points at: the operator's last navigate
/// (localStorage), else the vite-preview convention port the AGENTS.md
/// preview convention tells agents to serve on.
export function preferredCanvasUrl() {
  try {
    return localStorage.getItem(CANVAS_URL_KEY) || DEFAULT_CANVAS_URL;
  } catch {
    return DEFAULT_CANVAS_URL;
  }
}

function rememberCanvasUrl(url) {
  try {
    localStorage.setItem(CANVAS_URL_KEY, url);
  } catch {
    // Storage disabled (private mode) — the default still applies next open.
  }
}

/// One reachability probe. `no-cors` keeps the cross-origin read opaque: any
/// HTTP answer — even 404/500 — resolves, and only "nothing is listening"
/// rejects, which is exactly the waiting-for-server question.
async function probeCanvasUrl(url) {
  try {
    await fetch(url, { mode: "no-cors", cache: "no-store" });
    return true;
  } catch {
    return false;
  }
}

let waitTimer = null;

function stopCanvasWait() {
  if (waitTimer) {
    clearTimeout(waitTimer);
    waitTimer = null;
  }
}

/// Poll `url` until a server answers, then flip the tab live: the waiting
/// card clears and the iframe builds on the next paint. The loop tracks
/// (tabId, url) — a navigate, a close, or a session switch cancels it by
/// moving or clearing the waiting slot out from under it.
function startCanvasWait(tabId, url) {
  stopCanvasWait();
  state.canvas.waiting = { tabId, url };
  const tick = async () => {
    const waiting = state.canvas.waiting;
    if (!waiting || waiting.tabId !== tabId || waiting.url !== url) {
      waitTimer = null;
      return;
    }
    if (await probeCanvasUrl(url)) {
      state.canvas.liveUrls.add(url);
      state.canvas.waiting = null;
      waitTimer = null;
      reloadCanvasContent(tabId);
      requestRender();
      return;
    }
    waitTimer = setTimeout(tick, CANVAS_WAIT_INTERVAL_MS);
  };
  waitTimer = setTimeout(tick, 0);
}

/// The waiting slot for a tab, or null — the chrome renders the waiting card
/// from this instead of the viewport placeholder.
export function canvasWaitingFor(tabId) {
  const waiting = state.canvas.waiting;
  return waiting && waiting.tabId === tabId ? waiting : null;
}

/// The browser toolbar's reload: a URL never confirmed live re-enters the
/// waiting probe (a dead server reloads as the waiting card, not a WebKit
/// error page); a live URL just rebuilds the iframe.
export function probeOrReloadCanvasTab(tabId) {
  const tab = state.canvas.tabs.find((t) => t.id === tabId);
  if (!tab || tab.kind !== "browser") return;
  if (state.canvas.liveUrls.has(tab.url)) {
    reloadCanvasContent(tabId);
  } else {
    startCanvasWait(tabId, tab.url);
  }
  requestRender();
}

/// "Check again" on the waiting card: restart the probe from an immediate
/// first tick.
export function retryCanvasWait() {
  const waiting = state.canvas.waiting;
  if (waiting) startCanvasWait(waiting.tabId, waiting.url);
}

/// A client-only preview tab: the panel opened on a session with no durable
/// tabs shows this placeholder at the operator's last URL. It has no server
/// row until the operator navigates it (then the push mints a real tab).
export function isPreviewTab(tab) {
  return Boolean(tab?.ephemeral);
}

/// The operator-open flow: a session with no durable canvas tabs gets a
/// client-only preview tab at the preferred URL — nothing is written to
/// `canvas_tabs`, so merely opening the panel never mints server rows. The
/// waiting card holds until something answers; navigating the URL bar persists
/// a real tab, and an agent push replaces the preview with the pushed tab.
function ensurePreviewTab() {
  if (!state.canvasEnabled) return;
  const sessionId = state.selectedSessionId;
  if (!sessionId || state.canvas.tabs.length) return;
  const url = preferredCanvasUrl();
  const tab = {
    id: `preview:${sessionId}`,
    session_id: sessionId,
    kind: "browser",
    title: "Preview",
    url,
    source: "operator",
    ephemeral: true,
    created_at: new Date().toISOString(),
    updated_at: new Date().toISOString(),
  };
  state.canvas.tabs = [tab];
  state.canvas.activeTabId = tab.id;
  if (!state.canvas.liveUrls.has(url)) startCanvasWait(tab.id, url);
  requestRender();
}

/// Operator path: open a workspace file in the Canvas WITHOUT a model turn —
/// the Files tab's "Show in Canvas" on an HTML doc. Pushes `show_file` through
/// the same gateway route the URL bar uses (same path-safety dialect, tab
/// stamped `operator`), then opens the panel on the new tab. The disable
/// toast precedes the push so a switched-off panel never leaves an orphan
/// server row; every failure lands as a toast — a click must never die silently.
export async function openFileInCanvas(filePath) {
  const path = String(filePath || "").trim();
  if (!path || !state.selectedSessionId) return null;
  if (!state.canvasEnabled) {
    showToast("Canvas is off — enable it in Settings → Basic → Canvas panel.", "info");
    return null;
  }
  try {
    const result = await pushCanvasTab(state.selectedSessionId, { action: "show_file", path });
    const tabId = result?.tab?.id || null;
    openCanvas(tabId);
    return tabId;
  } catch (error) {
    showToast(`Couldn't open in Canvas: ${String(error?.message ?? error)}`, "error");
    return null;
  }
}

/// The href the URL bar and a chat link both compare on: WHATWG-normalized so
/// `http://127.0.0.1:4173` and `http://127.0.0.1:4173/` are the same page.
function comparableUrl(raw) {
  const value = String(raw || "").trim();
  try {
    return new URL(value).href;
  } catch {
    return value;
  }
}

/// Operator path: open an http(s) URL in the Canvas browser WITHOUT a model
/// turn — the transcript link's destination. An open browser tab already at
/// that URL is focused instead of forked (the gateway push dedupes by URL
/// too); otherwise the same `show_url` push the address bar makes (the
/// gateway enforces the loopback policy, so a public site is refused there
/// rather than framed), the same disable gate, and the same failure toast: a
/// click must never die silently. The tab title defaults to the gateway's
/// host:port + path label.
export async function openUrlInCanvas(rawUrl) {
  const url = String(rawUrl || "").trim();
  if (!/^https?:\/\//i.test(url) || !state.selectedSessionId) return null;
  if (!state.canvasEnabled) {
    showToast("Canvas is off — enable it in Settings → Basic → Canvas panel.", "info");
    return null;
  }
  const target = comparableUrl(url);
  const existing = state.canvas.tabs.find(
    (tab) => tab.kind === "browser" && comparableUrl(tab.url) === target,
  );
  if (existing) {
    openCanvas(existing.id);
    return existing.id;
  }
  try {
    const result = await pushCanvasTab(state.selectedSessionId, {
      action: "show_url",
      url,
    });
    const tabId = result?.tab?.id || null;
    openCanvas(tabId);
    return tabId;
  } catch (error) {
    showToast(`Couldn't open in Canvas: ${String(error?.message ?? error)}`, "error");
    return null;
  }
}

/// Remember which artifact path a benchmark tab was opened with. The document
/// URL needs it: the ticket's scope is the captured cell directory, and the page
/// is fetched at `<token>/<path>` so the relative imports it may carry
/// (`./fixtures/…/vendor/three.module.js`) resolve beside it.
export function rememberBenchmarkArtifactPath(tabId, path) {
  if (!tabId || !path) return;
  if (!state.canvasArtifactPaths) state.canvasArtifactPaths = {};
  state.canvasArtifactPaths[tabId] = path;
}

/// Operator path: open a benchmark cell's captured artifact in the Canvas panel.
///
/// The bytes live outside the session workspace (captured under the config dir),
/// so this names run + cell + path and the gateway reads them through the
/// artifact store — never a raw path. A voxel artifact opens as the fixture's
/// viewer page, so the panel renders it with the same camera the fixture uses.
/// Everything after that is `push_file`'s existing tab lifecycle: a durable row,
/// the ticket-gated document route, the browser chrome and the retention trim.
export async function openBenchmarkArtifactInCanvas({ runId, taskRunId, path, title } = {}) {
  if (!runId || !taskRunId || !path) return null;
  if (!state.selectedSessionId) {
    showToast("Open a thread first — the Canvas panel is session-scoped.", "info");
    return null;
  }
  if (!state.canvasEnabled) {
    showToast("Canvas is off — enable it in Settings → Basic → Canvas panel.", "info");
    return null;
  }
  try {
    const result = await pushCanvasTab(state.selectedSessionId, {
      action: "show_benchmark_artifact",
      benchmark_artifact: { run_id: runId, task_run_id: taskRunId, path },
      ...(title ? { title } : {}),
    });
    const tabId = result?.tab?.id || null;
    rememberBenchmarkArtifactPath(tabId, path);
    openCanvas(tabId);
    return tabId;
  } catch (error) {
    showToast(
      `Couldn't open the artifact in Canvas: ${String(error?.message ?? error)}`,
      "error",
    );
    return null;
  }
}

/// Quiet variant of `openBenchmarkArtifactInCanvas` for surfaces that manage
/// their own viewport (the compare stage): pushes the artifact tab and returns
/// `{ tabId, artifactToken }` — the ticket a framed document needs — WITHOUT
/// opening the dock or selecting the tab. No canvasEnabled gate: the compare
/// stage renders its own iframes and works with the dock closed. A failed push
/// returns null; the caller owns the operator messaging.
export async function pushBenchmarkArtifactTab({ runId, taskRunId, path, title } = {}) {
  if (!runId || !taskRunId || !path || !state.selectedSessionId) return null;
  try {
    const result = await pushCanvasTab(state.selectedSessionId, {
      action: "show_benchmark_artifact",
      benchmark_artifact: { run_id: runId, task_run_id: taskRunId, path },
      ...(title ? { title } : {}),
    });
    const tab = result?.tab || null;
    if (!tab?.id) return null;
    rememberBenchmarkArtifactPath(tab.id, path);
    return { tabId: tab.id, artifactToken: tab.artifact_token || null };
  } catch {
    return null;
  }
}

/// Fetch the selected session's tab snapshot. Errors surface inline in the
/// panel (a failed load must not silently blank the dock).
export async function loadCanvasTabs() {
  const sessionId = state.selectedSessionId;
  if (!sessionId) {
    state.canvas.tabs = [];
    return;
  }
  state.canvas.loading = true;
  state.canvas.error = null;
  requestRender();
  try {
    const result = await getCanvas(sessionId);
    // A session switch during the await must not land stale tabs.
    if (state.selectedSessionId !== sessionId) return;
    state.canvas.sessionId = sessionId;
    const incoming = Array.isArray(result.tabs) ? result.tabs : [];
    // The client-only preview survives a snapshot that still has no durable
    // tabs; a real tab replaces it.
    const previousPreview = state.canvas.tabs.find(isPreviewTab) || null;
    state.canvas.tabs = incoming.length
      ? incoming
      : (previousPreview && previousPreview.session_id === sessionId ? [previousPreview] : []);
    state.canvas.loading = false;
    // Fold every observed browser-tab URL into the per-tab nav history —
    // operator navigates and agent show_url pushes both land as snapshot rows.
    for (const tab of state.canvas.tabs) {
      if (tab.kind === "browser") recordCanvasNav(tab.id, tab.url);
    }
    // Activate the newest tab when nothing is selected or the selection was
    // closed server-side.
    if (
      state.canvas.activeTabId == null
      || !state.canvas.tabs.some((tab) => tab.id === state.canvas.activeTabId)
    ) {
      state.canvas.activeTabId = state.canvas.tabs.length
        ? state.canvas.tabs[state.canvas.tabs.length - 1].id
        : null;
    }
  } catch (error) {
    if (state.selectedSessionId !== sessionId) return;
    state.canvas.loading = false;
    state.canvas.error = String(error?.message ?? error);
  }
  requestRender();
}

/// Fold one `canvas_updated` activity. An agent show on the VIEWED session
/// opens/focuses the Canvas panel on the pushed tab (the operator asked to see
/// something); a background session's push never hijacks the view — its tab
/// lands in that session's durable strip for the next open. A close only
/// refreshes an already-open panel; the operator owns closing the tab.
export function handleCanvasActivity(activity, sessionId) {
  const action = String(activity.action || "");
  if (sessionId !== state.selectedSessionId) return;
  if (action.startsWith("show_")) {
    if (!state.canvasEnabled) return;
    openCanvas(activity.tab_id ? String(activity.tab_id) : null);
    return;
  }
  if (action === "close") {
    if (sidePanelTabByType("canvas")) loadCanvasTabs();
  }
}

/// Session-switch hook (actions/sessions.js select-session): refresh the tab
/// strip for the newly selected session; keep the panel open if it was open.
/// An open Canvas on a session with no tabs mints the preview tab, same as a
/// fresh open.
export async function canvasSessionChanged() {
  stopCanvasWait();
  state.canvas.waiting = null;
  state.canvas.tabs = [];
  state.canvas.activeTabId = null;
  state.canvas.error = null;
  if (sidePanelTabByType("canvas")) {
    await loadCanvasTabs();
    ensurePreviewTab();
  }
}

/// After tabs are closed/cleared server-side, drop any content the imperative
/// viewport still holds for them (blob URLs, iframes). src/canvas.js owns the
/// mounted nodes; this only tells it which ids are gone — and cancels a
/// waiting probe for a tab the server dropped.
export function pruneCanvasContent(keptIds) {
  const kept = new Set(keptIds);
  if (state.canvas.waiting && !kept.has(state.canvas.waiting.tabId)) {
    stopCanvasWait();
    state.canvas.waiting = null;
  }
  const stale = staleCanvasContentIds().filter((id) => !kept.has(id));
  if (stale.length) disposeCanvasContent(stale);
  for (const id of [...canvasNavHistory.keys()]) {
    if (!kept.has(id)) canvasNavHistory.delete(id);
  }
}

// Late binding to avoid a circular import at module-eval time (canvas.js →
// state.js for renders; state/canvas.js → canvas.js for disposal + reloads).
let disposeCanvasContent = () => {};
let staleCanvasContentIds = () => [];
let reloadCanvasContent = () => {};
export function registerCanvasContentLifecycle({ dispose, staleIds, reload }) {
  disposeCanvasContent = dispose;
  staleCanvasContentIds = staleIds;
  reloadCanvasContent = reload;
}
