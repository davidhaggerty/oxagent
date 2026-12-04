// Panel CONTENT viewport — fixed overlay host (the terminal pattern,
// hardened for iframes). The host div is created ONCE at <body> level and is
// NEVER re-parented afterwards: a browser discards an iframe's browsing
// context whenever the iframe is re-inserted into a document — even a
// same-document appendChild — so moving an iframe reloads it and would
// reset the live dev-server page the operator is watching. Instead every
// render re-POSITIONS the host exactly over the active tab's chrome
// placeholder ([data-panel-viewport], in the docked panel or in the float
// window), and each content node lives permanently inside the host; inactive
// ones are display:none. Tab switches, float detach/return, dock resize,
// and ordinary re-renders never re-insert a node — only a content revision
// (a pushed URL, a re-shown file, an explicit reload) rebuilds one.
//
// The host is keyed by panel-tab placeholder (the generic panel-viewport
// contract) while the node-building/hydration below stays canvas-specific —
// today's only live-content panel type is the Canvas; the terminal (§5.5 of
// the desktop-ui-refresh design) mounts the same way when it lands.
//
// Lifecycle:
//   syncPanelViewport(tab, sessionId)  — position the host over the
//                                        placeholder + show the active tab
//   hidePanelViewport()                — hide the host (nodes stay mounted)
//   reloadCanvasTab(tabId)             — force-rebuild one tab (browser refresh)
//   cropCanvasViewport(pngBase64)      — crop a viewport capture to the pane
//   disposeCanvasContent(ids)          — revoke blob URLs + drop nodes (tab close)
//   staleCanvasContentIds()            — every id holding content (prune support)

import { canvasArtifact, canvasArtifactDocumentUrl, getCanvasRawText } from "./api.js";
import { renderMarkdown } from "./lib/markdown.js";
import { base64ToBytes } from "./lib/base64.js";
import { icon } from "./lib/icons.js";

// tabId → { node, rev, blobUrl?: () => void }
const mounted = new Map();
// Per-tab reload nonce — a browser-tab refresh bumps it so the next sync
// rebuilds the iframe even though the URL (the usual rev) is unchanged.
const reloadNonces = new Map();

let host = null;

function contentRev(tab) {
  const nonce = reloadNonces.get(tab.id) || 0;
  if (tab.kind === "browser") return `${tab.url}|${nonce}`;
  // The token is part of the revision: a gateway restart mints fresh tickets,
  // and a document loaded from a stale one would 404 with nothing on screen
  // to say why. A new ticket rebuilds the iframe.
  return `${tab.content_path || ""}|${tab.artifact_token || ""}|${tab.updated_at || ""}|${nonce}`;
}

function buildNode(tab) {
  if (tab.kind === "browser") {
    const iframe = document.createElement("iframe");
    iframe.className = "canvas-frame canvas-frame--browser";
    iframe.src = tab.url || "about:blank";
    iframe.title = tab.title || "Browser";
    // Real page on its own origin (loopback): scripts/same-origin are the
    // framed site's own business; the policy gate happened at write time.
    iframe.setAttribute("referrerpolicy", "no-referrer");
    return iframe;
  }
  if (tab.kind === "html") {
    // Generated document, loaded from the artifact route as its own document
    // (`src`, set at hydration). The sandbox stays on: without
    // allow-same-origin the document runs on an opaque origin, so it can
    // never reach the gateway origin's storage — where the paired-phone web
    // UI keeps the gateway token.
    const iframe = document.createElement("iframe");
    iframe.className = "canvas-frame canvas-frame--artifact";
    iframe.setAttribute("sandbox", "allow-scripts");
    iframe.setAttribute("referrerpolicy", "no-referrer");
    iframe.title = tab.title || "Document";
    iframe.dataset.pending = "true";
    return iframe;
  }
  if (tab.kind === "image") {
    const img = document.createElement("img");
    img.className = "canvas-image";
    img.alt = tab.title || "Canvas image";
    img.dataset.pending = "true";
    return img;
  }
  if (tab.kind === "markdown") {
    const doc = document.createElement("div");
    doc.className = "canvas-doc";
    doc.dataset.pending = "true";
    return doc;
  }
  // pdf / file — no in-app render in v1 (honest scope): a metadata card with
  // the reveal escape hatch. The bytes stay fetchable via the raw route for
  // future embed work.
  const card = document.createElement("div");
  card.className = "canvas-file-card";
  card.innerHTML = `
    <div class="canvas-file-icon">${icon(tab.kind === "pdf" ? "file-text" : "file")}</div>
    <div class="canvas-file-name"></div>
    <div class="canvas-file-hint">${tab.kind === "pdf"
      ? "PDF renders externally in v1 — in-app embed is under evaluation."
      : "No in-app renderer for this file type."}</div>
    <button type="button" class="ghost" data-action="reveal-canvas-file" data-path="${encodeURIComponent(tab.content_path || "")}">Reveal file</button>`;
  card.querySelector(".canvas-file-name").textContent = tab.title || "File";
  return card;
}

/// Fill the async content of a built node (html body / image bytes /
/// markdown text). Returns a blob-URL revoker for image tabs. Never touches
/// browser tabs (self-contained iframe) or the metadata cards.
async function hydrateNode(tab, sessionId, node, setBlobRevoker) {
  if (tab.kind === "html") {
    const url = canvasArtifactDocumentUrl(sessionId, tab);
    if (!url) {
      // No ticket to load with — the snapshot this tab came from predates the
      // load path, or the gateway restarted under it. Surface it instead of
      // framing a URL that cannot serve.
      throw new Error("no artifact ticket for this tab — reopen the Canvas panel to refresh it");
    }
    node.src = url;
    delete node.dataset.pending;
    return;
  }
  if (tab.kind === "image") {
    const artifact = await canvasArtifact(sessionId, tab.id);
    const bytes = base64ToBytes(artifact.data_base64);
    const blob = new Blob([bytes], { type: artifact.mime || "image/png" });
    const url = URL.createObjectURL(blob);
    setBlobRevoker(() => URL.revokeObjectURL(url));
    node.src = url;
    delete node.dataset.pending;
    return;
  }
  if (tab.kind === "markdown") {
    const text = await getCanvasRawText(sessionId, tab.id);
    node.innerHTML = renderMarkdown(text, { cache: false });
    delete node.dataset.pending;
  }
}

function ensureHost() {
  if (host) return host;
  host = document.createElement("div");
  host.id = "panelViewportHost";
  host.className = "canvas-viewport panel-viewport-host";
  document.body.appendChild(host);
  // Track geometry changes of whatever pane hosts the placeholder: dock
  // resize drags, window resizes, width-preset flips. Scroll (capture) and
  // resize cover the rest; every render repositions anyway.
  if (typeof ResizeObserver !== "undefined") {
    new ResizeObserver(() => positionCanvasHost()).observe(document.body);
  }
  window.addEventListener("resize", positionCanvasHost);
  window.addEventListener("scroll", positionCanvasHost, true);
  return host;
}

function positionCanvasHost() {
  if (!host || host.style.display === "none") return;
  const placeholder = document.querySelector("[data-panel-viewport]");
  if (!placeholder) {
    hidePanelViewport();
    return;
  }
  const rect = placeholder.getBoundingClientRect();
  const width = Math.max(0, Math.round(rect.width));
  const height = Math.max(0, Math.round(rect.height));
  Object.assign(host.style, {
    display: "flex",
    left: `${Math.round(rect.left)}px`,
    top: `${Math.round(rect.top)}px`,
    width: `${width}px`,
    height: `${height}px`,
  });
  // Layer parity: one level above whatever pane hosts the placeholder —
  // dock panes sit ≈40, the float window ≈81+n (raise counter); modals at
  // 9999 stay above everything.
  const floatWindow = placeholder.closest?.(".float-window")
    || document.getElementById("floatWindow-canvas");
  const layer = floatWindow ? parseFloat(getComputedStyle(floatWindow).zIndex) : NaN;
  host.style.zIndex = Number.isFinite(layer) ? String(layer + 1) : "90";
}

export function syncPanelViewport(tab, sessionId) {
  if (!tab) {
    hidePanelViewport();
    return;
  }
  const placeholder = document.querySelector("[data-panel-viewport]");
  if (!placeholder || placeholder.dataset.panelViewport !== tab.id) {
    // Stale chrome or a transient empty state (loading/error/no tabs):
    // hide, keep nodes mounted for when the chrome returns.
    hidePanelViewport();
    return;
  }
  const root = ensureHost();
  const rev = contentRev(tab);
  let entry = mounted.get(tab.id);
  if (!entry || entry.rev !== rev) {
    // Rebuild: new content, a new tab, or an explicit reload nonce. The old
    // blob (if any) goes first; the old node leaves the host and the fresh
    // one is inserted exactly once — a rebuild is the one intended reload.
    entry?.blobUrl?.();
    entry?.node?.remove?.();
    const node = buildNode(tab);
    entry = { node, rev, blobUrl: null };
    mounted.set(tab.id, entry);
    if (tab.kind === "html" || tab.kind === "image" || tab.kind === "markdown") {
      hydrateNode(tab, sessionId, node, (revoke) => {
        entry.blobUrl = revoke;
      }).catch((error) => {
        node.innerHTML = "";
        const err = document.createElement("div");
        err.className = "canvas-error";
        err.textContent = `Couldn't load canvas content: ${error?.message ?? error}`;
        node.appendChild(err);
      });
    }
  }
  if (entry.node.parentNode !== root) root.appendChild(entry.node);
  for (const [id, e] of mounted) {
    e.node.style.display = id === tab.id ? "" : "none";
  }
  // Mirror the width preset onto the host (the placeholder carries the same
  // class for its own layout; the host renders the actual content).
  const active = tab.kind === "browser"
    && placeholder.classList.contains("canvas-viewport--390");
  host.classList.toggle("canvas-viewport--390", Boolean(active));
  // Un-hide before positioning — background repositions (scroll/resize)
  // early-return while hidden, but an explicit sync is the un-hide path.
  host.style.display = "flex";
  positionCanvasHost();
}

/// Hide the overlay (panel closed, the active panel tab switched, or the
/// chrome shows a state with no placeholder). Mounted content survives.
export function hidePanelViewport() {
  if (host) host.style.display = "none";
}

/// Operator refresh on a browser tab: bump the nonce so the next sync
/// rebuilds the iframe (the one intentional reload).
export function reloadCanvasTab(tabId) {
  reloadNonces.set(tabId, (reloadNonces.get(tabId) || 0) + 1);
}

/// Crop a full-viewport capture (the Tauri `capture_app_viewport` payload,
/// base64 PNG) down to the canvas pane's rect — the Screenshot→agent first
/// half; the caller spools the resulting blob through the attachment path.
export async function cropCanvasViewport(fullPngBase64) {
  const placeholder = document.querySelector("[data-panel-viewport]");
  if (!placeholder) throw new Error("the canvas pane is not visible");
  const rect = placeholder.getBoundingClientRect();
  const dpr = window.devicePixelRatio || 1;
  const image = new Image();
  await new Promise((resolve, reject) => {
    image.onload = resolve;
    image.onerror = () => reject(new Error("screenshot decode failed"));
    image.src = `data:image/png;base64,${fullPngBase64}`;
  });
  const canvas = document.createElement("canvas");
  canvas.width = Math.max(1, Math.round(rect.width * dpr));
  canvas.height = Math.max(1, Math.round(rect.height * dpr));
  const ctx = canvas.getContext("2d");
  if (!ctx) throw new Error("canvas 2d context unavailable");
  ctx.drawImage(
    image,
    Math.round(rect.left * dpr),
    Math.round(rect.top * dpr),
    Math.round(rect.width * dpr),
    Math.round(rect.height * dpr),
    0,
    0,
    canvas.width,
    canvas.height,
  );
  return await new Promise((resolve, reject) => {
    canvas.toBlob((blob) => (blob ? resolve(blob) : reject(new Error("screenshot encode failed"))), "image/png");
  });
}

/// Drop content for closed tabs: revoke blob URLs, drop the node references.
export function disposeCanvasContent(ids) {
  for (const id of ids) {
    const entry = mounted.get(id);
    if (!entry) continue;
    entry.blobUrl?.();
    entry.node?.remove?.();
    mounted.delete(id);
    reloadNonces.delete(id);
  }
}

export function staleCanvasContentIds() {
  return [...mounted.keys()];
}
