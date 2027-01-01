// Canvas panel action handlers: dock open/close/float, tab selection +
// close, the browser toolbar (URL-bar navigation, reload, Screenshot→agent,
// open externally / reveal, width preset), the transcript "Show in canvas"
// affordance, and the reveal bridge for file/pdf tabs. Each click handler
// receives { event, target, sessionId }.

import {
  state,
  esc,
  requestRender,
  selectedSession,
  activeCanvasTab,
  openCanvas,
  selectCanvasTab,
  returnSidePanelToDock,
  setCanvasViewportWidth,
  navigateCanvasTab,
  canvasNavBack,
  canvasNavForward,
  openFileInCanvas,
  loadCanvasTabs,
  pruneCanvasContent,
  probeOrReloadCanvasTab,
  retryCanvasWait,
  canvasWaitingFor,
  isPreviewTab,
} from "../state.js";
import { closeCanvasTab } from "../api.js";
import { invoke } from "@tauri-apps/api/core";
import { showToast } from "../render/_internal.js";
import { reloadCanvasTab, cropCanvasViewport } from "../canvas.js";
import { applyDroppedFiles } from "../render/messaging.js";
import { fileToBase64 } from "../clipboard-attachments.js";

/// Resolve a canvas content_path (workspace-relative) to an absolute path
/// for the reveal bridge. `null` when the session has no project root.
function absoluteCanvasPath(relativePath) {
  const root = selectedSession()?.project_root;
  if (!root || !relativePath) return null;
  const cleaned = String(relativePath).replace(/^\/+/, "");
  return `${root.replace(/\/+$/, "")}/${cleaned}`;
}

/// One back/forward step: navigate, then re-sync the snapshot (the push's
/// landing repopulates the tab row) and repaint. A dead target re-enters the
/// waiting probe inside navigateCanvasTab; a live one needs the nonce bump,
/// same as a fresh navigate.
async function canvasNavStep(tabId, step) {
  if (!tabId) return;
  const navigated = await step(tabId);
  if (!navigated) return;
  const tab = activeCanvasTab();
  if (tab && !canvasWaitingFor(tab.id)) reloadCanvasTab(tab.id);
  await loadCanvasTabs();
  requestRender();
}

async function revealCanvasPath(relativePath) {
  const absolute = absoluteCanvasPath(relativePath);
  if (!absolute) {
    showToast("Can't reveal — this session has no project root.", "error");
    return;
  }
  try {
    await invoke("reveal_in_finder", { path: absolute });
  } catch (error) {
    showToast(`Couldn't reveal file: ${esc(String(error?.message ?? error))}`, "error");
  }
}

/// Screenshot→agent: capture
/// the app viewport (macOS WKWebView.takeSnapshot — no Screen Recording
/// permission), crop to the canvas pane, and spool the crop through the
/// regular attachment handoff so it joins the composer draft. The operator
/// adds a prompt (or just sends) — the screenshot rides as an image
/// attachment the agent can see, exactly like a pasted one.
async function screenshotActiveCanvasTab() {
  const tab = activeCanvasTab();
  // The capture crops the pane rect, so anything that paints real content
  // qualifies — browser pages and rendered artifacts alike.
  if (!tab || !["browser", "html", "image", "markdown"].includes(tab.kind)) return;
  if (!window.__TAURI_INTERNALS__) {
    showToast("Screenshots attach in the desktop app — use an @-mention to stage a workspace file here.", "info");
    return;
  }
  const root = selectedSession()?.project_root;
  if (!root) {
    showToast("This session has no workspace — screenshots can't be spooled.", "info");
    return;
  }
  try {
    const fullBase64 = await invoke("capture_app_viewport");
    const blob = await cropCanvasViewport(fullBase64);
    const bytesBase64 = await fileToBase64(
      new File([blob], `canvas-${tab.title || tab.id}.png`, { type: "image/png" }),
    );
    const path = await invoke("save_clipboard_attachment", {
      dir: `${root}/.oxagent/uploads`,
      filename: `canvas-${tab.title || tab.id}.png`,
      bytesBase64,
    });
    applyDroppedFiles([path]);
    showToast("Screenshot attached — add a note and send.", "good");
  } catch (error) {
    showToast(`Screenshot failed: ${esc(String(error?.message ?? error))}`, "error");
  }
}

export const clicks = {
  "select-canvas-tab"({ target }) {
    selectCanvasTab(target.dataset.tabId);
  },

  async "close-canvas-tab"({ target }) {
    const tabId = target.dataset.tabId;
    if (!tabId) return;
    const tab = state.canvas.tabs.find((candidate) => candidate.id === tabId);
    if (isPreviewTab(tab)) {
      // The preview tab is client-only: drop it locally, nothing to delete
      // server-side (a preview that was navigated already became a real tab).
      state.canvas.tabs = state.canvas.tabs.filter((candidate) => candidate.id !== tabId);
      if (state.canvas.activeTabId === tabId) {
        state.canvas.activeTabId = state.canvas.tabs.length
          ? state.canvas.tabs[state.canvas.tabs.length - 1].id
          : null;
      }
    } else {
      try {
        await closeCanvasTab(state.selectedSessionId, tabId);
      } catch (error) {
        showToast(`Couldn't close tab: ${esc(String(error?.message ?? error))}`, "error");
      }
      await loadCanvasTabs();
    }
    pruneCanvasContent(state.canvas.tabs.map((tab) => tab.id));
    requestRender();
  },

  "reload-canvas"() {
    loadCanvasTabs();
  },

  // Browser-tab reload / artifact refresh: a browser URL never confirmed
  // live re-enters the waiting probe (dead server → waiting card, not a
  // WebKit error page); a live URL or an artifact bumps the imperative
  // viewport's nonce so the pane rebuilds.
  "refresh-canvas-tab"({ target }) {
    const tabId = target.dataset.tabId;
    if (!tabId) return;
    const tab = state.canvas.tabs.find((t) => t.id === tabId);
    if (tab?.kind === "browser") {
      probeOrReloadCanvasTab(tabId);
      return;
    }
    reloadCanvasTab(tabId);
    requestRender();
  },

  // The address bar's back/forward: walk the per-tab URL history the panel
  // observed (operator navigates + agent pushes). A step that lands on a URL
  // nothing is serving re-enters the waiting probe, same as a reload.
  async "canvas-nav-back"({ target }) {
    await canvasNavStep(target.dataset.tabId, canvasNavBack);
  },

  async "canvas-nav-forward"({ target }) {
    await canvasNavStep(target.dataset.tabId, canvasNavForward);
  },

  // The waiting card's "Check again": restart the probe from an immediate
  // first tick instead of waiting out the interval.
  "canvas-wait-retry"() {
    retryCanvasWait();
  },

  // The float stub's return button (the float window's own close paths land
  // on the same state through the close hook).
  "return-panel-to-dock"() {
    returnSidePanelToDock();
  },

  // Screenshot→agent: capture the pane, crop, attach to the composer draft.
  "canvas-screenshot"() {
    screenshotActiveCanvasTab();
  },

  // Escape hatch: open the tab's URL in the operator's real browser
  // (scheme-gated http/https in the Tauri command).
  async "open-canvas-in-browser"({ target }) {
    const url = target.dataset.url || "";
    if (url.startsWith("reveal:")) {
      await revealCanvasPath(url.slice("reveal:".length));
      return;
    }
    try {
      await invoke("open_in_browser", { url });
    } catch (error) {
      showToast(`Couldn't open browser: ${esc(String(error?.message ?? error))}`, "error");
    }
  },

  "canvas-width"({ target }) {
    setCanvasViewportWidth(target.dataset.width);
  },

  // Transcript / file-card reveal bridge (pdf + generic file tabs).
  async "reveal-canvas-file"({ target }) {
    // data-path is URI-encoded by the renderer (content paths carry no
    // secrets, but slashes/escapes survive the attribute round-trip).
    const relative = decodeURIComponent(target.dataset.path || "");
    await revealCanvasPath(relative);
  },

  // Transcript affordance: re-open the tab a canvas tool call produced.
  "show-in-canvas"({ target }) {
    openCanvas(target.dataset.tabId || null);
  },

  // Files tab: open an HTML doc in the Canvas WITHOUT a model turn — the
  // operator push (tab stamped `source: operator`). openFileInCanvas owns
  // the disabled/failure toasts; this handler only forwards the path.
  async "show-file-in-canvas"({ target }) {
    const path = target.dataset.path;
    if (!path) return;
    await openFileInCanvas(path);
  },
};

/// The URL bar (browser tabs): navigate the ACTIVE tab in place. The tab id
/// comes from state (the toolbar form always belongs to the active tab);
/// on success the snapshot re-fetch paints the new URL everywhere, and the
/// viewport's reload nonce bumps only when the URL is already known-live —
/// an unproven URL is polling in the waiting card and rebuilds when it lands.
export const submits = {
  async "canvas-navigate"({ data }) {
    const tab = activeCanvasTab();
    if (!tab) return;
    const navigated = await navigateCanvasTab(tab.id, data?.url);
    if (!navigated) return;
    // A navigated preview was replaced by the durable tab the push made, so
    // the reload nonce targets whatever is active now.
    const active = activeCanvasTab();
    if (active && !canvasWaitingFor(active.id)) reloadCanvasTab(active.id);
    await loadCanvasTabs();
    requestRender();
  },
};
