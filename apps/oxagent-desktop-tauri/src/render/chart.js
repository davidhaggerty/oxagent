// Chart.js wrapper — the visual companion to the morphdom render cycle.
//
// LIVES OUTSIDE the reactive render cycle by design, exactly like
// `terminal.js`. Chart.js owns its own DOM (a `<canvas>` plus overlay
// elements) and its own hover/animation state; running it through morphdom's
// diff would destroy the canvas and re-trigger the draw animation on every
// render tick. So this module holds live Chart instances in a module-local Map
// keyed by host element id, and the render modules emit only an *empty* stable
// host div (analytics.js's `#pivotChartHost`). The canvas Chart.js injects
// lives inside that div but is never present in the HTML string morphdom diffs,
// so it survives re-renders untouched.
//
// Lifecycle:
//   mountChart(hostId, type, rows, metric) — create/update a Chart in the host.
//   disposeChart(hostId)                   — destroy one chart.
//   disposeAllCharts()                     — teardown on tab switch.
//
// (The host is emitted by analytics.js as `#pivotChartHost` — refer to it in
// Prose with the #id form, not a quoted markup sample: the id census
// counts id="…" occurrences, and a sample in a comment reads as a second
// emission of the id.)
//
// The caller is responsible for ensuring the host div is in the DOM before
// calling mountChart — render modules `await new Promise(r =>
// requestAnimationFrame(r))` after patching, mirroring how `terminal.js` is
// mounted in actions/shell.js.

// Chart.js (~205 kb minified UMD) loads on the first mountChart call, not at
// boot — analytics is a secondary tab and the startup chunk must not parse it.
// Only this module imports lib/chart.js, so the UMD lands in its own lazy
// chunk. The stylesheet-less UMD needs no other wiring.

// Monotonic guard over the lazy load: a dispose while the import is in flight
// (fast tab switch under a pending mount) would otherwise mount a chart into a
// torn-down host, so every dispose invalidates pending mounts.
let chartEpoch = 0;

// Module-local: live Chart instances keyed by host element id. One host per
// chart keeps teardown simple and lets a future multi-chart view grow naturally.
const activeCharts = new Map();

// A stable palette cycled by index so distinct groups read distinctly without a
// hard-coded per-key mapping. Tuned to read on both the light and dark halves
// of the app's variable-driven theme.
const PALETTE = [
  "#5b8def", // blue
  "#22c55e", // green
  "#f59e0b", // amber
  "#ef4444", // red
  "#8b5cf6", // violet
  "#06b6d4", // cyan
  "#ec4899", // pink
  "#84cc16", // lime
];

// Whether a metric's value is a 0..1 proportion (rendered as a percentage) vs.
// a raw count/sum (rendered with thousands separators). Drives tooltip/axis
// formatting so pass_rate reads "78%" but total_tokens reads "12,400".
const PROPORTION_METRICS = new Set(["pass_rate", "avg_score"]);

function formatValue(metric, value) {
  if (PROPORTION_METRICS.has(metric)) {
    return `${Math.round(value * 100)}%`;
  }
  if (value >= 1000) {
    return Math.round(value).toLocaleString();
  }
  return String(Math.round(value * 100) / 100);
}

function chartTitle(groupBy, metric) {
  const dim = groupBy.replace(/_/g, " ");
  const met = metric.replace(/_/g, " ");
  return `${met} by ${dim}`;
}

// Build the Chart.js dataset from a pivot response's rows. Bars/doughnuts use
// the categorical palette; lines interpolate but reuse the same first color.
function buildDataset(type, rows) {
  const labels = rows.map((r) => r.key);
  const data = rows.map((r) => r.value);
  if (type === "doughnut") {
    return {
      labels,
      datasets: [
        {
          data,
          backgroundColor: data.map((_, i) => PALETTE[i % PALETTE.length]),
          borderColor: "rgba(0,0,0,0.05)",
          borderWidth: 1,
        },
      ],
    };
  }
  // bar + line: single series, colored uniformly.
  return {
    labels,
    datasets: [
      {
        label: "value",
        data,
        backgroundColor: PALETTE[0],
        borderColor: PALETTE[0],
        borderWidth: type === "line" ? 2 : 0,
        borderRadius: type === "bar" ? 4 : 0,
        ...(type === "line" ? { tension: 0.25, fill: false } : {}),
      },
    ],
  };
}

// The value axis's tick formatter, or nothing for a raw count/sum metric.
// A tick callback receives the tick VALUE: the number on a linear axis, but the
// tick INDEX on a category axis. Formatting both axes turned every group key on
// a horizontal bar chart into "0%", "200%", … (the key column read as an index
// scale), so exactly one axis — the value axis — is ever formatted.
function valueTicks(metric) {
  if (!PROPORTION_METRICS.has(metric)) return {};
  return { callback: (value) => `${Math.round(value * 100)}%` };
}

// Scales per chart shape. Chart.js places the value axis by orientation: a
// horizontal bar (indexAxis "y") puts values on x, a line puts them on y, and a
// doughnut has no axes at all.
function buildScales(type, metric) {
  const ticks = valueTicks(metric);
  if (type === "bar") {
    return {
      x: { beginAtZero: true, ticks },
      // Every group key stays visible — a hidden axis label is an unreadable bar.
      y: { ticks: { autoSkip: false } },
    };
  }
  if (type === "line") {
    return {
      x: { ticks: { autoSkip: true, maxRotation: 0 } },
      y: { beginAtZero: true, ticks },
    };
  }
  return {};
}

function buildOptions(type, metric) {
  return {
    responsive: true,
    maintainAspectRatio: false,
    // A repaint must not replay the one-second draw animation Chart.js defaults
    // to: every background refresh of the panel restarted it, which read as the
    // explorer lagging rather than updating.
    animation: { duration: 220 },
    // The host re-lays out several times while a render settles; each
    // intermediate size would otherwise trigger a full redraw via the
    // ResizeObserver.
    resizeDelay: 120,
    // Retina canvases at 3x are 9x the pixels for no visible gain on a bar
    // chart — cap the backing store so a wide chart stays cheap to repaint.
    devicePixelRatio: Math.max(1, Math.min(globalThis.devicePixelRatio || 1, 2)),
    // A horizontal bar is more legible when group keys (model names) are long.
    ...(type === "bar" ? { indexAxis: "y" } : {}),
    plugins: {
      legend: { display: type === "doughnut", position: "bottom" },
      tooltip: {
        callbacks: {
          label: (ctx) => {
            const row = ctx.raw;
            const base = `${formatValue(metric, typeof row === "number" ? row : row.value)}`;
            // Attach the sample count from the chart's data index for context.
            const count = ctx.chart.data._counts?.[ctx.dataIndex];
            return count != null ? `${base}  (n=${count})` : base;
          },
        },
      },
    },
    scales: buildScales(type, metric),
  };
}

// Mount (or update) a Chart in the host element with id `hostId`. If a chart
// already exists for that host, its data is replaced in place and the canvas
// is reused — no destroy/recreate flicker. Resolves true on success, false if
// the host isn't in the DOM yet (the caller should retry after a frame).
export async function mountChart(hostId, type, rows, groupBy, metric) {
  const mountEpoch = chartEpoch;
  const { Chart } = await import("../lib/chart.js");
  if (mountEpoch !== chartEpoch) return false;
  const host = document.getElementById(hostId);
  if (!host) return false;

  let existing = activeCharts.get(hostId);
  const dataset = buildDataset(type, rows);
  // Stash the per-row counts so the tooltip can show (n=…) — Chart.js options
  // can't reach the rows array directly, so we attach it to the data object.
  dataset._counts = rows.map((r) => r.count);

  // A chart's canvas can become detached from the host without the registry
  // being cleared — e.g. morphdom removes it during a re-render where the
  // template re-emits an empty host, or a zero-row pivot that dropped the host
  // div without disposing the chart. .update() on a detached canvas paints
  // nothing, leaving the chart permanently blank. Treat a detached canvas as
  // no existing chart so it gets recreated fresh.
  if (existing && !existing.canvas?.isConnected) {
    existing.destroy();
    activeCharts.delete(hostId);
    existing = null;
  }

  if (existing) {
    // Chart.js fixes `type` at construction; .update() can't change it. If the
    // user switched chart type (bar ↔ line ↔ doughnut), destroy + recreate so
    // the new shape actually renders — otherwise only options flip (e.g. the
    // doughnut legend appears) while the canvas keeps drawing the old type.
    if (existing.config.type !== type) {
      existing.destroy();
      activeCharts.delete(hostId);
    } else {
      // Reuse path: DO NOT clear the host. The existing canvas is still
      // connected and must survive so .update() repaints it. Clearing here
      // would detach it and blank the chart (the same detached-canvas bug as
      // above, but self-inflicted on every same-type refresh).
      existing.data = dataset;
      existing.options = buildOptions(type, metric);
      existing.update();
      return true;
    }
  }

  // Create path: no live chart for this host — clear any stale content (e.g.
  // an empty-state message) before drawing the fresh canvas.
  host.replaceChildren();
  const canvas = document.createElement("canvas");
  host.appendChild(canvas);
  const chart = new Chart(canvas, {
    type,
    data: dataset,
    options: buildOptions(type, metric),
  });
  activeCharts.set(hostId, chart);
  return true;
}

// Destroy one chart and drop it from the registry. Safe to call when no chart
// is mounted for the id.
export function disposeChart(hostId) {
  chartEpoch += 1;
  const chart = activeCharts.get(hostId);
  if (chart) {
    chart.destroy();
    activeCharts.delete(hostId);
  }
}

// Destroy every live chart — called when leaving the Analytics tab so no
// canvas/animation keeps running in the background.
export function disposeAllCharts() {
  chartEpoch += 1;
  for (const chart of activeCharts.values()) {
    chart.destroy();
  }
  activeCharts.clear();
}
