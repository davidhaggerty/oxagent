// Transcript paint invalidation: pane-width changes and streaming paint pressure.
//
// The transcript is a stack of separately-rastered regions: rows opt into
// `content-visibility: auto` (perf W4.4) and a reasoning preview rides a mask,
// so the scroller's contents are not one raster. Two things leave those regions
// carrying pixels the current geometry or frame does not produce, both
// layout-correct and paint-stale — text drawn past the bubble's own edge, dim,
// and stuck until something forces a full repaint:
//
//   1. A pane-width change. A window drag or a docked panel's
//      `grid-template-columns` transition re-lays-out the rows but can keep the
//      raster taken at an intermediate width; rows, the scrollbar and the jump
//      rail then stay drawn up to a couple hundred pixels past the pane's edge.
//
//   2. Streaming paint pressure. A live run repaints the bubble on every delta
//      and macOS WebKit's IOSurface pool never drains during a run
//      (`state/webview-recycle.js`, the memory guardian), so a surface reused
//      for a later frame can surface glyphs stamped for an earlier one. The
//      operator sees a single row's text smeared across its own card, most
//      often while reading up the thread mid-run; scrolling does not clear it,
//      and only a resize, a thread switch or a reload does.
//
// Both are answered the same way: rebuild the paint region by promoting the
// scroller to its own layer for one frame and releasing it, discarding the
// raster instead of trusting it. Width rebuilds land once the width settles;
// paint-pressure rebuilds land at the first lull in the stream, and a stream
// that never falls quiet rebuilds anyway on the burst cap. Paint only — no
// layout, no scroll offset, so the reading anchor (`state/reading-anchor.js`)
// keeps ownership of where the operator is.

/// One shared observer for every transcript section this page ever mounts; the
/// section element survives morphdom patches, and a replaced one re-registers
/// through the WeakSet.
let observer = null;
const observed = new WeakSet();
const lastWidth = new WeakMap();
const timers = new WeakMap();
const paintPressure = new WeakMap();

/// How long the width must hold still before the rebuild lands. A drag or a
/// 0.22s panel transition changes the width every frame; one rebuild at the
/// end is the whole point.
const SETTLE_MS = 120;

/// How long the stream must sit without a paint before the lull rebuild lands.
/// Deltas arrive far faster than this; the timer therefore fires between
/// phases (a tool call starting, a thinking phase ending, the run sealing), when
/// nothing on the surface is mid-motion and a rebuild is invisible.
const IDLE_MS = 900;

/// A stream that never falls quiet for IDLE_MS still has to shed its surfaces,
/// so a burst older than this rebuilds without waiting for the lull.
const BURST_MS = 8000;

function rebuildPaint(section) {
  const box = section.querySelector?.(".transcript-scrollbox");
  if (!box || typeof requestAnimationFrame !== "function") return;
  // A hidden page pays the re-raster for pixels nobody is looking at; the next
  // visible paint (and its own lull) rebuilds then.
  if (document.hidden) return;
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

/// A transcript paint landed. Every paint — the full section patch and the
/// streaming bubble's tail-only fast path, which never re-renders the section —
/// feeds this clock, so the rebuild lands at the first gap in the stream.
export function noteTranscriptPaint(section) {
  if (!section) return;
  const now = Date.now();
  const state = paintPressure.get(section) ?? { timer: null, burstStart: now };
  paintPressure.set(section, state);
  if (state.timer) clearTimeout(state.timer);
  if (now - state.burstStart >= BURST_MS) {
    // A long unbroken stream: rebuild now and start a fresh burst window,
    // rather than sitting on stale surfaces until the run ends.
    state.timer = null;
    state.burstStart = now;
    rebuildPaint(section);
    return;
  }
  state.timer = setTimeout(() => {
    state.timer = null;
    state.burstStart = Date.now();
    rebuildPaint(section);
  }, IDLE_MS);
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
/// paint calls it, only the first registers — and every call after that still
/// marks paint pressure, so the guard is the transcript's single paint hook.
export function guardTranscriptRepaint(section) {
  if (!section) return;
  noteTranscriptPaint(section);
  if (observed.has(section)) return;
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
