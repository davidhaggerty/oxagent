// State-selector tests for the pivot explorer's group-by → chart-type
// coupling. The day dimension is a time series, so selecting it should default
// the chart to "line" (the natural shape for a trend) — but only when the user
// hasn't already chosen a chart type deliberately.

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "../test/_harness.js";
import { setPivotGroupBy, setPivotChartType, drillFilterKeyForDimension } from "../state.js";

describe("setPivotGroupBy — time dimension chart coupling", () => {
  beforeEach(() => {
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

  it("switches to a line chart when the day dimension is selected from the default bar", () => {
    setPivotGroupBy("started_at_day");
    expect(state.pivot.groupBy).toBe("started_at_day");
    expect(state.pivot.chartType).toBe("line");
  });

  it("preserves a deliberately-chosen chart type when switching to the day dimension", () => {
    // The user explicitly picked doughnut earlier; selecting the day dimension
    // must not override that choice.
    setPivotChartType("doughnut");
    setPivotGroupBy("started_at_day");
    expect(state.pivot.chartType).toBe("doughnut");
  });

  it("does not change the chart type for non-time dimensions", () => {
    setPivotGroupBy("model");
    expect(state.pivot.chartType).toBe("bar");
    setPivotChartType("doughnut");
    setPivotGroupBy("task");
    expect(state.pivot.chartType).toBe("doughnut");
  });

  it("rejects an unknown dimension value (defensive — backend also validates)", () => {
    setPivotGroupBy("not-a-real-dimension");
    expect(state.pivot.groupBy).toBe("model");
  });
});

describe("drillFilterKeyForDimension — row drill mapping", () => {
  it("maps drillable dimensions to their backing filter key", () => {
    expect(drillFilterKeyForDimension("model")).toBe("model");
    expect(drillFilterKeyForDimension("provider")).toBe("provider");
    expect(drillFilterKeyForDimension("status")).toBe("status");
    expect(drillFilterKeyForDimension("benchmark")).toBe("benchmarkId");
    expect(drillFilterKeyForDimension("agent")).toBe("targetAgent");
  });

  it("returns null for dimensions with no backing filter (non-drillable)", () => {
    expect(drillFilterKeyForDimension("task")).toBeNull();
    expect(drillFilterKeyForDimension("failure_category")).toBeNull();
    expect(drillFilterKeyForDimension("started_at_day")).toBeNull();
    expect(drillFilterKeyForDimension("unknown")).toBeNull();
  });
});
