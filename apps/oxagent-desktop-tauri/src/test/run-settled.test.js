// The rail's completion settle (F-DEL-2): a run the operator watched end
// washes its thread row once, and a replayed catch-up terminal settles
// nothing. The window is bounded and self-expiring — after it the row is the
// row it always was — which is the property that lets this ship without a
// permanent state to keep in sync.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import {
  noteRunSettled,
  threadJustSettled,
  clearRunSettledForTest,
} from "../state/run-settled.js";
import { setSidebarRenderCallback, setTranscriptRenderCallback } from "../state/render-scheduling.js";

let railRenders = 0;

beforeEach(() => {
  vi.useFakeTimers();
  clearRunSettledForTest();
  railRenders = 0;
  setSidebarRenderCallback(() => { railRenders += 1; });
});

afterEach(() => {
  clearRunSettledForTest();
  setSidebarRenderCallback(null);
  vi.useRealTimers();
});

describe("the completion settle", () => {
  it("marks the thread whose run just ended", () => {
    expect(threadJustSettled("s1")).toBe(false);
    noteRunSettled("s1");
    expect(threadJustSettled("s1")).toBe(true);
  });

  it("never touches another thread — a busy thread's neighbours stay quiet", () => {
    noteRunSettled("s1");
    expect(threadJustSettled("s2")).toBe(false);
    expect(threadJustSettled("s3")).toBe(false);
  });

  it("expires on its own and repaints the rail exactly once", () => {
    noteRunSettled("s1");
    expect(railRenders).toBe(0);
    vi.advanceTimersByTime(2000);
    expect(threadJustSettled("s1")).toBe(false);
    expect(railRenders).toBe(1);
  });

  it("coalesces a burst into one window and one repaint", () => {
    noteRunSettled("s1");
    vi.advanceTimersByTime(400);
    noteRunSettled("s1");
    noteRunSettled("s1");
    vi.advanceTimersByTime(2000);
    expect(railRenders).toBe(1);
    expect(threadJustSettled("s1")).toBe(false);
  });

  it("leaves the rail resting — nothing ticks while idle", () => {
    vi.advanceTimersByTime(60_000);
    expect(railRenders).toBe(0);
  });

  it("ignores a settle with no thread", () => {
    noteRunSettled(null);
    noteRunSettled("");
    vi.advanceTimersByTime(2000);
    expect(railRenders).toBe(0);
  });

  // The transcript carries the same class as the rail row (the last bubble
  // settles with it), so the expiry has to repaint it too — a rail-only
  // repaint would leave the class stuck on the bubble past its window, which
  // Is the failure in the other direction.
  it("repaints the transcript as well, so the bubble's class expires too", () => {
    let transcriptRenders = 0;
    setTranscriptRenderCallback(() => { transcriptRenders += 1; });
    noteRunSettled("s1");
    vi.advanceTimersByTime(2000);
    setTranscriptRenderCallback(null);
    expect(transcriptRenders).toBe(1);
    expect(railRenders).toBe(1);
  });

  it("expires each thread's window on its own clock", () => {
    noteRunSettled("s1");
    vi.advanceTimersByTime(500);
    noteRunSettled("s2");
    // s1's window closes on its own 900ms clock even though s2 settling later
    // re-armed the timer — a second run must not hold another row's class open.
    vi.advanceTimersByTime(400);
    expect(threadJustSettled("s1")).toBe(false);
    expect(threadJustSettled("s2")).toBe(true);
    vi.advanceTimersByTime(2000);
    expect(threadJustSettled("s2")).toBe(false);
  });
});