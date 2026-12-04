// The lab panel's run card carries the run's story: the same causes, in the
// same words, the scorecard opens with. Without it, learning a run's failure
// shape costs a scorecard opening per run.
//
// The card's line is built from the SAME buckets the story uses (one basis),
// so these tests pin the counts and the phrases together.

import { describe, it, expect, beforeEach } from "vitest";
import { state, parse } from "../../test/_harness.js";
import { benchmarkPanel } from "./lab-panel.js";

const DEFINITION = {
  benchmark_id: "oxmark-14",
  name: "OxMark 14",
  tasks: [
    { task_id: "t-text", name: "text_task", prompt: "p", scoring_rules: { expected_contains: "X" } },
    { task_id: "t-out", name: "out_task", prompt: "p", scoring_rules: { expected_output: "OK" } },
  ],
};

const RUN = {
  run_id: "run-1",
  benchmark_id: "oxmark-14",
  status: "complete",
  score: 0,
  passed: 0,
  failed: 2,
  target_agents: ["local-test"],
  task_runs: [
    { task_run_id: "tr-1", task_id: "t-text", passed: false, model: "local-test" },
    { task_run_id: "tr-2", task_id: "t-out", passed: false, model: "local-test" },
  ],
};

function card(run, definitions = [DEFINITION]) {
  state.benchmarkResults = { benchmarks: definitions, runs: [run] };
  const node = parse(benchmarkPanel());
  return node.querySelector('.benchmark-run-card[data-context="benchmark-run"]');
}

describe("the lab panel's run card story", () => {
  beforeEach(() => {
    state.hiddenBenchmarkRunIds = new Set();
    state.showHiddenBenchmarkRuns = false;
    state.benchmarksError = null;
    state.comparisonRunIds = [];
  });

  it("carries the run's causes, in the scorecard's own words", () => {
    const story = card(RUN).querySelector(".run-story");
    expect(story).not.toBeNull();
    expect(story.textContent).toBe("1 answer missing the expected text · 1 check that didn't print the expected output");
    // The story clamps to one line — the full causes ride
    // the hover title so the clamp never buries a fact.
    expect(story.getAttribute("title")).toBe("1 answer missing the expected text · 1 check that didn't print the expected output");
  });

  it("says nothing for a run that passed", () => {
    const passing = { ...RUN, passed: 2, failed: 0, score: 1, task_runs: RUN.task_runs.map((cell) => ({ ...cell, passed: true })) };
    expect(card(passing).querySelector(".run-story")).toBeNull();
  });

  it("says nothing when no cause could be named", () => {
    // The definition is gone (a template run whose suite was deleted): the
    // card can count the failures but not explain them, and "2 failures" next
    // to "2 failed" is noise.
    const story = card(RUN, []).querySelector(".run-story");
    expect(story).toBeNull();
  });

  it("keeps the card's counts and its story side by side", () => {
    const node = card(RUN);
    expect(node.querySelector("small").textContent).toContain("0 passed · 2 failed");
    expect(node.querySelector(".run-story").textContent).toContain("1 answer missing the expected text");
  });
});
