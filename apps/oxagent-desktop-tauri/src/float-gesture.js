// Floating-window drag + resize gestures: the pointer wiring behind the float
// window chrome's title bar (data-float-drag) and corner grip
// (data-float-resize), shared by every floating surface (Command Center,
// Context, Swarm activity). The chrome template lives in render/float-window.js
// and the geometry state in state/float.js; this module owns the live gesture.
//
// A move applies a compositor-only `transform: translate3d` instead of writing
// left/top per pointermove — pointer events fire above frame rate and a
// left/top write each re-lays-out the window's whole (row-heavy) subtree, which
// read as a laggy drag. The .float-window--dragging class promotes the window
// to its own compositor layer for the gesture's duration; the settled geometry
// is folded back into left/top + state on release. Resizes still write
// width/height (content must reflow) but are coalesced to one write per frame.
//
// Renders are deferred for the gesture's lifetime (beginFloatGesture /
// endFloatGesture in state/render-scheduling.js): a background poll render
// mid-drag would re-patch the window's style attribute from the still-old
// state geometry and snap it back under the pointer. The deferred render
// flushes on release, after the settled geometry is committed.

import { state } from "./state.js";
import { floatWindowConfig, setFloatWindowGeometry, raiseFloatWindow } from "./state/float.js";
import { beginFloatGesture, endFloatGesture } from "./state/render-scheduling.js";
import { SHEET_VIEWPORT_MAX, isSheetViewport } from "./viewport.js";

// Re-exported so existing callers/tests keep their import path; the constant
// itself lives in viewport.js (import-free) so state/api modules can share it
// without an import cycle.
export { SHEET_VIEWPORT_MAX, isSheetViewport };

// Keep a window this many px inside the viewport — while dragging (below) and
// when persisted geometry restores after a display change (the chrome template
// clamps with the same contract, render/float-window.js).
export const VIEWPORT_GUTTER = 8;

// A vertical swipe past this many px dismisses a sheet (the close path runs —
// hooks included — via the window's own close button). Below it the sheet
// springs back. A deliberate iOS-sheet distance: short enough to reach with a
// thumb arc, long enough that a scroll that STARTS on the bar never dismisses.
export const SHEET_DISMISS_THRESHOLD = 96;

let wired = false;

export function initFloatGesture() {
  if (wired) return;
  wired = true;

  document.addEventListener("pointerdown", (event) => {
    const dragHandle = event.target.closest("[data-float-drag]");
    const resizeHandle = event.target.closest("[data-float-resize]");
    if (!dragHandle && !resizeHandle) return;
    // Ignore pointerdowns on the window's own header buttons (pin/close) — they
    // are interactive, not drag surface.
    if (event.target.closest("button")) return;

    const win = dragHandle?.closest(".float-window") || resizeHandle?.closest(".float-window");
    if (!win) return;

    // A sheet is fitted to the viewport: there is nowhere to drag it to and
    // nothing to resize, and committing either would overwrite the desktop
    // arrangement this browser persists. Raising still works — two sheets can
    // be open at once, and the one touched floats above its siblings. What a
    // sheet DOES offer is the iOS dismissal: a vertical pull on the bar drags
    // the sheet down (compositor-only transform, paints deferred like a drag)
    // and past the threshold runs the window's own close button — hooks,
    // poll teardown, and persistence included, because the gesture drives the
    // same path a tap would. A minimized capsule has a close-independent bar
    // (the expand toggle), so it only raises.
    if (isSheetViewport()) {
      if (win.dataset.floatWindow) raiseFloatWindow(win.dataset.floatWindow);
      if (state.floatWindows[win.dataset.floatWindow]?.minimized === true) return;
      const closeButton = win.querySelector('[data-action="float-window-close"]');
      if (!closeButton) return;
      event.preventDefault();
      const startY = event.clientY;
      let lastY = startY;
      let frame = 0;
      let cancelled = false;
      beginFloatGesture();
      const onSheetMove = (e) => {
        lastY = e.clientY;
        if (frame) return;
        frame = requestAnimationFrame(() => {
          frame = 0;
          // Rubber-band above the start: pulling UP does nothing, pulling
          // down tracks the finger 1:1.
          win.style.transform = `translateY(${Math.max(0, lastY - startY)}px)`;
        });
      };
      const onSheetEnd = () => {
        win.removeEventListener("pointermove", onSheetMove);
        win.removeEventListener("pointerup", onSheetEnd);
        win.removeEventListener("pointercancel", onSheetCancel);
        if (frame) cancelAnimationFrame(frame);
        frame = 0;
        win.style.transform = "";
        endFloatGesture();
        // Past the threshold (and never on a system-cancelled gesture), the
        // close button's own action runs — the delegated handler resolves it
        // exactly as a tap would.
        if (!cancelled && lastY - startY > SHEET_DISMISS_THRESHOLD) closeButton.click();
      };
      const onSheetCancel = () => {
        cancelled = true;
        onSheetEnd();
      };
      win.addEventListener("pointermove", onSheetMove);
      win.addEventListener("pointerup", onSheetEnd);
      win.addEventListener("pointercancel", onSheetCancel);
      return;
    }

    event.preventDefault();

    const id = win.dataset.floatWindow;
    const startX = event.clientX;
    const startY = event.clientY;
    const rect = win.getBoundingClientRect();
    const startLeft = rect.left;
    const startTop = rect.top;
    const startW = rect.width;
    const startH = rect.height;
    // Viewport bounds are cached at gesture start — reading them per move can
    // force layout, which is exactly what the transform path avoids.
    const viewportW = window.innerWidth;
    const viewportH = window.innerHeight;
    // Clamp values so the window can't be dragged fully off-screen or resized
    // below its compact minimum.
    const { minW: MIN_W, minH: MIN_H } = floatWindowConfig(id);
    // Which axes this grip drives: the corner moves both, an edge grip moves
    // one. An axis the grip does not own is held at its start value, so
    // dragging the right edge never also resizes the height.
    const dir = resizeHandle?.dataset.floatResizeDir || "se";
    const resizesWidth = dir.includes("e");
    const resizesHeight = dir.includes("s");
    // Settled geometry produced by the live gesture, committed to state on
    // release (declared here so onMove and onUp close over the same slots).
    let dragTarget = null;
    let resizeTarget = null;
    // rAF coalescing: at most one geometry write per frame; the latest pointer
    // wins. onUp flushes the pending values synchronously so the commit never
    // waits on a frame.
    let frame = 0;
    let pendingDx = 0;
    let pendingDy = 0;
    let moved = false;

    const applyDragFrame = () => {
      frame = 0;
      const left = Math.round(Math.min(
        Math.max(VIEWPORT_GUTTER, startLeft + pendingDx),
        viewportW - startW - VIEWPORT_GUTTER,
      ));
      const top = Math.round(Math.min(
        Math.max(VIEWPORT_GUTTER, startTop + pendingDy),
        viewportH - startH - VIEWPORT_GUTTER,
      ));
      win.style.transform = `translate3d(${left - startLeft}px, ${top - startTop}px, 0)`;
      dragTarget = { left, top, w: startW, h: startH };
    };
    const applyResizeFrame = () => {
      frame = 0;
      const w = resizesWidth ? Math.round(Math.max(MIN_W, startW + pendingDx)) : startW;
      const h = resizesHeight ? Math.round(Math.max(MIN_H, startH + pendingDy)) : startH;
      win.style.width = `${w}px`;
      win.style.height = `${h}px`;
      resizeTarget = { left: startLeft, top: startTop, w, h };
    };

    beginFloatGesture();
    win.classList.add("float-window--dragging");

    const onMove = (e) => {
      pendingDx = e.clientX - startX;
      pendingDy = e.clientY - startY;
      moved = true;
      if (!frame) {
        frame = requestAnimationFrame(dragHandle ? applyDragFrame : applyResizeFrame);
      }
    };
    const onUp = () => {
      win.removeEventListener("pointermove", onMove);
      win.removeEventListener("pointerup", onUp);
      win.removeEventListener("pointercancel", onUp);
      if (frame) cancelAnimationFrame(frame);
      frame = 0;
      // Flush the latest pending deltas synchronously (idempotent — recomputes
      // from pendingDx/Dy). A no-move click skips this so the first-open CSS
      // anchor isn't frozen into explicit geometry.
      if (moved) {
        if (dragHandle) applyDragFrame();
        else applyResizeFrame();
      }
      const target = dragTarget || resizeTarget;
      dragTarget = null;
      resizeTarget = null;
      if (dragHandle) {
        // Settle: fold the live transform into left/top and clear it, so the
        // painted position and the committed state geometry agree exactly when
        // the deferred render re-patches the style attribute.
        if (target) {
          win.style.left = `${target.left}px`;
          win.style.top = `${target.top}px`;
        }
        win.style.removeProperty("transform");
      }
      win.classList.remove("float-window--dragging");
      endFloatGesture();
      if (target && id) {
        // A minimized window is a capsule: commit position only — the live
        // rect is the capsule's own box, and committing its w/h would
        // overwrite the persisted expanded size the next expand restores.
        if (state.floatWindows[id]?.minimized === true) {
          setFloatWindowGeometry(id, { x: target.left, y: target.top });
        } else {
          setFloatWindowGeometry(id, { x: target.left, y: target.top, w: target.w, h: target.h });
        }
      }
      // Touching a window raises it — also for a bar click that never moved.
      if (id) raiseFloatWindow(id);
    };
    // Pointer capture keeps the drag tracking outside the window; the guard
    // keeps the same code path runnable where capture is unavailable (tests)
    // or throws (released mid-press).
    try { win.setPointerCapture?.(event.pointerId); } catch { /* already released */ }
    win.addEventListener("pointermove", onMove);
    win.addEventListener("pointerup", onUp);
    win.addEventListener("pointercancel", onUp);
  });
}
