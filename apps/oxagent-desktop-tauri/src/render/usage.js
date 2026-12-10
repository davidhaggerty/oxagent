// The Usage panel: operator spend on one surface — the "me" rollup the
// run-quality analytics don't answer. Backed by GET /api/v1/usage-stats
// (reduced server-side by runtime::usage_stats; this module only renders).
//
// The payload carries BOTH surfaces (interactive agent runs and benchmark
// cells); `surface` picks which one this panel draws, so the Analytics tab's
// two tabs each get their own spend without the other's numbers bleeding in.
// Interactive spend renders on the Individual usage tab, benchmark spend on the
// Benchmarks tab.
//
// Three pieces share this file:
//   • header cards   — the surface's totals + the coverage-honest cache-hit
//                      ratio ("n/a" when the provider reports no breakdown —
//                      never a faked 0%) + the active-day count
//   • a per-model table — sorted by total tokens (the server already sorts;
//                      re-sorted defensively here)
//   • daily activity calendar — a hand-rolled SVG GitHub-style grid (Chart.js
//                      has no calendar; same call the donut made). Squares by
//                      default, a circle-area ("bubble") variant behind a
//                      one-line renderer switch.
//
// All date math is UTC to match the server's `date(started_at)` buckets — a
// local-time grid would mislabel the very days the operator is being shown.

import { state, esc, formatTokens, empty, chatTimeText, USAGE_TREND_WINDOWS } from "../state.js";

/* ─── Panel entry (injected by render/analytics.js) ─── */

// `surface` is "interactive" (the default) or "benchmark". Only the active
// surface's tokens and runs feed the calendar and the KPI cards.
export function usagePanel(surface = "interactive") {
  if (state.usageStatsError) {
    return `<section class="analytics-card"><div class="empty">
      <p>Usage stats unavailable.</p><p class="muted">${esc(state.usageStatsError)}</p>
      <button type="button" class="ghost" data-action="retry-usage-stats">Retry</button>
    </div></section>`;
  }
  if (!state.usageStats) {
    return `<section class="analytics-card" role="status" aria-live="polite"><p class="empty"><span class="spinner" aria-hidden="true"></span> Loading usage stats…</p></section>`;
  }
  const benchmarkSurface = surface === "benchmark";
  return `
    <section class="analytics-section">
      <div class="usage-heading"><span>${benchmarkSurface ? "Benchmark spend" : "Interactive spend"}</span><small>${usageWindowLabel(state.usageStats)}</small></div>
      ${usageHeaderCards(state.usageStats, surface)}
    </section>
    ${trendCard(state.usageStats.days || [], surface)}
    <section class="analytics-card usage-heat-card">
      <div class="card-head"><span>${benchmarkSurface ? "Daily benchmark activity" : "Daily activity"}</span>
        <span class="usage-heat-toggle">
          <button type="button" class="seg ${state.usageHeatVariant !== "bubble" ? "seg-active" : ""}" data-action="usage-heat-variant" data-variant="grid" aria-pressed="${state.usageHeatVariant !== "bubble"}">Squares</button>
          <button type="button" class="seg ${state.usageHeatVariant === "bubble" ? "seg-active" : ""}" data-action="usage-heat-variant" data-variant="bubble" aria-pressed="${state.usageHeatVariant === "bubble"}">Bubbles</button>
        </span>
      </div>
      ${activityCalendar(state.usageStats.days || [], { variant: state.usageHeatVariant || "grid", surface })}
    </section>
    ${usageModelSections(state.usageStats, surface)}
    ${benchmarkSurface ? "" : usageProviderSections(state.usageStats)}`;
}

/* ─── Daily tokens trend (line chart) ─── */

// The trend line: one series for the surface's daily tokens across a 7/30/90-day
// window, above the heatmap's year-long grid. The heatmap answers "which days
// were busy"; this answers "is my spend going up", which a calendar of squares
// cannot show.
//
// Hand-rolled SVG for the same reason the heatmap is: it ships inside the panel's
// HTML string, so there is no Chart.js instance to mount, keep in sync across a
// morphdom patch, or dispose on tab switch.

// Horizontal room per day, by window: a 7-day line should not be a cramped
// 140px ribbon, and a 90-day one should run past the card into its scroll
// container rather than stretching the whole chart to fit.
export function trendStep(dayCount) {
  if (dayCount <= 7) return 56;
  if (dayCount <= 31) return 34;
  return 20;
}

const TREND_PAD_LEFT = 46;
const TREND_PAD_RIGHT = 10;
const TREND_PLOT_TOP = 12;
const TREND_HEIGHT = 132;
const TREND_PAD_BOTTOM = 22;

// "Sep 12" from the server's YYYY-MM-DD day key — the month table already exists
// for the heatmap's month labels.
function shortDate(key) {
  if (!key) return "";
  const month = MONTH_NAMES[Number(key.slice(5, 7)) - 1] ?? key;
  return `${month} ${Number(key.slice(8, 10))}`;
}

// A round top-of-axis so the highest gridline reads as a number an operator
// would say out loud ("400k"), not the exact peak ("413,271").
export function niceCeil(value) {
  if (!(value > 0)) return 1;
  const magnitude = 10 ** Math.floor(Math.log10(value));
  for (const step of [1, 1.5, 2, 2.5, 3, 4, 5, 7.5, 10]) {
    if (step * magnitude >= value) return step * magnitude;
  }
  return 10 * magnitude;
}

// How often an x-axis date is drawn: every day for a week, then thinning so a
// 90-day window never renders 90 overlapping labels.
export function trendLabelStep(dayCount) {
  if (dayCount <= 7) return 1;
  if (dayCount <= 31) return 5;
  return 15;
}

// The trailing N days as an ascending series for ONE surface, zero-filling days
// the server has no row for. Exported for tests.
export function trendSeries(days, { window = "30", surface = "interactive", today = new Date() } = {}) {
  const benchmarkSurface = surface === "benchmark";
  const tokensFor = (day) => (benchmarkSurface ? day?.benchmark_tokens || 0 : day?.interactive_tokens || 0);
  const runsFor = (day) => (benchmarkSurface ? day?.benchmark_runs || 0 : day?.interactive_runs || 0);
  const byDay = new Map();
  for (const day of days || []) {
    byDay.set(day.date, day);
  }
  const todayUtc = Date.UTC(today.getUTCFullYear(), today.getUTCMonth(), today.getUTCDate());
  const dayCount = Math.max(1, Number(window) || 30);
  const series = [];
  for (let back = dayCount - 1; back >= 0; back--) {
    const date = dateKey(new Date(todayUtc - back * UTC_MS_PER_DAY));
    const day = byDay.get(date);
    series.push({ date, tokens: tokensFor(day), runs: runsFor(day) });
  }
  return series;
}

// The numbers over the header strip. The average is per ACTIVE day, never per
// window day: dividing 30 days of spend by 30 reports a figure nobody spent, and
// it falls as the quiet stretch lengthens. The label names the denominator.
export function trendSummary(series) {
  const total = series.reduce((sum, day) => sum + day.tokens, 0);
  let peak = series[0] || null;
  for (const day of series) {
    if (day.tokens > (peak?.tokens || 0)) peak = day;
  }
  const activeDays = series.filter((day) => day.tokens > 0).length;
  return {
    total,
    peakTokens: peak?.tokens || 0,
    peakDate: peak?.tokens ? peak.date : null,
    averageTokens: activeDays ? Math.round(total / activeDays) : 0,
    activeDays,
    windowDays: series.length,
  };
}

function trendWindowToggle() {
  const current = state.usageTrendWindow || "30";
  return USAGE_TREND_WINDOWS.map((width) =>
    `<button type="button" class="seg ${current === width ? "seg-active" : ""}" data-action="usage-trend-window" data-window="${width}" aria-pressed="${current === width}">${width}d</button>`
  ).join("");
}

function trendSummaryStrip(summary) {
  const peakTitle = summary.peakDate ? `Peak on ${summary.peakDate}` : "No spend in this window";
  return `<div class="usage-trend-summary">
    <div><b>${esc(formatTokens(summary.total))}</b><span>Total</span></div>
    <div title="${esc(peakTitle)}"><b>${esc(formatTokens(summary.peakTokens))}</b><span>Peak day</span></div>
    <div><b>${esc(formatTokens(summary.averageTokens))}</b><span>Avg / active day</span></div>
    <div><b>${summary.activeDays}</b><span>Active days</span></div>
  </div>`;
}

export function dailyTrendChart(series) {
  const summary = trendSummary(series);
  if (!summary.total) {
    return empty(`No tokens recorded in the last ${series.length} days.`);
  }
  const count = series.length;
  const dayStep = trendStep(count);
  const plotHeight = TREND_HEIGHT - TREND_PLOT_TOP - TREND_PAD_BOTTOM;
  const width = TREND_PAD_LEFT + count * dayStep + TREND_PAD_RIGHT;
  const ceiling = niceCeil(summary.peakTokens);
  const baseline = TREND_PLOT_TOP + plotHeight;
  const x = (index) => TREND_PAD_LEFT + index * dayStep + dayStep / 2;
  const y = (value) => TREND_PLOT_TOP + (1 - value / ceiling) * plotHeight;
  const points = series.map((day, index) => `${x(index).toFixed(1)},${y(day.tokens).toFixed(1)}`);
  const line = `M ${points.join(" L ")}`;
  const area = `${line} L ${x(count - 1).toFixed(1)},${baseline} L ${x(0).toFixed(1)},${baseline} Z`;
  const gridlines = [ceiling, ceiling / 2, 0].map((value) => `
    <line class="usage-trend-grid" x1="${TREND_PAD_LEFT}" y1="${y(value).toFixed(1)}" x2="${width - TREND_PAD_RIGHT}" y2="${y(value).toFixed(1)}" />
    <text class="usage-trend-axis" x="${TREND_PAD_LEFT - 6}" y="${(y(value) + 3).toFixed(1)}" text-anchor="end">${esc(formatTokens(value))}</text>`).join("");
  // A dot per spend-bearing day; today's is ringed so "where am I now" is
  // findable without reading the axis.
  const dots = series.map((day, index) => {
    if (!day.tokens) return "";
    const isToday = index === count - 1;
    const cx = x(index).toFixed(1);
    const cy = y(day.tokens).toFixed(1);
    return `<circle class="usage-trend-dot${isToday ? " usage-trend-dot-now" : ""}" cx="${cx}" cy="${cy}" r="${isToday ? 3.4 : 2}"><title>${dayTooltip(day)}</title></circle>`;
  }).join("");
  // Full-height transparent hit columns: the tooltip is reachable anywhere in a
  // day's column, not only on its 2px dot.
  const hits = series.map((day, index) =>
    `<rect class="usage-trend-hit" x="${(TREND_PAD_LEFT + index * dayStep).toFixed(1)}" y="${TREND_PLOT_TOP}" width="${dayStep}" height="${plotHeight}"><title>${dayTooltip(day)}</title></rect>`).join("");
  const step = trendLabelStep(count);
  const labels = series.map((day, index) => {
    if (index % step !== 0 && index !== count - 1) return "";
    return `<text class="usage-trend-axis" x="${x(index).toFixed(1)}" y="${TREND_HEIGHT - 6}" text-anchor="middle">${esc(shortDate(day.date))}</text>`;
  }).join("");
  const aria = `Daily tokens for the last ${count} days. Total ${formatTokens(summary.total)} tokens, peak day ${formatTokens(summary.peakTokens)}${summary.peakDate ? ` on ${summary.peakDate}` : ""}.`;
  return `<div class="usage-trend-scroll" tabindex="0"><svg class="usage-trend" viewBox="0 0 ${width} ${TREND_HEIGHT}" width="${width}" height="${TREND_HEIGHT}" role="img" aria-label="${esc(aria)}">
    ${gridlines}
    <path class="usage-trend-area" d="${area}" />
    <path class="usage-trend-line" d="${line}" />
    ${dots}${hits}${labels}
  </svg></div>`;
}

// The whole card: window toggle, summary strip, line chart, and the one
// caveat that explains why today's point can sit still while a run streams.
function trendCard(days, surface) {
  const series = trendSeries(days, { window: state.usageTrendWindow, surface });
  return `
    <section class="analytics-card usage-trend-card">
      <div class="card-head"><span>Daily tokens</span>
        <span class="usage-trend-toggle">${trendWindowToggle()}</span>
      </div>
      ${trendSummaryStrip(trendSummary(series))}
      ${dailyTrendChart(series)}
      <p class="card-note">Runs in flight aren't counted until they finish — today's point moves when they land.</p>
    </section>`;
}

function usageWindowLabel(stats) {
  if (stats.since || stats.until) {
    return `${stats.since || "…"} → ${stats.until || "now"}`;
  }
  return "all time · UTC days";
}

/* ─── Header cards ─── */

// The coverage-honest rate text: basis points → "98.7%", `null` → "n/a"
// (a provider that reports no breakdown must never read as 0%).
export function cacheRateText(bps) {
  if (bps === null || bps === undefined) return "n/a";
  return `${(bps / 100).toFixed(bps % 100 ? 1 : 0)}%`;
}

// No surface in this app prices a run — this one included. The gateway still
// computes a list-price estimate (`estimated_cost_usd` + `unpriced_tokens`,
// resolved `[cost]` override → built-in catalog → unpriced), but the catalog
// only covers list-price families, and an estimate cannot know what a provider
// actually billed: peak-hour tiers, cache-write premiums, plan quotas, free
// models. A money figure may return only from a provider-REPORTED billed
// amount, never from the estimate; until then the app reports the measured
// facts — tokens, the cache hit rate, and time.

export function usageHeaderCards(stats, surface = "interactive") {
  const interactive = stats.interactive || {};
  const benchmark = stats.benchmark || {};
  const activeDays = (stats.days || []).length;
  // The cache card names its own absence: "n/a" means no provider call
  // reported a breakdown, not a measured 0%.
  const cacheCard = (rollup) => {
    const rate = rollup.cache_hit_rate_bps;
    const caveat = rate === null || rate === undefined ? " (n/a: no breakdown reported)" : "";
    return `<div><b>${esc(cacheRateText(rate))}</b><span>Cache hit${caveat}</span></div>`;
  };
  // The cache columns only exist for interactive runs — benchmark cells never
  // carry a provider cache breakdown — so the benchmark surface's strip is the
  // token/cell pair plus the window's active days.
  if (surface === "benchmark") {
    return `<div class="usage-kpis">
      <div><b>${esc(formatTokens(benchmark.total_tokens || 0))}</b><span>Benchmark tokens</span></div>
      <div><b>${benchmark.run_count || 0}</b><span>Benchmark cells</span></div>
      <div><b>${activeDays}</b><span>Active days</span></div>
    </div>`;
  }
  return `<div class="usage-kpis">
    <div><b>${esc(formatTokens(interactive.total_tokens || 0))}</b><span>Interactive tokens</span></div>
    <div><b>${interactive.run_count || 0}</b><span>Interactive runs</span></div>
    ${cacheCard(interactive)}
    <div><b>${activeDays}</b><span>Active days</span></div>
  </div>`;
}

/* ─── Per-model tables ─── */

// The benchmark surface's way onward from "how much" to "which run spent
// it": one row per recent terminal run — the run's own identity (operator
// label, else the raw id), its suite's NAME (falling back to the id when
// the definition is gone), cells, tokens, and terminal recency. Absent on
// a legacy payload (the field is `default`).
function benchmarkRecentRuns(benchmark) {
  const runs = benchmark.recent_runs || [];
  if (!runs.length) return "";
  const rows = runs.map((run) => `
    <tr>
      <td class="model-name" title="${esc(run.run_id)}">${esc(run.label || run.run_id)}</td>
      <td>${esc(run.benchmark_name || run.benchmark_id)}</td>
      <td class="num">${run.cells}</td>
      <td class="num">${esc(formatTokens(run.total_tokens || 0))}</td>
      <td class="muted">${esc(chatTimeText(run.finished_at))}</td>
    </tr>`).join("");
  return `
    <div class="analytics-card span-full"><div class="card-head"><span>Recent runs</span><small>which run spent it — label, suite, cells, tokens, terminal recency</small></div>
      <div class="analytics-table-scroll" tabindex="0"><table class="usage-table" aria-label="Recent benchmark runs">
        <thead><tr><th scope="col">Run</th><th scope="col">Suite</th><th scope="col">Cells</th><th scope="col">Tokens</th><th scope="col">Finished</th></tr></thead>
        <tbody>${rows}</tbody>
      </table></div>
    </div>`;
}

// Cache columns only render when the surface has any reported breakdown. The
// benchmark surface's task cells never carry provider cache data — two columns
// of 0 / n/a under a "no per-cell cache data" note read as broken data, not
// absent data, so the columns are dropped instead of rendered dead.
function surfaceReportsCache(surface) {
  return (surface.cache_reported_calls || 0) > 0;
}

function modelRows(surface, runLabel, showCache) {
  const models = [...(surface.models || [])].sort((a, b) => b.total_tokens - a.total_tokens);
  // Per-row coverage honesty: a model whose provider calls never reported a
  // breakdown has no cached-token *measurement* — "—" (what the Hit column's
  // "n/a" already carries), never a bare 0 that reads as a measured all-miss.
  const cacheCells = (m) => {
    if (!showCache) return "";
    const cached = m.cache_reported_calls ? esc(formatTokens(m.cached_tokens || 0)) : "—";
    return `<td class="num">${cached}</td><td class="num">${esc(cacheRateText(m.cache_hit_rate_bps))}</td>`;
  };
  return models.map((m) => `
    <tr>
      <td class="model-name" title="${esc(m.model)}">${esc(m.model)}</td>
      <td class="num">${m.run_count}</td>
      <td class="num">${esc(formatTokens(m.prompt_tokens || 0))}</td>
      <td class="num">${esc(formatTokens(m.completion_tokens || 0))}</td>
      <td class="num">${esc(formatTokens(m.total_tokens || 0))}</td>
      ${cacheCells(m)}
    </tr>`).join("") || empty(`No ${runLabel} spend recorded yet.`);
}

function usageTable(surface, runLabel) {
  const showCache = surfaceReportsCache(surface);
  const cacheHead = showCache ? `<th scope="col">Cached</th><th scope="col">Hit</th>` : "";
  return `
    <div class="analytics-table-scroll" tabindex="0"><table class="usage-table" aria-label="Token usage by model">
      <thead><tr><th scope="col">Model</th><th scope="col">${runLabel}</th><th scope="col">Prompt</th><th scope="col">Completion</th><th scope="col">Total</th>${cacheHead}</tr></thead>
      <tbody>${modelRows(surface, runLabel.toLowerCase(), showCache)}</tbody>
    </table></div>`;
}

// The per-status composition renders as its own footnote line under the card
// head — inline in the head's <small> it wrapped the card title onto two
// ragged lines ("Interactive by / model"). Sorted most-frequent first; kept
// comma-joined (the composition vocabulary the tests pin).
// ─── Endpoint-resolved providers + rolling peaks ───

// The two cards the attribution work earned: spend by the endpoint that
// actually served each run (the server folds the run's serving profile →
// connection → base_url host; a model alias never decides the provider), and
// the rolling 1h / 5h / 24h peaks of counted model turns — the numbers a
// subscription's rate limits are argued in. Both render only for the
// interactive surface and only when the payload carries the fields (an older
// gateway omits them; the cards then stay absent rather than empty).

const PEAK_WINDOW_LABELS = { 3600: "1 hour", 18000: "5 hours", 86400: "24 hours" };

function peakWindowLabel(seconds) {
  return PEAK_WINDOW_LABELS[seconds] || `${seconds}s`;
}

// "2026-11-20T20:41:03Z" → "2026-11-20 20:41 UTC"; the server's peaks are
// UTC instants, so the panel says so instead of rendering local time.
function utcInstantText(instant) {
  if (!instant) return "—";
  return `${esc(String(instant).replace("T", " ").replace(/\.\d+/, "").replace("Z", ""))} UTC`;
}

function percentShare(part, whole) {
  if (!(whole > 0) || !(part > 0)) return "0%";
  return `${((part / whole) * 100).toFixed(part / whole < 0.1 ? 1 : 0)}%`;
}

export function usageProviderSections(stats) {
  const providers = stats?.providers;
  const peaks = stats?.peaks;
  if (!Array.isArray(providers) && !peaks) return "";
  const cards = [];
  if (Array.isArray(providers)) {
    const grandTotal = providers.reduce((sum, row) => sum + (row.total_tokens || 0), 0);
    const grandUncached = providers.reduce((sum, row) => sum + (row.uncached_input_tokens || 0), 0);
    const grandOutput = providers.reduce((sum, row) => sum + (row.completion_tokens || 0), 0);
    const rows = providers.map((row) => `
    <tr>
      <td class="model-name" title="${esc(row.host || row.provider)}">${esc(row.provider)}<small class="muted">${esc(row.host || "")}</small></td>
      <td class="model-name" title="${esc(row.model)}">${esc(row.model)}</td>
      <td class="num">${row.runs}</td>
      <td class="num">${percentShare(row.completed_runs, row.runs)}</td>
      <td class="num">${esc(formatTokens(row.uncached_input_tokens || 0))}</td>
      <td class="num">${esc(formatTokens(row.cached_input_tokens || 0))}</td>
      <td class="num">${esc(formatTokens(row.completion_tokens || 0))}</td>
      <td class="num">${esc(formatTokens(row.total_tokens || 0))}</td>
      <td class="num">${percentShare(row.total_tokens, grandTotal)}</td>
    </tr>`).join("");
    cards.push(`
    <div class="analytics-card span-full"><div class="card-head"><span>Spend by inference provider</span><small>attributed by the serving profile's endpoint host, never by the model name · ${esc(formatTokens(grandUncached))} uncached in · ${esc(formatTokens(grandOutput))} out</small></div>
      <div class="analytics-table-scroll" tabindex="0"><table class="usage-table" aria-label="Interactive spend by inference provider">
        <thead><tr><th scope="col">Provider</th><th scope="col">Model</th><th scope="col">Runs</th><th scope="col">Done</th><th scope="col">Uncached in</th><th scope="col">Cached in</th><th scope="col">Out</th><th scope="col">Tokens</th><th scope="col">Share</th></tr></thead>
        <tbody>${rows || empty("No interactive spend recorded yet.")}</tbody>
      </table></div>
    </div>`);
  }
  if (peaks && Array.isArray(peaks.windows) && peaks.windows.length) {
    const rows = peaks.windows.map((window) => `
    <tr>
      <td>${esc(peakWindowLabel(window.seconds))}</td>
      <td class="num">${window.max_requests}</td>
      <td class="muted">${utcInstantText(window.max_requests_window_end)}</td>
      <td class="num">${esc(formatTokens(window.max_tokens || 0))}</td>
      <td class="muted">${utcInstantText(window.max_tokens_window_end)}</td>
    </tr>`).join("");
    cards.push(`
    <div class="analytics-card span-full"><div class="card-head"><span>Peak usage windows</span><small>the most requests, and separately the most tokens, any rolling window carried — the numbers a plan's rate limits are argued in</small></div>
      <div class="analytics-table-scroll" tabindex="0"><table class="usage-table" aria-label="Peak usage windows">
        <thead><tr><th scope="col">Window</th><th scope="col">Most requests</th><th scope="col">Requests window ended</th><th scope="col">Most tokens</th><th scope="col">Tokens window ended</th></tr></thead>
        <tbody>${rows}</tbody>
      </table></div>
    </div>`);
  }
  return `<section class="usage-breakdowns">${cards.join("")}</section>`;
}

function statusNote(surface) {
  const entries = Object.entries(surface.runs_by_status || {}).sort((a, b) => b[1] - a[1]);
  if (!entries.length) return "";
  return `<p class="card-note">${entries.map(([status, count]) => `${count} ${esc(status)}`).join(", ")}</p>`;
}

export function usageModelSections(stats, surface = "interactive") {
  const interactive = stats.interactive || {};
  const benchmark = stats.benchmark || {};
  // One surface per tab: the benchmark spend breakdown rides the Benchmarks
  // tab, the interactive one the Individual usage tab. Never both at once.
  if (surface === "benchmark") {
    return `
    <section class="usage-breakdowns">
      <div class="analytics-card span-full"><div class="card-head"><span>Benchmarks by model</span><small>${benchmark.run_count || 0} task cells · no per-cell cache data</small></div>
        ${statusNote(benchmark)}
        ${usageTable(benchmark, "Cells")}</div>
      ${benchmarkRecentRuns(benchmark)}
    </section>`;
  }
  return `
    <section class="usage-breakdowns">
      <div class="analytics-card span-full"><div class="card-head"><span>Interactive by model</span><small>${interactive.run_count || 0} terminal runs</small></div>
        ${statusNote(interactive)}
        ${usageTable(interactive, "Runs")}</div>
    </section>`;
}

/* ─── Daily activity calendar (GitHub-style) ─── */

// Intensity buckets: 0 = empty, 1–4 = quartiles of the window's busiest day.
// Exported for tests.
export function heatLevel(tokens, maxTokens) {
  if (!tokens || maxTokens <= 0) return 0;
  const ratio = tokens / maxTokens;
  return Math.min(4, Math.ceil(ratio * 4)) || 1;
}

const UTC_MS_PER_DAY = 86_400_000;

// `dateKey` — UTC YYYY-MM-DD for a Date (the server's day-key shape).
function dateKey(date) {
  return date.toISOString().slice(0, 10);
}

// Build the trailing N-week grid (columns = weeks starting Sunday, rows =
// Sun..Sat) ending on `today` (UTC). Days after today render as `null` (blank
// cells). `surface` picks which per-day counters feed the cell: "interactive"
// (default) or "benchmark". Exported for tests.
export function calendarGrid(days, { weeks = 52, today = new Date(), surface = "interactive" } = {}) {
  const benchmarkSurface = surface === "benchmark";
  const tokensFor = (day) => (benchmarkSurface ? day?.benchmark_tokens || 0 : day?.interactive_tokens || 0);
  const runsFor = (day) => (benchmarkSurface ? day?.benchmark_runs || 0 : day?.interactive_runs || 0);
  const tokensByDay = new Map();
  for (const d of days || []) {
    tokensByDay.set(d.date, d);
  }
  const todayUtc = Date.UTC(today.getUTCFullYear(), today.getUTCMonth(), today.getUTCDate());
  // Walk back from today to the Sunday that starts the final column, then
  // fill week columns forward.
  const endDow = new Date(todayUtc).getUTCDay();
  const startMs = todayUtc - ((weeks - 1) * 7 + endDow) * UTC_MS_PER_DAY;
  const maxTokens = Math.max(0, ...(days || []).map(tokensFor));
  const columns = [];
  let monthLabels = [];
  for (let w = 0; w < weeks; w++) {
    const column = [];
    for (let dow = 0; dow < 7; dow++) {
      const ms = startMs + (w * 7 + dow) * UTC_MS_PER_DAY;
      if (ms > todayUtc) {
        column.push(null);
        continue;
      }
      const key = dateKey(new Date(ms));
      const day = tokensByDay.get(key);
      const tokens = tokensFor(day);
      column.push({
        date: key,
        runs: runsFor(day),
        tokens,
        level: heatLevel(tokens, maxTokens),
      });
    }
    // Month label: a column whose 1st-of-month falls within its first week
    // (row 0–6 starts a month) gets that month's name — GitHub's rule.
    const first = column[0];
    if (first) {
      const dayOfMonth = Number(first.date.slice(8, 10));
      const month = first.date.slice(0, 7);
      if (dayOfMonth <= 7 && (monthLabels.length === 0 || monthLabels[monthLabels.length - 1].month !== month)) {
        monthLabels.push({ column: w, month });
      }
    }
    columns.push(column);
  }
  return { columns, monthLabels, maxTokens };
}

const MONTH_NAMES = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

function monthLabelText(monthKey) {
  const m = Number(monthKey.slice(5, 7)) - 1;
  return MONTH_NAMES[m] ?? monthKey;
}

function dayTooltip(cell) {
  const parts = [`${cell.tokens ? esc(formatTokens(cell.tokens)) + " tokens" : "No activity"}`, `${cell.runs} run${cell.runs === 1 ? "" : "s"}`];
  return `${cell.date} · ${parts.join(" · ")}`;
}

// The SVG calendar. `variant` "grid" (default) renders GitHub-style squares;
// "bubble" renders circles whose area ∝ the day's tokens — the same layout,
// one renderer switch.
export function activityCalendar(days, { variant = "grid", weeks = 52, today = new Date(), surface = "interactive" } = {}) {
  if (!days || !days.length) {
    return empty("No usage recorded yet — run an agent or a benchmark.");
  }
  const { columns, monthLabels, maxTokens } = calendarGrid(days, { weeks, today, surface });
  const CELL = 12;
  const GAP = 3;
  const PAD_LEFT = 30;
  const PAD_TOP = 18;
  const width = PAD_LEFT + columns.length * (CELL + GAP);
  const height = PAD_TOP + 7 * (CELL + GAP) + 10;

  const shapes = [];
  columns.forEach((column, w) => {
    column.forEach((cell, dow) => {
      if (!cell) return;
      const x = PAD_LEFT + w * (CELL + GAP);
      const y = PAD_TOP + dow * (CELL + GAP);
      if (variant === "bubble") {
        // Circle AREA ∝ tokens: radius scales with √share of the max day.
        const share = maxTokens > 0 ? Math.sqrt(cell.tokens / maxTokens) : 0;
        const r = cell.tokens ? Math.max(2, (share * CELL) / 2 + 1.5) : 1.5;
        shapes.push(`<circle class="usage-heat-cell heat-l${cell.level}" cx="${x + CELL / 2}" cy="${y + CELL / 2}" r="${r.toFixed(2)}"><title>${dayTooltip(cell)}</title></circle>`);
      } else {
        shapes.push(`<rect class="usage-heat-cell heat-l${cell.level}" x="${x}" y="${y}" width="${CELL}" height="${CELL}" rx="2"><title>${dayTooltip(cell)}</title></rect>`);
      }
    });
  });

  const dowLabels = ["", "Mon", "", "Wed", "", "Fri", ""]
    .map((label, i) =>
      label ? `<text class="usage-heat-dow" x="${PAD_LEFT - 6}" y="${PAD_TOP + i * (CELL + GAP) + CELL - 2}" text-anchor="end">${label}</text>` : "")
    .join("");
  const monthText = monthLabels
    .map(({ column, month }) =>
      `<text class="usage-heat-month" x="${PAD_LEFT + column * (CELL + GAP)}" y="10">${esc(monthLabelText(month))}</text>`)
    .join("");
  // The legend tucks inside the grid's own width: the old placement started
  // its swatch run at width-30, which pushed the last swatches and the "More"
  // label past the viewBox edge — clipped mid-glyph in the rendered panel.
  const legend = [0, 1, 2, 3, 4]
    .map((level) => `<rect class="usage-heat-cell heat-l${level}" x="${width - 98 + level * (CELL + 2)}" y="${height - 10}" width="${CELL}" height="${CELL}" rx="2"></rect>`)
    .join("");

  return `<div class="usage-heat-scroll" tabindex="0"><svg class="usage-heat" viewBox="0 0 ${width} ${height}" width="${width}" height="${height}" role="img" aria-label="Daily activity calendar, intensity by tokens">
    ${monthText}${dowLabels}
    <g>${shapes.join("")}</g>
    <g class="usage-heat-legend"><text class="usage-heat-dow" x="${width - 106}" y="${height}" text-anchor="end">Less</text>${legend}<text class="usage-heat-dow" x="${width - 24}" y="${height}">More</text></g>
  </svg></div>`;
}
