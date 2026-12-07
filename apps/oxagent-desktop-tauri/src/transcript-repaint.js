// Transcript paint invalidation for pane-width changes.
//
// The transcript is a stack of separately-rastered regions: rows opt into
// `content-visibility: auto` (perf W4.4) and a reasoning preview rides a mask,
// so the scroller's contents are not one raster. When the pane's width changes
// — a window drag, or a docked panel's `grid-template-columns` transition — the
// engine re-lays-out the rows but can keep the raster taken at an intermediate
// width. The symptom is layout-correct and paint-stale: rows, the scrollbar and
// the jump rail stay drawn up to a couple hundred pixels past the pane's own
// edge (chat text sitting over the dock lane), and they stay that way until a
// scroll forces a repaint.
//
// So when the section's width settles, rebuild its paint region: promote the
// scroller to its own layer for one frame and release it. The layer is
// discarded and repainted at the settled geometry. Paint only — no layout, no
// scroll offset, so the reading anchor (`state/reading-anchor.js`) keeps
// ownership of where the operator is.

/// One shared observer for every transcript section this page ever mounts; the
/// section element survives morphdom patches, and a replaced one re-registers
/// through the WeakSet.
let observer = null;
const observed = new WeakSet();
const lastWidth = new WeakMap();
const timers = new WeakMap();

/// How long the width must hold still before the rebuild lands. A drag or a
/// 0.22s panel transition changes the width every frame; one rebuild at the
/// end is the whole point.
const SETTLE_MS = 120;

function rebuildPaint(section) {
  const box = section.querySelector?.(".transcript-scrollbox");
  if (!box || typeof requestAnimationFrame !== "function") return;
  box.style.willChange = "transform";
  // Read geometry so the promotion is committed, not coalesced away with the
  // release that follows on the next frame.
  void box.offsetWidth;
  requestAnimationFrame(() => {
    box.style.willChange = "";
  });
}

function scheduleRebuild(section) {
  const pending = timers.get(section);
  if (pending) clearTimeout(pending);
  timers.set(section, setTimeout(() => {
    timers.delete(section);
    rebuildPaint(section);
  }, SETTLE_MS));
}

function onResize(entries) {
  for (const entry of entries) {
    const section = entry.target;
    // The first callback reports the initial size; only a CHANGE rebuilds, so
    // opening a thread never pays a repaint it has no stale pixels to fix.
    const width = entry.contentRect?.width ?? section.clientWidth;
    const seen = lastWidth.get(section);
    lastWidth.set(section, width);
    if (seen === undefined || seen === width) continue;
    scheduleRebuild(section);
  }
}

/// Observe one transcript section. Idempotent per element: every transcript
/// paint calls it, only the first registers.
export function guardTranscriptRepaint(section) {
  if (!section || observed.has(section)) return;
  if (typeof ResizeObserver === "undefined") return;
  observed.add(section);
  observer ??= new ResizeObserver(onResize);
  observer.observe(section);
}

// Test hook: let a suite observe into a fresh document.
export function resetTranscriptRepaintForTest() {
  observer?.disconnect();
  observer = null;
}
