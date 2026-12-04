// Tests for the Chart.js wrapper (render/chart.js): mount/dispose lifecycle,
// and the chart-type-change remount. Chart.js itself is stubbed so these run
// under happy-dom without a canvas implementation.

import { describe, it, expect, beforeEach, vi } from "vitest";

const invokeMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args) => invokeMock(...args) }));

// Chart stub: capture config + the update/destroy calls so the wrapper's
// reuse-vs-recreate decision is observable. Each construction records the
// `type` it was built with on `config.type`, mirroring Chart.js's real shape.
const charts = [];
function resetCharts() {
  for (const c of charts) { c.destroy?.(); }
  charts.length = 0;
}
vi.mock("../lib/chart.js", () => ({
  Chart: vi.fn().mockImplementation(function (canvas, config) {
    this.canvas = canvas;
    this.config = config;
    this.data = config.data;
    this.options = config.options;
    this.update = vi.fn();
    this.destroy = vi.fn();
    charts.push(this);
    return this;
  }),
}));

beforeEach(() => {
  invokeMock.mockReset();
  resetCharts();
  // chart.js holds its active-charts Map at module scope; reset modules so each
  // test gets a fresh map bound to THIS file's Chart stub (analytics.test.js
  // loads the same module with its own stub, and without reset the cached
  // module + its stub would leak in).
  vi.resetModules();
  document.body.innerHTML = '<div id="host"></div>';
});

describe("mountChart — chart-type change forces a remount", () => {
  it("updates data in place when the type stays the same", async () => {
    const { mountChart } = await import("./chart.js");
    await mountChart("host", "bar", [{ key: "a", count: 1, metric: 0.5 }], "model", "pass_rate");
    expect(charts).toHaveLength(1);
    const first = charts[0];
    await mountChart("host", "bar", [{ key: "a", count: 2, metric: 0.7 }], "model", "pass_rate");
    // Same host + same type → reused, .update() called, no second chart.
    expect(charts).toHaveLength(1);
    expect(first.update).toHaveBeenCalled();
  });

  it("destroys and recreates when the type changes (bar → line)", async () => {
    // Chart.js fixes `type` at construction; .update() can't change it. The
    // wrapper must destroy + recreate so the new shape actually renders.
    const { mountChart } = await import("./chart.js");
    await mountChart("host", "bar", [{ key: "a", count: 1, metric: 0.5 }], "model", "pass_rate");
    expect(charts).toHaveLength(1);
    expect(charts[0].config.type).toBe("bar");
    const first = charts[0];

    await mountChart("host", "line", [{ key: "a", count: 1, metric: 0.5 }], "model", "pass_rate");
    expect(charts).toHaveLength(2);
    // The old chart was destroyed.
    expect(first.destroy).toHaveBeenCalled();
    // The new chart carries the new type.
    expect(charts[1].config.type).toBe("line");
  });

  it("recreates a chart whose canvas was detached (blank-chart regression)", async () => {
    // Regression: morphdom re-renders could remove the chart's <canvas> from
    // the host without clearing the registry. A same-type refresh then updated
    // the stale instance against the detached canvas, leaving the chart
    // permanently blank. The wrapper must detect the disconnect and recreate.
    const { mountChart } = await import("./chart.js");
    await mountChart("host", "bar", [{ key: "a", count: 1, metric: 0.5 }], "model", "pass_rate");
    expect(charts).toHaveLength(1);
    const first = charts[0];

    // Simulate a re-render that removed the canvas from the host.
    document.querySelector("#host").replaceChildren();

    await mountChart("host", "bar", [{ key: "a", count: 1, metric: 0.5 }], "model", "pass_rate");
    // The zombie was destroyed and a fresh chart built — not reused.
    expect(first.destroy).toHaveBeenCalled();
    expect(charts).toHaveLength(2);
  });

  it("resolves false when the host is not in the DOM (the caller's retry signal)", async () => {
    // The first mount of a session also waits on the lazily-imported Chart.js
    // chunk, and a dispose or a second render lands in that window — so a
    // failed mount must be observable, never a silent blank host. Callers retry
    // on `false`.
    const { mountChart } = await import("./chart.js");
    await expect(
      mountChart("absent-host", "bar", [{ key: "a", count: 1, value: 0.5 }], "model", "pass_rate"),
    ).resolves.toBe(false);
  });
});

describe("mountChart — value-axis formatting", () => {
  const rows = [
    { key: "qwen", count: 4, value: 0.75 },
    { key: "llama", count: 2, value: 0.5 },
  ];

  it("formats the value axis of a horizontal bar and leaves the category axis raw", async () => {
    // Regression: both axes carried the percentage callback. Chart.js hands a
    // tick callback the tick VALUE — a category axis passes its INDEX — so a
    // model × pass_rate bar chart labelled every model "0%", "200%", … and the
    // key column read as a nonsense scale.
    const { mountChart } = await import("./chart.js");
    await mountChart("host", "bar", rows, "model", "pass_rate");
    const { options } = charts[0];
    expect(options.indexAxis).toBe("y");
    expect(options.scales.y.ticks.callback).toBeUndefined();
    expect(options.scales.x.ticks.callback(0.75)).toBe("75%");
    // Every group key stays visible on a horizontal bar.
    expect(options.scales.y.ticks.autoSkip).toBe(false);
  });

  it("formats the y axis of a line chart and leaves its category axis raw", async () => {
    const { mountChart } = await import("./chart.js");
    await mountChart("host", "line", rows, "model", "pass_rate");
    const { options } = charts[0];
    expect(options.scales.y.ticks.callback(0.5)).toBe("50%");
    expect(options.scales.x.ticks.callback).toBeUndefined();
  });

  it("draws a doughnut with no axes at all", async () => {
    const { mountChart } = await import("./chart.js");
    await mountChart("host", "doughnut", rows, "model", "pass_rate");
    expect(charts[0].options.scales).toEqual({});
    expect(charts[0].options.plugins.legend.display).toBe(true);
  });

  it("leaves both axes raw for a count metric", async () => {
    const { mountChart } = await import("./chart.js");
    await mountChart("host", "bar", rows, "model", "total_tokens");
    const { options } = charts[0];
    expect(options.scales.x.ticks.callback).toBeUndefined();
    expect(options.scales.y.ticks.callback).toBeUndefined();
  });

  it("keeps a repaint cheap: bounded animation, debounced resize, capped DPR", async () => {
    // A full-second entry animation replayed on every background refresh, and
    // each intermediate host size re-ran a redraw through the ResizeObserver —
    // the panel read as lagging rather than updating.
    const { mountChart } = await import("./chart.js");
    await mountChart("host", "bar", rows, "model", "pass_rate");
    const { options } = charts[0];
    expect(options.animation.duration).toBeLessThanOrEqual(300);
    expect(options.resizeDelay).toBeGreaterThan(0);
    expect(options.devicePixelRatio).toBeLessThanOrEqual(2);
  });
});
