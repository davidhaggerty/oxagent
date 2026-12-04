// Floating-window chrome — the generic "model window" template every non-modal
// overlay surface (Command Center, Context) wraps its body in. A floating
// window overlays whichever tab is active (rendered at <body> level by
// renderFloatWindows in main.js, so no pane can clip it), can be dragged by its
// title bar, resized by its corner handle, and pinned so it stays overlayed —
// out of focus — while the operator works elsewhere. Unless pinned, it
// dismisses on an outside click.
//
// This module is purely the chrome: title bar (drag surface), pin + close
// buttons, the body slot, and the resize grip. The geometry comes from
// state.floatWindows[id] (mutators in state/float.js) and the pointer wiring
// lives in actions.js; surfaces supply their own body content.

import { state } from "../state.js";
import { floatWindowConfig } from "../state/float.js";
import { VIEWPORT_GUTTER, isSheetViewport } from "../float-gesture.js";
import { icon } from "../lib/icons.js";

// The stacking base offset added to a window's raise counter. The host layer
// itself sits at 80 (see .float-window-host in styles.css); windows start at
// 81 and a raised window climbs above its siblings — but never past the
// critical-prompt tier below.
const Z_BASE = 81;
// The raise counter is monotonic for the whole session (every pointerdown in
// any window bumps it), so an unbounded 81 + z eventually crosses the 200
// approval tier in styles.css' stacking ladder — a long-lived Command Center
// then paints OVER the pending question/approval floater, and the questions
// under it cannot be tapped or answered. The emitted z-index clamps to the
// last rung below that tier; ordering between windows is preserved (the
// clamp is monotone), so raise-to-front still works.
const Z_CEILING = 189;

// A minimized capsule paints ~32px tall (7px paddings + one 12px text line +
// border rounding). The template can't measure it before paint, so the
// bottom-edge clamp uses this estimate — within a couple px of the real
// capsule, and only ever nudging a bottom-parked capsule that few px.
const MINIMIZED_CAPSULE_HEIGHT = 32;

/// One axis of a restored position, kept on-screen. Persisted geometry is
/// viewport-relative pixels saved on whatever display the arrangement was made
/// on, so after a display change (external monitor → laptop screen, or a
/// resized app window) x/y can sit at or beyond the current viewport's edge —
/// the window would open off to the side even though a drag can never place it
/// there (the gesture clamps, but only while dragging). Display-only: the
/// stored arrangement is untouched, so returning to the original display
/// restores it verbatim, and a later drag re-persists the position the
/// operator actually chose. A box wider/taller than the viewport clamps to the
/// gutter so the title bar stays reachable.
function onScreenCoordinate(value, boxSize, viewportSize) {
  const furthest = Math.max(
    VIEWPORT_GUTTER,
    viewportSize - boxSize - VIEWPORT_GUTTER,
  );
  return Math.min(Math.max(value, VIEWPORT_GUTTER), furthest);
}

/// A phone-width viewport (SHEET_VIEWPORT_MAX): the window IS the viewport.
/// Geometry arranged for a bigger display is not restored — a 520px Command
/// Center opened on a 400px screen carried its Pause/Cancel column off the
/// right edge, and the one control a phone operator reaches for (stop a run)
/// was unreachable. The box is fitted gutter to gutter so the body scrolls
/// instead of overflowing (the matching height cap, in vh + dvh form, is the
/// sheet rule in styles.css). Persisted geometry is left untouched: the same
/// browser on a desktop window gets its arrangement back verbatim. A minimized
/// capsule keeps its content width — it is a status pill, not a panel — and
/// only stops overflowing.
function sheetStyle(minimized) {
  // The safe-area insets ride INSIDE the inline values: a notch/landscape
  // phone reports non-zero insets (viewport-fit=cover), and a flat gutter
  // put the sheet's close button under the notch in landscape. `env()` with
  // an explicit fallback keeps engines without insets at the bare gutter.
  const measure = `calc(100vw - ${VIEWPORT_GUTTER * 2}px - env(safe-area-inset-left, 0px) - env(safe-area-inset-right, 0px))`;
  const style = [
    `left:max(${VIEWPORT_GUTTER}px, env(safe-area-inset-left, 0px))`,
    `top:max(${VIEWPORT_GUTTER}px, env(safe-area-inset-top, 0px))`,
    `max-width:${measure}`,
  ];
  if (!minimized) style.push(`width:${measure}`);
  return style;
}

/// The floating-window chrome around `body`, or "" when the window is closed.
/// `id` selects the state slot (state.floatWindows[id]) and the per-window
/// config (anchor + minimum size); `title`/`titleIcon` render the bar; `label`
/// overrides the aria-label when it should differ from the visible title.
/// `minimize` swaps the close button for a minimize toggle (: the
/// window collapses to a capsule instead of disappearing — closing stays the
/// outside-click/Escape dismissal), `capsule` is the minimized state's live
/// label (the Progress HUD's current item), and `badge` is a small count
/// rendered after the title and inside the capsule (the HUD's done/total).
/// `resizeEdges` adds the right/bottom resize grips beside the corner one.
export function floatWindowChrome({ id, title, titleIcon, body, label, minimize = false, capsule = "", badge = "", resizeEdges = false, settled = false }) {
  const w = state.floatWindows[id];
  if (!w?.open) return "";
  const cfg = floatWindowConfig(id);
  const minimized = minimize && w.minimized === true;
  // The body may arrive as a thunk: a closed (or minimized) window's panel
  // HTML is never built, so a full render stops paying every window's body
  // cost just to have floatWindowChrome discard it (F-DP-28). Strings keep
  // working for direct callers.
  const bodyHtml = typeof body === "function" ? (minimized ? "" : body()) : body;
  // Desktop: default to the window's configured anchor on first open (no
  // persisted geometry); persisted geometry wins thereafter. A minimized
  // window keeps its WIDTH — it reads as the same panel folded down, not a
  // different object — and drops only the height (the capsule is
  // content-tall). A phone has no arrangement to restore (sheetStyle), so none
  // of it rides along.
  const sheet = isSheetViewport();
  const style = sheet ? sheetStyle(minimized) : [];
  if (!sheet) {
    // Restored geometry clamps to the viewport (onScreenCoordinate); the
    // first-open CSS anchor can't overflow, so it rides through untouched. The
    // clamp reserves the box being painted: the persisted width both states
    // keep, the expanded height when shown, the capsule's estimate when folded.
    if (w.x != null) {
      style.push(`left:${Math.round(onScreenCoordinate(w.x, w.w || 0, window.innerWidth))}px`);
    } else {
      style.push(cfg.anchor.x);
    }
    const clampBoxHeight = minimized ? MINIMIZED_CAPSULE_HEIGHT : (w.h || 0);
    if (w.y != null) {
      style.push(`top:${Math.round(onScreenCoordinate(w.y, clampBoxHeight, window.innerHeight))}px`);
    } else {
      style.push(cfg.anchor.y);
    }
    if (w.w) style.push(`width:${Math.round(w.w)}px`);
    if (w.h && !minimized) style.push(`height:${Math.round(w.h)}px`);
  }
  if (w.z) style.push(`z-index:${Z_BASE + Math.min(w.z, Z_CEILING - Z_BASE)}`);
  if (minimized) {
    return `<section id="floatWindow-${id}" class="float-window float-window--minimized" data-float-window="${id}" style="${style.join(";")}" role="dialog" aria-label="${label ?? title}" aria-modal="false" tabindex="-1">
    <header class="float-window-bar" data-float-drag>
      <button type="button" class="float-window-capsule${settled ? " is-settled" : ""}" data-action="float-window-min" data-window="${id}" title="Expand status" aria-label="Expand ${title}" aria-pressed="true">
        ${icon("caret-up")}
        ${capsule ? `<span class="float-window-capsule__label">${capsule}</span>` : ""}
        ${badge ? `<span class="float-window-badge">${badge}</span>` : ""}
      </button>
    </header>
  </section>`;
  }
  const dismissButton = minimize
    ? `<button type="button" class="icon float-window-min" data-action="float-window-min" data-window="${id}" title="Minimize — collapse to the capsule" aria-label="Minimize ${title}" aria-pressed="false">${icon("caret-down")}</button>`
    : `<button type="button" class="icon" data-action="float-window-close" data-window="${id}" title="Close" aria-label="Close ${title}">${icon("close")}</button>`;
  return `<section id="floatWindow-${id}" class="float-window${w.pinned ? " float-window--pinned" : ""}" data-float-window="${id}" style="${style.join(";")}" role="dialog" aria-label="${label ?? title}" aria-modal="false" tabindex="-1">
    <header class="float-window-bar" data-float-drag>
      <span class="float-window-title">${titleIcon ? icon(titleIcon) : ""} ${title}${badge ? ` <span class="float-window-badge">${badge}</span>` : ""}</span>
      <span class="float-window-actions">
        <button type="button" class="icon float-window-pin" data-action="float-window-pin" data-window="${id}" title="${w.pinned ? "Unpin — dismiss on outside click" : "Pin — keep overlay up while working"}" aria-label="${w.pinned ? `Unpin ${title}` : `Pin ${title}`}" aria-pressed="${w.pinned}">${icon(w.pinned ? "pin-filled" : "pin")}</button>
        ${dismissButton}
      </span>
    </header>
    <div class="float-window-body">${bodyHtml}</div>
    ${resizeGrips(id, title, resizeEdges)}
  </section>`;
}

/// The resize affordances. The corner grip is every window's baseline; a
/// surface that opts into `resizeEdges` also gets a right-edge and a
/// bottom-edge grip, because a corner grip on a window with a scrollable body
/// is easy to miss and forces one axis at a time. `data-float-resize-dir`
/// names the axes the grip drives — the gesture reads it and leaves the other
/// axis at its start value (so an edge drag never resizes the window's width
/// by accident).
function resizeGrips(id, title, edges) {
  const corner = `<span class="float-window-resize" data-float-resize data-float-resize-dir="se" title="Drag to resize" aria-label="Resize ${title}"></span>`;
  if (!edges) return corner;
  return `${corner}<span class="float-window-resize-edge float-window-resize-edge--e" data-float-resize data-float-resize-dir="e" title="Drag to resize width" aria-label="Resize ${title} width"></span><span class="float-window-resize-edge float-window-resize-edge--s" data-float-resize data-float-resize-dir="s" title="Drag to resize height" aria-label="Resize ${title} height"></span><span class="float-window-grip" aria-hidden="true"></span>`;
}
