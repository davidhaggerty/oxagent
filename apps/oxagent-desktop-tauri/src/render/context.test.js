// Tests for the context-usage shared math (render/context.js) — the parts the
// Context floating window (render/context-window.js) renders. The grouping is
// the part worth asserting: the 9 backend sections fold into 5 user-facing
// categories, reasoning is subtracted from recent_history so the slices are
// additive (sum to total_estimated_tokens), and the donut/cache helpers render.

import { describe, it, expect } from "vitest";
import { contextCategories, donutStops, cacheHitLine, windowUsageView, compactsClauseText, compactionFloorTokens } from "./context.js";

// A representative report: every section non-zero so the grouping is exercised.
// `total_estimated_tokens` mirrors the real backend: the sum of the 9 sections
// WITHOUT double-counting reasoning (reasoning is a sub-component of
// recent_history, not added separately to the total).
function sampleReport(overrides = {}) {
  const section = (tokens, count = 1) => ({ serialized_chars: tokens * 4, estimated_tokens: tokens, message_count: count });
  return {
    total_estimated_tokens: 990, // 200+100+50+30+20+70+300+40+180 (reasoning is inside recent_history)
    system_prompt: section(200),
    custom_system_prompt: section(100),
    recent_history: section(300), // includes 80 of reasoning
    reasoning: section(80),
    current_user: section(40),
    tool_schemas: section(180),
    history_summary: section(50),
    session_brief: section(30),
    workspace_brief: section(20),
    workspace_state: section(70),
    ...overrides,
  };
}

describe("contextCategories", () => {
  it("returns empty for a null report", () => {
    expect(contextCategories(null)).toEqual([]);
  });

  it("groups the 9 sections into the 5 user-facing categories", () => {
    const cats = contextCategories(sampleReport());
    const byKey = Object.fromEntries(cats.map((c) => [c.key, c]));
    // System = system_prompt + custom_system_prompt
    expect(byKey.system.tokens).toBe(300);
    // Conversation = recent_history (minus reasoning) + current_user
    expect(byKey.conversation.tokens).toBe(300 - 80 + 40);
    // Reasoning is broken out of recent_history
    expect(byKey.reasoning.tokens).toBe(80);
    // Tools = tool_schemas
    expect(byKey.tools.tokens).toBe(180);
    // Briefs = history_summary + session_brief + workspace_brief + workspace_state.
    // The volatile tail rides with the briefs because both are injected
    // workspace context — but they arrive as separate backend sections, so the
    // breakdown view can still name which half is large.
    expect(byKey.briefs.tokens).toBe(50 + 30 + 20 + 70);
  });

  it("keeps slices additive: they sum to total_estimated_tokens", () => {
    const report = sampleReport();
    const cats = contextCategories(report);
    const sum = cats.reduce((acc, c) => acc + c.tokens, 0);
    // The 5 categories must sum to the total — reasoning was subtracted out of
    // recent_history so there's no double-count.
    expect(sum).toBe(report.total_estimated_tokens);
  });

  it("computes each slice's percentage share of the total", () => {
    const cats = contextCategories(sampleReport());
    const byKey = Object.fromEntries(cats.map((c) => [c.key, c]));
    expect(byKey.system.pct).toBeCloseTo(300 / 990, 5);
    expect(byKey.reasoning.pct).toBeCloseTo(80 / 990, 5);
    // Percentages sum to 1.0
    const pctSum = cats.reduce((acc, c) => acc + c.pct, 0);
    expect(pctSum).toBeCloseTo(1.0, 5);
  });

  it("treats a zero-reasoning report as conversation-only (no negative slice)", () => {
    // When reasoning is 0, recent_history isn't reduced — but note the backend
    // total already excludes reasoning, so the total must also be adjusted in
    // this synthetic case (the real backend recomputes total consistently).
    const report = sampleReport({
      reasoning: { serialized_chars: 0, estimated_tokens: 0, message_count: 0 },
      total_estimated_tokens: 990,
    });
    const cats = contextCategories(report);
    const byKey = Object.fromEntries(cats.map((c) => [c.key, c]));
    expect(byKey.reasoning.tokens).toBe(0);
    // recent_history has no reasoning subtracted (reasoning is 0)
    expect(byKey.conversation.tokens).toBe(300 + 40);
  });

  it("guards against reasoning larger than recent_history (clamp to >=0)", () => {
    // A stale/edge report where reasoning somehow exceeds recent_history.
    const report = sampleReport({ recent_history: { serialized_chars: 40, estimated_tokens: 10, message_count: 1 } });
    const cats = contextCategories(report);
    const byKey = Object.fromEntries(cats.map((c) => [c.key, c]));
    expect(byKey.conversation.tokens).toBeGreaterThanOrEqual(0);
  });
});

describe("donutStops", () => {
  it("builds conic-gradient stops over the shared category palette", () => {
    const cats = contextCategories(sampleReport());
    const stops = donutStops(cats, 990);
    // One stop per non-empty slice, colored by the category token, spanning
    // the full ring (the last slice ends at 100%).
    expect(stops).toContain("var(--cat-system) 0.00%");
    expect(stops).toContain("var(--cat-reasoning) ");
    expect(stops).toMatch(/100\.00%$/);
  });

  it("falls back to null (neutral track) when the total is zero", () => {
    expect(donutStops(contextCategories(sampleReport({ total_estimated_tokens: 0 })), 0)).toBeNull();
  });
});

describe("cacheHitLine", () => {
  it("renders the session cache-hit line from /stats", () => {
    // 9666 bps ≈ 96.7% hit rate over the session's runs.
    const stats = { stats: { cached_input_tokens: 5800, cache_write_tokens: 1200, cache_miss_tokens: 200, cache_breakdown_calls: 24, cache_hit_rate_bps: 9666 } };
    const html = cacheHitLine(stats);
    expect(html).toContain("ctx-cache");
    expect(html).toContain("Cache hit 96.7%");
  });

  it("renders a measured 0% when the provider reports breakdowns but no hits", () => {
    const html = cacheHitLine({ stats: { cached_input_tokens: 0, cache_breakdown_calls: 7, cache_hit_rate_bps: 0 } });
    expect(html).toContain("Cache hit 0.0%");
  });

  it("renders no cache line when stats carry no cache breakdown", () => {
    expect(cacheHitLine({ stats: { runs: 1 } })).toBe("");
  });

  it("marks the rate n/a rather than 0% when hits exist without a rate", () => {
    const html = cacheHitLine({ stats: { cached_input_tokens: 10, cache_write_tokens: 2 } });
    expect(html).toContain("rate n/a");
  });

  it("cacheHitLine handles the bare-stats shape and zero rates", () => {
    expect(cacheHitLine({ stats: { cache_hit_rate_bps: 5000, cached_input_tokens: 1 } })).toContain("50.0%");
    expect(cacheHitLine({ stats: { runs: 1 } })).toBe("");
    expect(cacheHitLine(null)).toBe("");
  });
});

describe("windowUsageView", () => {
  it("heads with the full window and exposes the budget as a share", () => {
    // A 1M model at the default 50% threshold: 22k used is 2% of the WINDOW,
    // not 4% of the internal compaction budget — the "half" the old
    // budget-as-denominator displays reported.
    const view = windowUsageView(22_000, { window: 1_048_576, budget: 524_288 });
    expect(view.windowKnown).toBe(true);
    expect(view.denominator).toBe(1_048_576);
    expect(view.pct).toBe(2);
    expect(view.budgetShare).toBeCloseTo(0.5);
  });

  it("falls back to the budget when no window is known", () => {
    const view = windowUsageView(920, { budget: 16_000 });
    expect(view.windowKnown).toBe(false);
    expect(view.denominator).toBe(16_000);
    expect(view.pct).toBe(6);
    expect(view.budgetShare).toBeNull();
  });

  it("keeps the percentage honest past the window and tolerates zero denominators", () => {
    const view = windowUsageView(2_000_000, { window: 1_000_000, budget: 500_000 });
    expect(view.pct).toBe(200);
    expect(view.overWindow).toBe(true);
    expect(windowUsageView(500_000, { window: 1_000_000, budget: 500_000 }).overWindow).toBe(false);
    expect(windowUsageView(10, {}).pct).toBe(0);
    expect(windowUsageView(10, {}).denominator).toBe(0);
  });
});

describe("compactionFloorTokens", () => {
  // Static surfaces + the retained window + the current user turn survive a
  // compact verbatim; only the summarized prefix is replaced, and the
  // replacement summary only adds — so the sum is a lower bound, never an
  // underestimate of what the operator will see after clicking Compact.
  it("counts the retained window and the user turn on top of the static surfaces", () => {
    const report = {
      total_estimated_tokens: 1_000_000,
      recent_history: { estimated_tokens: 900_000 },
      current_user: { estimated_tokens: 5_000 },
      retained_window: { estimated_tokens: 60_000 },
    };
    // static = 1,000,000 − 900,000 − 5,000 = 95,000
    expect(compactionFloorTokens(report)).toBe(95_000 + 60_000 + 5_000);
  });

  it("degrades to static-only for legacy reports without a retained_window slice", () => {
    const report = {
      total_estimated_tokens: 100_000,
      recent_history: { estimated_tokens: 90_000 },
      current_user: { estimated_tokens: 2_000 },
    };
    expect(compactionFloorTokens(report)).toBe(8_000);
  });

  it("is 0 on an empty report", () => {
    expect(compactionFloorTokens(null)).toBe(0);
    expect(compactionFloorTokens({})).toBe(0);
  });
});

describe("compactsClauseText", () => {
  it("renders one shared wording with the window share (C5)", () => {
    const view = windowUsageView(22_000, { window: 1_048_576, budget: 524_288 });
    expect(compactsClauseText(view, 524_288)).toBe("compacts at 524k (50%)");
  });

  it("stays empty without a window/budget pair (C5)", () => {
    const view = windowUsageView(920, { budget: 16_000 });
    expect(compactsClauseText(view, 16_000)).toBe("");
  });

  it("stays empty when the budget IS the window — 'compacts at 100%' is noise (C5)", () => {
    const view = windowUsageView(920, { window: 32_000, budget: 32_000 });
    expect(compactsClauseText(view, 32_000)).toBe("");
  });
});
