// State-selector tests for the benchmark-derived selectors, moved here from the
// former test/benchmark-authoring.test.js. definitionHasRuns is the lock signal:
// it reports whether a benchmark definition has any runs and so can't be edited
// in place. It prefers a server-authoritative has_runs set, falling back to the
// loaded runs window when that set is absent.

import { describe, it, expect, beforeEach } from "vitest";
import { state } from "../test/_harness.js";
import { definitionHasRuns, selectedBenchmarkDefinition, runIdentity } from "../state.js";

describe("definitionHasRuns — immutability signal", () => {
  beforeEach(() => {
    state.benchmarkResults = {
      benchmarks: [{ benchmark_id: "a" }, { benchmark_id: "b" }],
      runs: [{ run_id: "r1", benchmark_id: "a" }],
    };
  });

  it("returns true when any loaded run references the benchmark", () => {
    expect(definitionHasRuns("a")).toBe(true);
  });

  it("returns false when no run references the benchmark", () => {
    expect(definitionHasRuns("b")).toBe(false);
  });

  it("returns false for an unknown / empty id", () => {
    expect(definitionHasRuns("nope")).toBe(false);
    expect(definitionHasRuns("")).toBe(false);
    expect(definitionHasRuns(null)).toBe(false);
  });

  it("returns false when no runs are loaded at all", () => {
    state.benchmarkResults = { benchmarks: [], runs: [] };
    expect(definitionHasRuns("a")).toBe(false);
  });

  it("prefers the server-authoritative has_runs set when present", () => {
    // The server set scans the whole benchmark_runs table, not just the loaded
    // window. A definition with a run outside the window still locks.
    state.benchmarkResults = {
      benchmarks: [{ benchmark_id: "win", name: "Windowed" }, { benchmark_id: "out", name: "Outside Window" }],
      runs: [{ run_id: "r1", benchmark_id: "win" }],
      // "out" has a run the windowed query didn't return, but the server set knows.
      has_runs: new Set(["win", "out"]),
    };
    expect(definitionHasRuns("win")).toBe(true);
    expect(definitionHasRuns("out")).toBe(true); // exact — would miss under the window fallback
  });

  it("falls back to the loaded runs window when the server set is absent", () => {
    // Older gateway / partial load: no has_runs field. The lock degrades to the
    // window-inferred check so it never silently disappears.
    delete state.benchmarkResults.has_runs;
    expect(definitionHasRuns("a")).toBe(true);  // "a" is in the window
    expect(definitionHasRuns("b")).toBe(false);
  });
});

describe("selectedBenchmarkDefinition — a lookup that answers null, never throws", () => {
  // The results are loaded lazily (the tab) and a refresh can fail, so a
  // post-mutation lookup must answer "not here" rather than throw on the way
  // to it — the guard every sibling selector in this file already uses.
  it("returns the definition when it is loaded", () => {
    state.benchmarkResults = { benchmarks: [{ benchmark_id: "a" }], runs: [] };
    expect(selectedBenchmarkDefinition("a")).toEqual({ benchmark_id: "a" });
  });

  it("returns null when the results are not loaded at all", () => {
    state.benchmarkResults = null;
    expect(selectedBenchmarkDefinition("a")).toBeNull();
  });

  it("returns null when the results carry no definitions", () => {
    state.benchmarkResults = { runs: [] };
    expect(selectedBenchmarkDefinition("a")).toBeNull();
  });
});

describe("runIdentity — one run, one name, on every surface", () => {
  const run = (extra = {}) => ({
    run_id: "run-abcdef0123456789",
    benchmark_id: "oxmark-14",
    label: null,
    started_at: "2026-06-20T01:00:00Z",
    task_runs: [{ task_id: "t-one", passed: true, model: "probe-model" }],
    ...extra,
  });

  it("names the model the run measured when it has no label", () => {
    const identity = runIdentity(run());
    expect(identity.label).toBe("probe-model");
    expect(identity.model).toBe("probe-model");
    expect(identity.suite).toBe("oxmark-14");
  });

  it("prefers the operator's own label", () => {
    const identity = runIdentity(run({ label: "baseline arm" }));
    expect(identity.label).toBe("baseline arm");
    // The model stays on the record beside it.
    expect(identity.model).toBe("probe-model");
  });

  it("falls back to the suite when no model has reported yet", () => {
    const identity = runIdentity(run({ task_runs: [] }));
    expect(identity.label).toBe("oxmark-14");
    expect(identity.model).toBe("");
  });

  it("names the run's start time and the whole identity in the tooltip", () => {
    const identity = runIdentity(run());
    expect(identity.started).toBeTruthy();
    expect(identity.tooltip).toContain("probe-model");
    expect(identity.tooltip).toContain("oxmark-14");
  });
});
