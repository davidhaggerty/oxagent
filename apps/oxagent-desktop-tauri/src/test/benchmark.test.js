import { describe, it, expect, beforeEach } from "vitest";

const {
  state,
  humanDuration,
  benchmarkTaskCount,
  benchmarkMeanTaskMs,
  benchmarkEta,
  benchmarkMatrix,
  benchmarkCellSession,
  groupByBenchmarkModel,
  definitionTaskFor,
} = await import("../state.js");

describe("humanDuration", () => {
  it("formats sub-minute durations as seconds", () => {
    expect(humanDuration(0)).toBe("0s");
    expect(humanDuration(48)).toBe("48s");
    expect(humanDuration(59)).toBe("59s");
  });

  it("formats minutes with zero-padded seconds", () => {
    expect(humanDuration(134)).toBe("2m 14s");
    expect(humanDuration(60)).toBe("1m 00s");
  });

  it("formats hours with zero-padded minutes", () => {
    expect(humanDuration(3750)).toBe("1h 02m");
  });

  it("clamps negative input to zero", () => {
    expect(humanDuration(-10)).toBe("0s");
  });
});

describe("benchmarkTaskCount", () => {
  it("reads metadata.task_count", () => {
    expect(benchmarkTaskCount({ metadata: { task_count: 14 } })).toBe(14);
  });

  it("falls back to total_task_slots", () => {
    expect(benchmarkTaskCount({ metadata: { total_task_slots: 7 } })).toBe(7);
  });

  it("falls back to scored task_runs when no metadata", () => {
    expect(benchmarkTaskCount({ metadata: {}, task_runs: [{}, {}, {}] })).toBe(3);
  });

  it("returns 0 for null/empty input", () => {
    expect(benchmarkTaskCount(null)).toBe(0);
    expect(benchmarkTaskCount({})).toBe(0);
  });
});

describe("benchmarkMeanTaskMs", () => {
  it("averages positive durations", () => {
    const run = { task_runs: [{ duration_ms: 1000 }, { duration_ms: 3000 }] };
    expect(benchmarkMeanTaskMs(run)).toBe(2000);
  });

  it("ignores zero and missing durations", () => {
    const run = { task_runs: [{ duration_ms: 0 }, { duration_ms: 2000 }, { duration_ms: null }] };
    expect(benchmarkMeanTaskMs(run)).toBe(2000);
  });

  it("returns 0 with no usable data", () => {
    expect(benchmarkMeanTaskMs({ task_runs: [] })).toBe(0);
    expect(benchmarkMeanTaskMs(null)).toBe(0);
  });
});

describe("benchmarkEta", () => {
  it("projects remaining time from average duration", () => {
    // 2 of 10 scored, avg 2000ms → 8 remaining × 2s = ~16s
    const run = {
      status: "running",
      metadata: { task_count: 10 },
      task_runs: [{ duration_ms: 1000 }, { duration_ms: 3000 }],
    };
    expect(benchmarkEta(run)).toBe("~16s left");
  });

  it("returns empty when not running", () => {
    const run = { status: "complete", metadata: { task_count: 5 }, task_runs: [{ duration_ms: 1000 }] };
    expect(benchmarkEta(run)).toBe("");
  });

  it("returns empty when no durations to average", () => {
    const run = { status: "running", metadata: { task_count: 5 }, task_runs: [] };
    expect(benchmarkEta(run)).toBe("");
  });

  it("returns empty when all tasks are scored", () => {
    const run = {
      status: "running",
      metadata: { task_count: 2 },
      task_runs: [{ duration_ms: 1000 }, { duration_ms: 1000 }],
    };
    expect(benchmarkEta(run)).toBe("");
  });
});

// The run is a MATRIX (tasks × models), and every surface that draws its
// progress reads this one selector. The pins below are the honesty rules the
// old single "current task" cursor broke: the cell count and the task count are
// different numbers (a one-task suite run against two models is "0 of 2"), and
// each finished cell belongs to the model lane that produced it.
describe("benchmarkMatrix", () => {
  beforeEach(() => {
    state.benchmarkResults = { benchmarks: [] };
  });

  it("names the shape that makes the cell count legible — 1 task × 2 models", () => {
    state.benchmarkResults.benchmarks = [
      { benchmark_id: "visual", tasks: [{ task_id: "pagoda", name: "Pagoda scene" }] },
    ];
    const run = {
      benchmark_id: "visual",
      target_agents: ["target_a", "target_b"],
      metadata: { task_count: 2 },
      task_runs: [],
    };
    const matrix = benchmarkMatrix(run);
    expect(matrix.shape).toBe("1 task × 2 models");
    // `task_count` is a CELL count: 1 task × 2 models.
    expect(matrix.slots).toBe(2);
    expect(matrix.models).toHaveLength(2);
    expect(matrix.models[0].slots).toHaveLength(1);
    expect(matrix.models[0].slots[0].state).toBe("pending");
    expect(matrix.tasks[0].name).toBe("Pagoda scene");
  });

  it("attributes each finished cell to its own model lane", () => {
    const run = {
      target_agents: ["target_a", "target_b"],
      metadata: { task_count: 2 },
      task_runs: [
        { task_id: "pagoda", target_agent: "target_a", model: "deepseek-flash", passed: true },
        { task_id: "pagoda", target_agent: "target_b", model: "glm-5", passed: false },
      ],
    };
    const matrix = benchmarkMatrix(run);
    expect(matrix.models.map((lane) => lane.label)).toEqual(["deepseek-flash", "glm-5"]);
    expect([matrix.models[0].passed, matrix.models[0].failed]).toEqual([1, 0]);
    expect([matrix.models[1].passed, matrix.models[1].failed]).toEqual([0, 1]);
    expect(matrix.models[1].slots[0].state).toBe("failed");
  });

  it("marks the cells the runner reports in flight, without scoring them", () => {
    const run = {
      target_agents: ["target_a"],
      metadata: {
        task_count: 2,
        current_cells: [{ ordinal: 1, task_id: "second", task_name: "Garden", target: "target_a" }],
      },
      task_runs: [{ task_id: "first", target_agent: "target_a", passed: true }],
    };
    const matrix = benchmarkMatrix(run);
    expect(matrix.inFlight).toBe(1);
    expect(matrix.models[0].running).toBe(1);
    expect(matrix.models[0].slots.map((slot) => slot.state)).toEqual(["passed", "running"]);
    expect(matrix.models[0].slots[1].cell).toBeNull();
  });

  it("keeps an unreported target as one anonymous lane", () => {
    const run = { metadata: { task_count: 1 }, task_runs: [{ task_id: "t1", passed: true }] };
    const matrix = benchmarkMatrix(run);
    expect(matrix.models).toHaveLength(1);
    expect(matrix.models[0].label).toBe("");
    expect(matrix.models[0].slots[0].state).toBe("passed");
    // One model needs no "× N models" clause; the task count still shows.
    expect(matrix.shape).toBe("1 task");
  });

  it("has nothing to say without a run", () => {
    expect(benchmarkMatrix(null)).toBeNull();
  });
});

// The cell's SESSION id, which is the thing the pane reads and watches.
//
// The runner shells a cell under `benchmark-task:<run>:<target>:<task>`, but a
// cell executed more than once (the default is 3) runs each sample in its own
// `<cell>:s<k>` session and leaves the plain id as an empty bookkeeping row. A
// drill against a real run proved the difference (plain: 0 messages; `:s0`: the
// transcript), so the derivation follows the agent.
describe("benchmarkCellSession", () => {
  const run = (samples) => ({
    run_id: "run-1",
    benchmark_id: "visual",
    target_agents: ["deepseek_flash"],
    metadata: samples === undefined ? {} : { samples },
  });
  const resolve = (samples) => benchmarkCellSession(run(samples), "deepseek_flash", "pagoda");

  beforeEach(() => {
    state.benchmarkResults = {
      benchmarks: [{ benchmark_id: "visual", tasks: [{ task_id: "pagoda", name: "Pagoda scene" }] }],
    };
  });

  it("follows the first sample when the run repeats a cell", () => {
    expect(resolve(3)).toBe("benchmark-task:run-1:0:0:s0");
  });

  it("uses the plain cell session for a single execution", () => {
    expect(resolve(1)).toBe("benchmark-task:run-1:0:0");
  });

  it("assumes the legacy default (3 samples) when the run carries no stamp", () => {
    expect(resolve(undefined)).toBe("benchmark-task:run-1:0:0:s0");
  });

  it("resolves nothing when the ordinals are unknown", () => {
    // A guessed ordinal opens a DIFFERENT cell — worse than no link at all.
    expect(benchmarkCellSession(run(1), "some_other_target", "pagoda")).toBeNull();
    expect(benchmarkCellSession(run(1), "deepseek_flash", "no_such_task")).toBeNull();
    expect(benchmarkCellSession({}, "deepseek_flash", "pagoda")).toBeNull();
  });
});

// Parity tests for groupByBenchmarkModel — these mirror the Rust
// `model_comparisons` tests in crates/benchmarks/src/analytics.rs so the
// desktop chart and the CLI scorecard render identical numbers.
describe("groupByBenchmarkModel", () => {
  const task = (model, passed) => ({ model, passed });

  it("groups by benchmark then model and computes pass rate", () => {
    const runs = [
      {
        benchmark_id: "b1",
        task_runs: [
          task("m1", true),
          task("m1", true),
          task("m2", true),
          task("m2", false),
        ],
      },
      { benchmark_id: "b2", task_runs: [task("m1", true)] },
    ];
    expect(groupByBenchmarkModel(runs)).toEqual([
      { benchmarkId: "b1", model: "m1", passed: 2, total: 2, passRate: 1 },
      { benchmarkId: "b1", model: "m2", passed: 1, total: 2, passRate: 0.5 },
      { benchmarkId: "b2", model: "m1", passed: 1, total: 1, passRate: 1 },
    ]);
  });

  it("sorts models by descending pass rate within a benchmark, name tiebreak", () => {
    const runs = [
      {
        benchmark_id: "b1",
        task_runs: [
          task("m1", false), // 0%
          task("m2", true), // 100%
          task("m3", true), // 100% — tie with m2, name tiebreak puts m2 first
        ],
      },
    ];
    const models = groupByBenchmarkModel(runs).map((c) => c.model);
    expect(models).toEqual(["m2", "m3", "m1"]);
  });

  it("preserves first-seen benchmark order (not alphabetical)", () => {
    const runs = [
      { benchmark_id: "b2", task_runs: [task("m1", true)] },
      { benchmark_id: "b1", task_runs: [task("m1", false)] },
    ];
    const benches = groupByBenchmarkModel(runs).map((c) => c.benchmarkId);
    expect(benches).toEqual(["b2", "b1"]);
  });

  it("skips task cells without a model label", () => {
    const runs = [
      {
        benchmark_id: "b1",
        task_runs: [
          task("m1", true),
          task("", true), // empty -> ignored
          { passed: true }, // missing model -> ignored
        ],
      },
    ];
    const out = groupByBenchmarkModel(runs);
    expect(out).toHaveLength(1);
    expect(out[0].total).toBe(1);
  });

  it("returns empty for no runs", () => {
    expect(groupByBenchmarkModel([])).toEqual([]);
    expect(groupByBenchmarkModel(null)).toEqual([]);
  });
});

describe("definitionTaskFor — a run describes itself", () => {
  beforeEach(() => {
    state.benchmarkResults = { benchmarks: [], runs: [] };
  });
  // A benchmark definition is immutable once runs exist, so the run's
  // metadata.definition_snapshot equals the definition at run time — for a
  // suite with no definition row it is the only source left for the prompt
  // + scoring a cell was graded against. The resolver reads it there.
  const SNAPSHOT_RUN = {
    run_id: "r-snap",
    benchmark_id: "deleted-suite",
    metadata: {
      definition_snapshot: {
        benchmark_id: "deleted-suite",
        name: "Deleted Suite",
        tasks: [
          {
            task_id: "deleted-suite:pagoda",
            name: "pagoda",
            prompt: "Build the pagoda.",
            scoring_rules: { scoring_rule: "expected_contains", expected_text: "pagoda" },
          },
        ],
      },
    },
  };

  it("falls back to the run's definition snapshot when the live definition is gone", () => {
    const task = definitionTaskFor("deleted-suite", "deleted-suite:pagoda", SNAPSHOT_RUN);
    expect(task?.prompt).toBe("Build the pagoda.");
    expect(task?.scoring_rules?.expected_text).toBe("pagoda");
  });

  it("matches the snapshot task by name as well as id", () => {
    expect(definitionTaskFor("deleted-suite", "pagoda", SNAPSHOT_RUN)?.task_id).toBe("deleted-suite:pagoda");
  });

  it("the live definition wins while it exists", () => {
    state.benchmarkResults = {
      benchmarks: [{ benchmark_id: "deleted-suite", name: "Live", tasks: [{ task_id: "deleted-suite:pagoda", name: "pagoda", prompt: "LIVE PROMPT", scoring_rules: {} }] }],
      runs: [],
    };
    const task = definitionTaskFor("deleted-suite", "deleted-suite:pagoda", SNAPSHOT_RUN);
    expect(task?.prompt).toBe("LIVE PROMPT");
  });

  it("no snapshot and no definition still returns null (callers keep their fallbacks)", () => {
    expect(definitionTaskFor("deleted-suite", "deleted-suite:pagoda", { run_id: "r", benchmark_id: "deleted-suite" })).toBeNull();
    expect(definitionTaskFor("deleted-suite", "deleted-suite:pagoda")).toBeNull();
  });
});
