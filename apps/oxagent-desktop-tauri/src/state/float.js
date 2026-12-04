// Floating-window state: the registry-backed open/pin/geometry lifecycle shared
// by every non-modal overlay surface (Command Center, Context). A floating
// window is a "model window" — draggable by its title bar, resizable from a
// corner grip, pinnable so it stays overlayed (out of focus) while the operator
// works elsewhere; unpinned, an outside click dismisses it. The chrome template
// lives in render/float-window.js and the pointer/gesture wiring in
// actions.js + actions/float-windows.js; this module owns the state + the
// persistence so every surface behaves identically.
//
// Per-window slots live in `state.floatWindows[id]` (shape in state/core.js).
// Only pin + geometry persist (`oxagent.floatWindow.<id>`); the open flag never
// does, so no window re-covers work on boot.

import { state } from "./core.js";
import { requestRender } from "./render-scheduling.js";

// Presentation config per window id — where the window anchors on first open
// (before any geometry is persisted; CSS side strings so the chrome template
// can splice them straight into the style attribute) and how small it may be
// resized. State defaults (initial size) live in state/core.js next to the
// state shape; this map is the render/action-side contract.
export const FLOAT_WINDOW_CONFIG = {
  command: { anchor: { x: "right:24px", y: "top:24px" }, minW: 360, minH: 280 },
  context: { anchor: { x: "right:24px", y: "bottom:96px" }, minW: 280, minH: 220 },
  // The expanded swarm activity (waves, child cards, wave channel). Floating
  // keeps it from growing the banner's grid row past the transcript and
  // pushing the composer out of the workspace (§6 UI-1).
  swarm: { anchor: { x: "right:24px", y: "top:24px" }, minW: 380, minH: 300 },
  // The detached Canvas (browser panes, generated documents). Sized for a
  // usable dev-server viewport by default; the placeholder geometry rides
  // inside, so drags/resizes reposition the overlay host on every render.
  canvas: { anchor: { x: "right:24px", y: "top:24px" }, minW: 420, minH: 320 },
  // The Progress HUD (the live todo checklist). Anchored BELOW the Command
  // Center's slot so the two top-right windows don't stack blind; sized to
  // read as a checklist card, not a pane.
  progress: { anchor: { x: "right:24px", y: "top:64px" }, minW: 300, minH: 200 },
};

export function floatWindowConfig(id) {
  return FLOAT_WINDOW_CONFIG[id] || { anchor: { x: "right:24px", y: "top:24px" }, minW: 320, minH: 240 };
}

const storageKey = (id) => `oxagent.floatWindow.${id}`;

/// Persist the window's pin + minimized flag + geometry (position, size)
/// without the `open` flag — every floating window starts closed on boot.
export function persistFloatWindow(id) {
  const w = state.floatWindows[id];
  if (!w) return;
  localStorage.setItem(storageKey(id), JSON.stringify({
    pinned: w.pinned,
    minimized: w.minimized === true,
    x: w.x,
    y: w.y,
    w: w.w,
    h: w.h,
  }));
}

/// Open the window. Rendering only — surfaces with open side effects (polls,
/// fetches) layer those on top via their own open paths; closing always runs
/// the registered close hook (actions/float-windows.js). An open also clears a
/// persisted `minimized` flag (and persists the clear): every opener promises
/// the full window, so a collapse the operator chose for a previous look can
/// never downgrade a later open to the header-only capsule.
export function openFloatWindow(id) {
  const w = state.floatWindows[id];
  if (!w) return;
  w.open = true;
  if (w.minimized === true) {
    w.minimized = false;
    persistFloatWindow(id);
  }
  requestRender();
}

/// Close the window (no side effects — see closeFloatWindowSurface for the
/// hook-running variant used by every operator path).
export function closeFloatWindow(id) {
  const w = state.floatWindows[id];
  if (!w) return;
  w.open = false;
  requestRender();
}

export function toggleFloatWindow(id) {
  if (state.floatWindows[id]?.open) closeFloatWindow(id);
  else openFloatWindow(id);
}

/// Toggle the pin flag and persist. Pinned ⇒ an outside click won't dismiss;
/// the window stays overlayed while the user works elsewhere.
export function toggleFloatWindowPin(id) {
  const w = state.floatWindows[id];
  if (!w) return;
  w.pinned = !w.pinned;
  persistFloatWindow(id);
  requestRender();
}

/// Toggle the minimized flag (header-only collapse) and persist. Only
/// windows whose chrome opts into the minimize button reach this.
export function toggleFloatWindowMinimized(id) {
  const w = state.floatWindows[id];
  if (!w) return;
  w.minimized = w.minimized !== true;
  persistFloatWindow(id);
  requestRender();
}

/// Apply settled geometry (from the imperative drag/resize commit) and
/// persist. Partial patches apply only the provided axes.
export function setFloatWindowGeometry(id, patchObj) {
  const w = state.floatWindows[id];
  if (!w) return;
  if (patchObj.x != null) w.x = patchObj.x;
  if (patchObj.y != null) w.y = patchObj.y;
  if (patchObj.w != null) w.w = patchObj.w;
  if (patchObj.h != null) w.h = patchObj.h;
  persistFloatWindow(id);
}

// Stacking: a monotonically increasing raise counter. Clicking/pressing inside
// a window assigns it the current top of the counter so the most recently
// touched window renders above its siblings (base offset in the CSS).
let raiseCounter = 0;

/// Raise a window to the top of the float stack (pointerdown inside it).
export function raiseFloatWindow(id) {
  const w = state.floatWindows[id];
  if (!w || !w.open) return;
  w.z = ++raiseCounter;
  requestRender();
}

/// The topmost open, unpinned window id — the one Escape peels first. `null`
/// when every open window is pinned (Escape then falls through to the rest of
/// its chain). Ties (windows never raised since open, z = 0) resolve in
/// registry order, the same order the host renders them in.
export function topmostUnpinnedFloatWindow() {
  let top = null;
  for (const id of Object.keys(state.floatWindows)) {
    const w = state.floatWindows[id];
    if (!w.open || w.pinned) continue;
    if (!top || (w.z ?? 0) >= (state.floatWindows[top].z ?? 0)) top = id;
  }
  return top;
}

/// Every open, unpinned window id — the outside-click dismissal set.
export function unpinnedFloatWindows() {
  return Object.keys(state.floatWindows).filter((id) => {
    const w = state.floatWindows[id];
    return w.open && !w.pinned;
  });
}

export function anyFloatWindowOpen() {
  return Object.values(state.floatWindows).some((w) => w.open);
}
