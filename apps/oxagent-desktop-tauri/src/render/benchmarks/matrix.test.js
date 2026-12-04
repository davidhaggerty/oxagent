// The run's cell matrix: one lane per model, one slice per task, and the
// watch affordance that opens a live cell's transcript. The watch link's
// second line is the pane's second line, so it names the RUN the watched cell
// belongs to — the operator's own name for it, else its suite. It used to
// Carry the model, which the pane's title already says.

import { describe, it, expect, beforeEach } from "vitest";
import { state, parse } from "../../test/_harness.js";
import { benchmarkMatrixHtml } from "./matrix.js";
import { benchmarkMatrix } from "../../state.js";

const RUN = {
  run_id: "run-1",
  benchmark_id: "visual",
  status: "running",
  label: "after-fix",
  target_agents: ["deepseek_flash"],
  metadata: {
    task_count: 1,
    current_cells: [{ ordinal: 1, task_id: "pagoda", task_name: "Pagoda scene", target: "deepseek_flash" }],
  },
  task_runs: [],
};

beforeEach(() => {
  state.benchmarkResults = {
    benchmarks: [
      { benchmark_id: "visual", name: "Jade Pagoda", tasks: [{ task_id: "pagoda", name: "Pagoda scene" }] },
    ],
    runs: [RUN],
  };
});

describe("the run's cell matrix", () => {
  it("the watch link names the run the watched cell belongs to", () => {
    const node = parse(benchmarkMatrixHtml(benchmarkMatrix(RUN), { live: true, run: RUN }));
    const watch = node.querySelector(".bm-lane-watch");
    expect(watch).not.toBeNull();
    // The operator's own name for the run — the model is already in the
    // pane's title, so the second line must add a fact.
    expect(watch.getAttribute("data-meta")).toBe("after-fix · running");
    // The title still names the cell: the task and the model.
    expect(watch.getAttribute("data-title")).toContain("Pagoda scene");
  });

  it("an unlabelled run's watch link names the suite the run belongs to", () => {
    const run = { ...RUN, label: undefined };
    const node = parse(benchmarkMatrixHtml(benchmarkMatrix(run), { live: true, run }));
    expect(node.querySelector(".bm-lane-watch").getAttribute("data-meta")).toBe("visual · running");
  });
});
