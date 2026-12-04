// Navigation-model tests (state/nav.js): the tab/viewMode axes, the single
// back path, and the detail-overlay origin restore. A scorecard drilled from
// the Analytics All-runs explorer forces the Benchmarks tab; Back must return
// the user to Analytics (with its loaded runs), not strand them on Benchmarks.

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "../test/_harness.js";
import {
  setCenterTab,
  backLabel,
  exitDetailView,
  openBenchmarkDetail,
  openBenchmarkDefinition,
  openComparison,
} from "./nav.js";

beforeEach(() => {
  state.centerTab = "chat";
  state.viewMode = "chat";
  state.selectedBenchmarkRunId = null;
  state.benchmarkDetailView = null;
  state.detailReturnTab = null;
  state.menuOpen = false;
});

describe("benchmark detail opened from Analytics returns there on Back", () => {
  it("labels the back button Analytics and restores the tab on exit", () => {
    setCenterTab("analytics");
    openBenchmarkDetail("run-1");
    // The detail forces the Benchmarks tab for a coherent parent…
    expect(state.centerTab).toBe("benchmarks");
    // …but the back button names the Analytics origin, not the forced tab.
    expect(backLabel()).toBe("Analytics");
    exitDetailView();
    expect(state.centerTab).toBe("analytics");
    expect(state.viewMode).toBe("chat");
    expect(state.detailReturnTab).toBeNull();
  });

  it("keeps the Benchmarks label when opened from the Benchmarks tab", () => {
    setCenterTab("benchmarks");
    openBenchmarkDetail("run-1");
    expect(backLabel()).toBe("Benchmarks");
    exitDetailView();
    expect(state.centerTab).toBe("benchmarks");
  });

  it("definition and comparison overlays also remember their origin", () => {
    setCenterTab("analytics");
    openBenchmarkDefinition("oxmark-14");
    expect(backLabel()).toBe("Analytics");
    setCenterTab("benchmarks");
    openComparison();
    expect(backLabel()).toBe("Benchmarks");
  });

  it("a manual tab switch clears the remembered origin", () => {
    setCenterTab("analytics");
    openBenchmarkDetail("run-1");
    setCenterTab("chat");
    expect(state.detailReturnTab).toBeNull();
    expect(backLabel()).toBe("Chat");
  });

  it("clears the previous run's receipt/expansion state when a scorecard opens", () => {
    // Stale caches from a previously viewed run must not leak into the newly
    // opened scorecard (receipts are keyed by the prior run's ids).
    setCenterTab("benchmarks");
    state.expandedTaskRuns = new Set(["tr-old"]);
    state.receiptCache = { "oxloop:r-old": { final_response: "STALE" } };
    state.loadingReceipts = new Set(["oxloop:r-old"]);
    state.receiptErrors = { "oxloop:r-old": "boom" };
    openBenchmarkDetail("run-2");
    expect(state.selectedBenchmarkRunId).toBe("run-2");
    expect(state.viewMode).toBe("benchmark-detail");
    expect(state.expandedTaskRuns.size).toBe(0);
    expect(Object.keys(state.receiptCache).length).toBe(0);
    expect(state.loadingReceipts.size).toBe(0);
    expect(Object.keys(state.receiptErrors).length).toBe(0);
  });

  it("clears the previous run's failure filter when a scorecard opens", () => {
    // The filter belongs to the run it was set on: a new scorecard opens with
    // the whole task list, not the previous run's slice.
    setCenterTab("benchmarks");
    state.benchmarkFailureFilter = "timeout";
    openBenchmarkDetail("run-3");
    expect(state.benchmarkFailureFilter).toBeNull();
  });
});
