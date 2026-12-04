import { describe, it, expect, beforeEach, vi } from "vitest";

const invokeMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args) => invokeMock(...args) }));

// Chart.js touches the canvas/DOM at import; stub it so the render/chart.js
// wrapper loads in the happy-dom test env without a real canvas implementation.
vi.mock("../lib/chart.js", () => ({
  Chart: vi.fn().mockImplementation(function () {
    this.update = vi.fn();
    this.destroy = vi.fn();
    this.data = {};
    this.options = {};
    return this;
  }),
}));

// Shell skeleton so state.js's top-level element bindings resolve before the
// module-level imports run (matches ux.test.js).
document.body.innerHTML = `
  <main id="app">
    <nav id="activityRail"></nav>
    <aside id="threadSidebar"></aside>
    <section id="chatWorkspace"></section>
    <aside id="inspectorPane"></aside>
    <aside id="operationsPanel"></aside>
    <footer id="appFooter"></footer>
  </main>
  <dialog id="modal"><div id="modalContent"></div></dialog>`;

const { state } = await import("../state.js");
const { analyticsPanel } = await import("../render/analytics.js");
const { runCardActions } = await import("../render.js");
await import("../actions.js");

function parse(html) {
  const tpl = document.createElement("template");
  tpl.innerHTML = html.trim();
  return tpl.content;
}

const TREND = [
  { run_id: "r1", benchmark_id: "oxmark-14", label: "rc-1", target_agent: "auto", started_at: "2026-06-01T00:00:00Z", score: 0.5 },
  { run_id: "r2", benchmark_id: "oxmark-14", label: "rc-2", target_agent: "auto", started_at: "2026-06-02T00:00:00Z", score: 1.0 },
];
const LEADERBOARD = [
  { model: "qwen", run_count: 2, task_count: 4, avg_score: 0.75, pass_rate: 0.5, avg_tokens: 135, total_tokens: 540 },
];
const FAILURES = [{ category: "mismatch", count: 3 }, { category: "timeout", count: 1 }];
// A populated usage rollup seeded in every beforeEach: the usage panel is part
// of analyticsPanel() now, and these tests assert the run-quality surfaces —
// a deterministic populated panel (no loading card, no empty tables) keeps
// their selectors pointed at the widgets under test. The usage panel's own
// behavior is covered by render/usage.test.js.
const USAGE = {
  since: null, until: null,
  interactive: {
    run_count: 1, total_tokens: 150, prompt_tokens: 100, completion_tokens: 50,
    cached_tokens: 80, cache_write_tokens: 0, cache_miss_tokens: 20, cache_reported_calls: 1,
    cache_hit_rate_bps: 8000, runs_by_status: { completed: 1 },
    models: [{ model: "model-a", run_count: 1, prompt_tokens: 100, completion_tokens: 50, total_tokens: 150, cached_tokens: 80, cache_write_tokens: 0, cache_miss_tokens: 20, cache_reported_calls: 1, cache_hit_rate_bps: 8000 }],
  },
  benchmark: {
    run_count: 1, total_tokens: 200, prompt_tokens: 160, completion_tokens: 40,
    cached_tokens: 0, cache_write_tokens: 0, cache_miss_tokens: 0, cache_reported_calls: 0,
    cache_hit_rate_bps: null, runs_by_status: {},
    models: [{ model: "model-b", run_count: 1, prompt_tokens: 160, completion_tokens: 40, total_tokens: 200, cached_tokens: 0, cache_write_tokens: 0, cache_miss_tokens: 0, cache_reported_calls: 0, cache_hit_rate_bps: null }],
  },
  days: [{ date: "2026-06-01", interactive_runs: 1, interactive_tokens: 150, benchmark_runs: 1, benchmark_tokens: 200 }],
};
describe("analyticsPanel — Benchmarks tab", () => {
  beforeEach(() => {
    state.usageStats = USAGE;
    state.usageStatsError = null;
    state.usageHeatVariant = "grid";
    state.benchmarkAnalytics = null;
    state.agentAnalytics = null;
    state.agentAnalyticsError = null;
    state.analyticsError = null;
    state.analyticsView = "overview";
    state.analyticsTab = "benchmarks";
    state.analyticsRunsPage = { runs: [], offset: 0, limit: 50, hasMore: true, loading: false, error: null };
  });

  it("shows a loading placeholder before analytics data lands", () => {
    const node = parse(analyticsPanel());
    expect(node.querySelector(".empty")?.textContent).toContain("Loading analytics");
  });

  it("announces the loading state as a live region", () => {
    // A11y: the load→data swap must be announced to SR users. The loading
    // section carries role=status / aria-live=polite so the swap is spoken.
    const node = parse(analyticsPanel());
    const section = node.querySelector("section.benchmark-section[role='status']");
    expect(section).not.toBeNull();
    expect(section.getAttribute("aria-live")).toBe("polite");
  });

  it("suppresses the 'N shown' count while the first runs page is still loading", () => {
    // Regression: the All-runs heading always showed "0 shown · more available"
    // even before the first page landed — contradicting the "Loading runs…"
    // body below it. The count is now suppressed until runs exist.
    state.analyticsRunsPage = { runs: [], offset: 0, limit: 50, hasMore: true, loading: true, error: null };
    const html = analyticsPanel();
    expect(html).not.toContain("shown");
    expect(html).toContain("Loading runs");
  });

  it("shows the 'N shown' count once runs have loaded", () => {
    state.analyticsRunsPage = {
      runs: [{ run_id: "r1", benchmark_id: "b", status: "complete", score: 0.7, started_at: "2026-06-01T00:00:00Z" }],
      offset: 0, limit: 50, hasMore: true, loading: false, error: null,
    };
    const html = analyticsPanel();
    expect(html).toContain("1 shown");
    expect(html).toContain("more available");
  });

  it("renders All-runs rows as clean table rows — no JS comment text leaks into the markup", () => {
    // Regression: a JS `//` comment written INSIDE the runRow template literal
    // rendered as literal page text, and because the text sat inside a <tr>
    // (outside any cell) the HTML parser foster-parented it out of the table —
    // the All-runs section showed a wall of prose instead of rows.
    state.analyticsRunsPage = {
      runs: [
        { run_id: "r1", benchmark_id: "b", status: "complete", score: 0.7, passed: 7, failed: 3, finished_at: "2026-06-01T00:00:00Z" },
        { run_id: "r2", benchmark_id: "b", status: "failed", score: 0.1, passed: 1, failed: 9, finished_at: "2026-06-02T00:00:00Z" },
      ],
      offset: 0, limit: 50, hasMore: false, loading: false, error: null,
    };
    const html = analyticsPanel();
    // The comment's own wording must never appear as rendered text.
    expect(html).not.toContain("// Chat-appropriate");
    expect(html).not.toContain("read as fresh next to an older row");
    const node = parse(html);
    const rows = node.querySelectorAll(".explorer-table tbody tr");
    expect(rows).toHaveLength(2);
    // Every row renders exactly its six cells (label, benchmark, status,
    // score, passed, finished) — stray text between cells is the leak shape.
    for (const row of rows) {
      expect(row.querySelectorAll("td")).toHaveLength(6);
    }
  });

  it("shows an inline error with retry when the dashboard load failed", () => {
    state.analyticsError = "gateway unreachable";
    const node = parse(analyticsPanel());
    const empty = node.querySelector(".empty");
    expect(empty?.textContent).toContain("Couldn't load analytics");
    expect(empty?.textContent).toContain("gateway unreachable");
    // The retry button re-triggers loadAnalytics.
    expect(node.querySelector('[data-action="retry-analytics"]')).not.toBeNull();
    // Must NOT show the loading placeholder when there is an error.
    expect(node.querySelector(".empty")?.textContent).not.toContain("Loading analytics");
  });

  it("shows an inline error with retry when the runs explorer load failed", () => {
    state.analyticsRunsPage.error = "500 internal";
    const html = analyticsPanel();
    expect(html).toContain("Couldn't load runs");
    const node = parse(html);
    expect(node.querySelector('[data-action="retry-analytics-runs"]')).not.toBeNull();
  });

  it("renders the score-over-time sparkline with one bar per trend point", () => {
    state.benchmarkAnalytics = { trend: TREND, leaderboard: [], failures: [], tokens: [] };
    const node = parse(analyticsPanel());
    const bars = node.querySelectorAll(".spark-bar");
    expect(bars).toHaveLength(2);
    // Each bar opens the scorecard for its run.
    expect(bars[0].dataset.run).toBe("r1");
    expect(bars[1].dataset.run).toBe("r2");
  });

  it("color-codes sparkline bars by score band (good/warn/bad)", () => {
    // 1.0 → good, 0.5 → warn, 0.2 → bad. Replaces the old binary ≥0.5 rule.
    state.benchmarkAnalytics = {
      trend: [
        { run_id: "r1", benchmark_id: "b", started_at: "2026-06-01T00:00:00Z", score: 1.0 },
        { run_id: "r2", benchmark_id: "b", started_at: "2026-06-02T00:00:00Z", score: 0.5 },
        { run_id: "r3", benchmark_id: "b", started_at: "2026-06-03T00:00:00Z", score: 0.2 },
      ],
      leaderboard: [],
      failures: [],
      tokens: [],
    };
    const node = parse(analyticsPanel());
    const bars = node.querySelectorAll(".spark-bar");
    expect(bars[0].className).toContain("good");
    expect(bars[1].className).toContain("warn");
    expect(bars[2].className).toContain("bad");
  });

  it("renders each trend point's uncertainty: CI when measured with repetition, n=1 caveat otherwise", () => {
    state.benchmarkAnalytics = {
      trend: [
        // Multi-sample run: CI + sample count.
        { run_id: "r1", benchmark_id: "b", started_at: "2026-06-01T00:00:00Z", score: 0.4, ci_low: 0.214, ci_high: 0.714, samples: 3 },
        // Single-execution run: explicit no-CI caveat.
        { run_id: "r2", benchmark_id: "b", started_at: "2026-06-02T00:00:00Z", score: 0.6, samples: 1 },
        // Legacy point with no uncertainty fields: stays bare.
        { run_id: "r3", benchmark_id: "b", started_at: "2026-06-03T00:00:00Z", score: 0.5 },
      ],
      leaderboard: [],
      failures: [],
      tokens: [],
    };
    const node = parse(analyticsPanel());
    const bars = node.querySelectorAll(".spark-bar");
    expect(bars[0].getAttribute("title")).toContain("40% [21–71%] (n=3)");
    expect(bars[1].getAttribute("title")).toContain("60% (n=1, no CI)");
    expect(bars[2].getAttribute("title")).toBe("b · 50%");
  });

  it("marks trend points with the definition version they executed (F16)", () => {
    state.benchmarkAnalytics = {
      trend: [
        // v7 run: the tooltip names the version so crossing a definition
        // boundary reads as a definition change, not model drift.
        { run_id: "r1", benchmark_id: "ha", started_at: "2026-06-01T00:00:00Z", score: 0.5, definition_version: 7 },
        // Legacy point without a version stays unversioned.
        { run_id: "r2", benchmark_id: "ha", started_at: "2026-06-02T00:00:00Z", score: 0.5 },
      ],
      leaderboard: [],
      failures: [],
      tokens: [],
    };
    const node = parse(analyticsPanel());
    const bars = node.querySelectorAll(".spark-bar");
    expect(bars[0].getAttribute("title")).toBe("ha · v7 50%");
    expect(bars[1].getAttribute("title")).toBe("ha · 50%");
  });

  it("renders the model leaderboard with a Tasks column so the CI has visible n", () => {
    state.benchmarkAnalytics = { trend: [], leaderboard: LEADERBOARD, failures: [], tokens: [] };
    const node = parse(analyticsPanel());
    const row = node.querySelector(".leaderboard-table tbody tr");
    const cells = row.querySelectorAll("td.num");
    // avg · pass · CI · runs · tasks · tokens
    expect(cells[4].textContent).toBe("4");
    expect(cells[3].textContent).toBe("2");
  });

  it("renders the model leaderboard ranked, with avg/pass/runs/tokens columns", () => {
    state.benchmarkAnalytics = { trend: [], leaderboard: LEADERBOARD, failures: [], tokens: [] };
    const node = parse(analyticsPanel());
    const row = node.querySelector(".leaderboard-table tbody tr");
    expect(row).not.toBeNull();
    expect(row.querySelector(".model-name").textContent).toBe("qwen");
    // Avg score 0.75 → 75%.
    expect(row.querySelectorAll("td.num")[0].textContent).toBe("75%");
  });

  it("wraps the wide model leaderboard in a scroll container so it doesn't overflow", () => {
    // The leaderboard has 9 columns; inside a half-width analytics card it
    // can't fit. The other wide tables (recent runs, explorer) already wrap in
    // .analytics-table-scroll — this one was missed.
    state.benchmarkAnalytics = { trend: [], leaderboard: LEADERBOARD, failures: [], tokens: [] };
    const node = parse(analyticsPanel());
    const leaderboard = node.querySelector(".leaderboard-table");
    expect(leaderboard.closest(".analytics-table-scroll")).not.toBeNull();
  });

  it("renders the failure breakdown stacked bar with a legend", () => {
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: FAILURES, tokens: [] };
    const node = parse(analyticsPanel());
    const segs = node.querySelectorAll(".stack-seg");
    expect(segs).toHaveLength(2);
    // mismatch (3) is wider than timeout (1).
    expect(parseFloat(segs[0].style.width)).toBeGreaterThan(parseFloat(segs[1].style.width));
    const legend = node.querySelectorAll(".stack-legend");
    expect(legend.length).toBeGreaterThanOrEqual(2);
  });

  it("renders token-usage bars by model, largest first, capped at 10", () => {
    const many = Array.from({ length: 12 }, (_, i) => ({ model: `model-${i}`, total_tokens: 100 - i }));
    state.benchmarkAnalytics = { trend: [], leaderboard: many, failures: [], tokens: [] };
    const node = parse(analyticsPanel());
    const rows = node.querySelectorAll(".token-row");
    expect(rows).toHaveLength(10);
    expect(rows[0].querySelector(".token-label").textContent).toBe("model-0");
    expect(rows[0].querySelector(".token-total").textContent).toBe("100");
    expect(node.querySelector(".analytics-tokens .card-head").textContent).toContain("by model");
  });

  it("falls back to empty states when each widget has no data", () => {
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    const node = parse(analyticsPanel());
    const empties = [...node.querySelectorAll(".analytics-card .empty")].map((e) => e.textContent);
    // Four dashboard cards, plus the trend card's own honest empty — its window
    // ends today and the fixture's only spend day is months back. The
    // interactive run-health empty lives on the Individual usage tab now.
    expect(empties).toHaveLength(5);
    expect(empties.some((t) => t.includes("finished runs"))).toBe(true);
    expect(empties.some((t) => t.includes("model-tagged"))).toBe(true);
    expect(empties.some((t) => t.includes("failures"))).toBe(true);
    expect(empties.some((t) => t.includes("model-tagged token data"))).toBe(true);
    expect(empties.some((t) => t.includes("No tokens recorded in the last 30 days"))).toBe(true);
  });
});

describe("analyticsPanel — Individual usage tab (the default)", () => {
  beforeEach(() => {
    state.usageStats = USAGE;
    state.usageStatsError = null;
    state.usageHeatVariant = "grid";
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = null;
    state.agentAnalyticsError = null;
    state.analyticsError = null;
    state.analyticsView = "overview";
    state.analyticsTab = "usage";
    state.analyticsRunsPage = { runs: [], offset: 0, limit: 50, hasMore: true, loading: false, error: null };
  });

  it("renders interactive run health and durable retry telemetry", () => {
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = {
      run_count: 3, successful_runs: 2, failed_runs: 1, active_runs: 0,
      total_prompt_tokens: 100, total_completion_tokens: 50, total_tokens: 150,
      total_tool_calls: 4, retry_events: 2, recovery_events: 1,
      average_duration_ms: 1200, p95_duration_ms: 2400,
      models: [{ agent: "or_small_grug", model: "deepseek-v4-flash", run_count: 3,
        successful_runs: 2, failed_runs: 1, total_tokens: 150, total_tool_calls: 4,
        retry_events: 2, average_duration_ms: 1200 }],
      channels: [{ key: "chat", run_count: 3, total_tokens: 150, retry_events: 2 }],
      events: [{ name: "oxloop.empty_response.retry", count: 2, run_count: 2 }],
      recent_runs: [{ run_id: "run-12345678-9abc-def0", session_id: "sess-1",
        session_title: "Fix the flaky gateway test", channel: "chat",
        model: "deepseek-v4-flash",
        selected_agent: "or_small_grug", status: "completed", started_at: "2026-06-01T00:00:00Z",
        finished_at: "2026-06-01T00:00:01Z", duration_ms: 1000, total_tool_calls: 2,
        prompt_tokens: 30, completion_tokens: 20, total_tokens: 50, retry_events: 1, recovery_events: 0 }],
    };
    const node = parse(analyticsPanel());
    expect(node.querySelector(".analytics-section-heading").textContent).toContain("Interactive run health");
    expect(node.querySelector(".analytics-kpis").textContent).toContain("67%");
    expect(node.querySelector(".analytics-run-breakdowns").textContent).toContain("oxloop.empty_response.retry");
    expect(node.querySelector(".analytics-recent-runs").textContent).toContain("completed");
  });

  it("renders provider first-token latency KPIs, per-model cells, and the coverage footnote", () => {
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = {
      run_count: 2, successful_runs: 2, failed_runs: 0, active_runs: 0,
      total_tokens: 100, total_tool_calls: 0, retry_events: 0,
      average_duration_ms: 1000, p95_duration_ms: 1200,
      provider_latency: {
        steps: 5, steps_measured: 4,
        first_token_avg_ms: 375, first_token_p50_ms: 300, first_token_p95_ms: 550,
        first_token_max_ms: 550, stream_open_avg_ms: 100, stream_open_p95_ms: 200,
        decode_tokens_per_second: 87.6, decode_steps: 4,
      },
      models: [
        { agent: "a", model: "streamed", run_count: 1, successful_runs: 1, failed_runs: 0,
          total_tokens: 50, retry_events: 0, average_duration_ms: 1000,
          provider_latency: { steps: 2, steps_measured: 2, first_token_avg_ms: 375,
            first_token_p50_ms: 300, first_token_p95_ms: 550, first_token_max_ms: 550,
            stream_open_avg_ms: 100, stream_open_p95_ms: 200,
            decode_tokens_per_second: 120, decode_steps: 2 } },
        { agent: "b", model: "whole-turn", run_count: 1, successful_runs: 1, failed_runs: 0,
          total_tokens: 50, retry_events: 0, average_duration_ms: 1000 },
      ],
      channels: [], events: [], recent_runs: [],
    };
    const node = parse(analyticsPanel());
    const kpis = node.querySelector(".analytics-kpis").textContent;
    expect(kpis).toContain("Avg first token");
    expect(kpis).toContain("375ms");
    expect(kpis).toContain("550ms");
    expect(kpis).toContain("88 tok/s");
    // Partial coverage is disclosed, never folded away — and the decode
    // rate names ITS OWN cohort beside the first-token one: the two
    // measurements cover different steps.
    const footnote = node.querySelector(".analytics-section .analytics-footnote");
    expect(footnote).not.toBeNull();
    expect(footnote.textContent).toContain("first-token stats cover 4 of 5 steps");
    expect(footnote.textContent).toContain("decode throughput covers 4 of 5 steps");
    // Per-model: measured model shows avg/p95, the whole-turn model reads "—".
    const breakdowns = node.querySelector(".analytics-run-breakdowns").textContent;
    expect(breakdowns).toContain("First token avg/p95");
    expect(breakdowns).toContain("375ms / 550ms");
    expect(breakdowns).toContain("—");
  });

  it("names the decode rate's cohort when it covers only part of the steps", async () => {    // A rate over 4 of 10 steps must not read as the run's whole speed: the
    // count rides the figure, in the panel's own footnote.
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = {
      run_count: 1, successful_runs: 1, failed_runs: 0, active_runs: 0,
      total_tokens: 100, total_tool_calls: 0, retry_events: 0,
      average_duration_ms: 1000, p95_duration_ms: 1200,
      provider_latency: {
        steps: 10, steps_measured: 10,
        first_token_avg_ms: 300, first_token_p50_ms: 280, first_token_p95_ms: 400,
        first_token_max_ms: 400, stream_open_avg_ms: 100, stream_open_p95_ms: 200,
        decode_tokens_per_second: 50, decode_steps: 4,
      },
      models: [], channels: [], events: [], recent_runs: [],
    };
    const node = parse(analyticsPanel());
    expect(node.querySelector(".analytics-kpis").textContent).toContain("50 tok/s");
    const footnote = node.querySelector(".analytics-section .analytics-footnote");
    expect(footnote).not.toBeNull();
    expect(footnote.textContent).toContain("decode throughput covers 4 of 10 steps");
    // The first-token cohort covered every step — no note about it.
    expect(footnote.textContent).not.toContain("first-token stats cover");
  });

  it("names the usage absence when the provider reported no usage", () => {
    // The windows were measured; the provider just never reported the
    // tokens. That is a different absence from "no window was measured",
    // and the KPI says which one it is reporting.
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = {
      run_count: 1, successful_runs: 1, failed_runs: 0, active_runs: 0,
      total_tokens: 100, total_tool_calls: 0, retry_events: 0,
      average_duration_ms: 1000, p95_duration_ms: 1200,
      provider_latency: {
        steps: 4, steps_measured: 4,
        first_token_avg_ms: 300, first_token_p50_ms: 280, first_token_p95_ms: 400,
        first_token_max_ms: 400, stream_open_avg_ms: 100, stream_open_p95_ms: 200,
        decode_tokens_per_second: null, decode_steps: 0, usage_less_steps: 3,
      },
      models: [], channels: [], events: [], recent_runs: [],
    };
    const node = parse(analyticsPanel());
    expect(node.querySelector(".analytics-kpis").textContent).toContain("n/a");
    const footnote = node.querySelector(".analytics-section .analytics-footnote");
    expect(footnote).not.toBeNull();
    expect(footnote.textContent).toContain("decode throughput: n/a — the provider reported no usage");
  });

  it("names what the models table left out, and a cell's own coverage", () => {
    // Twelve models in the payload: the table shows the top ten by tokens
    // and says so, so ten rows never read as the whole fleet. And a model
    // whose first-token numbers cover only part of its steps names that
    // count in the cell, not only in the hover.
    const models = Array.from({ length: 12 }, (_, index) => ({
      agent: "a", model: `model-${index}`, run_count: 1, successful_runs: 1, failed_runs: 0,
      total_tokens: 1000 - index, retry_events: 0, average_duration_ms: 1000,
    }));
    models[0].provider_latency = {
      steps: 5, steps_measured: 4,
      first_token_avg_ms: 375, first_token_p50_ms: 300, first_token_p95_ms: 550,
      first_token_max_ms: 550, stream_open_avg_ms: 100, stream_open_p95_ms: 200,
      decode_tokens_per_second: 50, decode_steps: 4,
    };
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = {
      run_count: 12, successful_runs: 12, failed_runs: 0, active_runs: 0,
      total_tokens: 12000, total_tool_calls: 0, retry_events: 0,
      average_duration_ms: 1000, p95_duration_ms: 1200,
      provider_latency: {
        steps: 12, steps_measured: 12,
        first_token_avg_ms: 300, first_token_p50_ms: 280, first_token_p95_ms: 400,
        first_token_max_ms: 400, stream_open_avg_ms: 100, stream_open_p95_ms: 200,
        decode_tokens_per_second: 50, decode_steps: 12,
      },
      models,
      channels: [], events: [], recent_runs: [],
    };
    const node = parse(analyticsPanel());
    const table = node.querySelector(".analytics-run-breakdowns");
    // The truncation is named: ten rows are not the whole fleet.
    expect(table.textContent).toContain("the top 10 of 12 models by tokens");
    // The cell names its own coverage — the count is not hover-only.
    expect(table.textContent).toContain("375ms / 550ms (4 of 5 steps)");
  });

  it("renders provider latency as n/a with no footnote when nothing measured a first token", () => {
    // Coverage-gated like every honest number here: zero measured steps is
    // "n/a", never a fabricated 0 ms, and no coverage note when there is no
    // gap to explain.
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = {
      run_count: 1, successful_runs: 1, failed_runs: 0, active_runs: 0,
      total_tokens: 100, total_tool_calls: 0, retry_events: 0,
      average_duration_ms: 1000, p95_duration_ms: 1200,
      provider_latency: {
        steps: 3, steps_measured: 0,
        first_token_avg_ms: 0, first_token_p50_ms: 0, first_token_p95_ms: 0,
        first_token_max_ms: 0, stream_open_avg_ms: 0, stream_open_p95_ms: 0,
        decode_tokens_per_second: null, decode_steps: 0,
      },
      models: [], channels: [], events: [], recent_runs: [],
    };
    const node = parse(analyticsPanel());
    expect(node.querySelector(".analytics-kpis").textContent).toContain("n/a");
    // The decode rate has no rate either — and its absence names its
    // reason, so a bare "n/a" never stands alone.
    const footnote = node.querySelector(".analytics-section .analytics-footnote");
    expect(footnote).not.toBeNull();
    expect(footnote.textContent).toContain("decode throughput: n/a — no step measured a decode window");
    // The first-token gap has no partial coverage to explain.
    expect(footnote.textContent).not.toContain("first-token stats cover");
  });

  it("renders n/a latency KPIs for legacy payloads without provider_latency", () => {
    // A gateway predating the field must not crash the panel.
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = {
      run_count: 1, successful_runs: 1, failed_runs: 0, active_runs: 0,
      total_tokens: 100, total_tool_calls: 0, retry_events: 0,
      average_duration_ms: 1000, p95_duration_ms: 1200,
      models: [], channels: [], events: [], recent_runs: [],
    };
    const node = parse(analyticsPanel());
    const kpis = node.querySelector(".analytics-kpis").textContent;
    expect(kpis).toContain("Avg first token");
    expect(kpis).toContain("n/a");
  });

  it("renders the Run cell as the thread name with the run id on hover", () => {
    // The run id alone reads as an opaque key; the session title is the
    // operator's mental key. Full precision (the untruncated run id, plus the
    // name) stays one hover away.
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = agentAnalyticsWithRecentRuns([
      { run_id: "ffe69d70aa11bb22", session_id: "sess-1", session_title: "Fix the flaky gateway test",
        channel: "api", model: "m", selected_agent: "or_small_grug", status: "completed",
        started_at: "2026-06-01T00:00:00Z", finished_at: "2026-06-01T00:04:57Z", duration_ms: 297000,
        total_tool_calls: 10, total_tokens: 485000, retry_events: 0 },
    ]);
    const node = parse(analyticsPanel());
    const cell = node.querySelector(".analytics-recent-runs tbody td");
    expect(cell.textContent).toBe("Fix the flaky gateway test");
    expect(cell.getAttribute("title")).toContain("ffe69d70aa11bb22");
    expect(cell.getAttribute("title")).toContain("Fix the flaky gateway test");
  });

  it("falls back to the short run id when a run's session has no title", () => {
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = agentAnalyticsWithRecentRuns([
      { run_id: "ffe69d70aa11bb22", session_id: "sess-deleted", channel: "api", model: "m",
        status: "completed", started_at: "2026-06-01T00:00:00Z", finished_at: "2026-06-01T00:01:00Z",
        duration_ms: 60000, total_tool_calls: 1, total_tokens: 1000, retry_events: 0 },
    ]);
    const node = parse(analyticsPanel());
    const cell = node.querySelector(".analytics-recent-runs tbody td");
    expect(cell.textContent).toBe("ffe69d70");
    expect(cell.getAttribute("title")).toBe("ffe69d70aa11bb22");
  });

  it("labels title-less benchmark cell runs by cell, not a column of 'benchmar'", async () => {
    // Benchmark cell run ids are "benchmark-task:<uuid>:<task>:<cell>:s<n>";
    // their 8-char prefix is always "benchmar", which rendered a dozen
    // identical meaningless cells in the Run column.
    const { recentRunLabel } = await import("../render/analytics.js");
    expect(recentRunLabel({
      run_id: "benchmark-task:7582d38f-08be-4794-b5a8-3a9a11336538:1:7:s2",
    })).toBe("cell 1·7·s2");
    expect(recentRunLabel({ run_id: "ffe69d70aa11bb22" })).toBe("ffe69d70");
    expect(recentRunLabel({ session_title: "Named", run_id: "benchmark-task:x:1:1:s1" })).toBe("Named");
  });

  it("renders a When column with rail recency and the full instant on hover", () => {
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = agentAnalyticsWithRecentRuns([
      { run_id: "r1", session_id: "s1", session_title: "Just finished", channel: "desktop", model: "m",
        status: "completed", started_at: new Date().toISOString(), finished_at: new Date().toISOString(),
        duration_ms: 1000, total_tool_calls: 1, total_tokens: 100, retry_events: 0 },
    ]);
    const node = parse(analyticsPanel());
    const headers = [...node.querySelectorAll(".analytics-recent-runs thead th")].map((th) => th.textContent);
    expect(headers).toEqual(["Run", "When", "Channel", "Profile/model", "Status", "Duration", "Tokens", "Tools", "Recovery retries"]);
    const when = node.querySelectorAll(".analytics-recent-runs tbody td")[1];
    expect(when.textContent).toBe("now");
    expect(when.getAttribute("title")).toBeTruthy();
  });

  it("humanizes durations of a minute and beyond, keeping exact ms on hover", () => {
    // "2663s" reads as an uptime log, not a duration; sub-minute precision
    // stays ms/s. The exact value rides the cell's hover title.
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = agentAnalyticsWithRecentRuns([
      { run_id: "r1", session_id: "s1", session_title: "Long", channel: "api", model: "m",
        status: "max_iterations", started_at: "2026-06-01T00:00:00Z", finished_at: "2026-06-01T00:44:23Z",
        duration_ms: 2663000, total_tool_calls: 58, total_tokens: 100, retry_events: 0 },
      { run_id: "r2", session_id: "s2", session_title: "Short", channel: "api", model: "m",
        status: "completed", started_at: "2026-06-01T00:00:00Z", finished_at: "2026-06-01T00:00:00Z",
        duration_ms: 820, total_tool_calls: 1, total_tokens: 100, retry_events: 0 },
    ]);
    state.agentAnalytics.average_duration_ms = 297000;
    state.agentAnalytics.p95_duration_ms = 4321000;
    const node = parse(analyticsPanel());
    const rows = node.querySelectorAll(".analytics-recent-runs tbody tr");
    expect(rows[0].textContent).toContain("44m 23s");
    expect(rows[0].querySelector("td.num").getAttribute("title")).toBe("2663000 ms");
    expect(rows[1].textContent).toContain("820ms");
    // KPI durations share the vocabulary.
    expect(node.querySelector(".analytics-kpis").textContent).toContain("4m 57s");
    expect(node.querySelector(".analytics-kpis").textContent).toContain("1h 12m");
  });

  it("tints the runs the runtime calls failures, whatever their status word", () => {
    // The classification is the runtime's own — the `failed` flag on the
    // payload's run row, the same one the success rate counts. A status word
    // the surface never learned ("llm_error") is still a run the agent lost,
    // and an operator's own stop is not.
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = agentAnalyticsWithRecentRuns([
      { run_id: "r1", session_id: "s1", session_title: "Lost", channel: "api", model: "m",
        status: "max_iterations", failed: true, started_at: "2026-06-01T00:00:00Z", duration_ms: 1000,
        total_tool_calls: 1, total_tokens: 100, retry_events: 0 },
      { run_id: "r2", session_id: "s2", session_title: "Provider error", channel: "api", model: "m",
        status: "llm_error", failed: true, started_at: "2026-06-01T00:00:00Z", duration_ms: 1000,
        total_tool_calls: 1, total_tokens: 100, retry_events: 0 },
      { run_id: "r3", session_id: "s3", session_title: "Stopped", channel: "api", model: "m",
        status: "cancelled", failed: false, started_at: "2026-06-01T00:00:00Z", duration_ms: 1000,
        total_tool_calls: 1, total_tokens: 100, retry_events: 0 },
      { run_id: "r4", session_id: "s4", session_title: "Fine", channel: "api", model: "m",
        status: "completed", failed: false, started_at: "2026-06-01T00:00:00Z", duration_ms: 1000,
        total_tool_calls: 1, total_tokens: 100, retry_events: 0 },
    ]);
    const node = parse(analyticsPanel());
    const statuses = [...node.querySelectorAll(".analytics-recent-runs tbody tr")].map(
      (tr) => tr.querySelectorAll("td")[4]
    );
    expect(statuses[0].className).toBe("analytics-failed");
    expect(statuses[0].textContent).toBe("max_iterations");
    // The status word the surface does not know still reads as a failure.
    expect(statuses[1].className).toBe("analytics-failed");
    expect(statuses[1].textContent).toBe("llm_error");
    expect(statuses[2].className).toBe("");
    expect(statuses[3].className).toBe("");
  });

  it("names a partial reasoning count in the cell itself", () => {
    // A partial count must say so where the number is — in the cell, not in a
    // footnote at the table's bottom and not in the hover alone.
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = {
      run_count: 1, successful_runs: 1, failed_runs: 0, active_runs: 0,
      total_tokens: 100, total_tool_calls: 2, retry_events: 0,
      average_duration_ms: 1000, p95_duration_ms: 1200,
      models: [{ agent: "a", model: "m", run_count: 1, successful_runs: 1, failed_runs: 0,
        total_tokens: 100, reported_reasoning_tokens: 500, reasoning_tokens_complete: false,
        retry_events: 0, average_duration_ms: 1000 }],
      channels: [], events: [], recent_runs: [],
    };
    const node = parse(analyticsPanel());
    // The cell carries the caveat where the number is.
    const cell = [...node.querySelectorAll(".leaderboard-table tbody td")]
      .find((td) => td.textContent.includes("(partial)"));
    expect(cell).toBeTruthy();
    expect(cell.textContent).toContain("500");
    // The reason rides the cell's hover.
    expect(cell.getAttribute("title")).toContain("partial");
  });

  it("names the size of a partial reasoning count in the cell", () => {
    // "(partial)" says the count is short but not by how much — a row
    // missing one run and a row missing most of them read the same. The
    // payload's per-model row carries the count, so the cell names it.
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = {
      run_count: 2, successful_runs: 2, failed_runs: 0, active_runs: 0,
      total_tokens: 100, total_tool_calls: 2, retry_events: 0,
      average_duration_ms: 1000, p95_duration_ms: 1200,
      models: [{ agent: "a", model: "m", run_count: 2, successful_runs: 2, failed_runs: 0,
        total_tokens: 100, reported_reasoning_tokens: 500, reasoning_tokens_complete: false,
        reasoning_complete_runs: 1,
        retry_events: 0, average_duration_ms: 1000 }],
      channels: [], events: [], recent_runs: [],
    };
    const node = parse(analyticsPanel());
    const cell = [...node.querySelectorAll(".leaderboard-table tbody td")]
      .find((td) => td.textContent.includes("1 of 2 runs"));
    expect(cell).toBeTruthy();
    expect(cell.textContent).toContain("500");
    // The count replaces the bare marker — the size IS the disclosure.
    expect(cell.textContent).not.toContain("(partial)");
    expect(cell.getAttribute("title")).toContain("1 of 2 runs reported a complete count");
  });

  it("renders no reasoning coverage note when every run reported a count", () => {
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = {
      run_count: 2, successful_runs: 2, failed_runs: 0, active_runs: 0,
      total_tokens: 100, total_tool_calls: 2, retry_events: 0,
      average_duration_ms: 1000, p95_duration_ms: 1200,
      models: [{ agent: "a", model: "m", run_count: 2, successful_runs: 2, failed_runs: 0,
        total_tokens: 100, reported_reasoning_tokens: 500, reasoning_tokens_complete: true,
        reasoning_complete_runs: 2,
        retry_events: 0, average_duration_ms: 1000 }],
      channels: [], events: [], recent_runs: [],
    };
    const node = parse(analyticsPanel());
    const cell = [...node.querySelectorAll(".leaderboard-table tbody td")]
      .find((td) => td.textContent.includes("500"));
    expect(cell.textContent).not.toContain("of 2 runs");
    expect(cell.textContent).not.toContain("(partial)");
  });

  it("renders no partial marker when every row's reasoning is complete", () => {
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = {
      run_count: 1, successful_runs: 1, failed_runs: 0, active_runs: 0,
      total_tokens: 100, total_tool_calls: 2, retry_events: 0,
      average_duration_ms: 1000, p95_duration_ms: 1200,
      models: [{ agent: "a", model: "m", run_count: 1, successful_runs: 1, failed_runs: 0,
        total_tokens: 100, reported_reasoning_tokens: 500, reasoning_tokens_complete: true,
        retry_events: 0, average_duration_ms: 1000 }],
      channels: [], events: [], recent_runs: [],
    };
    const node = parse(analyticsPanel());
    expect(node.querySelector(".leaderboard-table").textContent).not.toContain("(partial)");
  });

  it("names the reported-reasoning KPI's coverage", () => {
    // The KPI's total sums the window's runs, and a run whose provider never
    // reported a reasoning count contributes only part of its own. The
    // coverage is named in the surface, not left to the hover.
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = {
      run_count: 10, successful_runs: 8, failed_runs: 2, active_runs: 0,
      total_tokens: 100, total_tool_calls: 2, retry_events: 0,
      reported_reasoning_tokens: 5000, reported_reasoning_complete_runs: 8,
      average_duration_ms: 1000, p95_duration_ms: 1200,
      models: [], channels: [], events: [], recent_runs: [],
    };
    const node = parse(analyticsPanel());
    const kpis = node.querySelector(".analytics-kpis");
    expect(kpis.textContent).toContain("8 of 10 runs complete");
  });

  it("renders no coverage note when every run reported a complete count", () => {
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = {
      run_count: 10, successful_runs: 8, failed_runs: 2, active_runs: 0,
      total_tokens: 100, total_tool_calls: 2, retry_events: 0,
      reported_reasoning_tokens: 5000, reported_reasoning_complete_runs: 10,
      average_duration_ms: 1000, p95_duration_ms: 1200,
      models: [], channels: [], events: [], recent_runs: [],
    };
    const node = parse(analyticsPanel());
    expect(node.querySelector(".analytics-kpis").textContent).not.toContain("runs complete");
  });

  it("names the usage coverage of the token total", () => {
    // A run whose provider never reported usage contributes a zero, not a
    // measurement, so the token total covers only the runs that reported.
    // The total must not read as the window's whole spend.
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = {
      run_count: 10, successful_runs: 8, failed_runs: 2, active_runs: 0,
      total_tokens: 100, total_tool_calls: 2, retry_events: 0,
      usage_reported_runs: 7,
      average_duration_ms: 1000, p95_duration_ms: 1200,
      models: [], channels: [], events: [], recent_runs: [],
    };
    const node = parse(analyticsPanel());
    expect(node.querySelector(".analytics-kpis").textContent).toContain("7 of 10 runs reported usage");
  });

  it("says nothing about usage coverage when the payload carries no counter", () => {
    // A payload predating the counter knows nothing about its coverage: an
    // unknown coverage is not a measured zero, so the panel says nothing
    // rather than claiming that no run reported.
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = {
      run_count: 10, successful_runs: 8, failed_runs: 2, active_runs: 0,
      total_tokens: 100, total_tool_calls: 2, retry_events: 0,
      average_duration_ms: 1000, p95_duration_ms: 1200,
      models: [], channels: [], events: [], recent_runs: [],
    };
    const node = parse(analyticsPanel());
    expect(node.querySelector(".analytics-kpis").textContent).not.toContain("reported usage");
  });

  it("marks a model's partial token total and an unreported run's zero", () => {
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = {
      run_count: 4, successful_runs: 4, failed_runs: 0, active_runs: 0,
      total_tokens: 100, total_tool_calls: 0, retry_events: 0,
      usage_reported_runs: 3,
      average_duration_ms: 1000, p95_duration_ms: 1200,
      models: [
        { agent: "a", model: "partial", run_count: 4, successful_runs: 4, failed_runs: 0,
          cancelled_runs: 0, total_tokens: 100, reported_reasoning_tokens: 0,
          reasoning_tokens_complete: true, estimated_reasoning_tokens: 0,
          usage_source: "mixed", usage_reported_runs: 3, total_tool_calls: 0,
          retry_events: 0, provider_retry_count: 0, average_duration_ms: 1000 },
      ],
      channels: [], events: [],
      recent_runs: [
        { run_id: "r1", session_title: "Thread", channel: "chat", model: "m",
          selected_agent: null, status: "completed",
          started_at: "2026-10-21T00:00:00Z", finished_at: "2026-10-21T00:01:00Z",
          duration_ms: 60000, total_tool_calls: 0, prompt_tokens: 0,
          completion_tokens: 0, total_tokens: 0, retry_events: 0, recovery_events: 0,
          reported_reasoning_tokens: 0, reasoning_tokens_complete: false,
          estimated_reasoning_tokens: 0, usage_source: "unknown" },
      ],
    };
    const node = parse(analyticsPanel());
    // The model's token cell names its coverage instead of reading whole.
    const cell = node.querySelector(".analytics-run-breakdowns td[title*='runs reported usage']");
    expect(cell).not.toBeNull();
    expect(cell.textContent).toContain("(partial)");
    // A run whose provider reported no usage reads as unmeasured, not zero.
    const recentCell = node.querySelector(".analytics-recent-runs td[title*='no usage']");
    expect(recentCell).not.toBeNull();
    expect(recentCell.textContent.trim()).toBe("—");
  });

  it("reads the decode rate's presence, not a count", () => {
    // The wire says `null` when no step measured a decode window: the panel
    // reads the rate's presence, so an unmeasured cohort never renders a
    // speed. A measured zero is a measurement and stays itself.
    const kpiRow = (decodeTokensPerSecond, decodeSteps) => {
      state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
      state.agentAnalytics = {
        run_count: 3, successful_runs: 3, failed_runs: 0, active_runs: 0,
        total_tokens: 100, total_tool_calls: 0, retry_events: 0,
        average_duration_ms: 1000, p95_duration_ms: 1200,
        provider_latency: {
          steps: 3, steps_measured: 3,
          first_token_avg_ms: 300, first_token_p50_ms: 300, first_token_p95_ms: 300,
          first_token_max_ms: 300, stream_open_avg_ms: 50, stream_open_p95_ms: 50,
          decode_tokens_per_second: decodeTokensPerSecond, decode_steps: decodeSteps,
        },
        models: [], channels: [], events: [], recent_runs: [],
      };
      const node = parse(analyticsPanel());
      return node.querySelector(".analytics-kpis").textContent.replace(/\s+/g, " ").trim();
    };
    expect(kpiRow(null, 0)).toContain("n/a");
    expect(kpiRow(null, 0)).not.toContain("tok/s");
    expect(kpiRow(0, 2)).toContain("0.0 tok/s");
  });

  it("excludes active and cancelled/interrupted runs from the success rate", () => {
    // A cancelled or crash-interrupted run is terminal but NOT a failure — the
    // rate must count finished runs only and disclose what it excluded (the
    // #486 family). Otherwise cancelled/interrupted land in failed_runs and
    // active runs dilute the denominator: 2 of 5 read as 40%.
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = {
      run_count: 5, successful_runs: 2, failed_runs: 1, cancelled_runs: 1, active_runs: 1,
      total_tokens: 100, total_tool_calls: 2, retry_events: 0,
      average_duration_ms: 1000, p95_duration_ms: 1200,
      models: [
        { agent: "a", model: "m1", run_count: 3, successful_runs: 2, failed_runs: 1, cancelled_runs: 0,
          total_tokens: 100, reported_reasoning_tokens: 0, reasoning_tokens_complete: true,
          retry_events: 0, average_duration_ms: 1000 },
        { agent: "b", model: "m2", run_count: 2, successful_runs: 0, failed_runs: 0, cancelled_runs: 2,
          total_tokens: 50, reported_reasoning_tokens: 0, reasoning_tokens_complete: true,
          retry_events: 0, average_duration_ms: 500 },
      ],
      channels: [], events: [], recent_runs: [],
    };
    const node = parse(analyticsPanel());
    // 2 of the 3 FINISHED runs succeeded — the active + cancelled runs are
    // excluded, not failures.
    expect(node.querySelector(".analytics-kpis").textContent).toContain("67%");
    const footnote = node.querySelector(".analytics-footnote");
    expect(footnote).not.toBeNull();
    expect(footnote.textContent).toContain("1 active and 1 cancelled/interrupted excluded");
    // The model row's Pass/fail cell annotates its cancelled runs with the
    // meaning in the cell itself — a bare "+2" could read as two more
    // failures, and a caveat a screen away is a caveat nobody reads.
    const cancelled = node.querySelector(".analytics-cancelled");
    expect(cancelled).not.toBeNull();
    expect(cancelled.textContent).toBe("+2 cancelled");
    expect(cancelled.getAttribute("title")).toContain("not failures");
    // A model with no cancelled runs renders no annotation.
    expect(node.querySelectorAll(".analytics-cancelled").length).toBe(1);
  });

  it("names a model's in-flight runs so the row's counts add up", () => {
    // The Runs cell counts every run, including the ones still running. The
    // Pass/fail cell needs a bucket for them: without it the row's own
    // numbers do not add up ("Runs 4" beside "2/1") and the operator reads
    // the row as miscounted.
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = {
      run_count: 4, successful_runs: 2, failed_runs: 1, cancelled_runs: 0, active_runs: 1,
      total_tokens: 100, total_tool_calls: 2, retry_events: 0,
      average_duration_ms: 1000, p95_duration_ms: 1200,
      models: [
        { agent: "a", model: "m1", run_count: 4, successful_runs: 2, failed_runs: 1, cancelled_runs: 0,
          active_runs: 1, total_tokens: 100, reported_reasoning_tokens: 0, reasoning_tokens_complete: true,
          retry_events: 0, average_duration_ms: 1000 },
        { agent: "b", model: "m2", run_count: 2, successful_runs: 2, failed_runs: 0, cancelled_runs: 0,
          active_runs: 0, total_tokens: 50, reported_reasoning_tokens: 0, reasoning_tokens_complete: true,
          retry_events: 0, average_duration_ms: 500 },
      ],
      channels: [], events: [], recent_runs: [],
    };
    const node = parse(analyticsPanel());
    const table = node.querySelector('table[aria-label="Interactive runs by model"]');
    const cells = table.querySelectorAll("tbody tr")[0].querySelectorAll("td");
    expect(cells[2].textContent.trim()).toBe("4");
    expect(cells[3].textContent.replace(/\s+/g, " ").trim()).toBe("2/1 +1 in flight");
    // The annotation names the runs in the cell itself — a bare "+1" could
    // read as one more failure.
    const active = node.querySelector(".analytics-active");
    expect(active).not.toBeNull();
    expect(active.textContent).toBe("+1 in flight");
    expect(active.getAttribute("title")).toContain("no outcome yet");
    // A model with no in-flight runs renders no annotation.
    expect(node.querySelectorAll(".analytics-active").length).toBe(1);
  });

  it("names a channel row's token coverage", () => {
    // A channel's token total covers only the runs whose provider reported
    // usage; the rest contribute a zero, not a measurement. The row names
    // its coverage beside the number — the same question the aggregate's
    // KPI and the per-model row answer.
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = {
      run_count: 4, successful_runs: 4, failed_runs: 0, cancelled_runs: 0, active_runs: 0,
      total_tokens: 100, total_tool_calls: 2, retry_events: 0,
      average_duration_ms: 1000, p95_duration_ms: 1200,
      models: [], events: [], recent_runs: [],
      channels: [
        { key: "chat", run_count: 3, total_tokens: 80, usage_reported_runs: 2, retry_events: 0, provider_retry_count: 0 },
        { key: "cli", run_count: 1, total_tokens: 20, usage_reported_runs: 1, retry_events: 0, provider_retry_count: 0 },
      ],
    };
    const node = parse(analyticsPanel());
    const items = node.querySelectorAll(".analytics-lists ul")[0].querySelectorAll("li");
    expect(items[0].textContent).toContain("2 of 3 runs reported usage");
    // A channel whose runs all reported usage names nothing — there is
    // nothing to disclose.
    expect(items[1].textContent).not.toContain("reported usage");
    // A payload without the counter says nothing: an unknown coverage is
    // not a measured zero.
    state.agentAnalytics = {
      ...state.agentAnalytics,
      channels: [{ key: "chat", run_count: 3, total_tokens: 80, retry_events: 0, provider_retry_count: 0 }],
    };
    const without = parse(analyticsPanel());
    expect(without.querySelectorAll(".analytics-lists ul")[0].textContent).not.toContain(
      "reported usage",
    );
  });

  it("names what the recent-runs table and the events list show", () => {
    // The panel renders twelve of the window's runs and eight of its event
    // kinds. Under a head that names neither, a table showing a dozen rows
    // beneath a hundreds-long count reads as broken or as filtered by
    // something unsaid. The models table beside them names its own
    // truncation — these two now do too.
    const events = Array.from({ length: 12 }, (_, index) => ({
      name: `oxloop.event.${index}`, count: 100 - index, run_count: 10,
    }));
    const recentRuns = Array.from({ length: 20 }, (_, index) => ({
      run_id: `run-${index}`, session_id: "s", channel: "chat", selected_agent: "a",
      model: "m", status: "completed", failed: false,
      started_at: "2026-10-20T00:00:00Z", finished_at: "2026-10-20T00:01:00Z",
      duration_ms: 1000, total_tool_calls: 1, prompt_tokens: 10, completion_tokens: 10,
      total_tokens: 20, retry_events: 0, recovery_events: 0, reported_reasoning_tokens: 0,
      reasoning_tokens_complete: true, estimated_reasoning_tokens: 0,
      usage_source: "provider_reported", provider_retry_count: 0,
    }));
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = {
      run_count: 20, successful_runs: 20, failed_runs: 0, cancelled_runs: 0, active_runs: 0,
      total_tokens: 400, total_tool_calls: 20, retry_events: 0,
      average_duration_ms: 1000, p95_duration_ms: 1200,
      models: [], channels: [], events, recent_runs: recentRuns,
    };
    const node = parse(analyticsPanel());
    // The recent-runs table renders twelve of the window's twenty runs, and
    // the card head says which twelve.
    expect(node.querySelector(".analytics-recent-runs .card-head").textContent).toContain(
      "the 12 most recent of 20 runs",
    );
    // The events list renders eight of the window's twelve kinds, and its
    // card head says so.
    const eventsHead = node.querySelectorAll(".analytics-run-breakdowns .card-head small")[1];
    expect(eventsHead.textContent).toContain("the 8 most frequent of 12 event kinds");
    // The rows render as the payload's own slices.
    expect(node.querySelectorAll(".analytics-recent-runs tbody tr").length).toBe(12);
    expect(node.querySelectorAll(".analytics-lists ul")[1].querySelectorAll("li").length).toBe(8);

    // A window that fits renders no truncation note — there is nothing
    // truncated to name.
    state.agentAnalytics = {
      ...state.agentAnalytics,
      events: events.slice(0, 3),
      recent_runs: recentRuns.slice(0, 4),
    };
    const small = parse(analyticsPanel());
    expect(small.querySelector(".analytics-recent-runs .card-head").textContent).not.toContain(
      "most recent of",
    );
    expect(
      small.querySelectorAll(".analytics-run-breakdowns .card-head small")[1].textContent,
    ).not.toContain("event kinds");
  });

  it("names an unobserved provider-retry count instead of a bare dash", () => {
    // A provider's retry count the panel could not fully observe renders
    // "n/a" — a bare dash reads as a model that never retried. The absence
    // names itself, and the card head says what "n/a" means.
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = {
      run_count: 2, successful_runs: 2, failed_runs: 0, active_runs: 0,
      total_tokens: 100, total_tool_calls: 2, retry_events: 7,
      average_duration_ms: 1000, p95_duration_ms: 1200,
      models: [{ agent: "a", model: "m", run_count: 2, successful_runs: 2, failed_runs: 0,
        total_tokens: 100, reported_reasoning_tokens: 0, reasoning_tokens_complete: true,
        retry_events: 7, provider_retry_count: null, average_duration_ms: 1000 }],
      channels: [], events: [], recent_runs: [],
    };
    const node = parse(analyticsPanel());
    // The cell says "n/a", never a bare dash.
    const retriesCell = [...node.querySelectorAll(".leaderboard-table tbody td")]
      .find((td) => td.textContent.includes("n/a"));
    expect(retriesCell.textContent).toBe("7/n/a");
    expect(retriesCell.getAttribute("title")).toContain("not fully observed");
    // The card head names what the absence means.
    const modelsHead = [...node.querySelectorAll(".card-head")]
      .find((head) => head.textContent.includes("Profiles and models"));
    expect(modelsHead.textContent).toContain("n/a = the provider's retry count was not fully observed");
  });

  it("renders no provider-retry legend when every row's retries were observed", () => {
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = {
      run_count: 2, successful_runs: 2, failed_runs: 0, active_runs: 0,
      total_tokens: 100, total_tool_calls: 2, retry_events: 7,
      average_duration_ms: 1000, p95_duration_ms: 1200,
      models: [{ agent: "a", model: "m", run_count: 2, successful_runs: 2, failed_runs: 0,
        total_tokens: 100, reported_reasoning_tokens: 0, reasoning_tokens_complete: true,
        retry_events: 7, provider_retry_count: 3, average_duration_ms: 1000 }],
      channels: [], events: [], recent_runs: [],
    };
    const node = parse(analyticsPanel());
    const modelsHead = [...node.querySelectorAll(".card-head")]
      .find((head) => head.textContent.includes("Profiles and models"));
    expect(modelsHead.textContent).not.toContain("n/a =");
    expect(node.querySelector(".leaderboard-table").textContent).toContain("7/3");
  });

  it("names the duration KPIs with the table's vocabulary", () => {
    // One fact must not render as two labels: the profiles table heads the
    // average-duration aggregate "Avg duration" (the #512 convention); the
    // KPI tiles must use the same words ("Avg latency"/"P95 latency" reads as a different metric).
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = {
      run_count: 1, successful_runs: 1, failed_runs: 0, active_runs: 0,
      total_tokens: 100, total_tool_calls: 2, retry_events: 0,
      average_duration_ms: 1000, p95_duration_ms: 1200,
      models: [{ agent: "a", model: "m", run_count: 1, successful_runs: 1, failed_runs: 0,
        total_tokens: 100, reported_reasoning_tokens: 500, reasoning_tokens_complete: true,
        retry_events: 0, average_duration_ms: 1000 }],
      channels: [], events: [], recent_runs: [],
    };
    const node = parse(analyticsPanel());
    const kpis = node.querySelector(".analytics-kpis").textContent;
    expect(kpis).toContain("Avg duration");
    expect(kpis).toContain("P95 duration");
    expect(kpis).not.toMatch(/latency/i);
  });
});

describe("analyticsPanel — all-runs explorer", () => {
  beforeEach(() => {
    state.usageStats = USAGE;
    state.usageStatsError = null;
    state.usageHeatVariant = "grid";
    state.analyticsTab = "benchmarks";
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = null;
    state.agentAnalyticsError = null;
  });

  it("lists explorer rows and a Load more button when more pages exist", () => {
    state.analyticsRunsPage = {
      runs: [
        { run_id: "r1", benchmark_id: "oxmark-14", label: "release", status: "complete", score: 1.0, passed: 2, failed: 0, updated_at: "2026-06-01T00:00:00Z" },
        { run_id: "r2", benchmark_id: "oxmark-14", status: "failed", score: 0.0, passed: 0, failed: 2, updated_at: "2026-06-02T00:00:00Z" },
      ],
      offset: 0,
      limit: 50,
      hasMore: true,
      loading: false,
    };
    const node = parse(analyticsPanel());
    const rows = node.querySelectorAll(".explorer-row");
    expect(rows).toHaveLength(2);
    // A labeled run shows its label; an unlabeled one falls back to benchmark_id.
    expect(rows[0].querySelector(".explorer-label").textContent).toBe("release");
    expect(rows[1].querySelector(".explorer-label").textContent).toBe("oxmark-14");
    expect(node.querySelector('button[data-action="load-more-analytics-runs"]')).not.toBeNull();
  });

  it("names an unlabelled run by the model it measured, so two runs of one suite differ", () => {
    // The run column carries the RUN: the operator's own label, else the
    // model the run measured, else the suite (the shared `runIdentity`).
    // Two runs of ONE suite therefore never wear the same name, and the
    // suite keeps its own column beside the run.
    state.analyticsRunsPage = {
      runs: [
        { run_id: "r1", benchmark_id: "oxmark-14", status: "complete", score: 1.0, passed: 2, failed: 0, updated_at: "2026-06-01T00:00:00Z", task_runs: [{ model: "gpt-5-mini" }] },
        { run_id: "r2", benchmark_id: "oxmark-14", status: "complete", score: 0.5, passed: 1, failed: 1, updated_at: "2026-06-02T00:00:00Z", task_runs: [{ model: "claude-sonnet" }] },
      ],
      offset: 0,
      limit: 50,
      hasMore: false,
      loading: false,
    };
    const node = parse(analyticsPanel());
    const rows = node.querySelectorAll(".explorer-row");
    expect(rows[0].querySelector(".explorer-label").textContent).toBe("gpt-5-mini");
    expect(rows[1].querySelector(".explorer-label").textContent).toBe("claude-sonnet");
    // The suite still names the suite in its own column.
    expect(rows[0].querySelectorAll("td")[1].textContent).toBe("oxmark-14");
    // The row's accessible name rides the same identity.
    expect(rows[0].getAttribute("aria-label")).toBe("Open scorecard for gpt-5-mini");
  });

  it("hides Load more when the last page is shorter than the limit", () => {
    state.analyticsRunsPage = {
      runs: [{ run_id: "r1", benchmark_id: "oxmark-14", status: "complete", score: 1.0, passed: 1, failed: 0, updated_at: "2026-06-01T00:00:00Z" }],
      offset: 0,
      limit: 50,
      hasMore: false,
      loading: false,
    };
    const node = parse(analyticsPanel());
    expect(node.querySelector('button[data-action="load-more-analytics-runs"]')).toBeNull();
  });

  it("an unscored run wears a dash, not a false 0% and 0/0", () => {
    // A queued/running run has not scored anything: passed and failed are
    // both 0, so "0%" and "0/0" say "it ran and passed nothing" about a run
    // that has not run. A dash reads honestly beside the running pill.
    state.analyticsRunsPage = {
      runs: [
        { run_id: "r1", benchmark_id: "oxmark-14", status: "running", score: null, passed: 0, failed: 0, updated_at: "2026-06-01T00:00:00Z" },
        { run_id: "r2", benchmark_id: "oxmark-14", status: "queued", score: null, passed: 0, failed: 0, updated_at: "2026-06-01T00:00:00Z" },
      ],
      offset: 0,
      limit: 50,
      hasMore: false,
      loading: false,
    };
    const node = parse(analyticsPanel());
    const rows = node.querySelectorAll(".explorer-row");
    expect(rows).toHaveLength(2);
    for (const row of rows) {
      expect(row.querySelectorAll("td")[3].textContent).toBe("—");
      expect(row.querySelectorAll("td")[4].textContent).toBe("—");
    }
  });

  it("a completed run's genuine zero stays numeric (0%, 0/N)", () => {
    // The dash is for NOT-YET-SCORED, never for a real failure: a finished
    // run whose every cell failed must keep saying so numerically.
    state.analyticsRunsPage = {
      runs: [
        { run_id: "r1", benchmark_id: "oxmark-14", status: "failed", score: 0, passed: 0, failed: 14, updated_at: "2026-06-01T00:00:00Z" },
      ],
      offset: 0,
      limit: 50,
      hasMore: false,
      loading: false,
    };
    const node = parse(analyticsPanel());
    const row = node.querySelector(".explorer-row");
    expect(row.querySelectorAll("td")[3].textContent).toBe("0%");
    expect(row.querySelectorAll("td")[4].textContent).toBe("0/14");
  });

  it("the Benchmark column names the suite, falling back to the raw id", () => {
    // The list payload injects each run's `benchmark_name` from the
    // definitions (gateway-side); a suite whose definition is gone falls
    // back to the id at render.
    state.analyticsRunsPage = {
      runs: [
        { run_id: "r1", benchmark_id: "oxmark-14", benchmark_name: "OxMark 14", status: "complete", score: 1.0, passed: 1, failed: 0, updated_at: "2026-06-01T00:00:00Z" },
        { run_id: "r2", benchmark_id: "legacy-suite", status: "complete", score: 1.0, passed: 1, failed: 0, updated_at: "2026-06-02T00:00:00Z" },
      ],
      offset: 0,
      limit: 50,
      hasMore: false,
      loading: false,
    };
    const node = parse(analyticsPanel());
    const rows = node.querySelectorAll(".explorer-row");
    expect(rows[0].querySelectorAll("td")[1].textContent).toBe("OxMark 14");
    expect(rows[1].querySelectorAll("td")[1].textContent).toBe("legacy-suite");
  });

  it("color-codes the explorer score cell by band and shows the partial status pill", () => {
    // A partial run at 65% reads amber (warn) in the score cell while keeping
    // the status pill for lifecycle — quality is carried by the band, not the
    // status string.
    state.analyticsRunsPage = {
      runs: [
        { run_id: "r1", benchmark_id: "oxmark-14", status: "complete", score: 1.0, passed: 2, failed: 0, updated_at: "2026-06-01T00:00:00Z" },
        { run_id: "r2", benchmark_id: "oxmark-14", status: "partial", score: 0.65, passed: 1, failed: 1, updated_at: "2026-06-02T00:00:00Z" },
      ],
      offset: 0,
      limit: 50,
      hasMore: false,
      loading: false,
    };
    const node = parse(analyticsPanel());
    const cells = node.querySelectorAll(".score-cell");
    expect(cells).toHaveLength(2);
    expect(cells[0].className).toContain("good");
    expect(cells[1].className).toContain("warn");
    // The partial run still renders a status pill (partial is a known status,
    // just not color-mapped — its quality lives in the score cell).
    const pills = node.querySelectorAll(".pill");
    expect([...pills].some((p) => p.textContent === "partial")).toBe(true);
  });
});

describe("analyticsPanel — pivot explorer (Explore view)", () => {
  beforeEach(() => {
    state.usageStats = USAGE;
    state.usageStatsError = null;
    state.usageHeatVariant = "grid";
    state.analyticsTab = "benchmarks";
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = null;
    state.agentAnalyticsError = null;
    state.analyticsView = "explore";
    state.pivot = {
      groupBy: "model",
      metric: "pass_rate",
      filters: { benchmarkId: null, targetAgent: null, status: null, model: null, provider: null },
      chartType: "bar",
      data: null,
      loading: false,
      error: null,
    };
  });

  it("shows the Overview/Explore segmented control with the active view marked", () => {
    const node = parse(analyticsPanel());
    const segs = node.querySelectorAll('.analytics-segments .seg[data-action="analytics-view"]');
    expect(segs).toHaveLength(2);
    expect(segs[0].dataset.view).toBe("overview");
    expect(segs[1].dataset.view).toBe("explore");
    // Explore is active.
    expect(segs[1].className).toContain("seg-active");
    expect(segs[0].className).not.toContain("seg-active");
  });

  it("renders the group-by/metric/chart-type selects from the option lists", () => {
    const node = parse(analyticsPanel());
    const groupBy = node.querySelector('[data-action="pivot-group-by"]');
    expect(groupBy).not.toBeNull();
    // Nine dimensions, matching the backend's PIVOT_DIMENSIONS: the eighth is
    // the started_at_day time bucket, the ninth the ablation arm.
    expect(groupBy.querySelectorAll("option")).toHaveLength(9);
    expect(groupBy.value).toBe("model");
    // The day dimension is offered.
    expect([...groupBy.querySelectorAll("option")].some((o) => o.value === "started_at_day")).toBe(true);
    // The ablation arm is offered — the lever-comparison grouping.
    expect([...groupBy.querySelectorAll("option")].some((o) => o.value === "arm")).toBe(true);

    const metric = node.querySelector('[data-action="pivot-metric"]');
    // Nine metrics — failure_count plus tokens_per_pass, the efficiency read
    // that keeps an arm from looking cheap for failing fast.
    expect(metric.querySelectorAll("option")).toHaveLength(9);
    expect(metric.value).toBe("pass_rate");
    expect([...metric.querySelectorAll("option")].some((o) => o.value === "failure_count")).toBe(true);
    expect([...metric.querySelectorAll("option")].some((o) => o.value === "tokens_per_pass")).toBe(true);

    const chart = node.querySelector('[data-action="pivot-chart-type"]');
    expect(chart.querySelectorAll("option")).toHaveLength(4);
    // All three dials commit on `change`: a click only opens the native menu,
    // so a click-dispatched handler would act on the value being replaced and
    // the operator's pick would never reach the query.
    for (const el of [groupBy, metric, chart]) {
      expect(el.dataset.commit).toBe("change");
    }
  });

  it("derives the filter-axis dropdown from PIVOT_FILTER_KEYS (all five axes)", async () => {
    // Regression: the filter-key select hardcoded the five axes; deriving it
    // from PIVOT_FILTER_KEYS (which also drives the chips + request body) keeps
    // the dropdown, chips, and payload from silently drifting apart.
    const { PIVOT_FILTER_KEYS } = await import("../state.js");
    const node = parse(analyticsPanel());
    const keySelect = node.querySelector('[data-input="pivot-filter-key"]');
    expect(keySelect).not.toBeNull();
    const values = [...keySelect.querySelectorAll("option")].map((o) => o.value);
    expect(values).toEqual(PIVOT_FILTER_KEYS.map(({ key }) => key));
    expect(values).toHaveLength(5);
  });

  it("shows a loading placeholder while a pivot is running", () => {
    state.pivot.loading = true;
    const node = parse(analyticsPanel());
    expect(node.querySelector(".empty")?.textContent).toContain("Running pivot");
  });

  it("shows an inline error with retry when the pivot load failed", () => {
    state.pivot.error = "dimension not recognized";
    const node = parse(analyticsPanel());
    expect(node.querySelector(".empty")?.textContent).toContain("Couldn't run pivot");
    expect(node.querySelector(".empty")?.textContent).toContain("dimension not recognized");
    expect(node.querySelector('[data-action="retry-pivot"]')).not.toBeNull();
  });

  it("renders the pivot data table from a response, with pass_rate as a percentage", () => {
    state.pivot.data = {
      group_by: "model",
      metric: "pass_rate",
      rows: [
        { key: "qwen", value: 0.75, count: 4, ci_low: 0.3, ci_high: 0.95 },
        { key: "llama", value: 0.5, count: 2, ci_low: 0.1, ci_high: 0.9 },
      ],
      run_count: 2,
      task_run_count: 6,
    };
    const node = parse(analyticsPanel());
    // Scope to the pivot panel's table — the all-runs explorer table below also
    // uses .explorer-table and would otherwise double the row count.
    const rows = node.querySelectorAll(".explorer-panel .explorer-table tbody tr");
    expect(rows).toHaveLength(2);
    // First row key + value (0.75 → 75%).
    expect(rows[0].querySelector(".explorer-key").textContent).toBe("qwen");
    expect(rows[0].querySelectorAll("td.num")[0].textContent).toBe("75%");
    // pass_rate carries a CI column (value, count, share, then CI).
    expect(rows[0].querySelectorAll("td.num")[3].textContent).toContain("[30%");
    // Rows sorted descending by value → qwen (0.75) before llama (0.5).
    expect(rows[0].querySelector(".explorer-key").textContent).toBe("qwen");
  });

  it("a response without a share denominator wears a dash, not a fake 0% ", () => {
    // Share = count / task_run_count. Without the denominator (absent or
    // zero) the share is unknowable — "0%" would say "none of the runs are
    // this row's" about rows that exist. The CI column already dashes.
    state.pivot.data = {
      group_by: "model",
      metric: "pass_rate",
      rows: [
        { key: "qwen", value: 0.75, count: 4 },
        { key: "llama", value: 0.5, count: 2 },
      ],
      run_count: 2,
    };
    const node = parse(analyticsPanel());
    const rows = node.querySelectorAll(".explorer-panel .explorer-table tbody tr");
    expect(rows).toHaveLength(2);
    for (const row of rows) {
      expect(row.querySelectorAll("td.num")[2].textContent).toBe("—");
    }
  });

  it("a zero denominator dashes too; a real one keeps the percentage", () => {
    state.pivot.data = {
      group_by: "model",
      metric: "pass_rate",
      rows: [{ key: "qwen", value: 0.75, count: 4 }],
      run_count: 1,
      task_run_count: 0,
    };
    let node = parse(analyticsPanel());
    expect(node.querySelector(".explorer-panel .explorer-table tbody tr").querySelectorAll("td.num")[2].textContent).toBe("—");
    state.pivot.data.task_run_count = 8;
    node = parse(analyticsPanel());
    expect(node.querySelector(".explorer-panel .explorer-table tbody tr").querySelectorAll("td.num")[2].textContent).toBe("50%");
  });

  it("emits an empty chart host div for non-table chart types", () => {
    state.pivot.data = {
      group_by: "model", metric: "pass_rate",
      rows: [{ key: "qwen", value: 0.5, count: 2 }],
      run_count: 1, task_run_count: 2,
    };
    state.pivot.chartType = "bar";
    const node = parse(analyticsPanel());
    const host = node.querySelector("#pivotChartHost");
    expect(host).not.toBeNull();
    // The host is empty — Chart.js owns the canvas inside it post-render.
    expect(host.children).toHaveLength(0);
  });

  it("omits the chart host when chart type is table", () => {
    state.pivot.data = {
      group_by: "model", metric: "pass_rate",
      rows: [{ key: "qwen", value: 0.5, count: 2 }],
      run_count: 1, task_run_count: 2,
    };
    state.pivot.chartType = "table";
    const node = parse(analyticsPanel());
    expect(node.querySelector("#pivotChartHost")).toBeNull();
    // The pivot table is still present inside the panel.
    expect(node.querySelector(".explorer-panel .explorer-table")).not.toBeNull();
  });

  it("renders active filter chips for non-null filters", () => {
    state.pivot.filters.model = "qwen-coder";
    state.pivot.data = {
      group_by: "model", metric: "pass_rate",
      rows: [{ key: "qwen-coder", value: 1.0, count: 2 }],
      run_count: 1, task_run_count: 2,
    };
    const node = parse(analyticsPanel());
    const chips = node.querySelectorAll(".filter-chip");
    expect(chips.length).toBeGreaterThanOrEqual(1);
    expect([...chips].some((c) => c.textContent.includes("model") && c.textContent.includes("qwen-coder"))).toBe(true);
    // The remove button carries the filter key.
    expect(node.querySelector('[data-action="pivot-remove-filter"][data-key="model"]')).not.toBeNull();
  });

  it("includes export and ask-about-this actions in the footer", () => {
    state.pivot.data = {
      group_by: "model", metric: "pass_rate",
      rows: [{ key: "qwen", value: 0.5, count: 2 }],
      run_count: 1, task_run_count: 2,
    };
    const node = parse(analyticsPanel());
    expect(node.querySelector('[data-action="pivot-export"][data-format="csv"]')).not.toBeNull();
    expect(node.querySelector('[data-action="pivot-export"][data-format="json"]')).not.toBeNull();
    expect(node.querySelector('[data-action="pivot-ask"]')).not.toBeNull();
  });

  it("falls back to an empty state when the pivot has no matching rows", () => {
    state.pivot.data = {
      group_by: "model", metric: "pass_rate", rows: [],
      run_count: 0, task_run_count: 0,
    };
    const node = parse(analyticsPanel());
    expect(node.querySelector(".empty")?.textContent).toContain("No task runs match");
  });

  it("keeps the export/Ask footer visible when the pivot is empty", () => {
    // Regression: the empty-pivot branch must not return before building the
    // footer — that drops export + Ask. The Ask path into chat must stay reachable
    // after a filter change matches nothing.
    state.pivot.data = {
      group_by: "model", metric: "pass_rate", rows: [],
      run_count: 0, task_run_count: 0,
    };
    const node = parse(analyticsPanel());
    expect(node.querySelector('[data-action="pivot-export"][data-format="csv"]')).not.toBeNull();
    expect(node.querySelector('[data-action="pivot-ask"]')).not.toBeNull();
  });

  it("renders failure_count rows as raw counts (not percentages)", () => {
    state.pivot.metric = "failure_count";
    state.pivot.data = {
      group_by: "model", metric: "failure_count",
      // alpha failed 3, beta failed 1 — backend sorts descending by value.
      rows: [
        { key: "alpha", value: 3, count: 5 },
        { key: "beta", value: 1, count: 4 },
      ],
      run_count: 2, task_run_count: 9,
    };
    const node = parse(analyticsPanel());
    const rows = node.querySelectorAll(".explorer-panel .explorer-table tbody tr");
    expect(rows).toHaveLength(2);
    // failure_count is a raw count, not a proportion — no CI column, value as-is.
    expect(rows[0].querySelector(".explorer-key").textContent).toBe("alpha");
    expect(rows[0].querySelectorAll("td.num")[0].textContent).toBe("3");
  });

  it("sorts started_at_day rows chronologically regardless of metric value", () => {
    // The backend returns rows sorted by metric value (here failure_count).
    // For the time dimension the table must re-sort into ascending-day order so
    // the trend reads left-to-right. Feed rows deliberately out of date order
    // with descending values to prove the render reorders by key.
    state.pivot.groupBy = "started_at_day";
    state.pivot.metric = "failure_count";
    state.pivot.data = {
      group_by: "started_at_day", metric: "failure_count",
      rows: [
        { key: "2026-01-12", value: 5, count: 5 },
        { key: "2026-01-10", value: 1, count: 4 },
        { key: "2026-01-11", value: 3, count: 6 },
      ],
      run_count: 3, task_run_count: 15,
    };
    const node = parse(analyticsPanel());
    const keys = [...node.querySelectorAll(".explorer-panel .explorer-table tbody tr .explorer-key")]
      .map((td) => td.textContent);
    expect(keys).toEqual(["2026-01-10", "2026-01-11", "2026-01-12"]);
  });

  it("makes rows drillable for model/provider/status/benchmark/agent dimensions", () => {
    // A drillable row carries the filter key + value so a click scopes the
    // pivot to that group. The "model" dimension maps to the "model" filter.
    state.pivot.groupBy = "model";
    state.pivot.data = {
      group_by: "model", metric: "failure_count",
      rows: [{ key: "alpha", value: 3, count: 5 }],
      run_count: 1, task_run_count: 5,
    };
    const node = parse(analyticsPanel());
    const row = node.querySelector(".explorer-panel .explorer-table tbody tr");
    expect(row.dataset.action).toBe("pivot-drill");
    expect(row.dataset.key).toBe("model");
    expect(row.dataset.value).toBe("alpha");
    expect(row.querySelector(".explorer-key--drillable")).not.toBeNull();
    // The header surfaces a "click a row to drill in" hint on drillable dims.
    expect(node.querySelector(".explorer-panel th")?.textContent).toContain("click a row to drill in");
  });

  it("renders plain non-clickable rows for dimensions without a filter key", () => {
    // task / failure_category / started_at_day have no backing filter, so their
    // rows must not carry a drill action (honest about what a click would do).
    for (const dim of ["task", "failure_category", "started_at_day"]) {
      state.pivot.groupBy = dim;
      state.pivot.data = {
        group_by: dim, metric: "task_count",
        rows: [{ key: "x", value: 1, count: 1 }],
        run_count: 1, task_run_count: 1,
      };
      const node = parse(analyticsPanel());
      const row = node.querySelector(".explorer-panel .explorer-table tbody tr");
      expect(row.dataset.action).toBeUndefined();
      expect(row.querySelector(".explorer-key--drillable")).toBeNull();
    }
  });
});

describe("analyticsPanel — Overview is the Benchmarks tab's default view", () => {
  beforeEach(() => {
    state.usageStats = USAGE;
    state.usageStatsError = null;
    state.usageHeatVariant = "grid";
    state.analyticsView = "overview";
    state.analyticsTab = "benchmarks";
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = null;
    state.agentAnalyticsError = null;
  });

  it("shows the dashboard widgets (not the explorer) by default", () => {
    const node = parse(analyticsPanel());
    // The 4-card grid is present; the explorer panel is not.
    expect(node.querySelector(".analytics-grid")).not.toBeNull();
    expect(node.querySelector(".explorer-panel")).toBeNull();
  });
});

describe("rename-benchmark-run — kebab + PATCH flow", () => {
  beforeEach(() => {
    state.usageStats = USAGE;
    state.usageStatsError = null;
    state.usageHeatVariant = "grid";
    state.comparisonRunIds = [];
    state.cardMenu = null;
  });

  it("includes Rename as the first kebab item when open", () => {
    state.cardMenu = "run:run-123";
    const menu = parse(runCardActions({ run_id: "run-123", benchmark_id: "oxmark-14", status: "complete" })).querySelector(".overflow-menu[data-menu]");
    expect(menu).not.toBeNull();
    expect(menu.querySelector('button[data-action="rename-benchmark-run"][data-run="run-123"]')).not.toBeNull();
  });
});

describe("analytics all-runs explorer — Finished recency", () => {
  beforeEach(() => {
    state.usageStats = USAGE;
    state.usageStatsError = null;
    state.usageHeatVariant = "grid";
    state.agentAnalytics = null;
    state.agentAnalyticsError = null;
    state.analyticsError = null;
    state.analyticsView = "overview";
    state.analyticsTab = "benchmarks";
    state.analyticsRunsPage = {
      runs: [],
      offset: 0, limit: 50, hasMore: false, loading: false, error: null,
    };
  });

  it("shows the chat-appropriate time for a run finished today", () => {
    const today = new Date();
    today.setHours(9, 5, 0, 0);
    state.analyticsRunsPage.runs = [
      { run_id: "r1", benchmark_id: "b", status: "complete", score: 0.7, finished_at: today.toISOString() },
    ];
    const node = parse(analyticsPanel());
    const cell = node.querySelector(".explorer-table tbody tr td.muted");
    expect(cell).not.toBeNull();
    expect(cell.textContent).toMatch(/9:05 AM|09:05/);
  });
});

describe("analytics profiles table — Avg header unit", () => {
  beforeEach(() => {
    state.usageStats = USAGE;
    state.usageStatsError = null;
    state.usageHeatVariant = "grid";
    state.agentAnalytics = {
      run_count: 1,
      successful_runs: 1,
      failed_runs: 0,
      total_tokens: 1000,
      active_runs: 0,
      retry_events: 0,
      provider_retry_count: 0,
      average_duration_ms: 2500,
      p95_duration_ms: 3000,
      reported_reasoning_tokens: 100,
      estimated_reasoning_tokens: 80,
      models: [{ agent: "a", model: "m", run_count: 1, successful_runs: 1, failed_runs: 0, total_tokens: 1000, reported_reasoning_tokens: 100, reasoning_tokens_complete: true, estimated_reasoning_tokens: 80, retry_events: 0, provider_retry_count: 0, average_duration_ms: 2500 }],
      events: [],
    };
    state.agentAnalyticsError = null;
    state.analyticsError = null;
    state.analyticsView = "overview";
    state.analyticsTab = "usage";
    state.analyticsRunsPage = { runs: [], offset: 0, limit: 50, hasMore: false, loading: false, error: null };
  });

  it("heads the duration column 'Avg duration', not bare 'Avg'", () => {
    const node = parse(analyticsPanel());
    const headers = [...node.querySelectorAll(".leaderboard-table thead th")].map((th) => th.textContent);
    expect(headers).toContain("Avg duration");
    expect(headers).not.toContain("Avg");
  });
});

// A minimal AgentAnalytics payload whose recent_runs slot the telemetry-table
// tests fill directly (the panel renders agentAnalytics alongside the
// benchmark widgets, so every fixture needs the surrounding aggregate shape).
function agentAnalyticsWithRecentRuns(recentRuns) {
  return {
    run_count: recentRuns.length, successful_runs: recentRuns.length, failed_runs: 0,
    cancelled_runs: 0, active_runs: 0, total_tokens: 100, total_tool_calls: 2,
    retry_events: 0, average_duration_ms: 1000, p95_duration_ms: 1200,
    models: [], channels: [], events: [], recent_runs: recentRuns,
  };
}


// CSS regression pin: .usage-kpis carries grid-template-columns but shipped
// without display:grid, so the six KPI tiles rendered as stacked full-width
// bands (computed display was "block" in the live app — the track sizing was
// dead). Mirrors the .analytics-kpis rule, which always had both. The tracks
// are auto-fit rather than a fixed count because each surface renders its own
// card count (five interactive, four benchmark).
describe("usage KPI strip grid", () => {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");
  const css = readFileSync(join(__dirname, "../styles.css"), "utf8");

  const rule = css.match(/\.usage-kpis \{([^}]*)\}/)[1];

  it("declares display:grid, not just track sizing", () => {
    expect(rule).toMatch(/display:\s*grid\s*;/);
    expect(rule).toMatch(/grid-template-columns:\s*repeat\(auto-fit,\s*minmax\(150px,\s*1fr\)\)/);
    expect(rule).toMatch(/gap:\s*8px/);
  });
});

// Fit regression pins for the dashboard grid: the score-sparkline card used to
// stretch to its row-mate's height (a screen of dead space under three bars),
// and the 9-column run-telemetry cards sat in half-width grid cells, forcing a
// permanent horizontal auto-scroll that cut the last header off mid-glyph.
describe("analytics grid fit", () => {
  const { readFileSync } = require("node:fs");
  const { join } = require("node:path");
  const css = readFileSync(join(__dirname, "../styles.css"), "utf8");

  beforeEach(() => {
    state.analyticsRunsPage = { runs: [], offset: 0, limit: 50, hasMore: false, loading: false, error: null };
  });

  it("stops cards stretching to row height and lets wide cards claim the row", () => {
    const gridRule = css.match(/\.analytics-grid \{([^}]*)\}/)[1];
    expect(gridRule).toMatch(/align-items:\s*start\s*;/);
    expect(css).toMatch(/\.analytics-grid \.span-full \{ grid-column: 1 \/ -1; \}/);
  });

  it("spans the two wide run-telemetry cards across the full panel row", () => {
    state.analyticsTab = "usage";
    state.benchmarkAnalytics = { trend: [], leaderboard: [], failures: [], tokens: [] };
    state.agentAnalytics = agentAnalyticsWithRecentRuns([]);
    const node = parse(analyticsPanel());
    const cards = node.querySelectorAll(".analytics-run-breakdowns .analytics-card");
    expect(cards).toHaveLength(2);
    for (const card of cards) {
      expect(card.classList.contains("span-full")).toBe(true);
    }
  });
});

// The tab split itself: two tabs, Individual usage first, and no surface from
// one tab bleeding into the other.
describe("analyticsPanel — two tabs, Individual usage first", () => {
  beforeEach(() => {
    state.usageStats = USAGE;
    state.usageStatsError = null;
    state.usageHeatVariant = "grid";
    state.benchmarkAnalytics = { trend: TREND, leaderboard: LEADERBOARD, failures: FAILURES, tokens: [] };
    state.agentAnalytics = agentAnalyticsWithRecentRuns([]);
    state.agentAnalyticsError = null;
    state.analyticsError = null;
    state.analyticsView = "overview";
    state.analyticsRunsPage = { runs: [], offset: 0, limit: 50, hasMore: false, loading: false, error: null };
  });

  it("declares 'usage' as the default tab in state", () => {
    // Pinned at the declaration: the singleton is shared across these tests, so
    // an assertion on it would only prove whichever tab ran last.
    const { readFileSync } = require("node:fs");
    const { join } = require("node:path");
    const core = readFileSync(join(__dirname, "../state/core.js"), "utf8");
    expect(core).toMatch(/analyticsTab:\s*"usage"/);
  });

  it("marks Individual usage active and offers Benchmarks, on a separate control from Overview/Explore", async () => {
    state.analyticsTab = "usage";
    const node = parse(analyticsPanel());
    const tabs = node.querySelectorAll('.analytics-tabs .seg[data-action="analytics-tab"]');
    expect(tabs).toHaveLength(2);
    expect(tabs[0].dataset.tab).toBe("usage");
    expect(tabs[0].textContent).toBe("Individual usage");
    expect(tabs[0].getAttribute("aria-pressed")).toBe("true");
    expect(tabs[0].className).toContain("seg-active");
    expect(tabs[1].dataset.tab).toBe("benchmarks");
    expect(tabs[1].getAttribute("aria-pressed")).toBe("false");
    // The Overview/Explore control lives inside the Benchmarks tab only.
    expect(node.querySelector(".analytics-segments")).toBeNull();

    state.analyticsTab = "benchmarks";
    const benchmarkNode = parse(analyticsPanel());
    const benchmarkTabs = benchmarkNode.querySelectorAll('.analytics-tabs .seg[data-action="analytics-tab"]');
    expect(benchmarkTabs[1].className).toContain("seg-active");
    expect(benchmarkNode.querySelectorAll('.analytics-segments .seg[data-action="analytics-view"]')).toHaveLength(2);
  });

  it("lands anything but 'benchmarks' on the usage tab", async () => {
    const { setAnalyticsTab } = await import("../state.js");
    setAnalyticsTab("nonsense");
    expect(state.analyticsTab).toBe("usage");
    setAnalyticsTab("benchmarks");
    expect(state.analyticsTab).toBe("benchmarks");
  });

  it("shows the operator's own spend and run health on Individual usage, and no benchmark surfaces", () => {
    state.analyticsTab = "usage";
    const node = parse(analyticsPanel());
    expect(node.querySelector(".benchmark-hero h2").textContent).toBe("Individual usage");
    // Interactive spend strip + calendar + the interactive model table.
    expect(node.querySelector(".usage-kpis").textContent).toContain("Interactive tokens");
    expect(node.querySelector(".usage-kpis").textContent).not.toContain("Benchmark tokens");
    expect(node.querySelector(".usage-heading span").textContent).toBe("Interactive spend");
    expect(node.querySelector(".usage-table")).not.toBeNull();
    expect(node.querySelector(".analytics-section-heading").textContent).toContain("Interactive run health");
    // None of the benchmark half.
    expect(node.querySelector(".spark-bar")).toBeNull();
    expect(node.querySelector(".analytics-tokens")).toBeNull();
    expect(node.querySelector(".explorer-panel")).toBeNull();
    expect(node.querySelector(".analytics-segments")).toBeNull();
    expect(node.querySelector(".benchmark-section")).toBeNull();
  });

  it("shows the score dashboard, explorer, and all-runs on Benchmarks, and no interactive surfaces", () => {
    state.analyticsTab = "benchmarks";
    const node = parse(analyticsPanel());
    expect(node.querySelector(".benchmark-hero h2").textContent).toBe("Benchmark Analytics");
    expect(node.querySelector(".spark-bar")).not.toBeNull();
    expect(node.querySelector(".explorer-panel")).toBeNull(); // overview, not explore
    expect(node.querySelector(".benchmark-section")).not.toBeNull();
    // The benchmark spend half rides this tab…
    expect(node.querySelector(".usage-kpis").textContent).toContain("Benchmark tokens");
    expect(node.querySelector(".usage-heading span").textContent).toBe("Benchmark spend");
    // …and the operator's own run health does not.
    expect(node.querySelector(".analytics-section-heading")).toBeNull();
    expect(node.querySelector(".analytics-recent-runs")).toBeNull();
    expect(node.querySelector(".usage-kpis").textContent).not.toContain("Interactive tokens");
  });

  it("retries each half against its own endpoint", () => {
    // A benchmark-dashboard failure must not blank the operator's own run
    // telemetry, and vice versa — the two tabs own separate fetches.
    state.analyticsTab = "usage";
    state.agentAnalyticsError = "agent endpoint down";
    const usageNode = parse(analyticsPanel());
    expect(usageNode.querySelector('[data-action="retry-agent-analytics"]')).not.toBeNull();

    state.analyticsTab = "benchmarks";
    // The dashboard's error card only replaces the widgets when no data has
    // landed yet — that is the state a failed first fetch leaves behind.
    state.benchmarkAnalytics = null;
    state.analyticsError = "benchmark endpoint down";
    const benchmarkNode = parse(analyticsPanel());
    expect(benchmarkNode.querySelector('[data-action="retry-analytics"]')).not.toBeNull();
  });

  it("names the failure when the run telemetry cannot be read", () => {
    // An operator who meets an error card must learn what failed and what
    // to do next: the card names the surface, carries the error itself,
    // and keeps the retry the boot-race window calls for.
    state.analyticsTab = "usage";
    state.agentAnalytics = null;
    state.agentAnalyticsError =
      "Gateway error (HTTP 500) — it may still be starting up or recovering. Retry in a moment.";
    const node = parse(analyticsPanel());
    // The error card is the one that names the failure — the usage panel's
    // own empty state ("No tokens recorded…") is a sibling card.
    const card = [...node.querySelectorAll(".analytics-card .empty")].find((el) =>
      el.textContent.includes("Run telemetry unavailable."),
    );
    expect(card).toBeTruthy();
    expect(card.textContent).toContain("Run telemetry unavailable.");
    expect(card.textContent).toContain("HTTP 500");
    expect(node.querySelector('[data-action="retry-agent-analytics"]')).not.toBeNull();
  });
});

// The hero's freshness line + Refresh button: a spend dashboard that silently
// caches reads as current when it isn't, so both halves of the claim are pinned.
describe("analytics hero — freshness and Refresh", () => {
  beforeEach(() => {
    state.usageStats = USAGE;
    state.usageStatsError = null;
    state.usageHeatVariant = "grid";
    state.usageTrendWindow = "30";
    state.analyticsTab = "usage";
    state.analyticsError = null;
    state.agentAnalytics = null;
    state.agentAnalyticsError = null;
    state.benchmarkAnalytics = null;
    state.analyticsRunsPage = { runs: [], offset: 0, limit: 50, hasMore: false, loading: false, error: null };
  });

  it("offers Refresh on both tabs and no stamp before the first fetch lands", () => {
    state.analyticsRefreshedAt = null;
    for (const tab of ["usage", "benchmarks"]) {
      state.analyticsTab = tab;
      const node = parse(analyticsPanel());
      expect(node.querySelector('[data-action="refresh-analytics"]')).not.toBeNull();
      expect(node.querySelector(".analytics-freshness span")).toBeNull();
    }
  });

  it("stamps when the numbers on screen were read", () => {
    state.analyticsRefreshedAt = new Date("2026-09-30T09:41:00").getTime();
    const stamp = parse(analyticsPanel()).querySelector(".analytics-freshness span");
    expect(stamp.textContent).toContain("Updated");
    // The exact instant rides the title, so the compact label never hides it.
    expect(stamp.getAttribute("title")).toContain("Data as of");
  });
});
