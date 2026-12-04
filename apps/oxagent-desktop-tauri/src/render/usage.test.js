// Tests for the usage panel (render/usage.js): the coverage-honest cache-rate
// text, the intensity bucket math, the calendar grid layout (UTC week columns,
// month labels, trailing-window clipping), and the header/model-table shapes
// including the "n/a" and empty-DB cases. Pure render functions — no mounted
// app needed beyond the state harness.

import { describe, it, expect, beforeEach, vi } from "vitest";

const invokeMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args) => invokeMock(...args) }));

import { state, chat } from "../test/_harness.js";
import {
  cacheRateText,
  heatLevel,
  calendarGrid,
  activityCalendar,
  usageHeaderCards,
  usageModelSections,
  usagePanel,
  usageProviderSections,
  niceCeil,
  trendLabelStep,
  trendStep,
  trendSeries,
  trendSummary,
  dailyTrendChart,
} from "./usage.js";

beforeEach(() => {
  state.usageStats = null;
  state.usageStatsError = null;
  state.usageHeatVariant = "grid";
});

describe("cacheRateText", () => {
  it("renders null as n/a, never a faked zero percent", () => {
    expect(cacheRateText(null)).toBe("n/a");
    expect(cacheRateText(undefined)).toBe("n/a");
  });

  it("renders basis points as a percentage, keeping an exact 0 honest", () => {
    expect(cacheRateText(0)).toBe("0%");
    expect(cacheRateText(9870)).toBe("98.7%");
    expect(cacheRateText(10000)).toBe("100%");
  });
});

describe("heatLevel", () => {
  it("maps zero tokens and degenerate maxima to the empty bucket", () => {
    expect(heatLevel(0, 1000)).toBe(0);
    expect(heatLevel(500, 0)).toBe(0);
    expect(heatLevel(0, 0)).toBe(0);
  });

  it("buckets nonzero days into four quartile levels", () => {
    expect(heatLevel(1, 1000)).toBe(1);
    expect(heatLevel(250, 1000)).toBe(1);
    expect(heatLevel(251, 1000)).toBe(2);
    expect(heatLevel(600, 1000)).toBe(3);
    expect(heatLevel(1000, 1000)).toBe(4);
    // A day over the max (shouldn't happen) clamps, never overflows.
    expect(heatLevel(2000, 1000)).toBe(4);
  });
});

describe("calendarGrid", () => {
  const today = new Date("2026-08-30T12:00:00Z"); // a Sunday

  it("produces 52 Sunday-started week columns ending on today", () => {
    const { columns } = calendarGrid([], { today });
    expect(columns).toHaveLength(52);
    expect(columns[0]).toHaveLength(7);
    // 2026-08-30 is a Sunday: the last column opens with today.
    expect(columns[51][0].date).toBe("2026-08-30");
    // Days after today are blank cells.
    expect(columns[51][1]).toBeNull();
    // 357 days before 2026-08-30 is 2025-09-07 (also a Sunday).
    expect(columns[0][0].date).toBe("2025-09-07");
  });

  it("counts only the requested surface's tokens and runs per day", () => {
    // Each Analytics tab draws one surface. If the grid summed both, the
    // Benchmarks tab's activity calendar would light up days on interactive
    // spend it never ran — the two tabs would report each other's numbers.
    const days = [
      { date: "2026-08-29", interactive_runs: 2, interactive_tokens: 400, benchmark_runs: 1, benchmark_tokens: 100 },
      { date: "2026-08-30", interactive_runs: 1, interactive_tokens: 2000, benchmark_runs: 0, benchmark_tokens: 0 },
    ];
    const interactive = calendarGrid(days, { today });
    expect(interactive.maxTokens).toBe(2000);
    const interactiveFlat = interactive.columns.flat().filter(Boolean);
    const interactiveQuiet = interactiveFlat.find((c) => c.date === "2026-08-29");
    const interactiveBusy = interactiveFlat.find((c) => c.date === "2026-08-30");
    expect(interactiveQuiet.tokens).toBe(400);
    expect(interactiveQuiet.runs).toBe(2);
    expect(interactiveQuiet.level).toBe(1);
    expect(interactiveBusy.level).toBe(4);

    const benchmark = calendarGrid(days, { today, surface: "benchmark" });
    expect(benchmark.maxTokens).toBe(100);
    const benchmarkFlat = benchmark.columns.flat().filter(Boolean);
    const benchmarkQuiet = benchmarkFlat.find((c) => c.date === "2026-08-29");
    expect(benchmarkQuiet.tokens).toBe(100);
    expect(benchmarkQuiet.runs).toBe(1);
    // 100 tokens is the benchmark window's busiest day → the hottest cell.
    expect(benchmarkQuiet.level).toBe(4);
    expect(benchmarkFlat.find((c) => c.date === "2026-08-30").level).toBe(0);
  });

  it("labels a column when a month starts within its first week", () => {
    const { columns, monthLabels } = calendarGrid([], { today });
    // Each labeled column's month key matches its first cell's month, and
    // every label lands on a column whose first day is the 1st–7th.
    let previousColumn = -1;
    for (const { column, month } of monthLabels) {
      expect(month).toMatch(/^\d{4}-\d{2}$/);
      expect(columns[column][0].date.startsWith(month)).toBe(true);
      expect(Number(columns[column][0].date.slice(8, 10))).toBeLessThanOrEqual(7);
      expect(column).toBeGreaterThan(previousColumn);
      previousColumn = column;
    }
    // The trailing window's first column is 2025-09-07, so August 2026's
    // boundary is inside the grid and must be labeled.
    expect(monthLabels.some((l) => l.month === "2026-08")).toBe(true);
  });
});

describe("activityCalendar", () => {
  it("shows the empty state with no usage recorded", () => {
    expect(activityCalendar([])).toContain("No usage recorded yet");
  });

  it("renders one square per day with a date tooltip and a legend", () => {
    const today = new Date("2026-08-30T12:00:00Z");
    const days = [{ date: "2026-08-30", interactive_runs: 1, interactive_tokens: 500, benchmark_runs: 0, benchmark_tokens: 0 }];
    const svg = activityCalendar(days, { today });
    expect(svg).toContain("<svg");
    expect(svg).toContain("heat-l4");
    expect(svg).toContain("2026-08-30 · 500 tokens · 1 run");
    expect(svg).toContain("heat-l0");
  });

  it("switches to circles in the bubble variant", () => {
    const today = new Date("2026-08-30T12:00:00Z");
    const days = [{ date: "2026-08-30", interactive_runs: 1, interactive_tokens: 500, benchmark_runs: 0, benchmark_tokens: 0 }];
    const svg = activityCalendar(days, { today, variant: "bubble" });
    // Every materialized day (358 in this window) is a circle; the only rects
    // left are the 5 legend swatches.
    const circles = (svg.match(/<circle/g) || []).length;
    const rects = (svg.match(/<rect/g) || []).length;
    expect(circles).toBeGreaterThan(300);
    expect(rects).toBeLessThanOrEqual(5);
  });
});

describe("usageHeaderCards and tables", () => {
  const stats = {
    since: null,
    until: null,
    interactive: {
      run_count: 12,
      total_tokens: 25000,
      prompt_tokens: 20000,
      completion_tokens: 5000,
      cached_tokens: 19000,
      cache_reported_calls: 30,
      cache_hit_rate_bps: 9500,
      runs_by_status: { completed: 10, failed: 2 },
      models: [
        { model: "model-a", run_count: 8, prompt_tokens: 15000, completion_tokens: 3000, total_tokens: 18000, cached_tokens: 14000, cache_reported_calls: 20, cache_hit_rate_bps: 9333 },
        { model: "model-b", run_count: 4, prompt_tokens: 5000, completion_tokens: 2000, total_tokens: 7000, cached_tokens: 5000, cache_reported_calls: 10, cache_hit_rate_bps: null },
      ],
    },
    benchmark: {
      run_count: 6,
      total_tokens: 90000,
      prompt_tokens: 80000,
      completion_tokens: 10000,
      cached_tokens: 0,
      cache_reported_calls: 0,
      cache_hit_rate_bps: null,
      runs_by_status: {},
      models: [
        { model: "model-a", run_count: 6, prompt_tokens: 80000, completion_tokens: 10000, total_tokens: 90000, cached_tokens: 0, cache_reported_calls: 0, cache_hit_rate_bps: null },
      ],
    },
    days: [
      { date: "2026-08-29", interactive_runs: 2, interactive_tokens: 5000, benchmark_runs: 0, benchmark_tokens: 0 },
      { date: "2026-08-30", interactive_runs: 3, interactive_tokens: 6000, benchmark_runs: 2, benchmark_tokens: 3000 },
    ],
  };

  it("renders the interactive surface's cards alone by default", () => {
    const html = usageHeaderCards(stats);
    expect(html).toContain("25k");
    expect(html).toContain("95%");
    expect(html).toContain("Cache hit");
    // Estimated cost renders nowhere — see render/usage.js.
    expect(html).not.toContain("Cost");
    expect(html).toContain("<b>2</b><span>Active days</span>");
    // The benchmark totals belong to the Benchmarks tab, not this strip.
    expect(html).not.toContain("90k");
    expect(html).not.toContain("Benchmark tokens");
  });

  it("renders the benchmark surface's cards without interactive-only columns", () => {
    const html = usageHeaderCards(stats, "benchmark");
    expect(html).toContain("90k");
    expect(html).toContain("Benchmark tokens");
    expect(html).toContain("Benchmark cells");
    expect(html).not.toContain("Cost");
    expect(html).toContain("<b>2</b><span>Active days</span>");
    // The cache-hit ratio is an interactive-run measurement — benchmark task
    // cells never report a provider cache breakdown.
    expect(html).not.toContain("Cache hit");
    expect(html).not.toContain("25k");
  });

  it("discloses run composition and keeps model rows in server order", () => {
    const html = usageModelSections(stats);
    expect(html).toContain("Interactive by model");
    expect(html).toContain("10 completed, 2 failed");
    expect(html).toContain("n/a"); // model-b's unreported hit rate
    // Server order (desc by total) is preserved.
    expect(html.indexOf("model-a")).toBeLessThan(html.indexOf("model-b"));
    // One surface per tab: the benchmark table is not on this panel.
    expect(html).not.toContain("Benchmarks by model");
  });

  it("labels the benchmark surface's table as cells with no per-cell cache data", () => {
    const html = usageModelSections(stats, "benchmark");
    expect(html).toContain("Benchmarks by model");
    expect(html).toContain("no per-cell cache data");
    expect(html).not.toContain("Interactive by model");
  });

  it("answers which run spent it: the recent-runs table names run and suite", () => {
    const stats = {
      benchmark: {
        run_count: 2,
        total_tokens: 220,
        models: [],
        recent_runs: [
          { run_id: "r-new", benchmark_id: "spend-b", benchmark_name: "Named Suite", cells: 2, total_tokens: 60, cost_usd: null, finished_at: "2026-10-30T01:00:00Z" },
          { run_id: "r-old", label: "release", benchmark_id: "spend-b", benchmark_name: "Named Suite", cells: 1, total_tokens: 150, cost_usd: 0.5, finished_at: "2026-10-30T00:30:00Z" },
        ],
      },
    };
    const html = usageModelSections(stats, "benchmark");
    expect(html).toContain("Recent runs");
    // The unlabeled run falls back to its id; the labeled one carries the
    // operator's word. The suite renders by NAME.
    expect(html).toContain("r-new");
    expect(html).toContain("release");
    expect(html).toContain("Named Suite");
    // The payload's per-run cost fields render nowhere — see render/usage.js.
    expect(html).not.toContain("unknown");
    expect(html).not.toContain("$0.5000");
    expect(html).not.toContain(">Cost<");
    // Absent on a legacy payload → no empty card.
    const legacy = usageModelSections({ benchmark: { run_count: 1, models: [] } }, "benchmark");
    expect(legacy).not.toContain("Recent runs");
  });

  it("keeps the per-status composition off the card title line", () => {
    // Regression: the status string rode the head's <small> inline with the
    // title — six raw statuses wrapped "Interactive by model" onto two ragged
    // lines. It now renders as its own note line under the head.
    const html = usageModelSections(stats);
    expect(html).toContain("<small>12 terminal runs</small>");
    expect(html).toContain('class="card-note">10 completed, 2 failed</p>');
  });

  it("drops the cache columns when a surface has no reported breakdown", () => {
    // The benchmark surface's task cells never carry provider cache data —
    // two columns of 0 / n/a under a "no per-cell cache data" note read as
    // broken data. The columns are dropped; the interactive table keeps its
    // own (that surface does report).
    const tpl = document.createElement("template");
    tpl.innerHTML = usageModelSections(stats).trim();
    const interactiveHeads = [...tpl.content.querySelectorAll(".usage-table th")].map((th) => th.textContent);
    expect(interactiveHeads).toEqual(["Model", "Runs", "Prompt", "Completion", "Total", "Cached", "Hit"]);

    const benchmarkTpl = document.createElement("template");
    benchmarkTpl.innerHTML = usageModelSections(stats, "benchmark").trim();
    const benchmarkTables = benchmarkTpl.content.querySelectorAll(".usage-table");
    expect(benchmarkTables).toHaveLength(1);
    const benchmarkHeads = [...benchmarkTables[0].querySelectorAll("th")].map((th) => th.textContent);
    expect(benchmarkHeads).toEqual(["Model", "Cells", "Prompt", "Completion", "Total"]);
  });

  it("renders a no-coverage model's cached cell as — never a bare 0", () => {
    // A model whose provider calls never reported a breakdown has no
    // cached-token measurement; "0" reads as a measured all-miss (the same
    // honesty the Hit column's "n/a" carries).
    const noCoverage = {
      ...stats,
      interactive: {
        ...stats.interactive,
        models: [
          { model: "reports", run_count: 1, prompt_tokens: 100, completion_tokens: 10, total_tokens: 110, cached_tokens: 90, cache_reported_calls: 3, cache_hit_rate_bps: 9000 },
          { model: "silent", run_count: 1, prompt_tokens: 100, completion_tokens: 10, total_tokens: 110, cached_tokens: 0, cache_reported_calls: 0, cache_hit_rate_bps: null },
        ],
      },
    };
    const html = usageModelSections(noCoverage);
    const tpl = document.createElement("template");
    tpl.innerHTML = html.trim();
    const rows = [...tpl.content.querySelectorAll(".usage-table tbody tr")];
    const silent = rows.find((tr) => tr.querySelector(".model-name")?.textContent === "silent");
    const cells = [...silent.querySelectorAll("td.num")].map((td) => td.textContent);
    // runs · prompt · completion · total · cached(—) · hit(n/a)
    expect(cells).toEqual(["1", "100", "10", "110", "—", "n/a"]);
  });

  it("usagePanel shows the loading, error-retry, and populated shapes", () => {
    state.usageStats = null;
    state.usageStatsError = null;
    expect(usagePanel()).toContain("Loading usage stats");

    state.usageStatsError = "gateway down";
    expect(usagePanel()).toContain("gateway down");
    expect(usagePanel()).toContain("retry-usage-stats");

    state.usageStatsError = null;
    state.usageStats = stats;
    const html = usagePanel();
    expect(html).toContain("all time · UTC days");
    expect(html).toContain("usage-heat-variant");
    expect(html).toContain("Daily activity");
    expect(html).toContain("Interactive spend");
    expect(html).not.toContain("Benchmark spend");

    // The Benchmarks tab's panel is the same component pointed at the other
    // surface — same window label, its own heading and calendar.
    const benchmarkHtml = usagePanel("benchmark");
    expect(benchmarkHtml).toContain("Benchmark spend");
    expect(benchmarkHtml).toContain("Daily benchmark activity");
    expect(benchmarkHtml).toContain("all time · UTC days");
    expect(benchmarkHtml).not.toContain("Interactive spend");
  });
});

// The daily-tokens line: the series it draws, the numbers above it, and the
// window control that slices it.
describe("daily tokens trend", () => {
  const today = new Date("2026-08-30T12:00:00Z"); // a Sunday
  const days = [
    { date: "2026-08-24", interactive_runs: 0, interactive_tokens: 0, benchmark_runs: 0, benchmark_tokens: 0 },
    { date: "2026-08-27", interactive_runs: 2, interactive_tokens: 100, benchmark_runs: 0, benchmark_tokens: 0 },
    { date: "2026-08-30", interactive_runs: 1, interactive_tokens: 900, benchmark_runs: 3, benchmark_tokens: 40 },
  ];

  it("zero-fills the window and always ends today", () => {
    const series = trendSeries(days, { window: "7", today });
    expect(series).toHaveLength(7);
    expect(series[0].date).toBe("2026-08-24");
    expect(series[series.length - 1].date).toBe("2026-08-30");
    // A day the server has no row for is a zero point, never a gap in the line.
    expect(series.find((day) => day.date === "2026-08-25")).toEqual({ date: "2026-08-25", tokens: 0, runs: 0 });
    expect(series.find((day) => day.date === "2026-08-27").tokens).toBe(100);
  });

  it("counts only the requested surface's tokens", () => {
    const series = trendSeries(days, { window: "7", surface: "benchmark", today });
    expect(series.find((day) => day.date === "2026-08-30")).toEqual({ date: "2026-08-30", tokens: 40, runs: 3 });
    expect(trendSeries(days, { window: "7", today }).find((day) => day.date === "2026-08-30").tokens).toBe(900);
  });

  it("falls back to 30 days for an unknown window width", () => {
    expect(trendSeries(days, { window: "banana", today })).toHaveLength(30);
  });

  it("summarizes total, peak day, and an average over ACTIVE days only", () => {
    const series = trendSeries([...days, { date: "2026-08-29", interactive_runs: 3, interactive_tokens: 500, benchmark_runs: 0, benchmark_tokens: 0 }], { window: "7", today });
    const summary = trendSummary(series);
    expect(summary.total).toBe(1500);
    expect(summary.peakTokens).toBe(900);
    expect(summary.peakDate).toBe("2026-08-30");
    expect(summary.activeDays).toBe(3);
    // 1500 spread over the 3 days that spent, not over 7 calendar days.
    expect(summary.averageTokens).toBe(500);
  });

  it("reports no peak and a zero average when the window is quiet", () => {
    expect(trendSummary(trendSeries([], { window: "7", today }))).toEqual({
      total: 0, peakTokens: 0, peakDate: null, averageTokens: 0, activeDays: 0, windowDays: 7,
    });
  });

  it("rounds the axis ceiling and thins labels so 90 days stays readable", () => {
    expect(niceCeil(413271)).toBe(500000);
    expect(niceCeil(1000)).toBe(1000);
    expect(niceCeil(0)).toBe(1);
    expect(trendLabelStep(7)).toBe(1);
    expect(trendLabelStep(30)).toBe(5);
    expect(trendLabelStep(90)).toBe(15);
    // Horizontal room per day: a 7-day line gets room to breathe, a 90-day one
    // runs into the scroll container rather than stretching to fit.
    expect(trendStep(7)).toBe(56);
    expect(trendStep(30)).toBe(34);
    expect(trendStep(90)).toBe(20);
  });

  it("draws one hit column per day, a dot per spend-bearing day, and rings today", () => {
    const tpl = document.createElement("template");
    tpl.innerHTML = dailyTrendChart(trendSeries(days, { window: "7", today })).trim();
    expect(tpl.content.querySelector("svg.usage-trend")).not.toBeNull();
    expect(tpl.content.querySelectorAll(".usage-trend-hit")).toHaveLength(7);
    expect(tpl.content.querySelectorAll("circle.usage-trend-dot")).toHaveLength(2);
    expect(tpl.content.querySelector(".usage-trend-line").getAttribute("d")).toContain("L");
    expect(tpl.content.querySelector(".usage-trend-area").getAttribute("d")).toContain("Z");
    // Today's point is the ringed one, and it carries the day's tooltip.
    expect(tpl.content.querySelector("circle.usage-trend-dot-now title").textContent).toContain("2026-08-30");
  });

  it("says so instead of drawing a flat line when the window has no spend", () => {
    const empty = dailyTrendChart(trendSeries([], { window: "7", today }));
    expect(empty).toContain("No tokens recorded in the last 7 days");
    expect(empty).not.toContain("<svg");
  });

  it("usagePanel carries the trend card, its window control, and the in-flight caveat", () => {
    // Days are relative to now: the chart's window always ends today, so a
    // fixture pinned to a fixed date would fall outside it and render the
    // quiet-window state instead of a line.
    const dayKey = (back) => new Date(Date.now() - back * 86_400_000).toISOString().slice(0, 10);
    state.usageStats = {
      since: null, until: null,
      interactive: { run_count: 1, total_tokens: 900, cache_reported_calls: 0, cache_hit_rate_bps: null, runs_by_status: {}, models: [] },
      benchmark: { run_count: 1, total_tokens: 40, cache_reported_calls: 0, cache_hit_rate_bps: null, runs_by_status: {}, models: [] },
      days: [
        { date: dayKey(2), interactive_runs: 1, interactive_tokens: 900, benchmark_runs: 0, benchmark_tokens: 0 },
        { date: dayKey(0), interactive_runs: 3, interactive_tokens: 40, benchmark_runs: 1, benchmark_tokens: 40 },
      ],
    };
    state.usageTrendWindow = "30";
    const html = usagePanel();
    const tpl = document.createElement("template");
    tpl.innerHTML = html.trim();
    expect(tpl.content.querySelector(".usage-trend-card")).not.toBeNull();
    expect(tpl.content.querySelector("svg.usage-trend")).not.toBeNull();
    const windows = [...tpl.content.querySelectorAll('.usage-trend-toggle .seg[data-action="usage-trend-window"]')]
      .map((button) => button.dataset.window);
    expect(windows).toEqual(["7", "30", "90"]);
    expect(tpl.content.querySelector(".usage-trend-summary").textContent).toContain("Peak day");
    // The honest reason today's point can sit still while a run streams.
    expect(html).toContain("aren't counted until they finish");
  });
});

describe("estimated cost stays unrendered", () => {
  // render/usage.js deliberately draws no cost figures: the gateway still
  // computes `estimated_cost_usd`/`unpriced_tokens`, but the models in use
  // resolve no price (every cell read "unknown") and a list-price estimate
  // would mislead next to provider dashboards showing billed cost. These
  // tests pin that absence even when the payload carries fully priced rows.
  const pricedStats = {
    since: null,
    until: null,
    interactive: {
      run_count: 2,
      total_tokens: 1000,
      estimated_cost_usd: 0.1234,
      unpriced_tokens: 0,
      cache_hit_rate_bps: null,
      cache_reported_calls: 0,
      runs_by_status: {},
      models: [
        { model: "priced-model", run_count: 2, prompt_tokens: 800, completion_tokens: 200, total_tokens: 1000, cached_tokens: 0, cache_miss_tokens: 800, cache_reported_calls: 0, cache_hit_rate_bps: null, estimated_cost_usd: 0.1234 },
        { model: "mystery-model", run_count: 1, prompt_tokens: 0, completion_tokens: 0, total_tokens: 0, cached_tokens: 0, cache_reported_calls: 0, cache_hit_rate_bps: null, estimated_cost_usd: null },
      ],
    },
    benchmark: {
      run_count: 1,
      total_tokens: 500,
      estimated_cost_usd: 0,
      unpriced_tokens: 500,
      cache_hit_rate_bps: null,
      cache_reported_calls: 0,
      runs_by_status: {},
      models: [
        { model: "mystery-model", run_count: 1, prompt_tokens: 500, completion_tokens: 0, total_tokens: 500, cached_tokens: 0, cache_reported_calls: 0, cache_hit_rate_bps: null, estimated_cost_usd: null },
      ],
    },
    days: [],
  };

  it("header cards carry no cost figure even for fully priced payloads", () => {
    const html = usageHeaderCards(pricedStats);
    expect(html).toContain("1k"); // tokens still render
    expect(html).not.toContain("Cost");
    expect(html).not.toContain("$0.1234");
    const benchmarkHtml = usageHeaderCards(pricedStats, "benchmark");
    expect(benchmarkHtml).not.toContain("Cost");
    expect(benchmarkHtml).not.toContain("unknown");
  });

  it("names the cache absence in the strip, not in a hover", () => {
    // A caveat that lives only in a title attribute is a caveat the operator
    // never reads: the card's own label carries it.
    const caveated = {
      since: null,
      until: null,
      interactive: {
        run_count: 3,
        total_tokens: 1000,
        estimated_cost_usd: 0.5,
        unpriced_tokens: 400,
        cache_hit_rate_bps: null,
        cache_reported_calls: 0,
        runs_by_status: {},
        models: [],
      },
      benchmark: { run_count: 0, total_tokens: 0, runs_by_status: {}, models: [] },
      days: [],
    };
    const html = usageHeaderCards(caveated);
    expect(html).toContain("<b>n/a</b><span>Cache hit (n/a: no breakdown reported)</span>");
    // The hover-only wording is gone: the caveat is on the surface.
    expect(html).not.toContain("no provider call reported a breakdown");

    // A measured rate carries no caveat at all.
    const measured = {
      ...caveated,
      interactive: { ...caveated.interactive, cache_hit_rate_bps: 4200 },
    };
    expect(usageHeaderCards(measured)).toContain("<b>42%</b><span>Cache hit</span>");
  });

  it("model tables never grow a Cost column, priced rows or not", () => {
    const html = usageModelSections(pricedStats);
    const tpl = document.createElement("template");
    tpl.innerHTML = html.trim();
    const tables = tpl.content.querySelectorAll(".usage-table");
    const heads = [...tables[0].querySelectorAll("th")].map((th) => th.textContent);
    expect(heads).toEqual(["Model", "Runs", "Prompt", "Completion", "Total"]);
    const priced = [...tables[0].querySelectorAll("tbody tr")]
      .find((tr) => tr.querySelector(".model-name")?.textContent === "priced-model");
    const cells = [...priced.querySelectorAll("td.num")].map((td) => td.textContent);
    expect(cells).toEqual(["2", "800", "200", "1k"]);
    expect(html).not.toContain("$0.1234");
  });

  it("legacy payloads without cost fields render the same tables", () => {
    const legacy = {
      since: null,
      until: null,
      interactive: { run_count: 1, total_tokens: 10, runs_by_status: {}, cache_reported_calls: 0, models: [{ model: "old", run_count: 1, prompt_tokens: 5, completion_tokens: 5, total_tokens: 10 }] },
      benchmark: { run_count: 0, total_tokens: 0, runs_by_status: {}, models: [] },
      days: [],
    };
    const html = usageModelSections(legacy);
    expect(html).not.toContain(">Cost<");
    expect(usageHeaderCards(legacy)).not.toContain("Interactive cost");
  });

  describe("endpoint-resolved providers and peak windows", () => {
    const providerStats = {
      interactive: { run_count: 3, total_tokens: 30, runs_by_status: {}, cache_reported_calls: 0, models: [] },
      benchmark: { run_count: 0, total_tokens: 0, runs_by_status: {}, models: [] },
      days: [],
      providers: [
        { provider: "OpenRouter", host: "openrouter.ai", model: "deepseek/deepseek-v4.1-flash", runs: 2, completed_runs: 1, attempts: 5, attempts_reported_runs: 2, prompt_tokens: 1000, uncached_input_tokens: 100, cached_input_tokens: 900, completion_tokens: 20, total_tokens: 1020 },
        { provider: "(profile removed)", host: null, model: "glm-5.3-flash", runs: 1, completed_runs: 1, attempts: 0, attempts_reported_runs: 0, prompt_tokens: 10, uncached_input_tokens: 10, cached_input_tokens: 0, completion_tokens: 0, total_tokens: 10 },
      ],
      peaks: { windows: [
        { seconds: 3600, max_requests: 3, max_requests_window_end: "2026-11-20T20:41:03Z", max_tokens: 9000, max_tokens_window_end: "2026-11-20T19:10:00Z" },
        { seconds: 18000, max_requests: 8, max_requests_window_end: "2026-11-20T20:41:03Z", max_tokens: 12000, max_tokens_window_end: "2026-11-20T20:41:03Z" },
      ] },
    };

    it("renders one row per provider with shares and UTC-stamped peak windows", () => {
      const html = usageProviderSections(providerStats);
      expect(html).toContain("Spend by inference provider");
      expect(html).toContain("OpenRouter<small class=\"muted\">openrouter.ai</small>");
      expect(html).toContain("(profile removed)");
      // Share of total tokens: 1020 / 1030 and 10 / 1030.
      expect(html).toContain(">99%<");
      expect(html).toContain(">1.0%<");
      expect(html).toContain(">50%<");
      expect(html).toContain("Peak usage windows");
      expect(html).toContain("1 hour");
      expect(html).toContain("5 hours");
      expect(html).toContain("2026-11-20 20:41:03 UTC");
      expect(html).toContain("2026-11-20 19:10:00 UTC");
    });

    it("stays absent for a payload from an older gateway", () => {
      const legacy = { interactive: { run_count: 0, total_tokens: 0, runs_by_status: {}, models: [] }, benchmark: { run_count: 0, total_tokens: 0, runs_by_status: {}, models: [] }, days: [] };
      expect(usageProviderSections(legacy)).toBe("");
      expect(usageProviderSections(null)).toBe("");
      expect(usageProviderSections({ providers: [], peaks: null })).toContain("No interactive spend recorded yet.");
    });
  });
});
