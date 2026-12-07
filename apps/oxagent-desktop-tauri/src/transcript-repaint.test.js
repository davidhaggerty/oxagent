// Transcript paint invalidation: a pane-width change (window drag, docked-panel
// transition) leaves the transcript's raster at an intermediate width, so rows,
// scrollbar and rail stay painted past the pane's edge. The guard rebuilds the
// paint region once the width settles — and only then, never on the first
// report of a freshly mounted section.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { guardTranscriptRepaint, resetTranscriptRepaintForTest } from "./transcript-repaint.js";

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
