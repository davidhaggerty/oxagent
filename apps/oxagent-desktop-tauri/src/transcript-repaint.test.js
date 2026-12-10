// Transcript paint invalidation has two triggers: a pane-width change (window
// drag, docked-panel transition) leaves the transcript's raster at an
// intermediate width, and a run's streaming repaints leave macOS WebKit's
// IOSurface pool holding surfaces that still carry an earlier frame. Both are
// layout-correct and paint-stale — text drawn past the bubble's own edge — and
// both are cleared by rebuilding the paint region: once the width settles, and
// at the first lull in the stream. Never on the first report of a freshly
// mounted section, and never mid-delta.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { guardTranscriptRepaint, noteTranscriptPaint, resetTranscriptRepaintForTest } from "./transcript-repaint.js";

// happy-dom ships no ResizeObserver; the guard observes the section, so the stub
// records the target and exposes the callback.
const observers = [];
class ResizeObserverStub {
  constructor(callback) {
    this.callback = callback;
    this.targets = new Set();
    observers.push(this);
  }
  observe(target) { this.targets.add(target); }
  disconnect() { this.targets.clear(); }
}

let frames = [];

function mountSection({ withScroller = true } = {}) {
  const section = document.createElement("section");
  section.className = "transcript transcript-chat";
  if (withScroller) section.innerHTML = `<div class="transcript-scrollbox"><div class="message-list"></div></div>`;
  document.body.append(section);
  return section;
}

function reportWidth(target, width) {
  observers.at(-1).callback([{ target, contentRect: { width } }]);
}

function flushFrames() {
  const run = frames;
  frames = [];
  for (const cb of run) cb();
}

beforeEach(() => {
  vi.stubGlobal("ResizeObserver", ResizeObserverStub);
  vi.useFakeTimers();
  frames = [];
  vi.stubGlobal("requestAnimationFrame", (cb) => frames.push(cb));
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.useRealTimers();
  observers.length = 0;
  resetTranscriptRepaintForTest();
  document.body.innerHTML = "";
});

describe("transcript repaint guard", () => {
  it("observes a section once, however many paints call it", () => {
    const section = mountSection();
    guardTranscriptRepaint(section);
    guardTranscriptRepaint(section);
    guardTranscriptRepaint(section);
    expect(observers).toHaveLength(1);
    expect(observers[0].targets.size).toBe(1);
  });

  it("takes the first reported width as the section's own, not a stale raster", () => {
    const section = mountSection();
    guardTranscriptRepaint(section);
    reportWidth(section, 1062);
    vi.advanceTimersByTime(400);
    expect(frames).toHaveLength(0);
    expect(section.querySelector(".transcript-scrollbox").style.willChange).toBe("");
  });

  it("rebuilds the paint region once the changed width settles", () => {
    const section = mountSection();
    const box = section.querySelector(".transcript-scrollbox");
    guardTranscriptRepaint(section);
    reportWidth(section, 1062);
    reportWidth(section, 1292);
    vi.advanceTimersByTime(400);
    // Promoted for one frame so the layer is rebuilt at the settled width…
    expect(box.style.willChange).toBe("transform");
    expect(frames).toHaveLength(1);
    // …then released, leaving no permanent compositing hint.
    flushFrames();
    expect(box.style.willChange).toBe("");
  });

  it("collapses a drag's per-frame widths into one rebuild", () => {
    const section = mountSection();
    guardTranscriptRepaint(section);
    reportWidth(section, 1062);
    for (const width of [1200, 1180, 1150, 1120, 1090]) {
      reportWidth(section, width);
      vi.advanceTimersByTime(16);
    }
    expect(frames).toHaveLength(0);
    vi.advanceTimersByTime(400);
    expect(frames).toHaveLength(1);
  });

  it("ignores a section with no scroller to rebuild", () => {
    const section = mountSection({ withScroller: false });
    guardTranscriptRepaint(section);
    reportWidth(section, 800);
    reportWidth(section, 900);
    expect(() => vi.advanceTimersByTime(400)).not.toThrow();
    expect(frames).toHaveLength(0);
  });
});

// Streaming repaints exhaust macOS WebKit's IOSurface pool, and a surface reused
// for a later frame surfaces glyphs stamped for an earlier one — a row's text
// smeared across its own card, cleared only by a full repaint. The rebuild lands
// at a lull in the stream (never mid-delta), and a stream that never falls quiet
// rebuilds on the burst cap.
describe("transcript paint pressure", () => {
  it("rebuilds the raster at the first lull after a burst of paints", () => {
    const section = mountSection();
    const box = section.querySelector(".transcript-scrollbox");
    guardTranscriptRepaint(section);
    for (let i = 0; i < 25; i += 1) {
      noteTranscriptPaint(section);
      vi.advanceTimersByTime(40);
    }
    // A second of deltas: nothing on the surface is mid-motion and nothing is
    // rebuilt yet.
    expect(frames).toHaveLength(0);
    vi.advanceTimersByTime(900);
    expect(frames).toHaveLength(1);
    expect(box.style.willChange).toBe("transform");
    flushFrames();
    expect(box.style.willChange).toBe("");
  });

  it("collapses a burst into one rebuild, not one per paint", () => {
    const section = mountSection();
    guardTranscriptRepaint(section);
    for (let i = 0; i < 6; i += 1) {
      noteTranscriptPaint(section);
      vi.advanceTimersByTime(40);
    }
    vi.advanceTimersByTime(900);
    expect(frames).toHaveLength(1);
  });

  it("counts a paint signalled without the resize observer (the bubble fast path)", () => {
    // The streaming tail patch returns before the section-level guard, so it
    // signals paint itself — the clock must work with no observer registered.
    const section = mountSection();
    noteTranscriptPaint(section);
    expect(observers).toHaveLength(0);
    vi.advanceTimersByTime(900);
    expect(frames).toHaveLength(1);
  });

  it("rebuilds an unbroken stream on the burst cap, without waiting for a lull", () => {
    const section = mountSection();
    guardTranscriptRepaint(section);
    for (let i = 0; i < 400; i += 1) {
      noteTranscriptPaint(section);
      vi.advanceTimersByTime(50);
    }
    // Twenty seconds of deltas with no gap longer than the lull window.
    expect(frames.length).toBeGreaterThanOrEqual(1);
    expect(frames.length).toBeLessThanOrEqual(4);
  });

  it("gives the burst after a rebuild its own rebuild", () => {
    const section = mountSection();
    guardTranscriptRepaint(section);
    noteTranscriptPaint(section);
    vi.advanceTimersByTime(900);
    expect(frames).toHaveLength(1);
    frames = [];
    noteTranscriptPaint(section);
    vi.advanceTimersByTime(900);
    expect(frames).toHaveLength(1);
  });

  it("skips the rebuild while the page is hidden", () => {
    const section = mountSection();
    guardTranscriptRepaint(section);
    Object.defineProperty(document, "hidden", { configurable: true, value: true });
    try {
      noteTranscriptPaint(section);
      vi.advanceTimersByTime(900);
      expect(frames).toHaveLength(0);
    } finally {
      Object.defineProperty(document, "hidden", { configurable: true, value: false });
    }
    noteTranscriptPaint(section);
    vi.advanceTimersByTime(900);
    expect(frames).toHaveLength(1);
  });
});
