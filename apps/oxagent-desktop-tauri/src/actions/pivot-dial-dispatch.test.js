// The Analytics pivot explorer's three dials (group by / metric / chart) are
// `data-commit="change"` controls: their handler runs on the change the browser
// fires with the picked option, never on the click that merely opens the native
// menu.
//
// Regression: all three were wired ONLY into the delegated clicks map, so the
// click dispatcher fired them with the value the operator was about to replace,
// and the operator's actual pick — delivered as `change` — matched no branch at
// all. The select showed "Doughnut" while the query, the chart and the table
// stayed on bar/model/pass_rate, i.e. the explorer read as completely dead.

import { describe, it, expect, beforeEach, vi } from "vitest";
import { state } from "../test/_harness.js";
import "../actions.js"; // the delegated click + change listeners
import { analyticsPanel } from "../render/analytics.js";

// Chart.js touches the canvas at import; stub it so render/chart.js loads in
// the happy-dom env without a real canvas implementation.
vi.mock("../lib/chart.js", () => ({
  Chart: vi.fn().mockImplementation(function (canvas) {
    this.canvas = canvas;
    this.config = { type: "stub" };
    this.data = {};
    this.options = {};
    this.update = vi.fn();
    this.destroy = vi.fn();
  }),
}));

function mountExplorer() {
  document.body.insertAdjacentHTML("beforeend", analyticsPanel());
}

function dial(action) {
  return document.querySelector(`[data-action="${action}"]`);
}

beforeEach(() => {
  document.body.innerHTML = "";
  state.analyticsTab = "benchmarks";
  state.analyticsView = "explore";
  state.pivot.groupBy = "model";
  state.pivot.metric = "pass_rate";
  state.pivot.chartType = "bar";
  state.pivot.filters = { benchmarkId: null, targetAgent: null, status: null, model: null, provider: null };
  state.pivot.data = {
    group_by: "model",
    metric: "pass_rate",
    rows: [{ key: "qwen", value: 0.5, count: 2 }],
    run_count: 1,
    task_run_count: 2,
  };
  state.pivot.error = null;
});

describe("pivot dials commit on change", () => {
  it("marks all three dials as change-committed", () => {
    mountExplorer();
    for (const action of ["pivot-group-by", "pivot-metric", "pivot-chart-type"]) {
      expect(dial(action)?.dataset.commit, `${action} must commit on change`).toBe("change");
    }
  });

  it("applies the picked chart type to state", () => {
    mountExplorer();
    const chart = dial("pivot-chart-type");
    chart.value = "doughnut";
    chart.dispatchEvent(new Event("change", { bubbles: true }));
    expect(state.pivot.chartType).toBe("doughnut");
  });

  it("applies the picked dimension and metric to state", () => {
    mountExplorer();
    const groupBy = dial("pivot-group-by");
    groupBy.value = "status";
    groupBy.dispatchEvent(new Event("change", { bubbles: true }));
    expect(state.pivot.groupBy).toBe("status");

    const metric = dial("pivot-metric");
    metric.value = "avg_duration_ms";
    metric.dispatchEvent(new Event("change", { bubbles: true }));
    expect(state.pivot.metric).toBe("avg_duration_ms");
  });

  it("never fires a dial from the click that opens its menu", () => {
    // A native <select> reports the operator's pick as `change`. Dispatching on
    // the opening click hands the handler the OLD value — and, because that
    // click also re-renders, pins the control to it.
    mountExplorer();
    const chart = dial("pivot-chart-type");
    chart.value = "line"; // what the operator is about to choose
    chart.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    expect(state.pivot.chartType).toBe("bar");
  });
});
