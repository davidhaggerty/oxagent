// Analytics-derived selectors + the pivot explorer's query state.
//
// Mirrors the `state/benchmarks.js` split: pure selectors and mutators over
// the state singleton, no DOM. The pivot explorer's `groupBy`/`metric`/
// `filters`/`chartType` live on `state.pivot` (initialized in state/core.js);
// this module exposes the accepted option lists (kept in sync with the
// backend's `PIVOT_DIMENSIONS`/`PIVOT_METRICS` in crates/shared/src/api.rs)
// and the mutators the explorer's action handlers call.

import { state } from "./core.js";

// The daily-tokens trend chart's window widths, in days. Anything else falls
// back to the middle entry, so the x-axis can never be zero-length.
export const USAGE_TREND_WINDOWS = ["7", "30", "90"];

export function setUsageTrendWindow(window) {
  state.usageTrendWindow = USAGE_TREND_WINDOWS.includes(window) ? window : "30";
}

// The eight dimensions the backend's `pivot()` accepts. The labels are the
// human form shown in the dropdown; the values are the wire strings sent to
// POST /api/v1/benchmark-analytics/pivot. Must stay in sync with
// `PIVOT_DIMENSIONS` in crates/shared/src/api.rs.
export const PIVOT_DIMENSIONS = [
  { value: "model", label: "Model" },
  { value: "agent", label: "Agent" },
  { value: "provider", label: "Provider" },
  { value: "status", label: "Task status" },
  { value: "failure_category", label: "Failure category" },
  { value: "task", label: "Task" },
  { value: "benchmark", label: "Benchmark" },
  // The ablation arm a run was labelled with — group by it to read a lever
  // comparison (pass rate, then tokens / pass).
  { value: "arm", label: "Ablation arm" },
  // The UTC calendar day of the run's start. Bucketing by day is what makes
  // trend / regression analysis possible from the pivot — pair it with line
  // chart + pass_rate/failure_count to see drift over time.
  { value: "started_at_day", label: "Day (started_at)" },
];

// The metrics. Same sync constraint with `PIVOT_METRICS`.
export const PIVOT_METRICS = [
  { value: "pass_rate", label: "Pass rate" },
  { value: "avg_score", label: "Avg score" },
  { value: "total_tokens", label: "Total tokens" },
  { value: "avg_tokens", label: "Avg tokens" },
  // Tokens spent per task that passed — the efficiency read that keeps an arm
  // from looking cheap for failing fast.
  { value: "tokens_per_pass", label: "Tokens / pass" },
  { value: "avg_duration_ms", label: "Avg duration (ms)" },
  { value: "tool_calls", label: "Tool calls" },
  { value: "task_count", label: "Task count" },
  // First-class failure count so "where are failures concentrated?" is one
  // pivot rather than a status=failed + task_count workaround.
  { value: "failure_count", label: "Failure count" },
];

// The chart types the explorer renders. `table` is a plain data table (no
// Chart.js); the other three map to Chart.js `type`.
export const PIVOT_CHART_TYPES = [
  { value: "bar", label: "Bar" },
  { value: "line", label: "Line" },
  { value: "doughnut", label: "Doughnut" },
  { value: "table", label: "Table" },
];

// The filter axes a user can constrain. Each maps to a BenchmarkPivotQuery
// field. `benchmarkId`/`targetAgent`/`status` are SQL-level; `model`/`
// `provider` are in-process. The free-text input in the explorer writes
// through `setPivotFilter`.
export const PIVOT_FILTER_KEYS = [
  { key: "benchmarkId", label: "benchmark_id" },
  { key: "targetAgent", label: "target_agent" },
  { key: "status", label: "status" },
  { key: "model", label: "model" },
  { key: "provider", label: "provider" },
];

// The active (non-null, non-empty) filters as {key, label, value} chips for
// the explorer's filter-chip row.
export function pivotActiveFilters() {
  return PIVOT_FILTER_KEYS.map(({ key, label }) => {
    const value = state.pivot.filters[key];
    if (value === null || value === undefined || value === "") return null;
    return { key, label, value };
  }).filter(Boolean);
}

// Whether a metric's value is a 0..1 proportion (rendered as a percentage).
// Mirrors the PROPORTION_METRICS set in render/chart.js so the table column
// formats consistently with the chart axis.
export function isProportionMetric(metric) {
  return metric === "pass_rate" || metric === "avg_score";
}

// Maps a pivot `group_by` dimension to the filter key a row click drills into.
// Clicking a row scopes the pivot to that group's value on this filter, so
// "model=alpha fails most" → drill into alpha's breakdown by task/category.
// Dimensions without a backing filter key (task, failure_category,
// started_at_day) return null and render as non-clickable rows.
export function drillFilterKeyForDimension(dimension) {
  switch (dimension) {
    case "model": return "model";
    case "provider": return "provider";
    case "status": return "status";
    case "benchmark": return "benchmarkId";
    case "agent": return "targetAgent";
    default: return null;
  }
}

// Mutators. Each sets state and returns nothing; the caller triggers a render
// (and, for the query mutators, a re-fetch + chart remount).

// The two Analytics tabs. Anything but "benchmarks" lands on "usage", so the
// panel can never render an undefined tab.
export function setAnalyticsTab(tab) {
  state.analyticsTab = tab === "benchmarks" ? "benchmarks" : "usage";
}

export function setAnalyticsView(view) {
  state.analyticsView = view === "explore" ? "explore" : "overview";
}

export function setPivotGroupBy(value) {
  if (PIVOT_DIMENSIONS.some((d) => d.value === value)) {
    state.pivot.groupBy = value;
    // The day dimension is a time series — a line chart is the natural shape.
    // Only auto-switch from the default bar so a chart type the user already
    // chose deliberately is preserved.
    if (value === "started_at_day" && state.pivot.chartType === "bar") {
      state.pivot.chartType = "line";
    }
  }
}

export function setPivotMetric(value) {
  if (PIVOT_METRICS.some((m) => m.value === value)) {
    state.pivot.metric = value;
  }
}

export function setPivotChartType(value) {
  if (PIVOT_CHART_TYPES.some((c) => c.value === value)) {
    state.pivot.chartType = value;
  }
}

export function setPivotFilter(key, value) {
  if (key in state.pivot.filters) {
    // Empty string clears the filter; store null so pivotActiveFilters skips it.
    state.pivot.filters[key] = value && value.trim() ? value.trim() : null;
  }
}

export function clearPivotFilter(key) {
  if (key in state.pivot.filters) {
    state.pivot.filters[key] = null;
  }
}

export function clearPivotFilters() {
  for (const key of Object.keys(state.pivot.filters)) {
    state.pivot.filters[key] = null;
  }
}
