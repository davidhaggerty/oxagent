// Canvas panel chrome — the Canvas TAB's content inside the side panel: the
// browser toolbar, the per-session tab strip, and the (empty) content
// placeholder. Pure HTML-string builder over the state singleton, diffed by
// morphdom like every other render module; the CONTENT itself is mounted
// after the patch by src/canvas.js into the fixed #panelViewportHost overlay
// (terminal pattern — an open iframe is never re-created — or re-inserted —
// by a repaint). The panel chrome around it (tab strip, launcher, float) is
// render/side-panel.js.

import { state, esc, canvasWaitingFor, canvasNavState } from "../state.js";
import { icon as svgIcon } from "../lib/icons.js";

export function canvasKindIcon(kind) {
  switch (kind) {
    case "browser": return svgIcon("globe");
    case "markdown": return svgIcon("file-md");
    case "image": return svgIcon("file-img");
    case "pdf": return svgIcon("file-text");
    case "html": return svgIcon("file-code");
    default: return svgIcon("file");
  }
}

/// Platform gate for the Screenshot affordance: the Tauri capture command
/// (WKWebView.takeSnapshot) is implemented on macOS; elsewhere the button is
/// hidden rather than erroring at click time.
export function viewportCaptureAvailable() {
  return typeof navigator !== "undefined" && /Mac/.test(navigator.userAgent || "");
}

function activeCanvasTabFromState() {
  return state.canvas.tabs.find((tab) => tab.id === state.canvas.activeTabId) || null;
}

/// Kinds whose live viewport the Screenshot affordance can crop: the capture
/// targets the pane rect, so anything that paints real content qualifies —
/// browser pages and rendered artifacts alike. pdf/file are metadata cards.
function viewportCaptureCapable(kind) {
  return kind === "browser" || kind === "html" || kind === "image" || kind === "markdown";
}

function canvasTabStripHtml() {
  const c = state.canvas;
  if (!c.tabs.length) return "";
  return `<div class="canvas-tabstrip" role="tablist" aria-label="Canvas tabs">${c.tabs.map((tab) => canvasTabButton(tab, tab.id === c.activeTabId)).join("")}</div>`;
}

/// The Canvas tab's content inside the side panel: the toolbar, the
/// per-session canvas tab strip, and the body (with the live-content
/// placeholder the overlay host positions over). The panel owns the chrome
/// around this (its own tab strip, launcher, float button).
export function canvasPanelBody() {
  const active = activeCanvasTabFromState();
  return `<div class="canvas-inner">
    ${canvasHeaderToolbar(active)}
    ${canvasTabStripHtml()}
    <div class="canvas-body">
      ${canvasBodyHtml(active)}
    </div>
  </div>`;
}

function canvasTabButton(tab, isActive) {
  return `<div class="canvas-tab${isActive ? " active" : ""}" role="tab" aria-selected="${isActive}">
    <button type="button" class="canvas-tab-btn" data-action="select-canvas-tab" data-tab-id="${esc(tab.id)}" title="${esc(tab.title)}">
      <span class="canvas-tab-icon">${canvasKindIcon(tab.kind)}</span>
      <span class="canvas-tab-title">${esc(tab.title)}</span>
    </button>
    <button type="button" class="icon canvas-tab-close" data-action="close-canvas-tab" data-tab-id="${esc(tab.id)}" aria-label="Close ${esc(tab.title)}" title="Close tab">×</button>
  </div>`;
}

/// Browser-chrome toolbar — one geometry for every tab kind: nav buttons +
/// reload on the left, an address-bar-styled field in the middle (editable
/// URL for browser tabs — navigates in place through the same URL policy as
/// the agent path; the document path, selectable, for artifacts), and the
/// pane escapes on the right (Screenshot→agent where capturable, external
/// open / file reveal). The reload re-probes a dead URL into the waiting
/// card instead of painting a WebKit error page.
function canvasHeaderToolbar(active) {
  if (!active) return "";
  const screenshot = viewportCaptureAvailable() && viewportCaptureCapable(active.kind)
    ? `<button type="button" class="icon" data-action="canvas-screenshot" data-tab-id="${esc(active.id)}" aria-label="Screenshot — attach the pane to the composer" title="Screenshot → attach to composer">${svgIcon("camera")}</button>`
    : "";
  if (active.kind === "browser") {
    const nav = canvasNavState(active.id);
    const waiting = canvasWaitingFor(active.id);
    return `<div class="canvas-meta canvas-browser-bar">
      <button type="button" class="icon" data-action="canvas-nav-back" data-tab-id="${esc(active.id)}" aria-label="Back" title="Back" ${nav.canBack ? "" : "disabled"}>${svgIcon("arrow-left")}</button>
      <button type="button" class="icon" data-action="canvas-nav-forward" data-tab-id="${esc(active.id)}" aria-label="Forward" title="Forward" ${nav.canForward ? "" : "disabled"}>${svgIcon("arrow-right")}</button>
      <button type="button" class="icon" data-action="refresh-canvas-tab" data-tab-id="${esc(active.id)}" aria-label="Reload" title="${waiting ? "Reload — re-check the server" : "Reload"}">${svgIcon("refresh")}</button>
      <form class="canvas-urlbar" data-form="canvas-navigate">
        <span class="canvas-urlbar-lock" aria-hidden="true">${svgIcon("lock")}</span>
        <input type="text" class="canvas-url-input" name="url" value="${esc(active.url || "")}" placeholder="http://localhost:3000" spellcheck="false" autocomplete="off" aria-label="Canvas URL" />
        <button type="submit" class="icon" aria-label="Go" title="Navigate">${svgIcon("arrow-right")}</button>
      </form>
      ${screenshot}
      <button type="button" class="icon" data-action="open-canvas-in-browser" data-url="${esc(active.url || "")}" aria-label="Open in browser" title="Open in browser">${svgIcon("external")}</button>
    </div>`;
  }
  return `<div class="canvas-meta canvas-browser-bar">
    <button type="button" class="icon" data-action="refresh-canvas-tab" data-tab-id="${esc(active.id)}" aria-label="Refresh" title="Refresh — re-read the document">${svgIcon("refresh")}</button>
    <input type="text" class="canvas-url-input canvas-url-input--static" value="${esc(active.content_path || active.title || "")}" aria-label="Document path" readonly title="${esc(active.content_path || active.title || "")}" />
    ${screenshot}
    <button type="button" class="icon" data-action="open-canvas-in-browser" data-url="reveal:${esc(active.content_path || "")}" aria-label="Reveal file" title="Reveal file">${svgIcon("external")}</button>
  </div>`;
}

function browserToolbar() {
  const width = state.canvas.viewportWidth;
  return `<div class="canvas-browser-toolbar">
    <div class="canvas-width-preset" role="group" aria-label="Viewport width">
      <button type="button" class="${width === "full" ? "active" : ""}" data-action="canvas-width" data-width="full" aria-pressed="${width === "full"}">Desktop</button>
      <button type="button" class="${width === "390" ? "active" : ""}" data-action="canvas-width" data-width="390" aria-pressed="${width === "390"}">390px</button>
    </div>
  </div>`;
}

/// The width-preset row — dock and float bodies share it. Kept as its own
/// block so the float body can skip it when nothing is active.
function canvasBodyHtml(active) {
  const c = state.canvas;
  if (c.loading && !c.tabs.length) {
    return `<div class="canvas-empty"><p><span class="spinner"></span> Loading canvas…</p></div>`;
  }
  if (c.error) {
    return `<div class="canvas-empty canvas-error-state"><p>${esc(c.error)}</p>
      <button type="button" data-action="reload-canvas">Retry</button></div>`;
  }
  if (!c.tabs.length) {
    return `<div class="canvas-empty"><p>No canvas tabs.</p>
      <p class="canvas-empty-sub">Opening the canvas starts a preview tab at your last URL (default <code>http://localhost:4173</code>) — it waits until a server answers. Ask the agent to show something too: a page (show_url), a document (show_html), or a workspace file (show_file).</p>
      <button type="button" data-action="reload-canvas">Reload tabs</button></div>`;
  }
  if (!active) {
    return `<div class="canvas-empty"><p>Select a tab.</p></div>`;
  }
  // Waiting for a server: the placeholder (and thus the iframe host) stays
  // absent until the probe answers, so a dead port never paints a WebKit
  // error page — the waiting card holds the pane.
  const wait = active.kind === "browser" ? canvasWaitingFor(active.id) : null;
  if (wait) {
    return canvasWaitingHtml(wait);
  }
  const browserBar = active.kind === "browser" ? browserToolbar() : "";
  return `${browserBar}<div class="canvas-viewport${active.kind === "browser" && c.viewportWidth === "390" ? " canvas-viewport--390" : ""}" data-panel-viewport="${esc(active.id)}"></div>`;
}

/// The waiting-for-server card: spinner, the URL being polled, and the two
/// escapes (re-probe now, open externally). The URL bar above stays live so
/// the operator can re-point while waiting.
function canvasWaitingHtml(wait) {
  return `<div class="canvas-waiting">
    <span class="spinner"></span>
    <p class="canvas-waiting-title">Waiting for a server at <code>${esc(wait.url)}</code>…</p>
    <p class="canvas-empty-sub">The page loads here the moment something answers. Ask the agent to start one — the project's dev server, or any static server bound to 127.0.0.1 on that port.</p>
    <div class="canvas-waiting-actions">
      <button type="button" data-action="canvas-wait-retry">Check again</button>
      <button type="button" class="ghost" data-action="open-canvas-in-browser" data-url="${esc(wait.url)}">Open in browser</button>
    </div>
  </div>`;
}

