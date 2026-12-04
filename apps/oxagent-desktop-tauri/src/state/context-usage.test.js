// The session-scoped context store (state/context-usage.js) — the one home
// for the context number the header meter, the composer ring, and the Context
// window all quote.
//
// The regression these pin: the badge held the live `context_pressure`
// activity (emitted only at run start and iteration boundaries) while the
// window polled GET /context every 5s, so a compaction dropped the donut
// immediately and left the badge on the pre-compact reading — "69% up here,
// 52% in the panel" — and the per-stream copy had nowhere to land when the
// run tore down, so the stale number outlived the run.

import { describe, it, expect, beforeEach, vi } from "vitest";

vi.mock("../api.js", () => ({
  getContext: vi.fn(),
}));

import { state } from "../test/_harness.js";
import { getContext } from "../api.js";
import {
  applyContextPressure,
  contextFrame,
  contextReport,
  noteContextModelChanged,
  reconcileContextFrame,
  resetContextStoreForTest,
  retainedContextSessionCount,
  retainedContextSessionLimit,
  watchContextFrame,
} from "./context-usage.js";
import { contextMeter } from "../render/chat.js";
import { contextWindowIcon } from "../render/context-window.js";

function report(overrides = {}) {
  return {
    context: {
      total_estimated_tokens: 32_000,
      projected_total_tokens: 42_000,
      budget_tokens: 131_000,
      context_window_tokens: 262_000,
      estimated_tokens_source: "provider_anchored",
      ...overrides,
    },
  };
}

beforeEach(() => {
  state.selectedSessionId = "s1";
  getContext.mockReset();
  resetContextStoreForTest();
});

describe("the frame is session-scoped, not stream-scoped", () => {
  it("keeps a reading after the run's streaming object is gone", async () => {
    // The store is keyed by session, so the post-run total has somewhere to
    // land. On the old per-stream copy the finalizer's read resolved after
    // teardown and was dropped, leaving the last boundary frame forever.
    getContext.mockResolvedValue(report());
    await reconcileContextFrame("s1");
    expect(contextFrame("s1").tokens).toBe(42_000);
    // Nothing here clears the frame — a session switch, a reload of the run's
    // surface, a compact — and the reading is still there.
    expect(contextFrame("s1").tokens).toBe(42_000);
  });

  it("never lets a thread's reading answer for another thread", () => {
    applyContextPressure("other", { pressure: 0.95, tokens: 500_000, budget: 500_000, window: 1_000_000 });
    expect(contextFrame("s1")).toBeNull();
    expect(contextFrame("other").tokens).toBe(500_000);
  });
});

describe("one reading, three surfaces", () => {
  it("the header meter, the composer ring, and the store never disagree", async () => {
    // The reported symptom, end to end: a compaction moves the number and all
    // three surfaces must move together.
    applyContextPressure("s1", { pressure: 0.69, tokens: 181_000, budget: 210_000, window: 262_000 });
    getContext.mockResolvedValue(report({
      total_estimated_tokens: 110_000,
      projected_total_tokens: 137_000,
      budget_tokens: 210_000,
      context_window_tokens: 262_000,
    }));
    // The compaction drop: the store refetches, and every surface follows.
    applyContextPressure("s1", { pressure: 0.65, tokens: 137_000, budget: 210_000, window: 262_000 });
    await reconcileContextFrame("s1");

    const view = contextWindowIcon();
    const meter = contextMeter({ session_id: "s1", title: "T" });
    expect(contextFrame("s1").tokens).toBe(137_000);
    // 137k of a 262k window — one percentage, on both rings.
    expect(view).toContain("--ring-pct:52");
    expect(meter).toContain("--ring-pct:52");
    expect(meter).toContain('class="context-ring-label">52%');
    expect(meter).toContain("137k / 262k tokens");
  });

  it("a frame with no denominator hides the meter rather than guessing one", () => {
    applyContextPressure("s1", { pressure: 0, tokens: 0, budget: 0, window: null });
    expect(contextMeter({ session_id: "s1", title: "T" })).toBe("");
    expect(contextWindowIcon()).toContain("Context usage unknown yet");
  });
});

describe("geometry is carried forward, never dropped", () => {
  it("a boundary frame with no window keeps the last known one", () => {
    // The run-start zero frame carries no window. Zeroing it would move the
    // denominator from the model's full window to the compaction budget —
    // the percentage doubling for no visible reason.
    applyContextPressure("s1", { pressure: 0.25, tokens: 8_000, budget: 16_000, window: 1_048_576 });
    applyContextPressure("s1", { pressure: 0.3, tokens: 9_000, budget: 16_000, window: null });
    expect(contextFrame("s1").window).toBe(1_048_576);
    expect(contextFrame("s1").budget).toBe(16_000);
  });

  it("a report that omits the budget keeps the last known one", async () => {
    applyContextPressure("s1", { pressure: 0.25, tokens: 8_000, budget: 210_000, window: 262_000 });
    getContext.mockResolvedValue(report({ budget_tokens: 0, context_window_tokens: 0 }));
    await reconcileContextFrame("s1");
    expect(contextFrame("s1").budget).toBe(210_000);
    expect(contextFrame("s1").window).toBe(262_000);
  });
});

describe("compaction", () => {
  it("a >20% drop between frames is the compaction signature", () => {
    applyContextPressure("s1", { pressure: 0.76, tokens: 100_000, budget: 131_000, window: 262_000 });
    expect(applyContextPressure("s1", { pressure: 0.6, tokens: 95_000, budget: 131_000, window: 262_000 }).compacted).toBe(false);
    expect(applyContextPressure("s1", { pressure: 0.31, tokens: 40_000, budget: 131_000, window: 262_000 }).compacted).toBe(true);
  });

  it("a read that fails leaves the last good frame in place", async () => {
    applyContextPressure("s1", { pressure: 0.5, tokens: 100_000, budget: 210_000, window: 262_000 });
    getContext.mockRejectedValue(new Error("gateway down"));
    await expect(reconcileContextFrame("s1")).rejects.toThrow("gateway down");
    // A stale number beats a blank meter — and the surfaces still agree.
    expect(contextFrame("s1").tokens).toBe(100_000);
    expect(contextMeter({ session_id: "s1", title: "T" })).toContain("--ring-pct:38");
  });

  it("a body with no numeric totals leaves the last good frame in place", async () => {
    applyContextPressure("s1", { pressure: 0.5, tokens: 100_000, budget: 210_000, window: 262_000 });
    getContext.mockResolvedValue({ unexpected: true });
    await reconcileContextFrame("s1");
    expect(contextFrame("s1").tokens).toBe(100_000);
  });

  it("concurrent callers share one read instead of racing two", async () => {
    getContext.mockResolvedValue(report());
    const [a, b] = await Promise.all([reconcileContextFrame("s1"), reconcileContextFrame("s1")]);
    expect(getContext).toHaveBeenCalledTimes(1);
    expect(a).toBe(b);
  });

  it("the report the window draws rides the same read", async () => {
    getContext.mockResolvedValue(report());
    await reconcileContextFrame("s1");
    // The category breakdown is the same payload — the window never fetches
    // a second copy the meter can't see.
    expect(contextReport("s1").projected_total_tokens).toBe(42_000);
  });
});

describe("mid-session model switch", () => {
  it("re-resolves the window and names the swap", async () => {
    // The window belongs to the model: switching mid-thread changes the
    // denominator, and the badge quoting the previous model's capacity is the
    // same "it's broken" read the split surfaces produced.
    applyContextPressure("s1", { pressure: 0.25, tokens: 8_000, budget: 16_000, window: 32_000 });
    getContext.mockResolvedValue(report({
      budget_tokens: 500_000,
      context_window_tokens: 1_000_000,
      projected_total_tokens: 8_000,
    }));
    const swap = await noteContextModelChanged("s1");
    expect(swap).toEqual({ from: 32_000, to: 1_000_000 });
    expect(contextFrame("s1").window).toBe(1_000_000);
    // …and the percentage follows the new denominator instead of the old one.
    expect(contextMeter({ session_id: "s1", title: "T" })).toContain("--ring-pct:1");
    expect(state.toasts.at(-1)?.message).toContain("Context window is now 1M");
  });

  it("says nothing when the new model has the same window", async () => {
    applyContextPressure("s1", { pressure: 0.25, tokens: 8_000, budget: 16_000, window: 1_000_000 });
    state.toasts = [];
    getContext.mockResolvedValue(report({ budget_tokens: 500_000, context_window_tokens: 1_000_000 }));
    expect(await noteContextModelChanged("s1")).toBeNull();
    expect(state.toasts).toEqual([]);
  });

  it("keeps the previous frame and stays quiet when the read fails", async () => {
    applyContextPressure("s1", { pressure: 0.25, tokens: 8_000, budget: 16_000, window: 32_000 });
    state.toasts = [];
    getContext.mockRejectedValue(new Error("gateway down"));
    expect(await noteContextModelChanged("s1")).toBeNull();
    expect(contextFrame("s1").window).toBe(32_000);
    expect(state.toasts).toEqual([]);
  });
});

describe("bounded retention across sessions", () => {
  it("drops the least-recently-touched session once the cap is exceeded", async () => {
    state.selectedSessionId = "kept";
    getContext.mockResolvedValue(report());
    const limit = retainedContextSessionLimit();
    await reconcileContextFrame("kept");
    const overflow = limit + 3;
    for (let i = 0; i < overflow; i += 1) {
      const id = `other-${i}`;
      state.selectedSessionId = id;
      await reconcileContextFrame(id);
      state.selectedSessionId = "kept";
    }
    state.selectedSessionId = "kept";
    expect(retainedContextSessionCount()).toBeLessThanOrEqual(limit);
    expect(contextFrame("other-0")).toBeNull();
    expect(contextReport("other-0")).toBeNull();
    expect(contextFrame(`other-${overflow - 1}`)?.tokens).toBe(42_000);
  });

  it("keeps a live-polling session under overflow", async () => {
    state.selectedSessionId = "kept";
    getContext.mockResolvedValue(report());
    const limit = retainedContextSessionLimit();
    await reconcileContextFrame("kept");
    state.selectedSessionId = "watched";
    await reconcileContextFrame("watched");
    watchContextFrame("watched");
    for (let i = 0; i < limit + 1; i += 1) {
      const id = `extra-${i}`;
      state.selectedSessionId = id;
      await reconcileContextFrame(id);
      state.selectedSessionId = "kept";
    }
    state.selectedSessionId = "kept";
    expect(contextFrame("watched")?.tokens).toBe(42_000);
  });
});
