// The shell's ≤880px breakpoint — the same one styles.css uses to collapse
// the sidebar column, overlay the inspector, and keep the activity rail
// visible. JS reads it so its sidebar contracts agree with that CSS below it:
// the sidebar renders as a fixed overlay drawer (styles.css ≤880px block) and
// the rail stays the compact nav even while the drawer is open.

export const NARROW_VIEWPORT_MAX = 880;

export function isNarrowViewport() {
  return typeof window !== "undefined" && window.innerWidth <= NARROW_VIEWPORT_MAX;
}

// Fire onChange only when the viewport CROSSES the breakpoint (a desktop
// window resize, or a device rotation that moves it between the two shell
// layouts). Rendering is the caller's job — this only reports the crossing,
// so coalesced render scheduling stays in one place.
export function watchViewportBreakpoint(onChange) {
  if (typeof window === "undefined") return;
  let wasNarrow = isNarrowViewport();
  window.addEventListener("resize", () => {
    const narrow = isNarrowViewport();
    if (narrow === wasNarrow) return;
    wasNarrow = narrow;
    onChange(narrow);
  });
}

// Fire onSettled once after a resize BURST ends (trailing debounce). The
// floating windows clamp their persisted geometry against the viewport only
// at render time (render/float-window.js onScreenCoordinate), and a native
// window drag-resize paints no render — a window arranged wide then shrunk
// kept its floats clipped past the edge, their launcher and header
// unreachable. One settled render re-runs the clamp against the fresh
// innerWidth; display-only, the stored arrangement is untouched (returning to
// the wide display restores it verbatim).
export function watchViewportSettledResize(onSettled, delayMs = 160) {
  if (typeof window === "undefined") return;
  let timer = 0;
  window.addEventListener("resize", () => {
    clearTimeout(timer);
    timer = setTimeout(onSettled, delayMs);
  });
}
