// Resizable docked panels: the thread sidebar and the inspector pane drag-resize
// through edge handles (the terminal panel has its own row handle in actions.js;
// floating windows resize via their corner handles in state/float.js). The
// widths live in CSS vars (--sidebar-w / --inspector-w) consumed by the
// .app-shell grid templates in styles.css, are clamped per panel, and persist
// to localStorage so a chosen arrangement survives reloads — same contract as
// the terminal height (oxagent.terminalH).
//
// Handles are real separators (role="separator", focusable): arrow keys resize
// in 24px steps, Home or a double-click resets to the layout default. During a
// drag the html element gains .panel-resizing, which kills the shell's
// grid-template transition so the pane tracks the pointer 1:1 (every var
// update would otherwise restart a 0.22s transition and lag behind the drag).

/* ─── Panel config ─── */

export const PANEL_RESIZE_STEP = 24;

// viewportFraction must stay in sync with the vw caps styles.css bakes into
// the grid templates (34vw / 42vw) — the JS clamp is the primary bound during
// a drag; the CSS min() is the safety net for a restored width on a smaller
// window than it was saved on.
export const RESIZABLE_PANELS = {
  sidebar: {
    varName: "--sidebar-w",
    storageKey: "oxagent.sidebarW",
    defaultWidth: 300,
    min: 220,
    max: 460,
    viewportFraction: 0.34,
    // The handle sits on the pane's right edge: dragging right grows it.
    edge: "right",
    label: "Resize sidebar pane",
  },
  sidepanel: {
    varName: "--inspector-w",
    // Renamed from oxagent.inspectorW with the side panel (the width is the
    // pane's, whatever opens in it); restorePanelWidths migrates the old key
    // once on boot.
    storageKey: "oxagent.sidePanelW",
    legacyKey: "oxagent.inspectorW",
    defaultWidth: 480,
    min: 320,
    max: 720,
    viewportFraction: 0.42,
    // The handle sits on the pane's left edge: dragging left grows it.
    edge: "left",
    label: "Resize side panel",
  },
};

export function panelConfig(kind) {
  return RESIZABLE_PANELS[kind] || null;
}

/* ─── Width math (pure) ─── */

// Clamp a candidate width into [min, min(max, viewportFraction × viewport)].
// An unknown/non-finite viewport falls back to the static [min, max] range.
export function clampPanelWidth(kind, px, viewportWidth) {
  const cfg = panelConfig(kind);
  if (!cfg) return null;
  const value = Number(px);
  if (!Number.isFinite(value)) return cfg.defaultWidth;
  const ceiling = Number.isFinite(viewportWidth)
    ? Math.min(cfg.max, cfg.viewportFraction * viewportWidth)
    : cfg.max;
  return Math.round(Math.max(cfg.min, Math.min(ceiling, value)));
}

/* ─── Var + persistence ─── */

// The currently applied width: the inline CSS var when the user has resized,
// else the layout default. Reads the inline style (set here), not computed
// styles, so it works without the stylesheet (tests, first paint).
export function panelWidth(kind) {
  const cfg = panelConfig(kind);
  if (!cfg) return null;
  const raw = document.documentElement.style.getPropertyValue(cfg.varName).trim();
  const px = /^-?\d+(\.\d+)?px$/.test(raw) ? parseFloat(raw) : NaN;
  return Number.isFinite(px) ? Math.round(px) : cfg.defaultWidth;
}

// Apply a (clamped) width. Returns the applied px.
export function applyPanelWidth(kind, px) {
  const cfg = panelConfig(kind);
  if (!cfg) return null;
  const clamped = clampPanelWidth(kind, px, window.innerWidth);
  document.documentElement.style.setProperty(cfg.varName, `${clamped}px`);
  return clamped;
}

export function persistPanelWidth(kind) {
  const cfg = panelConfig(kind);
  if (!cfg) return;
  localStorage.setItem(cfg.storageKey, `${panelWidth(kind)}px`);
}

// Drop the custom width — the pane falls back to the layout default.
export function resetPanelWidth(kind) {
  const cfg = panelConfig(kind);
  if (!cfg) return;
  document.documentElement.style.removeProperty(cfg.varName);
  localStorage.removeItem(cfg.storageKey);
}

// Restore persisted widths at boot. A stored value is re-clamped against the
// current window so a width saved on a large display can't crush the center
// pane on a smaller one; anything malformed is dropped.
export function restorePanelWidths() {
  for (const kind of Object.keys(RESIZABLE_PANELS)) {
    const cfg = RESIZABLE_PANELS[kind];
    let raw = localStorage.getItem(cfg.storageKey);
    // One-time migration: a width saved under a panel's old key carries over
    // (and is rewritten under the new key on the next persist).
    if (raw == null && cfg.legacyKey) raw = localStorage.getItem(cfg.legacyKey);
    if (!/^-?\d+(\.\d+)?px$/.test(String(raw))) continue;
    applyPanelWidth(kind, parseFloat(raw));
  }
}

/* ─── Handle markup ─── */

// The separator handle the pane templates embed at their resizing edge.
// aria-valuenow reflects the applied width at render time; the wiring below
// keeps it fresh through drags and keyboard steps.
export function panelResizeHandle(kind) {
  const cfg = panelConfig(kind);
  if (!cfg) return "";
  return `<div class="panel-resize-handle panel-resize-handle--${kind}" data-action="${kind}-resize" role="separator" aria-orientation="vertical" tabindex="0" aria-label="${cfg.label}" aria-valuemin="${cfg.min}" aria-valuemax="${cfg.max}" aria-valuenow="${panelWidth(kind)}"></div>`;
}

function syncHandleAria(handle, kind) {
  const cfg = panelConfig(kind);
  if (!handle || !cfg) return;
  handle.setAttribute("aria-valuenow", String(panelWidth(kind)));
}

/* ─── Wiring (pointer drag + keyboard + double-click reset) ─── */

function kindForHandle(element) {
  const action = element?.dataset?.action || "";
  if (action === "sidebar-resize") return "sidebar";
  if (action === "sidepanel-resize") return "sidepanel";
  return null;
}

// Width implied by a pointer position against the pane the handle lives in.
// The handle is a direct child of the pane element, so parentElement is the
// pane — no assumptions about the other grid columns' widths.
function widthAtPointer(kind, handle, clientX) {
  const pane = handle.parentElement;
  if (!pane || typeof pane.getBoundingClientRect !== "function") return null;
  const rect = pane.getBoundingClientRect();
  const cfg = panelConfig(kind);
  const width = cfg?.edge === "left" ? rect.right - clientX : clientX - rect.left;
  return Number.isFinite(width) ? width : null;
}

let wired = false;
export function initPanelResize() {
  if (wired) return;
  wired = true;
  restorePanelWidths();

  // Drag: bound once on pointerdown (delegated — the handles are re-rendered
  // by morphdom). Pointer capture keeps the drag tracking outside the handle;
  // the guard keeps the same code path runnable where capture is unavailable.
  document.addEventListener("pointerdown", (event) => {
    const handle = event.target?.closest?.("[data-action='sidebar-resize'], [data-action='sidepanel-resize']");
    const kind = kindForHandle(handle);
    if (!kind) return;
    event.preventDefault();
    if (typeof handle.setPointerCapture === "function") {
      try { handle.setPointerCapture(event.pointerId); } catch { /* released mid-press */ }
    }
    const root = document.documentElement;
    root.classList.add("panel-resizing", "panel-resizing-col");
    const onMove = (e) => {
      const width = widthAtPointer(kind, handle, e.clientX);
      if (width !== null) {
        applyPanelWidth(kind, width);
        syncHandleAria(handle, kind);
      }
    };
    const onUp = () => {
      handle.removeEventListener("pointermove", onMove);
      handle.removeEventListener("pointerup", onUp);
      handle.removeEventListener("pointercancel", onUp);
      root.classList.remove("panel-resizing", "panel-resizing-col");
      persistPanelWidth(kind);
    };
    handle.addEventListener("pointermove", onMove);
    handle.addEventListener("pointerup", onUp);
    handle.addEventListener("pointercancel", onUp);
  });

  // Keyboard: separators are focusable — arrow keys step the width, Home
  // resets to the layout default. The grow direction follows the handle's
  // edge so the arrow that visually moves the divider is the one that grows
  // the pane (sidebar: → grows; inspector: ← grows).
  document.addEventListener("keydown", (event) => {
    const handle = event.target?.closest?.("[data-action='sidebar-resize'], [data-action='sidepanel-resize']");
    const kind = kindForHandle(handle);
    if (!kind) return;
    const cfg = panelConfig(kind);
    if (event.key === "Home") {
      event.preventDefault();
      resetPanelWidth(kind);
      syncHandleAria(handle, kind);
      return;
    }
    if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
    event.preventDefault();
    const growRight = event.key === "ArrowRight";
    const growsRightward = cfg.edge === "right";
    const delta = (growRight === growsRightward ? 1 : -1) * PANEL_RESIZE_STEP;
    applyPanelWidth(kind, panelWidth(kind) + delta);
    syncHandleAria(handle, kind);
    persistPanelWidth(kind);
  });

  // Double-click a handle to snap the pane back to its default width.
  document.addEventListener("dblclick", (event) => {
    const handle = event.target?.closest?.("[data-action='sidebar-resize'], [data-action='sidepanel-resize']");
    const kind = kindForHandle(handle);
    if (!kind) return;
    resetPanelWidth(kind);
    syncHandleAria(handle, kind);
  });
}
